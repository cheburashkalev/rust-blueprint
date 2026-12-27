use super::*;
use crate::project::{ProjectKind, create_cargo_project};
use std::{fs, sync::Arc};

const SAMPLE: &str = r#"fn total(price: i64, rate: i64) -> i64 {
    // Пример расчёта
    let discount = price * rate / 100;
    let net = price - discount;
    net + discount
}
struct State { value: i64 }
impl State {
    fn update(&mut self, rate: i64) {
        self.value += rate;
        println!("{}", self.value);
    }
}
fn bump(mut amount: i64) -> i64 {
    amount += 2;
    amount
}
fn main() {
    assert_eq!(bump(9), 11);
    assert_eq!(total(500, 20), 500);
    assert_eq!(total(240, 10), 240);
    let mut state = State { value: 1 };
    state.update(4);
    assert_eq!(state.value, 5);
}
"#;
fn select(doc: &Document, index: usize, graph: &Graph, texts: &[&str]) -> Result<BTreeSet<NodeId>> {
    let spans = doc.source_spans(index, graph)?;
    texts
        .iter()
        .map(|text| {
            spans
                .entries()
                .find(|(r, _)| doc.source[(*r).clone()] == **text)
                .map(|(_, id)| id)
                .with_context(|| {
                    format!(
                        "missing {text} in {:?}",
                        spans
                            .entries()
                            .map(|(r, id)| (id, &doc.source[r.clone()]))
                            .collect::<Vec<_>>()
                    )
                })
        })
        .collect()
}
fn compile_run(path: &Path) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = dir.path().join("example.exe");
    let output = std::process::Command::new("rustc")
        .arg("--edition=2024")
        .arg(path)
        .arg("-o")
        .arg(&exe)
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(
        std::process::Command::new(exe).output()?.status.success(),
        "runtime assertions failed"
    );
    Ok(())
}

#[test]
fn bp114_reject_control_and_broken_selections_before_writing() -> Result<()> {
    for code in [
        "break;",
        "continue;",
        "return 17;",
        "fetch()?;",
        "fetch().await;",
        "let incomplete =",
    ] {
        assert!(plan::guard(code).is_err(), "{code}");
    }
    plan::guard(r#"let label = "return ? await"; /* break */"#)?;
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("lib.rs");
    let text = "fn invoice(){let first=1; let middle=2; let last=3;}";
    fs::write(&path, text)?;
    let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    let graph = doc.select_graph(0)?;
    let ids = select(&doc, 0, &graph, &["let first=1;", "let last=3;"])?;
    assert!(plan::selection(&blueprint_infrastructure::storage::Disk,&doc, 0, &graph, &ids, "amount").is_err());
    let ids = select(&doc, 0, &graph, &["let first=1;"])?;
    for name in ["invoice", "first", "fn", "bad name"] {
        assert!(plan::selection(&blueprint_infrastructure::storage::Disk,&doc, 0, &graph, &ids, name).is_err());
    }
    assert_eq!(fs::read_to_string(path)?, text);
    Ok(())
}

#[test]
fn bp113_real_analyzer_extracts_tuple_receiver_and_pure_value() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = create_cargo_project(dir.path(), "extraction", ProjectKind::Binary)?;
    let root = manifest.parent().context("root")?.canonicalize()?;
    let path = root.join("src/main.rs");
    fs::write(&path, SAMPLE)?;
    let mut session = crate::analyzer::Session::start_with_wake(blueprint_infrastructure::analyzer::connect, root, None, Arc::new(|| {}))?;
    session.sync(crate::analyzer::session::Documents::from([(
        path.clone(),
        Arc::from(SAMPLE),
    )]))?;
    let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    let graph = doc.select_graph(0)?;
    let both = select(
        &doc,
        0,
        &graph,
        &[
            "let discount = price * rate / 100;",
            "let net = price - discount;",
        ],
    )?;
    let input = plan::selection(&blueprint_infrastructure::storage::Disk,&doc, 0, &graph, &both, "compute_totals")?;
    let p = plan::request(&blueprint_infrastructure::storage::Disk, &session.view, input)?;
    assert!(p.definition.contains("-> (i64, i64)"), "{}", p.definition);
    assert!(
        p.replacement
            .contains("let (discount, net) = compute_totals("),
        "{}",
        p.replacement
    );
    let out = dir.path().join("test.rs");
    fs::write(&out, p.updated)?;
    compile_run(&out)?;
    let method = doc.select_graph(1)?;
    let ids = select(&doc, 1, &method, &["self.value += rate;"])?;
    let p = plan::request(
        &blueprint_infrastructure::storage::Disk,
        &session.view,
        plan::selection(&blueprint_infrastructure::storage::Disk,&doc, 1, &method, &ids, "apply_rate")?,
    )?;
    assert!(
        p.definition.contains("fn apply_rate(&mut self,"),
        "{}",
        p.definition
    );
    assert!(p.replacement.contains("self.apply_rate("));
    fs::write(&out, p.updated)?;
    compile_run(&out)?;
    let ids = select(&doc, 0, &graph, &["price * rate / 100"])?;
    let p = plan::request(
        &blueprint_infrastructure::storage::Disk,
        &session.view,
        plan::selection(&blueprint_infrastructure::storage::Disk,&doc, 0, &graph, &ids, "calculate_discount")?,
    )?;
    assert!(p.definition.contains("-> i64"));
    fs::write(&out, p.updated)?;
    compile_run(&out)?;
    let mutable = doc.select_graph(2)?;
    let ids = select(&doc, 2, &mutable, &["amount += 2;"])?;
    let p = plan::request(
        &blueprint_infrastructure::storage::Disk,
        &session.view,
        plan::selection(&blueprint_infrastructure::storage::Disk,&doc, 2, &mutable, &ids, "increment_amount")?,
    )?;
    assert!(p.definition.contains("&mut i64"), "{}", p.definition);
    assert!(p.risks.iter().any(|r| r.contains("exclusive borrow")));
    fs::write(&out, p.updated)?;
    compile_run(&out)?;
    assert_eq!(fs::read_to_string(path)?, SAMPLE);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "native GPUI window and rust-analyzer"]
fn bp113_preview_apply_conflict_reopen_and_undo() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = create_cargo_project(dir.path(), "billing", ProjectKind::Binary)?;
    let main = manifest
        .parent()
        .context("root")?
        .join("src/main.rs")
        .canonicalize()?;
    let old = SAMPLE.replace('\n', "\r\n");
    fs::write(&main, &old)?;
    let project = CargoProject::open(&manifest)?;
    let target = project.preferred_target(&manifest).context("target")?;
    run_window_test(
        move |cx| {
            cx.open_window(
                gpui::WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                move |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.welcome = false;
                        e.session.project = Some(project);
                        e.session.target = Some(target);
                        e
                    })
                },
            )
        },
        move |cx, h| {
            let check =
                |e: &mut Editor, w: &mut gpui::Window, cx: &mut Context<Editor>| -> Result<()> {
                    e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?, Some(0))?;
                    let doc = e.session.document.as_ref().context("doc")?;
                    e.canvas_state.selection =
                        select(doc, 0, e.session.graph(), &["let discount = price * rate / 100;"])?;
                    e.selected = None;
                    let before = e.session.graph().clone();
                    e.show_form(Form::Extract, w, cx);
                    e.field
                        .update(cx, |f, cx| f.set_value("calculate_discount", cx));
                    e.finish_form(cx)?;
                    let deadline = std::time::Instant::now() + Duration::from_secs(45);
                    while e.extract.busy() {
                        ensure!(std::time::Instant::now() < deadline, "analysis timeout");
                        e.extract.poll();
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    ensure!(e.extract.error.is_none(), "{:?}", e.extract.error);
                    let p = e.extract.preview.as_ref().context("preview")?;
                    assert!(p.definition.contains("fn calculate_discount("));
                    assert!(p.replacement.contains("calculate_discount("));
                    let expected = p.updated.clone();
                    assert_eq!(fs::read_to_string(&main)?, old);
                    fs::write(&main, format!("{old}// external"))?;
                    assert!(e.apply_extraction(cx).is_err());
                    assert!(fs::read_to_string(&main)?.ends_with("// external"));
                    fs::write(&main, &old)?;
                    e.apply_extraction(cx)?;
                    assert_eq!(fs::read_to_string(&main)?, expected);
                    assert!(
                        expected.replace("\r\n", "").find('\n').is_none(),
                        "mixed newlines"
                    );
                    assert!(e.selected.is_some());
                    assert_eq!(&Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?.select_graph(0)?, e.session.graph());
                    compile_run(&main)?;
                    e.history(false);
                    assert_eq!(e.session.graph(), &before);
                    assert_eq!(fs::read_to_string(&main)?, old);
                    e.history(true);
                    assert_eq!(fs::read_to_string(&main)?, expected);
                    assert_eq!(&Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?.select_graph(0)?, e.session.graph());
                    Ok(())
                };
            h.update(cx, |e, w, cx| check(e, w, cx))??;
            Ok(())
        },
    )
}

#[test]
fn bp114_verify_rejects_local_references_and_unrelated_edits() -> Result<()> {
    let source = "fn inspect() { let a = 4; let borrowed = &a; dbg!(borrowed); }\nfn other() {}\n";
    let start = source.find("let a").context("start")?;
    let end = source.find(" dbg!").context("end")?;
    let input = || plan::Input {
        source: source.into(),
        path: "lib.rs".into(),
        range: start..end,
        function: 0,
        name: "inspect_value".into(),
    };
    let candidate = "fn inspect() { let borrowed = fun_name(); dbg!(borrowed); }\n\nfn fun_name() -> &i32 { let a = 4; &a }\nfn other() {}\n";
    let error = plan::verify(input(), candidate.into())
        .err()
        .context("invalid reference allowed")?;
    assert!(error.to_string().contains("references"), "{error}");
    let changed = candidate
        .replace("&i32", "i32")
        .replace("fn other() {}", "fn other() { panic!(); }");
    let error = plan::verify(input(), changed)
        .err()
        .context("unrelated edit allowed")?;
    assert!(error.to_string().contains("outside"), "{error}");
    Ok(())
}
