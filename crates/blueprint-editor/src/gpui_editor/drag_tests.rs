use anyhow::{Context as _,ensure};
use super::*;
use crate::gpui_editor::{Document, Editor, Settings, input, run_window_test, shortcuts};
use crate::graph::{LocalBinding, NodeId};
use gpui::{AnyWindowHandle, Keystroke, WindowOptions};

#[test]
#[ignore = "uses the native Windows GPUI renderer"]
fn bp073_fields_and_locals_get_set() -> Result<()> {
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
            std::fs::write(
                &path,
                r#"
            struct Invoice { amount:i64 }
            fn copy_amount(source:&Invoice, destination:&mut Invoice) {}
            fn main(){
                let mut bill=Invoice{amount:0};
                copy_amount(&Invoice{amount:42},&mut bill);
                assert_eq!(bill.amount,42);
            }
        "#,
            )?;
            let (read, write, initial) = handle.update(cx, |e, w, cx| -> Result<_> {
                let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                e.session.function = 0;
                e.set_graph(doc.select_graph(0)?);
                e.session.document = Some(doc);
                let rows = e.draggable_fields();
                let find = |label: &str| {
                    rows.iter()
                        .find(|s| matches!(s,Symbol::Field{name,..} if name==label))
                        .cloned()
                        .with_context(|| format!("Missing {label}"))
                };
                let read = find("source.amount")?;
                let write = find("destination.amount")?;
                let initial = e.session.graph().clone();
                e.drop_symbol(&read, [300., 240.], false, false);
                assert!(e.canvas_state.symbol_drop.is_some());
                assert_eq!(e.session.graph(), &initial);
                w.focus(&e.focus, cx);
                Ok((read, write, initial))
            })??;
            let key = Keystroke::parse("escape")?;
            AnyWindowHandle::from(handle).update(cx, |_, w, cx| {
                w.draw(cx).clear(cx);
                w.dispatch_keystroke(key, cx);
            })?;
            handle.update(cx, |e, _, _| -> Result<()> {
                assert!(e.canvas_state.symbol_drop.is_none());
                e.drop_symbol(&read, [300., 240.], false, true);
                ensure!(
                    e.canvas_state
                        .error
                        .as_deref()
                        .is_some_and(|s| s.contains("source.amount") && s.contains("&mut")),
                    "Missing shared receiver explanation"
                );
                assert_eq!(e.session.graph(), &initial);
                e.drop_symbol(&read, [300., 240.], true, false);
                let getter = e.selected.context("Get")?;
                assert_eq!(
                    e.pin_display_type(&e.session.graph().nodes[&getter], 0, false)
                        .as_deref(),
                    Some("Invoice")
                );
                assert!(e.session.graph().links.iter().any(|l| l.from.slot == 1
                    && l.to
                        == Pin {
                            node: getter,
                            slot: 0
                        }));
                e.drop_symbol(&write, [600., 40.], false, true);
                ensure!(e.canvas_state.error.is_none(), "{:?}", e.canvas_state.error);
                let setter = e.selected.context("Set")?;
                assert_eq!(e.session.graph().nodes[&setter].kind, Kind::VariableSet);
                assert!(e.session.graph().links.iter().any(|l| l.from.slot == 2
                    && l.to
                        == Pin {
                            node: setter,
                            slot: 1
                        }));
                e.history(false);
                assert!(!e.session.graph().nodes.contains_key(&setter));
                e.history(true);
                e.session.fixture_graph_mut().connect(Link {
                    from: Pin {
                        node: NodeId(0),
                        slot: 0,
                    },
                    to: Pin {
                        node: setter,
                        slot: 0,
                    },
                })?;
                e.session.fixture_graph_mut().connect(Link {
                    from: Pin {
                        node: getter,
                        slot: 0,
                    },
                    to: Pin {
                        node: setter,
                        slot: 2,
                    },
                })?;
                let graph = e.session.graph().clone();
                e.session.document
                    .as_mut()
                    .context("document")?
                    .save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &graph)?;
                let restored = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?;
                assert_eq!(restored.links, e.session.graph().links);
                let mut graph = initial;
                let id = graph.add(Kind::RustLet, [40., 100.])?;
                let binding = LocalBinding::Named {
                    name: "local".into(),
                    rust_type: "Invoice".into(),
                    mutable: true,
                    by_ref: false,
                };
                graph.nodes.get_mut(&id).context("local")?.local_binding = Some(binding.clone());
                e.set_graph(graph.clone());
                let local = Symbol::local(&binding).context("local symbol")?;
                e.drop_symbol(&local, [200., 300.], false, false);
                assert!(e.canvas_state.symbol_drop.is_some());
                e.drop_symbol(&local, [200., 300.], true, false);
                assert_eq!(
                    e.session.graph().nodes[&e.selected.context("read")?].kind,
                    Kind::RustSyntax
                );
                e.drop_symbol(&local, [200., 500.], false, true);
                assert_eq!(
                    e.session.graph().nodes[&e.selected.context("write")?].kind,
                    Kind::VariableSet
                );
                e.set_graph(graph.clone());
                let field = e
                    .draggable_fields()
                    .into_iter()
                    .find(|s| matches!(s,Symbol::Field{name,..} if name=="local.amount"))
                    .context("local field")?;
                e.drop_symbol(&field, [500., 220.], false, true);
                ensure!(e.canvas_state.error.is_none(), "{:?}", e.canvas_state.error);
                assert_eq!(e.session.graph().nodes.len(), graph.nodes.len() + 2);
                e.history(false);
                assert_eq!(e.session.graph(), &graph);
                Ok(())
            })??;
            let bin = dir.path().join("invoice.exe");
            let result = std::process::Command::new("rustc")
                .args(["--edition", "2024"])
                .arg(&path)
                .arg("-o")
                .arg(&bin)
                .output()?;
            ensure!(
                result.status.success(),
                "{}\n{}",
                std::fs::read_to_string(&path)?,
                String::from_utf8_lossy(&result.stderr)
            );
            ensure!(
                std::process::Command::new(bin).status()?.success(),
                "Field assignment failed"
            );
            Ok(())
        },
    )
}

#[test]
fn bp073_imported_initializer_clears_its_local_card() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("layout.rs");
    std::fs::write(&path, "fn copy_amount() { let mut limit:i64=42; }")?;
    let imported = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?;
    let declaration = imported
        .nodes
        .values()
        .find(|n| n.kind == Kind::RustLet)
        .context("imported declaration")?;
    let literal = imported
        .nodes
        .values()
        .find(|n| n.kind == Kind::Literal)
        .context("imported literal")?;
    assert!(literal.position[0] + super::super::node_size(literal)[0] < declaration.position[0]);
    Ok(())
}
