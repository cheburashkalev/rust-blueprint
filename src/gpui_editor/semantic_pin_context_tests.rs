use super::*;
use anyhow::{Context as _, Result};

#[test]
fn rustdoc_candidates_include_exec_values_and_instantiate_library_methods() -> Result<()> {
    use crate::graph::{Link, Node};
    use crate::rust_nodes::RustFunction;

    let mut graph = Graph::empty();
    let f = RustFunction::from_signature(
        "crate::read".into(),
        &syn::parse_quote!(fn read() -> Alias<bool>),
    )
    .context("read")?;
    let producer = graph.place(Node::call(f), [0., 0.])?;
    let f = RustFunction::from_signature(
        "std::result::Result::unwrap_or_default".into(),
        &syn::parse_quote!(fn unwrap_or_default(self) -> T where T: Default),
    )
    .context("method")?;
    let mut method = Node::call(f);
    method.kind = Kind::RustFunctionResult;
    let method = graph.place(method, [0., 0.])?;
    let branch = graph.place(Node::new(Kind::Branch), [0., 0.])?;
    graph.links.extend([
        Link {
            from: Pin {
                node: producer,
                slot: 1,
            },
            to: Pin {
                node: method,
                slot: 0,
            },
        },
        Link {
            from: Pin {
                node: method,
                slot: 0,
            },
            to: Pin {
                node: branch,
                slot: 1,
            },
        },
    ]);
    let targets = candidates(&graph);
    assert!(matches!(targets.get(&producer), Some(Target::Invocation(p)) if p.slot == 1));
    assert!(matches!(targets.get(&method), Some(Target::Expression(p)) if p.slot == 0));
    assert!(!targets.contains_key(&branch));
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "native Windows GPUI plus saved scratch RustSnake; set BLUEPRINT_PIN_CONTEXT_SNAKE"]
fn native_saved_snake_uses_semantic_types_on_canvas_details_and_picker() -> Result<()> {
    use crate::graph::Link;
    use gpui::{AnyWindowHandle, AppContext, WindowOptions};
    use std::time::Duration;

    let path =
        PathBuf::from(std::env::var_os("BLUEPRINT_PIN_CONTEXT_SNAKE").context("scratch path")?)
            .canonicalize()?;
    let bytes = std::fs::read(&path)?;
    super::super::run_window_test(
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
                e.install_document(super::super::Document::open(&path)?, Some(0))?;
                let poll = Pin {
                    node: NodeId(4),
                    slot: 1,
                };
                let receiver = Pin {
                    node: NodeId(9),
                    slot: 0,
                };
                let value = receiver;
                let condition = Pin {
                    node: NodeId(10),
                    slot: 1,
                };
                let wired = Link {
                    from: poll,
                    to: receiver,
                };
                assert!(e.graph.links.contains(&wired));
                assert!(e.graph.links.contains(&Link {
                    from: value,
                    to: condition
                }));
                let (live, spans) = e
                    .document
                    .as_ref()
                    .context("doc")?
                    .live_snapshot(e.function, &e.graph)?;
                assert!(spans.entries().any(|(span, id)| {
                    id == value.node
                        && live
                            .get(span.clone())
                            .is_some_and(|s| s.contains("unwrap_or_default"))
                }));
                let complete = |e: &mut Editor, cx: &mut Context<Editor>| -> Result<()> {
                    for _ in 0..2 {
                        e.refresh_pin_analysis(cx);
                        let Some((generation, job)) = e.semantic_pins.pending.take() else {
                            break;
                        };
                        let reply = job.recv_timeout(Duration::from_secs(80))?;
                        if generation == e.semantic_pins.generation {
                            e.semantic_pins.types = reply.types;
                            e.semantic_pins.input_types = reply.input_types;
                            break;
                        }
                    }
                    Ok(())
                };
                let display = |e: &Editor, pin, output| -> Result<String> {
                    let types = e.graph_pin_types();
                    Ok(super::super::pin_display::PinViews::new(e, &types)
                        .get(pin, output)
                        .context("pin")?
                        .type_text()
                        .into())
                };
                complete(e, cx)?;
                eprintln!("observed {:?}", e.semantic_pins.types);
                assert_eq!(display(e, value, true)?, "bool");
                assert_eq!(display(e, condition, false)?, "bool");
                assert_eq!(
                    e.action_pin_label(Some(value), None).as_deref(),
                    Some("bool")
                );
                assert_eq!(
                    e.action_pin_label(None, Some(condition)).as_deref(),
                    Some("bool")
                );
                let result = display(e, poll, true)?;
                assert!(
                    result.contains("Result") && result.contains("bool"),
                    "{result}"
                );
                assert_eq!(display(e, receiver, false)?, result);
                let before = e.live_source()?;
                assert_eq!(before.as_bytes(), bytes);
                e.zoom = 1.;
                e.pan = [-3200., -3180.];

                e.graph.links.retain(|link| *link != wired);
                e.record_change("Disconnect receiver on scratch", Vec::new());
                complete(e, cx)?;
                assert_ne!(
                    display(e, value, true)?,
                    "bool",
                    "disconnecting a Rust method receiver must not borrow a downstream type"
                );
                e.history(false);
                complete(e, cx)?;
                assert_eq!(display(e, value, true)?, "bool");
                assert_eq!(e.live_source()?, before);
                assert_eq!(std::fs::read(&path)?, bytes);
                Ok(())
            })??;
            let window: AnyWindowHandle = handle.into();
            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
            Ok(())
        },
    )
}

#[test]
fn contextual_arguments_read_only_exact_call_positions() -> Result<()> {
    let id = NodeId(7);
    let call = CallArguments {
        name: "take".into(),
        method: true,
        count: 2,
        inputs: vec![(1, 2)],
    };
    let s = "let v7 = (thing).take({ -1_i64 });";
    let args = argument_ranges(s, &(0..s.len()), id, &call).context("known argument")?;
    assert_eq!(args[0].0, Pin { node: id, slot: 2 });
    assert_eq!(&s[args[0].1.clone()], "{ -1_i64 }");
    for s in [
        "(other).same(-1);",
        "(other).take(1, 2);",
        "let v8 = (thing).take(1);",
        "v7",
    ] {
        assert!(
            argument_ranges(s, &(0..s.len()), id, &call).is_none(),
            "{s}"
        );
    }
    Ok(())
}

#[test]
fn detached_probe_uses_entry_context_but_never_fabricates_local_scope() -> Result<()> {
    use crate::{
        graph::{EntryInput, Link, Node},
        rust_nodes::RustFunction,
    };
    let mut graph = Graph::empty();
    let mut start = Node::new(Kind::Start);
    start.entry_inputs.push(EntryInput {
        name: "input".into(),
        rust_type: "Option<i64>".into(),
    });
    let start = graph.place(start, [0., 0.])?;
    let f = RustFunction::from_signature(
        "std::option::Option::unwrap_or_default".into(),
        &syn::parse_quote!(fn unwrap_or_default(self) -> T where T: Default),
    )
    .context("method")?;
    let mut method = Node::call(f);
    method.kind = Kind::RustFunctionResult;
    let method = graph.place(method, [0., 0.])?;
    let to = Pin {
        node: method,
        slot: 0,
    };
    let wire = Link {
        from: Pin {
            node: start,
            slot: 1,
        },
        to,
    };
    graph.links.push(wire);
    assert!(detached_probes(&graph).iter().any(|(pin, probe)| *pin == to
        && matches!(probe, Probe::Expression(expr) if expr == "(input).unwrap_or_default()")));
    let mut opaque = Node::new(Kind::RustExpr);
    opaque.value = "unknown_local".into();
    let opaque = graph.place(opaque, [0., 0.])?;
    graph.links[0].from = Pin {
        node: opaque,
        slot: 0,
    };
    assert!(!detached_probes(&graph).iter().any(|(pin, _)| *pin == to));
    Ok(())
}

#[test]
fn rust_analyzer_uses_receiver_alias_and_argument_context_but_keeps_real_generics() -> Result<()> {
    let source = r#"
type Reversed<Error, Value> = Result<Value, Error>;
fn receive() -> Reversed<u8, bool> { Ok(true) }
fn downstream<Payload: Default>(value: Payload) -> Vec<Payload> { vec![value] }
fn choose<Payload: Default>() -> Payload { Payload::default() }
struct Holder<Payload>(Payload);
impl<Payload> Holder<Payload> {
    fn pick(&self, fallback: Payload) -> Payload { fallback }
}
fn scoped<Item>(input: Option<Item>) -> Item {
    let result = (input).unwrap();
    result
}
fn main() {
    let v1 = receive();
    let branch = (v1).unwrap_or_default();
    let flag = downstream(branch);
    let _: Vec<i64> = downstream(choose());
    let holder = Holder(0_i64);
    let _picked = (holder).pick({ 7 });
    let _missing = unknown();
    let fields = (true, 9_u64);
    let _output = ((fields).0);
    let _borrowed = (&(fields).1);
    let _: bool = choose();
    let _: u8 = choose();
}
"#;
    let dir = tempfile::tempdir()?;
    crate::project::write_project(source, dir.path(), &Default::default())?;
    let path = dir.path().join("src/main.rs").canonicalize()?;
    let mut analyzer = super::super::analyzer::Analyzer::default();
    let snapshot = analyzer.snapshot(&path, source, 1)?;
    let cases = [
        ("let v1 = receive();", 1, 1, None),
        ("(v1).unwrap_or_default()", 2, 0, Some("bool")),
        ("downstream(branch)", 3, 0, Some("Vec<bool>")),
        ("downstream(choose())", 4, 0, Some("Vec<i64>")),
        ("(holder).pick({ 7 })", 5, 0, Some("i64")),
        ("(input).unwrap()", 6, 0, Some("Item")),
        ("unknown()", 7, 0, None),
    ];
    let mut spans = NodeSpans::default();
    let mut targets = Targets::new();
    for &(text, id, slot, _) in &cases {
        let at = source.find(text).with_context(|| text.to_owned())?;
        let node = NodeId(id);
        spans.insert(at..at + text.len(), node);
        targets.insert(node, Target::Expression(Pin { node, slot }));
    }
    let ambiguous = Pin {
        node: NodeId(8),
        slot: 0,
    };
    targets.insert(ambiguous.node, Target::Expression(ambiguous));
    for prefix in ["let _: bool = ", "let _: u8 = "] {
        let at = source.find(prefix).context("context")? + prefix.len();
        spans.insert(at..at + "choose()".len(), ambiguous.node);
    }
    let projection = NodeId(9);
    let left = Pin {
        node: projection,
        slot: 1,
    };
    let right = Pin {
        node: projection,
        slot: 0,
    };
    // Source order is different from the graph pin order.
    for text in ["((fields).0)", "(&(fields).1)"] {
        let at = source.find(text).with_context(|| text.to_owned())?;
        spans.insert(at..at + text.len(), projection);
    }
    targets.insert(
        projection,
        Target::Fields(BTreeMap::from([("0".into(), left), ("1".into(), right)])),
    );
    let output = resolve(&snapshot, &path, source, &spans, &targets)?;
    assert_eq!(output.get(&left).map(String::as_str), Some("bool"));
    assert_eq!(output.get(&right).map(String::as_str), Some("&u64"));
    let normalized = |value: &str| value.replace(", Global>", ">").replace(",Global>", ">");
    for &(expr, id, slot, expected) in &cases[1..] {
        assert_eq!(
            output
                .get(&Pin {
                    node: NodeId(id),
                    slot
                })
                .map(|ty| normalized(ty)),
            expected.map(str::to_owned),
            "{expr}: {output:?}"
        );
    }
    let exec = output
        .get(&Pin {
            node: NodeId(1),
            slot: 1,
        })
        .context("exec value type")?;
    assert!(
        exec.contains("bool") && (exec.contains("Result") || exec.contains("Reversed")),
        "{exec}"
    );
    assert!(!output.contains_key(&ambiguous), "{output:?}");
    let calls = BTreeMap::from([(
        NodeId(5),
        CallArguments {
            name: "pick".into(),
            method: true,
            count: 2,
            inputs: vec![(1, 1)],
        },
    )]);
    let input = resolve_argument_facts(&snapshot, &path, source, &spans, &calls).0;
    assert_eq!(
        input
            .get(&Pin {
                node: NodeId(5),
                slot: 1
            })
            .map(String::as_str),
        Some("i64")
    );
    Ok(())
}


#[test]
fn unused_exec_call_uses_the_invocation_not_the_semicolon() -> Result<()> {
    let text = "    (values).pop();\n";
    assert!(expression_range(text, &(0..text.len()), NodeId(9)).is_none());
    let range = invocation_range(text, &(0..text.len()), NodeId(9)).context("discarded value")?;
    assert_eq!(&text[range], "(values).pop()");
    for other in ["let value = f();", "return;", "break;"] {
        assert!(invocation_range(other, &(0..other.len()), NodeId(9)).is_none());
    }
    Ok(())
}
