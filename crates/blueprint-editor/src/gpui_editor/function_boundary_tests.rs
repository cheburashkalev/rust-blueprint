use super::*;
use crate::graph::EntryInput;

#[test]
fn only_function_boundaries_get_red_headers() {
    let start = Node::new(Kind::Start);
    let red = style::face_colors(&start);
    let ordinary = style::face_colors(&Node::new(Kind::Print));
    let [r, g, b] = [red.top >> 16, (red.top >> 8) & 255, red.top & 255];
    assert!(r > g + 32 && r > b + 32);
    assert_eq!(red.body, ordinary.body);
    for action in [
        RustAction::FunctionReturn {
            implicit_tail: false,
        },
        RustAction::FunctionReturn {
            implicit_tail: true,
        },
        RustAction::Return(true),
        RustAction::Return(false),
    ] {
        let mut boundary = Node::new(Kind::RustAction(action));
        assert_eq!(style::face_colors(&boundary), red);
        boundary.return_type = "i64".into();
        assert_eq!(style::face_colors(&boundary), red);
    }
    for title in ["Start", "Return"] {
        let call = function(title, &[]);
        assert_eq!(style::card_flow(&call), style::CardFlow::Exec);
        assert!(style::shows_function_marker(&call));
        assert_ne!(style::face_colors(&call).top, red.top);
        assert_ne!(style::face_colors(&call).top, ordinary.top);
    }
    for kind in [Kind::Branch, Kind::RustAction(RustAction::Break(true))] {
        assert_eq!(style::face_colors(&Node::new(kind)), ordinary);
    }
    assert_ne!(style::face_colors(&Node::new(Kind::Add)).top, red.top);
}

#[cfg(windows)]
#[test]
#[ignore = "native cards, mouse dispatch and wire focus in a hidden GPUI window"]
fn native_function_boundary_cards_preserve_pins_selection_and_focus() -> Result<()> {
    use crate::gpui_editor::{Settings, input, run_window_test, shortcuts};
    use gpui::{
        AnyWindowHandle, Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        WindowOptions,
    };

    let mut graph = Graph::empty();
    let start = NodeId(0);
    graph.nodes.get_mut(&start).context("Start")?.position = [30., 77.];
    graph.set_entry_inputs(
        ["value", "delta"]
            .into_iter()
            .map(|name| EntryInput {
                name: name.into(),
                rust_type: "i64".into(),
            })
            .collect(),
    );
    graph.set_function_output(Some("i64"))?;
    let (end, node) = graph
        .nodes
        .iter_mut()
        .find(|(_, n)| matches!(n.kind, Kind::RustAction(RustAction::FunctionReturn { .. })))
        .context("signature Return")?;
    let end = *end;
    node.position = [733., 77.];
    let add = graph.add(Kind::Add, [368., 221.])?;
    let named_start = graph.place(function("Start", &[]), [30., 420.])?;
    let named_return = graph.place(function("Return", &[]), [733., 420.])?;
    let exec = Link {
        from: Pin {
            node: start,
            slot: 0,
        },
        to: Pin { node: end, slot: 0 },
    };
    let exec_center = [494., 132.];
    graph.set_route(exec, vec![exec_center])?;
    for (node, output, other, input) in [(start, 1, add, 0), (start, 2, add, 1), (add, 0, end, 1)] {
        graph.connect(Link {
            from: Pin { node, slot: output },
            to: Pin {
                node: other,
                slot: input,
            },
        })?;
    }

    let mut main = Graph::empty();
    main.nodes.get_mut(&start).context("main Start")?.position = [30., 90.];
    let unit = main.add(Kind::RustAction(RustAction::Return(true)), [504., 90.])?;
    main.nodes.get_mut(&unit).context("bare return")?.value = "return".into();
    main.connect(Link {
        from: Pin {
            node: start,
            slot: 0,
        },
        to: Pin {
            node: unit,
            slot: 0,
        },
    })?;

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
                        let mut editor = Editor::new(w, cx);
                        editor.settings = Settings::default();
                        editor.welcome = false;
                        editor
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
                anyhow::bail!("hidden viewport did not initialize")
            })
        },
        move |app, handle| {
            let window = AnyWindowHandle::from(handle);
            let draw = |app: &mut gpui::App| -> Result<()> {
                window.update(app, |_, w, app| w.draw(app).clear(app))?;
                Ok(())
            };
            let mouse = |app: &mut gpui::App, [x, y]: [f32; 2], click| -> Result<()> {
                draw(app)?;
                let screen = handle.update(app, |e, _, _| {
                    e.canvas_state.origin.get()
                        + point(px(x * e.zoom + e.pan[0]), px(y * e.zoom + e.pan[1]))
                })?;
                window.update(app, |_, w, app| {
                    let modifiers = Modifiers::default();
                    w.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: screen,
                            modifiers,
                            pressed_button: None,
                        }),
                        app,
                    );
                    if click {
                        let button = MouseButton::Left;
                        w.dispatch_event(
                            PlatformInput::MouseDown(MouseDownEvent {
                                button,
                                position: screen,
                                modifiers,
                                first_mouse: false,
                                click_count: 1,
                            }),
                            app,
                        );
                        w.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                button,
                                position: screen,
                                modifiers,
                                click_count: 1,
                            }),
                            app,
                        );
                    }
                })?;
                draw(app)
            };
            handle.update(app, |e, _, cx| {
                e.set_graph(graph.clone());
                e.pan = [13., 9.];
                cx.notify();
            })?;
            let original = handle.read(app)?.session.live_source()?;
            for zoom in [1., 0.65] {
                handle.update(app, |e, _, cx| {
                    e.zoom = zoom;
                    e.selected = None;
                    cx.notify();
                })?;
                draw(app)?;
                mouse(app, [110., 93.], true)?;
                assert_eq!(handle.read(app)?.selected, Some(start));
                mouse(app, [805., 93.], true)?;
                assert_eq!(handle.read(app)?.selected, Some(end));
                for (id, output, slot) in [
                    (start, true, 0),
                    (start, true, 1),
                    (end, false, 1),
                    (end, false, 0),
                ] {
                    mouse(app, pin_offset(&graph.nodes[&id], slot, output), false)?;
                    assert_eq!(
                        handle.read(app)?.canvas_state.hovered_pin,
                        Some((output, Pin { node: id, slot }))
                    );
                }
                mouse(app, exec_center, false)?;
                assert_eq!(handle.read(app)?.hover_focus_candidate(), Some(exec));
                mouse(app, [636., 49.], false)?;
                assert!(handle.read(app)?.hover_focus_candidate().is_none());
                for id in [named_start, named_return] {
                    let [x, y] = graph.nodes[&id].position;
                    mouse(app, [x + 60., y + 16.], true)?;
                    assert_eq!(handle.read(app)?.selected, Some(id));
                }
                assert_eq!(handle.read(app)?.session.graph(), &graph);
                assert_eq!(handle.read(app)?.session.live_source()?, original);
            }

            handle.update(app, |e, _, cx| {
                e.set_graph(main.clone());
                e.zoom = 1.;
                e.pan = [13., 9.];
                cx.notify();
            })?;
            draw(app)?;
            draw(app)?;
            assert!(main.nodes[&start].entry_inputs.is_empty());
            assert!(main.nodes[&unit].return_type.is_empty());
            mouse(app, [572., 104.], true)?;
            assert_eq!(handle.read(app)?.selected, Some(unit));
            mouse(app, pin_offset(&main.nodes[&unit], 0, false), false)?;
            assert_eq!(
                handle.read(app)?.canvas_state.hovered_pin,
                Some((
                    false,
                    Pin {
                        node: unit,
                        slot: 0
                    }
                ))
            );
            assert_eq!(handle.read(app)?.session.graph(), &main);
            assert!(handle.read(app)?.session.live_source()?.contains("return;"));
            println!(
                "Typed function Start/Return, main Start/bare return, ordinary calls named Start/Return, native selection/hover and underlying Rust unchanged"
            );
            Ok(())
        },
    )
}
