use super::*;
use crate::graph::Graph;

#[test]
fn bp07_default_is_dormant_while_connected() -> Result<()> {
    let mut graph = Graph::demo();
    let pin = Pin {
        node: NodeId(3),
        slot: 0,
    };
    let wire = *graph
        .links
        .iter()
        .find(|l| l.to == pin)
        .context("missing demo wire")?;
    let before = crate::compiler::generate(&graph)?;
    graph
        .nodes
        .get_mut(&pin.node)
        .context("missing sum")?
        .set_default(0, Some("-321".into()))?;
    let mut graph: Graph = serde_json::from_str(&serde_json::to_string(&graph)?)?;
    assert_eq!(crate::compiler::generate(&graph)?, before);
    graph.links.retain(|l| *l != wire);
    assert!(crate::compiler::generate(&graph)?.contains("-321"));
    graph.connect(wire)?;
    assert_eq!(crate::compiler::generate(&graph)?, before);
    Ok(())
}

#[test]
fn bp07_field_receiver_and_dynamic_slots() -> Result<()> {
    use crate::graph::{JsonField, JsonFieldEdit, JsonFieldType};
    let mut get = Node::field_get("count", "i64");
    let set = Node::field_set("count", "i64");
    assert_eq!(get.input_type(0), None);
    assert!(get.set_default(0, Some("2".into())).is_err());
    assert_eq!(set.input_type(1), None);
    assert_eq!(set.input_type(2), Some("i64"));
    let mut graph = Graph::empty();
    let id = graph.add(Kind::HttpJsonObject, [0., 0.])?;
    let fields = ["count", "limit"].map(|name| JsonField {
        name: name.into(),
        kind: JsonFieldType::Integer,
    });
    graph.apply_json_fields(
        id,
        JsonFieldEdit {
            fields: fields.to_vec(),
            removed: None,
        },
    );
    let node = graph.nodes.get_mut(&id).context("missing object")?;
    node.set_default(0, Some("2".into()))?;
    node.set_default(1, Some("15".into()))?;
    graph.apply_json_fields(
        id,
        JsonFieldEdit {
            fields: vec![fields[1].clone()],
            removed: Some(0),
        },
    );
    assert_eq!(graph.nodes[&id].default_at(0), Some("15"));
    assert_eq!(graph.nodes[&id].default_at(1), None);
    graph.apply_json_fields(
        id,
        JsonFieldEdit {
            fields: vec![JsonField {
                name: "limit".into(),
                kind: JsonFieldType::Boolean,
            }],
            removed: None,
        },
    );
    assert_eq!(graph.nodes[&id].default_at(0), None);
    Ok(())
}

#[test]
fn bp07_literal_validation() -> Result<()> {
    assert_eq!(Literal::Number("f32".into()).parse("3")?, "3.0");
    assert!(Literal::Number("f32".into()).parse("1e500").is_err());
    assert!(Literal::Number("u8".into()).parse("256").is_err());
    assert!(Literal::Number("i32".into()).parse("1+2").is_err());
    for owned in [true, false] {
        let kind = Literal::Text(owned);
        let text = "  Привет \"🌱\" \n\\";
        assert_eq!(kind.display(&kind.parse(text)?), text);
    }
    Ok(())
}

#[test]
fn canvas_field_keeps_toggle_variants_and_multiline_as_distinct_editors() -> Result<()> {
    assert!(Literal::Number("u64".into()).edits_inline("300"));
    assert!(Literal::Number("i64".into()).edits_inline("20"));
    assert!(Literal::UntypedItem.edits_inline("value"));
    assert!(Literal::Text(false).edits_inline("one line"));
    assert!(!Literal::Boolean.edits_inline("true"));
    assert!(!Literal::Enum(vec!["Mode::Slow".into()]).edits_inline("Mode::Slow"));
    let text = "first\nsecond\n";
    assert!(Literal::Text(true).multiline(text));
    assert!(!Literal::Text(true).edits_inline(text));
    assert_eq!(Literal::Text(true).display(&Literal::Text(true).parse(text)?), text);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "uses the native Windows GPUI renderer"]
fn bp07_native_pin_editing() -> Result<()> {
    use crate::gpui_editor::{Document, Settings, input, run_window_test, shortcuts};
    use gpui::{AnyWindowHandle, Keystroke, WindowOptions};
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
            let path = dir.path().join("lib.rs");
            std::fs::write(
                &path,
                "fn demo() {}\nenum Mode { Fast, Slow, Data(i32) }\nfn sink(flag:bool,count:u8,title:&str,mode:Mode,owner:String) {}\n",
            )?;
            let id = handle.update(cx, |e, _, _| -> Result<_> {
                let document = Document::open(&path)?;
                let mut graph = document.select_graph(0)?;
                e.function = 0;
                e.document = Some(document);
                e.refresh_calls();
                let function = e
                    .calls
                    .iter()
                    .find(|f| f.path.ends_with("sink"))
                    .context("missing sink")?
                    .clone();
                let id = graph.place(Node::call(function), [300., 100.])?;
                graph.connect(Link {
                    from: Pin {
                        node: NodeId(0),
                        slot: 0,
                    },
                    to: Pin { node: id, slot: 0 },
                })?;
                e.set_graph(graph);
                // A hidden Windows test window cannot supply a real fit-to-view size.
                e.zoom = 1.;
                e.pan = [0., 0.];
                Ok(id)
            })??;
            let pin = |slot| Pin { node: id, slot };
            let window = AnyWindowHandle::from(handle);
            let key = |cx: &mut gpui::App, key: &'static str| -> Result<()> {
                let stroke = Keystroke::parse(key)?;
                window.update(cx, |_, w, cx| {
                    w.draw(cx).clear(cx);
                    w.dispatch_keystroke(stroke, cx);
                })?;
                Ok(())
            };
            let edit = |cx: &mut gpui::App, value: &'static str| -> Result<()> {
                handle.update(cx, |e, w, cx| -> Result<()> {
                    e.open_literal(pin(2), w, cx);
                    e.canvas_state
                        .literal
                        .as_ref()
                        .context("missing literal field")?
                        .input
                        .update(cx, |field, cx| field.set_value(value, cx));
                    Ok(())
                })??;
                Ok(())
            };
            edit(cx, "42")?;
            key(cx, "enter")?;
            handle.update(cx, |e, _, _| {
                assert_eq!(e.graph.nodes[&id].default_at(2), Some("42"))
            })?;
            edit(cx, "88")?;
            key(cx, "escape")?;
            handle.update(cx, |e, _, _| {
                assert_eq!(e.graph.nodes[&id].default_at(2), Some("42"))
            })?;
            edit(cx, "77")?;
            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
            handle.update(cx, |e, w, cx| w.focus(&e.focus, cx))?;
            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
            handle.update(cx, |e, w, cx| -> Result<()> {
                assert_eq!(e.graph.nodes[&id].default_at(2), Some("77"));
                assert!(e.change_literal(pin(2), Some("256")).is_err());
                e.history(false);
                assert_eq!(e.graph.nodes[&id].default_at(2), Some("42"));
                e.history(true);
                e.change_literal(pin(3), Some("first\nsecond\n"))?;
                e.open_literal(pin(3), w, cx);
                let edit = e.canvas_state.literal.as_ref().context("multiline editor")?;
                assert!(!edit.inline && edit.kind.multiline(&edit.original));
                edit.input.update(cx, |field, cx| field.set_value("new\nlines\n", cx));
                Ok(())
            })??;
            key(cx, "ctrl-enter")?;
            handle.update(cx, |e, w, cx| -> Result<()> {
                assert_eq!(Literal::Text(false).display(e.graph.nodes[&id].default_at(3).context("saved text")?), "new\nlines\n");
                e.open_literal(pin(1), w, cx);
                e.change_literal(pin(3), Some("hi \"Rust\""))?;
                assert!(e.change_literal(pin(4), Some("Data")).is_err());
                e.change_literal(pin(4), Some("Slow"))?;
                e.change_literal(pin(5), Some("owned"))?;
                let source = e.graph.add(Kind::Boolean, [10., 100.])?;
                let link = Link {
                    from: Pin {
                        node: source,
                        slot: 0,
                    },
                    to: pin(1),
                };
                e.graph.connect(link)?;
                e.record_change("Wire", Vec::new());
                assert!(e.change_literal(pin(1), Some("false")).is_err());
                e.disconnect_wire(link);
                assert_eq!(e.graph.nodes[&id].default_at(1), Some("true"));
                e.history(false);
                assert!(e.graph.links.contains(&link));
                e.history(true);
                e.document
                    .as_mut()
                    .context("missing document")?
                    .save_graph(0, &e.graph)?;
                let restored = Document::open(&path)?.select_graph(0)?;
                for i in 1..=5 {
                    assert_eq!(
                        restored.nodes[&id].default_at(i),
                        e.graph.nodes[&id].default_at(i)
                    );
                }
                Ok(())
            })??;
            let result = std::process::Command::new("rustc")
                .args(["--edition", "2024", "--crate-type", "lib", "--out-dir"])
                .arg(dir.path())
                .arg(&path)
                .output()?;
            ensure!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            Ok(())
        },
    )
}
