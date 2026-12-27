use crate::gpui_editor::document::Document;
use crate::graph::Node;
use crate::graph::{Kind, Link, Pin};
use anyhow::{Context as _, Result};
use blueprint_application::empty_string::*;
use serde_json::Value;

#[test]
fn import_abs_std_constructor_has_owned_output_and_no_artificial_input() -> Result<()> {
    let text = r#"mod custom {
    pub struct String;
    impl String { pub fn new(_: u8) -> u8 { 7 } }
}
fn main() {
    let mut frame: String = ::std::string::String::new();
    frame.push('r');
    let _custom = custom::String::new(1);
}
"#;
    let dir = tempfile::tempdir()?;
    crate::project::write_project(text, dir.path(), &Default::default())?;
    let path = dir.path().join("src/main.rs");
    let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    let main = doc
        .functions
        .items
        .iter()
        .position(|f| f.name == "main")
        .context("main")?;
    let graph = doc.select_graph(main)?;
    let node = graph
        .nodes
        .values()
        .find(|n| n.empty_string_card_source().is_some())
        .context("typed constructor")?;
    assert_eq!(node.name(), "Empty String");
    assert_eq!(node.pin_count(false), 0);
    assert_eq!(node.pin_declared_type(0, true), Some("String"));
    assert_eq!(doc.preview(main, &graph)?, doc.source);
    for syntax in [
        "custom::String::new(1)",
        "String::new(1)",
        "String::with_capacity(0)",
        "Foo::new()",
        "String::new::<u8>()",
    ] {
        assert!(
            Node::string_new_ident(&syn::parse_str(syntax)?).is_none(),
            "{syntax}"
        );
    }
    assert_eq!(
        graph
            .nodes
            .values()
            .filter(|n| n.empty_string_card_source().is_some())
            .count(),
        1
    );
    Ok(())
}

#[test]
fn analyzer_verifies_prelude_but_never_transforms_a_custom_or_wired_expr() -> Result<()> {
    let text = r#"
mod shadow {
    pub struct String;
    impl String { pub fn new() -> u8 { 9 } }
}
fn same_name() {
    use shadow::String;
    let n = String::new();
    assert_eq!(n, 9);
}
fn main() {
    let mut frame: String = String::new();
    frame.push('x');
    let n = shadow::String::new();
    assert_eq!(n, 9);
}
"#;
    let dir = tempfile::tempdir()?;
    crate::project::write_project(text, dir.path(), &Default::default())?;
    let path = dir.path().join("src/main.rs").canonicalize()?;
    let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    let mut analyzer =
        crate::gpui_editor::analyzer::Analyzer::new(blueprint_infrastructure::analyzer::connect, &blueprint_infrastructure::storage::Disk, blueprint_infrastructure::analyzer::std_source_path);
    for name in ["same_name", "main"] {
        let index = doc
            .functions
            .items
            .iter()
            .position(|f| f.name == name)
            .context("function")?;
        let mut graph = doc.select_graph(index)?;
        let (code, spans) = doc.live_snapshot(index, &graph)?;
        let ids = candidates(&graph);
        let session = analyzer.snapshot(&path, &code, 1)?;
        let resolved = resolve(&session, &path, &code, &spans, &ids);
        assert_eq!(
            resolved.len(),
            usize::from(name == "main"),
            "{name}: {ids:?} → {resolved:?}"
        );
        if let Some(&id) = resolved.first() {
            assert_eq!(graph.nodes[&id].string_new_source(), Some("String::new()"));
            let raw = graph.nodes.get_mut(&id).context("constructor")?;
            raw.kind = Kind::RustExpr;
            raw.value = "String::new()".into();
            raw.syntax = None;
            let literal = graph.add(Kind::Integer, [0., 0.])?;
            graph.connect(Link {
                from: Pin {
                    node: literal,
                    slot: 0,
                },
                to: Pin { node: id, slot: 0 },
            })?;
            assert!(
                !candidates(&graph).contains(&id),
                "connected raw input is not dropped"
            );
        }
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "uses the native Windows editor and an explicitly prepared copy of the saved project"]
fn native_empty_string_upgrades_saved_frame_without_touching_source() -> Result<()> {
    use crate::gpui_editor::{Editor, run_window_test};
    use gpui::{AppContext, WindowOptions};
    if std::env::var_os("BLUEPRINT_EMPTY_STRING_SAVED_COPY").is_none() {
        return Ok(());
    }
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target/empty-string-check/snake-copy");
    let path = root.join("src/main.rs").canonicalize()?;
    run_window_test(
        |cx| {
            cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, cx| cx.new(|cx| Editor::new(w, cx)),
            )
        },
        move |cx, handle| {
            handle.update(cx, |e, _, cx| -> Result<()> {
                let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                let i = doc
                    .functions
                    .items
                    .iter()
                    .position(|f| f.name == "main")
                    .context("main")?;
                e.install_document(doc, Some(i))?;
                let raw = e
                    .session.graph()
                    .nodes
                    .iter()
                    .find(|(_, n)| n.kind == Kind::RustExpr && n.value == "String::new()")
                    .map(|(&id, _)| id)
                    .context("saved frame Rust expression")?;
                assert_eq!(e.session.graph().nodes[&raw].pin_count(false), 1);
                let before = e.session.graph().clone();
                let bytes = std::fs::read(&path)?;
                e.refresh_pin_analysis(cx);
                let timeout = std::time::Instant::now() + std::time::Duration::from_secs(75);
                while e.pin_analysis_busy() {
                    e.poll_pin_analysis();
                    anyhow::ensure!(std::time::Instant::now() < timeout, "analyzer timed out");
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                assert_eq!(
                    e.session.graph().nodes[&raw].empty_string_card_source(),
                    Some("String::new()")
                );
                assert_eq!(e.session.graph().nodes[&raw].pin_count(false), 0);
                assert_eq!(
                    e.session.graph().nodes[&raw].position,
                    before.nodes[&raw].position
                );
                assert_eq!(e.session.graph().links, before.links);
                assert_eq!(
                    e.session.live_source()?.as_bytes(),
                    bytes,
                    "live source must stay untouched"
                );
                let converted = e.session.graph().clone();
                e.history(false);
                assert_eq!(e.session.graph(), &before);
                e.refresh_pin_analysis(cx);
                while e.pin_analysis_busy() {
                    e.poll_pin_analysis();
                    anyhow::ensure!(
                        std::time::Instant::now() < timeout,
                        "analyzer timed out after Undo"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                assert_eq!(e.session.graph(), &before, "Undo is not silently re-converted");
                e.history(true);
                assert_eq!(e.session.graph(), &converted);
                e.save()?;
                assert_eq!(std::fs::read(&path)?, bytes);
                assert_eq!(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(i)?, converted);
                let local = converted
                    .links
                    .iter()
                    .find(|l| l.from.node == raw)
                    .map(|l| l.to.node)
                    .context("frame declaration")?;
                let cargo = std::process::Command::new("cargo")
                    .args(["check", "--offline", "--locked", "--message-format=json"])
                    .current_dir(&root)
                    .env("CARGO_TARGET_DIR", root.join("target-check"))
                    .output()?;
                anyhow::ensure!(
                    cargo.status.success(),
                    "{}",
                    String::from_utf8_lossy(&cargo.stderr)
                );
                let warning = String::from_utf8(cargo.stdout)?
                    .lines()
                    .filter_map(|line| {
                        let parsed: Value = serde_json::from_str(line).ok()?;
                        let message = parsed.get("message")?.as_object()?;
                        let item = serde_json::to_string(message).ok()?;
                        crate::project::Problem::from_rustc_json(&blueprint_infrastructure::storage::Disk, &item, &root)
                    })
                    .find(|p| {
                        p.code.as_deref() == Some("unused_assignments")
                            && p.message.contains("frame")
                    })
                    .context("the unused frame initializer warning")?;
                assert_eq!(warning.severity, crate::project::Severity::Warning);
                e.session.problems.push(warning);
                e.refresh_node_issues();
                assert!(
                    e.session
                        .node_issues
                        .get(&local)
                        .is_some_and(|text| text.starts_with("Warning:"))
                );
                assert!(
                    !e.session.node_issues.contains_key(&raw),
                    "a valid constructor is not an error"
                );

                Ok(())
            })??;
            Ok(())
        },
    )
}
