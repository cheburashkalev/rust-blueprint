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
        assert_eq!(kind.stored_text(&kind.parse(text)?).as_deref(), Some(text));
    }
    Ok(())
}

#[test]
fn canvas_field_keeps_toggle_variants_and_multiline_as_distinct_editors() -> Result<()> {
    assert!(Literal::Number("u64".into()).edits_inline("300"));
    assert!(Literal::Number("i64".into()).edits_inline("20"));
    assert!(Literal::Text(false).edits_inline("one line"));
    assert!(!Literal::Boolean.edits_inline("true"));
    assert!(!Literal::Enum(vec!["Mode::Slow".into()]).edits_inline("Mode::Slow"));
    let text = "first\nsecond\n";
    assert!(Literal::Text(true).multiline(text));
    assert!(!Literal::Text(true).edits_inline(text));
    assert_eq!(Literal::Text(true).stored_text(&Literal::Text(true).parse(text)?).as_deref(), Some(text));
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
                "fn demo() {}\nenum Mode { Fast, Slow, Data(i32) }\nfn sink(flag:bool,count:u8,title:&str,mode:Mode,owner: String) {}\nmod custom { pub struct String; pub fn shadow(value: String) {} }\n",
            )?;
            let id = handle.update(cx, |e, _, _| -> Result<_> {
                let document = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                let mut graph = document.select_graph(0)?;
                e.session.function = 0;
                e.session.document = Some(document);
                e.refresh_calls();
                let function = e.session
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
                let shadow = e.session.calls.iter().find(|f| f.path.ends_with("shadow")).context("shadow function")?.clone();
                let custom = graph.place(Node::call(shadow), [0., 0.])?;
                e.set_graph(graph);
                // A hidden Windows test window cannot supply a real fit-to-view size.
                e.zoom = 1.;
                e.pan = [0., 0.];
                Ok((id, custom))
            })??;
            let (id, custom) = id;
            handle.update(cx, |e, _, cx| -> Result<()> {
                settle_pin_types(e, cx)?;
                assert_eq!(e.literal_kind(Pin { node: id, slot: 5 }), Some(Literal::Text(true)));
                assert_eq!(e.literal_kind(Pin { node: custom, slot: 1 }), None);
                Ok(())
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
                assert_eq!(e.session.graph().nodes[&id].default_at(2), Some("42"))
            })?;
            edit(cx, "88")?;
            key(cx, "escape")?;
            handle.update(cx, |e, _, _| {
                assert_eq!(e.session.graph().nodes[&id].default_at(2), Some("42"))
            })?;
            edit(cx, "77")?;
            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
            handle.update(cx, |e, w, cx| w.focus(&e.focus, cx))?;
            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
            handle.update(cx, |e, w, cx| -> Result<()> {
                assert_eq!(e.session.graph().nodes[&id].default_at(2), Some("77"));
                assert!(e.change_literal(pin(2), Some("256")).is_err());
                e.history(false);
                assert_eq!(e.session.graph().nodes[&id].default_at(2), Some("42"));
                e.history(true);
                e.change_literal(pin(3), Some("first\nsecond\n"))?;
                e.open_literal(pin(3), w, cx);
                let edit = e.canvas_state.literal.as_ref().context("multiline editor")?;
                assert!(!edit.inline(cx) && edit.kind.multiline(&edit.original));
                edit.input.update(cx, |field, cx| field.set_value("new\nlines\n", cx));
                Ok(())
            })??;
            key(cx, "ctrl-enter")?;
            handle.update(cx, |e, w, cx| -> Result<()> {
                assert_eq!(Literal::Text(false).stored_text(e.session.graph().nodes[&id].default_at(3).context("saved text")?).as_deref(), Some("new\nlines\n"));
                e.open_literal(pin(1), w, cx);
                e.change_literal(pin(3), Some("hi \"Rust\""))?;
                assert!(e.change_literal(pin(4), Some("Data")).is_err());
                e.change_literal(pin(4), Some("Slow"))?;
                settle_pin_types(e, cx)?;
                e.change_literal(pin(5), Some(""))?;
                assert_eq!(e.session.graph().nodes[&id].default_at(5), Some(r#"::std::string::String::from("")"#));
                settle_pin_types(e, cx)?;
                e.change_literal(pin(5), Some("owned"))?;
                assert_eq!(e.session.graph().nodes[&id].default_at(5), Some(r#"::std::string::String::from("owned")"#));
                let source = e.session.fixture_graph_mut().add(Kind::Boolean, [10., 100.])?;
                let link = Link {
                    from: Pin {
                        node: source,
                        slot: 0,
                    },
                    to: pin(1),
                };
                e.session.fixture_graph_mut().connect(link)?;
                e.record_change("Wire", Vec::new());
                assert!(e.change_literal(pin(1), Some("false")).is_err());
                e.disconnect_wire(link);
                assert_eq!(e.session.graph().nodes[&id].default_at(1), Some("true"));
                e.history(false);
                assert!(e.session.graph().links.contains(&link));
                e.history(true);
                let graph = e.session.graph().clone();
                e.session.document
                    .as_mut()
                    .context("missing document")?
                    .save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &graph)?;
                let restored = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?;
                for i in 1..=5 {
                    assert_eq!(
                        restored.nodes[&id].default_at(i),
                        e.session.graph().nodes[&id].default_at(i)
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


#[test]
fn text_encoding_always_uses_values_and_keeps_distinct_imported_rust_syntax() -> Result<()> {
    let borrowed = Literal::Text(false);
    let owned = Literal::Text(true);
    let custom = super::super::super::pin_palette::Nominal::default();
    for value in ["", "a\"b\\c", "🦀 Ž", "\n\nline\r\nlast", "foo(bar)", r#""looks quoted""#, r"\n"] {
        let source = borrowed.parse(value)?;
        assert_eq!(string_literal_value(&source, false).as_deref(), Some(value));
        assert_eq!(syn::parse_str::<syn::LitStr>(&source)?.value(), value);
        let source = owned.parse(value)?;
        assert!(source.starts_with("::std::string::String::from("));
        assert_eq!(string_literal_value(&source, true).as_deref(), Some(value));
    }
    assert_eq!(string_literal_value(r#""\n""#, false).as_deref(), Some("\n"));
    assert_eq!(string_literal_value(r##"r#"\n"#"##, false).as_deref(), Some(r"\n"));
    assert_eq!(string_literal_value(r##"String::from(r#"a\b"#)"##, true).as_deref(), Some(r"a\b"));
    assert_eq!(string_literal_value(r#"concat!("x", "y")"#, false), None);
    let expression = r#"concat!("x", "y")"#;
    assert_eq!(borrowed.stored_text(expression), None);
    assert_eq!(borrowed.stored_text(&borrowed.parse(expression)?).as_deref(), Some(expression));
    assert_eq!(Literal::Boolean.stored_text("check_something()"), None);
    let numeric = Literal::Number("i64".into());
    assert_eq!(numeric.stored_text("1 + 2"), None);
    assert!(numeric.parse("1 + 2").is_err());
    assert_eq!(numeric.stored_text("-0x10_i64").as_deref(), Some("-16"));
    assert_eq!(Literal::Char.stored_text(&Literal::Char.parse("🦀")?).as_deref(), Some("🦀"));
    assert_eq!(Literal::Char.stored_text(&Literal::Char.parse("'")?).as_deref(), Some("'"));
    assert_eq!(Literal::Char.stored_text(&Literal::Char.parse("\n")?).as_deref(), Some("\n"));
    assert!(Literal::Char.parse("get_char()").is_err());
    assert_eq!(string_kind("&'static str", custom), Some(borrowed));
    assert_eq!(string_kind("::std::string::String", custom), Some(owned));
    for unknown in ["String", "custom::String", "P", "_", "&'a Ostr", "&mut str", "char", "u8"] {
        assert_eq!(string_kind(unknown, custom), None, "{unknown}");
    }
    Ok(())
}


#[cfg(windows)]
fn settle_pin_types(e: &mut Editor, cx: &mut Context<Editor>) -> Result<()> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(90);
    for _ in 0..3 {
        e.refresh_pin_analysis(cx);
        while e.pin_analysis_busy() {
            e.poll_pin_analysis();
            ensure!(Instant::now() < deadline, "rust-analyzer did not settle");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "uses hidden Windows GPUI and Run on a scratch copy selected by BLUEPRINT_TEXT_SNAKE"]
fn native_snake_replace_preserves_text_and_run_sees_exact_value() -> Result<()> {
    use crate::gpui_editor::{Document, Settings, input, run_window_test, shortcuts};
    use gpui::{AnyWindowHandle, Keystroke, WindowOptions};
    use std::{path::PathBuf, time::{Duration, Instant}};
    let path = PathBuf::from(std::env::var_os("BLUEPRINT_TEXT_SNAKE").context("scratch main.rs")?).canonicalize()?;
    let manifest = path.parent().and_then(|p| p.parent()).context("scratch project")?.join("Cargo.toml");

    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            cx.open_window(WindowOptions { show: false, focus: false, ..Default::default() }, |w, cx| {
                cx.new(|cx| {
                    let mut e = Editor::new(w, cx);
                    e.settings = Settings::default();
                    e.welcome = false;
                    e
                })
            })
        },
        move |cx, handle| {
            let window = AnyWindowHandle::from(handle);
            let key = |cx: &mut gpui::App, key: &'static str| -> Result<()> {
                let stroke = Keystroke::parse(key)?;
                window.update(cx, |_, w, cx| {
                    w.draw(cx).clear(cx);
                    w.dispatch_keystroke(stroke, cx);
                })?;
                Ok(())
            };
            let (from, to) = handle.update(cx, |e, w, cx| -> Result<_> {
                let project = crate::project::CargoProject::open_blueprint(&manifest)?;
                e.session.target = project.preferred_target(&manifest);
                e.session.project = Some(project);
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?, Some(0))?;
                let (&id, node) = e.session.graph().nodes.iter().find(|(_, node)| node.function.as_ref()
                    .is_some_and(|f| f.path == "str::replace")).context("saved str::replace")?;
                let first = node.kind.inputs().len();
                let from = Pin { node: id, slot: first + 1 };
                let to = Pin { node: id, slot: first + 2 };
                let raw_to = node.default_at(to.slot).context("saved replacement")?.to_owned();
                assert_eq!(raw_to, r#""\n""#);
                e.zoom = 1.;
                e.pan = [180. - node.position[0], 75. - node.position[1]];
                assert!(e.literal_kind(from).is_none(), "P is not a text type until analyzed");
                settle_pin_types(e, cx)?;
                assert_eq!(e.graph_pin_types().label(from, false), Some("&str"));
                assert_eq!(e.literal_kind(from), Some(Literal::Text(false)));
                assert_eq!(e.literal_kind(to), Some(Literal::Text(false)));
                e.open_literal(to, w, cx);
                assert_eq!(e.canvas_state.literal.as_ref().context("newline field")?.input.read(cx).value(), "\n");
                e.apply_literal(true, cx);
                assert_eq!(e.session.graph().nodes[&id].default_at(to.slot), Some(raw_to.as_str()));

                // Another Rust type in the generic pin must not acquire a string editor.
                e.session.fixture_graph_mut().nodes.get_mut(&id).context("replace")?.set_default(from.slot, Some("'|'".into()))?;
                e.record_change("Change Rust pattern on test copy", Vec::new());
                settle_pin_types(e, cx)?;
                assert_eq!(e.graph_pin_types().label(from, false), Some("char"));
                assert_eq!(e.literal_kind(from), Some(Literal::Char));
                assert!(e.change_literal(from, Some("not a char")).is_err());
                assert_eq!(e.session.graph().nodes[&id].default_at(from.slot), Some("'|'"));
                e.history(false);
                settle_pin_types(e, cx)?;
                assert_eq!(e.literal_kind(from), Some(Literal::Text(false)));

                let mut character = Node::new(Kind::Literal);
                character.value = "'|'".into();
                let char_node = e.session.fixture_graph_mut().place(character, [0., 0.])?;
                let wire = Link { from: Pin { node: char_node, slot: 0 }, to: from };
                e.session.fixture_graph_mut().connect(wire)?;
                e.record_change("Wire a char pattern on test copy", Vec::new());
                settle_pin_types(e, cx)?;
                assert_eq!(e.graph_pin_types().label(from, false), Some("char"));
                e.open_literal(from, w, cx);
                assert!(e.canvas_state.literal.is_none());
                assert!(e.change_literal(from, Some("cannot overwrite wired input")).is_err());
                e.history(false);
                settle_pin_types(e, cx)?;
                assert_eq!(e.literal_kind(from), Some(Literal::Text(false)));
                assert_eq!(e.session.graph().nodes[&id].default_at(from.slot), Some(r#""|""#));

                // A legacy expression is imported as-is. Opening the safe
                // replacement field must not load the code into an editor.
                let expression = r#"concat!("safe", "\n")"#;
                e.session.fixture_graph_mut().nodes.get_mut(&id).context("replace")?.set_default(to.slot, Some(expression.into()))?;
                e.record_change("Load a legacy inline expression on the test copy", Vec::new());
                e.open_literal(to, w, cx);
                let edit = e.canvas_state.literal.as_ref().context("replacement field")?;
                assert_eq!(edit.kind, Literal::Text(false));
                assert!(edit.input.read(cx).value().is_empty());
                e.finish_literal(cx);
                assert!(e.change_literal(to, None).is_err());
                assert_eq!(e.session.graph().nodes[&id].default_at(to.slot), Some(expression));
                e.change_literal(to, Some(expression))?;
                assert_eq!(string_literal_value(e.session.graph().nodes[&id].default_at(to.slot).context("literal")?, false)
                    .as_deref(), Some(expression));
                e.history(false);
                assert_eq!(e.session.graph().nodes[&id].default_at(to.slot), Some(expression));
                e.history(false);
                let raw = r##"r#"\n"#"##;
                e.session.fixture_graph_mut().nodes.get_mut(&id).context("replace")?.set_default(to.slot, Some(raw.into()))?;
                e.record_change("Test previously saved raw literal", Vec::new());
                e.open_literal(to, w, cx);
                let edit = e.canvas_state.literal.as_ref().context("raw value field")?;
                assert_eq!(edit.kind, Literal::Text(false));
                assert_eq!(edit.input.read(cx).value(), r"\n");
                e.apply_literal(true, cx);
                assert_eq!(e.session.graph().nodes[&id].default_at(to.slot), Some(raw));
                e.history(false);
                settle_pin_types(e, cx)?;
                e.open_literal(from, w, cx);
                assert!(e.canvas_state.literal.as_ref().context("plain field")?.inline(cx));
                Ok((from, to))
            })??;
            key(cx, "shift-enter")?;
            handle.update(cx, |e, _, cx| -> Result<()> {
                let edit = e.canvas_state.literal.as_ref().context("expanded text field")?;
                assert!(!edit.inline(cx));
                assert_eq!(edit.input.read(cx).value(), "\n");
                Ok(())
            })??;
            key(cx, "escape")?;
            let replacement = "🦀 quote:\" slash:\\\n";
            handle.update(cx, |e, w, cx| -> Result<()> {
                assert_eq!(e.session.graph().nodes[&from.node].default_at(from.slot), Some(r#""|""#));
                e.open_literal(to, w, cx);
                e.canvas_state.literal.as_ref().context("replacement editor")?.input
                    .update(cx, |field, cx| field.set_value(replacement, cx));
                Ok(())
            })??;
            key(cx, "ctrl-s")?;
            handle.update(cx, |e, _, cx| -> Result<()> {
                let saved = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                let graph = saved.select_graph(0)?;
                let raw = graph.nodes[&to.node].default_at(to.slot).context("saved text")?;
                assert_eq!(string_literal_value(raw, false).as_deref(), Some(replacement));
                e.install_document(saved, Some(0))?;
                settle_pin_types(e, cx)?;
                assert_eq!(e.literal_kind(from), Some(Literal::Text(false)));
                assert_eq!(e.literal_kind(to), Some(Literal::Text(false)));
                e.execute(false, cx);
                ensure!(e.session.job.is_some(), "Run did not start: {}", e.status);
                let deadline = Instant::now() + Duration::from_secs(90);
                while e.session.job.is_some() {
                    e.poll_jobs(cx);
                    ensure!(Instant::now() < deadline, "Run did not finish: {}", e.status);
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(e.console.contains("🦀 quote:\" slash:\\"),
                    "replacement did not reach compiled Rust; {}", e.console);
                assert!(e.console.contains("100") && e.console.contains("exit code: 0"), "{}", e.console);
                Ok(())
            })??;
            Ok(())
        },
    )
}
