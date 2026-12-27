//! Native, non-activating checks of the actual Add pin controls.
use super::*;
use crate::gpui_editor::{Settings, graphite as theme, input, run_window_test, shortcuts};
use crate::graph::{
    ArgumentEdit, Graph, Kind, Link, LocalBinding, NODE_TEMPLATES, RustSyntax, VariadicArgs,
};
use anyhow::{Context as _, Result, ensure};
use gpui::{
    AnyWindowHandle, Bounds, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, WindowOptions, canvas, prelude::*, px,
};
use std::cell::RefCell;

#[derive(Clone, Copy)]
struct Button {
    node: NodeId,
    details: bool,
    tint: u32,
    bounds: Bounds<Pixels>,
}

thread_local! {
    static PAINTED: RefCell<Option<Vec<Button>>> = const { RefCell::new(None) };
}

pub(in crate::gpui_editor) fn observe(node: NodeId, details: bool, tint: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), _, _| {
            PAINTED.with_borrow_mut(|painted| {
                if let Some(painted) = painted {
                    painted.push(Button {
                        node,
                        details,
                        tint,
                        bounds,
                    });
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn template(name: &str) -> Result<Node> {
    Ok(NODE_TEMPLATES
        .as_ref()
        .context("node templates")?
        .iter()
        .find(|node| node.label == name)
        .context("missing collection template")?
        .node
        .clone())
}

fn consumer(graph: &mut Graph, source: NodeId, ty: &str) -> Result<Link> {
    let mut binding = Node::new(Kind::RustLet);
    binding.local_binding = Some(LocalBinding::Named {
        name: format!("binding_{}", source.0),
        rust_type: ty.into(),
        mutable: false,
        by_ref: false,
    });
    let target = graph.place(binding, [1030., 30. + source.0 as f32 * 90.])?;
    let link = Link {
        from: Pin {
            node: source,
            slot: 0,
        },
        to: Pin {
            node: target,
            slot: 1,
        },
    };
    graph.connect(link)?;
    Ok(link)
}

fn source(graph: &mut Graph, rust_type: &str, value: &str) -> Result<NodeId> {
    let mut node = Node::new(Kind::RustSyntax);
    node.syntax = Some(RustSyntax {
        title: "Typed value".into(),
        inputs: vec![],
        input_types: vec![],
        fragments: vec![value.into()],
        variadic: None,
        rust_type: Some(rust_type.into()),
    });
    graph.place(node, [1100., 400.])
}

#[test]
fn only_homogeneous_type_contracts_have_an_appendable_element() {
    use CollectionShape::*;
    for (shape, raw, expected) in [
        (Vec, "::std::vec::Vec<i64>", Some("i64")),
        (Set, "::std::collections::HashSet<char>", Some("char")),
        (
            Array,
            "[::std::vec::Vec<i64>; 0]",
            Some("::std::vec::Vec<i64>"),
        ),
        (Vec, "::std::vec::Vec<_, Global>", None),
        (Vec, "app::Vec<i64>", None),
        (Array, "&[i64; 2]", None),
        (Map, "::std::collections::HashMap<i32, i64>", None),
        (Tuple, "(i32, i64)", None),
        (Repeat, "[i64; 2]", None),
    ] {
        assert_eq!(
            shape.homogeneous_element_type(raw).as_deref(),
            expected,
            "{shape:?} {raw}"
        );
    }
}

#[test]
#[ignore = "native non-shown Windows window; requires the owned HWND layout launcher"]
fn native_add_pin_tint_follows_type_and_keeps_click_hover_and_undo() -> Result<()> {
    let mut graph = Graph::empty();
    graph.nodes.get_mut(&NodeId(0)).unwrap().position = [24., -600.];
    let vec = graph.place(template("Make Vec")?, [32., 48.])?;
    graph
        .nodes
        .get_mut(&vec)
        .unwrap()
        .set_default(0, Some("209".into()))?;
    graph
        .nodes
        .get_mut(&vec)
        .unwrap()
        .set_default(1, Some("210".into()))?;
    let context = consumer(&mut graph, vec, "::std::vec::Vec<i64>")?;

    let mut array_node = Node::new(Kind::RustSyntax);
    array_node.syntax = Some(RustSyntax {
        title: "Array".into(),
        inputs: vec!["Item 1".into(), "Item 2".into()],
        input_types: vec![],
        fragments: vec!["[".into(), ", ".into(), "]".into()],
        variadic: Some(VariadicArgs {
            opening: 1,
            separators: vec![None, Some(0), None],
            minimum: 0,
            prefix: vec![],
            first_named: None,
            editable_target: None,
        }),
        rust_type: None,
    });
    let array = graph.place(array_node, [300., 48.])?;
    consumer(&mut graph, array, "[bool; 2]")?;

    let unknown = graph.place(template("Make Vec")?, [564., 48.])?;
    let empty = graph.place(template("Make Vec")?, [32., 310.])?;
    graph.edit_arguments(empty, ArgumentEdit::Remove(1))?;
    graph.edit_arguments(empty, ArgumentEdit::Remove(0))?;
    consumer(&mut graph, empty, "::std::vec::Vec<::std::string::String>")?;

    let tuple = graph.place(template("Tuple")?, [300., 310.])?;
    let set = graph.place(template("Make HashSet")?, [564., 310.])?;
    consumer(&mut graph, set, "::std::collections::HashSet<char>")?;
    let mixed = graph.place(template("Make Vec")?, [32., 565.])?;
    let map = graph.place(template("Make HashMap")?, [564., 565.])?;
    consumer(&mut graph, map, "::std::collections::HashMap<i64, u8>")?;
    for (slot, (ty, raw)) in [("i64", "1_i64"), ("u8", "1_u8")].into_iter().enumerate() {
        let source = source(&mut graph, ty, raw)?;
        // Old or temporarily inconsistent graphs can have both wires. A
        // common palette color is not evidence for a common Rust type.
        graph.links.push(Link {
            from: Pin {
                node: source,
                slot: 0,
            },
            to: Pin { node: mixed, slot },
        });
    }

    run_window_test(
        |app| {
            input::init(app);
            shortcuts::bind(app);
            let opened = app.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, app| {
                    app.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.settings = Settings::default();
                        e.welcome = false;
                        e
                    })
                },
            );
            app.spawn(async move |app| {
                let handle = opened.await?;
                for _ in 0..80 {
                    if app.update(|app| {
                        handle.update(app, |_, w, _| w.viewport_size().width > px(1400.))
                    })? {
                        return Ok(handle);
                    }
                    app.background_executor()
                        .timer(std::time::Duration::from_millis(25))
                        .await;
                }
                anyhow::bail!("hidden fixture did not get expected viewport")
            })
        },
        move |app, handle| {
            let window = AnyWindowHandle::from(handle);
            let draw = |app: &mut gpui::App| -> Result<Vec<Button>> {
                PAINTED.set(Some(Vec::new()));
                let result = window.update(app, |_, w, app| w.draw(app).clear(app));
                let painted = PAINTED.take().unwrap();
                result?;
                Ok(painted)
            };
            let sample = |buttons: &[Button], node, details| -> Result<Button> {
                buttons
                    .iter()
                    .copied()
                    .find(|x| x.node == node && x.details == details)
                    .context("Add pin control was not painted")
            };
            let click = |app: &mut gpui::App, button: Button| -> Result<()> {
                let position = button.bounds.center();
                assert!(button.bounds.size.width > px(20.));
                assert!(button.bounds.size.height > px(8.));
                window.update(app, |_, w, app| {
                    w.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers: Modifiers::default(),
                        }),
                        app,
                    );
                    w.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position,
                            modifiers: Modifiers::default(),
                            click_count: 1,
                            first_mouse: false,
                        }),
                        app,
                    );
                    w.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position,
                            modifiers: Modifiers::default(),
                            click_count: 1,
                        }),
                        app,
                    );
                })?;
                Ok(())
            };
            let undo = |app: &mut gpui::App| -> Result<()> {
                let undo = Keystroke::parse("ctrl-z")?;
                window.update(app, |_, w, app| w.dispatch_keystroke(undo, app))?;
                Ok(())
            };
            handle.update(app, |e, _, cx| {
                e.set_graph(graph.clone());
                e.pan = [10., 5.];
                e.selected = Some(vec);
                cx.notify();
            })?;
            for zoom in [1., 0.65] {
                handle.update(app, |e, _, cx| {
                    e.zoom = zoom;
                    cx.notify();
                })?;
                let buttons = draw(app)?;
                let tint = |id| sample(&buttons, id, false).map(|button| button.tint);
                assert_eq!(tint(vec)?, pin_palette::INTEGER);
                assert_eq!(
                    tint(array)?,
                    pin_palette::tone("bool", Default::default())
                        .unwrap()
                        .label_rgb(true)
                );
                assert_eq!(tint(unknown)?, theme::QUIET);
                assert_eq!(tint(mixed)?, theme::QUIET);
                assert_eq!(
                    tint(empty)?,
                    pin_palette::tone("::std::string::String", Default::default())
                        .unwrap()
                        .label_rgb(true)
                );
                handle.update(app, |e, _, _| {
                    let inferred = e.graph_pin_types();
                    let views = PinViews::new(e, &inferred);
                    assert_eq!(views.add_pin_tint(set), Some(pin_palette::CHAR));
                    assert_eq!(views.add_pin_tint(tuple), None);
                    assert_eq!(views.add_pin_tint(map), None);
                })?;
                for details in [false, true] {
                    let current = draw(app)?;
                    let add = sample(&current, vec, details)?;
                    assert_eq!(add.tint, pin_palette::INTEGER);
                    click(app, add)?;
                    handle.update(app, |e, _, _| {
                        let inferred = e.graph_pin_types();
                        let current = e.session.graph();
                        assert_eq!(
                            current.nodes[&vec].pin_count(false),
                            3,
                            "Add pin via Details={details}"
                        );
                        assert_eq!(
                            inferred.label(Pin { node: vec, slot: 2 }, false),
                            Some("i64")
                        );
                        assert!(current.links.contains(&context));
                    })?;
                    let changed = draw(app)?;
                    assert_eq!(sample(&changed, vec, details)?.tint, pin_palette::INTEGER);
                    undo(app)?;
                    ensure!(
                        handle.read(app)?.session.graph() == &graph,
                        "Undo did not restore the original graph"
                    );
                }
            }
            handle.update(app, |e, _, cx| {
                e.session.disconnect(context);
                e.record_change("Disconnect wire", Vec::new());
                cx.notify();
            })?;
            let changed = draw(app)?;
            assert_eq!(sample(&changed, vec, false)?.tint, theme::QUIET);
            assert_eq!(sample(&changed, vec, true)?.tint, theme::QUIET);
            undo(app)?;
            assert_eq!(sample(&draw(app)?, vec, false)?.tint, pin_palette::INTEGER);
            println!(
                "Add pin: board and Details click/Undo; teal i64, readable bool and String, neutral unknown/mixed; 100% and 65%"
            );
            Ok(())
        },
    )
}
