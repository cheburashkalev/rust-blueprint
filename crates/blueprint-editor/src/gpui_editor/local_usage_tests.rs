use super::*;
use crate::graph::Graph;
use blueprint_application::analysis::local_usage::Usage;
use crate::gpui_editor::Document;
use anyhow::{Context as _, Result, ensure};
use std::{fs, path::Path, process::Command, sync::Arc};

fn sample(path: &Path, source: &str) -> Result<(Document, Graph, SourceView)> {
    fs::write(path, source)?;
    let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, path)?;
    let graph = doc.select_graph(0)?;
    let view = SourceView::new(doc.source.clone(), doc.source_spans(0, &graph)?);
    Ok((doc, graph, view))
}

#[test]
fn bp074_nested_scopes_initializer_and_closure() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = "\u{feff}fn demo() {\r\n    let total = 1; // café\r\n    take(total);\r\n    if true { let total = 9; take(total); }\r\n    run(|total| take(total));\r\n    take(total);\r\n    let total = total + 1;\r\n    println!(\"{}\",total);\r\n}\r\n";
    let (_, graph, view) = sample(&dir.path().join("demo.rs"), source)?;
    let index = Index::build(&view.text, &view.spans, &graph);
    let mut locals = index.locals.values().collect::<Vec<_>>();
    locals.sort_by_key(|u| u.declaration);
    let lines = |u: &Usage| u.uses.keys().map(|&at| view.line(at)).collect::<Vec<_>>();
    assert_eq!(locals.len(), 3);
    assert_eq!(lines(locals[0]), vec![3, 6, 7]);
    assert_eq!(lines(locals[1]), vec![4]);
    assert_eq!(lines(locals[2]), vec![8]);
    assert_eq!(view.line(locals[0].shadowed.context("shadow")?), 7);
    assert_eq!(view.line(locals[0].end), 9);
    assert_eq!(view.line(locals[1].end), 4);
    Ok(())
}

#[test]
fn bp074_rename_only_selected_shadow_with_analyzer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = crate::project::create_cargo_project(
        dir.path(),
        "rename_local",
        crate::project::ProjectKind::Binary,
    )?;
    let root = manifest.parent().context("root")?.canonicalize()?;
    let path = root.join("src/main.rs");
    let source = "fn main() { let total = 41; let total = total + 1; let check = total; }\n";
    let (_, graph, view) = sample(&path, source)?;
    let index = Index::build(&view.text, &view.spans, &graph);
    let (&id, usage) = index
        .locals
        .iter()
        .find(|(_, u)| u.declaration == source.find("total = total").unwrap_or_default())
        .context("second declaration")?;
    let offset = crate::gpui_editor::outline::local_offset(source, &view.spans, id, "total")?;
    assert_eq!(offset, usage.declaration);
    let mut session = crate::analyzer::Session::start_with_wake(blueprint_infrastructure::analyzer::connect, root, None, Arc::new(|| {}))?;
    session.sync(crate::analyzer::session::Documents::from([(
        path.clone(),
        Arc::from(source),
    )]))?;
    crate::gpui_editor::files::rename_symbol(&blueprint_infrastructure::storage::Disk, &session.view, (&path, source, offset), "adjusted")?;
    assert_eq!(
        fs::read_to_string(&path)?,
        "fn main() { let total = 41; let adjusted = total + 1; let check = adjusted; }\n"
    );
    Ok(())
}

pub(in crate::gpui_editor) fn moved_problem(path: &Path) -> Result<crate::project::Problem> {
    let dir = path.parent().context("directory")?;
    let result = Command::new("rustc")
        .args(["--edition", "2024", "--error-format=json", "--out-dir"])
        .arg(dir)
        .arg(path)
        .output()?;
    ensure!(!result.status.success(), "Expected a use after move");
    String::from_utf8(result.stderr)?
        .lines()
        .filter_map(|line| crate::project::Problem::from_rustc_json(&blueprint_infrastructure::storage::Disk, line, dir))
        .find(|p| p.code.as_deref() == Some("E0382"))
        .context("missing E0382")
}

#[test]
fn bp074_real_move_and_stale_source() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let source = "fn main() {\n    let invoice = String::from(\"€\");\n    drop(invoice);\n    drop(invoice);\n}\n";
    let (_, graph, view) = sample(&path, source)?;
    let index = Index::build(&view.text, &view.spans, &graph);
    let local = index.locals.values().next().context("invoice")?;
    let problem = moved_problem(&path)?;
    let point = problem.moved_at.first().context("move origin")?;
    assert_eq!(point.line, 3);
    let moved = point.offset(source, &view.lines).context("move")?;
    let used = problem
        .location
        .context("E0382 location")?
        .offset(source, &view.lines)
        .context("use")?;
    assert_eq!(view.line(used), 4);
    assert_ne!(
        local.uses.get(&moved).context("mapped move")?,
        local.uses.get(&used).context("mapped use")?
    );
    assert_eq!(
        point.offset(&source.replace("drop(invoice)", "drop(other)"), &view.lines),
        None
    );
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "uses the native Windows GPUI renderer"]
fn bp074_selection_and_undo_refresh_mapping() -> Result<()> {
    use crate::gpui_editor::{Settings, input, run_window_test, shortcuts};
    use gpui::{AnyWindowHandle, WindowOptions};
    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.settings = Settings::default();
                        e.welcome = false;
                        e
                    })
                },
            )
        },
        |cx, handle| {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("main.rs");
            let source = "fn main() {\n let invoice = String::from(\"€\");\n drop(invoice);\n drop(invoice);\n}\n";
            let (doc, graph, _) = sample(&path, source)?;
            let problem = moved_problem(&path)?;
            let declaration = handle.update(cx, |e, _, _| -> Result<_> {
                e.session.document = Some(doc);
                e.session.function = 0;
                e.set_graph(graph);
                e.session.problems = vec![problem];
                e.refresh_node_issues();
                let id = *e.session.graph()
                    .nodes
                    .iter()
                    .find(|(_, n)| n.local_binding.is_some())
                    .context("variable")?
                    .0;
                e.select_local(id, false);
                e.prepare_local_usage();
                assert_eq!(e.related_nodes().context("uses")?.len(), 2);
                Ok(id)
            })??;
            AnyWindowHandle::from(handle).update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
            handle.update(cx, |e, _, cx| -> Result<()> {
                let use_id = *e
                    .related_nodes()
                    .and_then(|nodes| nodes.first())
                    .context("use")?;
                e.selected = Some(use_id);
                e.prepare_local_usage();
                assert_eq!(e.selected_local(), Some(declaration));
                let target = e.selected_rename_target();
                use crate::gpui_editor::outline::RenameTarget;
                assert!(matches!(target,Some(RenameTarget::Local(id)) if id==declaration));
                e.session.fixture_graph_mut()
                    .nodes
                    .get_mut(&declaration)
                    .context("declaration")?
                    .position = [500., 50.];
                e.changed();
                e.prepare_local_usage();
                assert!(e.source_view.is_some());
                e.history(false);
                assert!(e.source_view.is_none());
                e.prepare_local_usage();
                assert_eq!(e.selected_local(), Some(declaration));
                check_shadow_edits(e, cx, &dir.path().join("shadow.rs"))?;
                Ok(())
            })??;
            Ok(())
        },
    )
}

#[cfg(windows)]
fn check_shadow_edits(e: &mut Editor, cx: &mut Context<Editor>, path: &Path) -> Result<()> {
    let source = "fn test() { let count:i32=1; take(count); let count:i32=2; take(count); }";
    let (doc, graph, view) = sample(path, source)?;
    let index = Index::build(&view.text, &view.spans, &graph);
    let mut refs = index.locals.iter().collect::<Vec<_>>();
    refs.sort_by_key(|(_, u)| u.declaration);
    assert_eq!(refs.len(), 2);
    let read = |index: usize| refs[index].1.nodes.first().copied().context("read");
    let first = read(0)?;
    let second = read(1)?;
    e.session.document = Some(doc);
    e.set_graph(graph);
    let previous = e.session.graph().nodes[&first].clone();
    e.outline_local_type(*refs[1].0, "i64", cx)?;
    assert_eq!(e.session.graph().nodes[&first], previous);
    assert_eq!(
        e.session.graph().nodes[&second]
            .syntax
            .as_ref()
            .and_then(|s| s.rust_type.as_deref()),
        Some("i64")
    );
    e.prepare_local_usage();
    assert_eq!(e.selected_local(), Some(*refs[1].0));
    Ok(())
}
