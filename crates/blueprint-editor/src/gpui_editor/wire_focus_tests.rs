//! Native paint instrumentation for the same wire hit test used by the editor.
use super::*;
use crate::gpui_editor::{Settings, input, run_window_test, shortcuts};
use crate::graph::{CommentFrame, Graph};
use anyhow::{Result, ensure};
use gpui::{
    AnyWindowHandle, Keystroke, Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, WindowOptions,
};
use std::cell::RefCell;

#[derive(Debug, Clone, Copy)]
pub(super) enum Paint {
    Grid(f32),
    Comment(usize, bool, f32),
    Wire(Option<(Link, usize)>, f32, u32),
    Node(NodeId, f32),
}

thread_local! {
    static PAINTED: RefCell<Option<Vec<Paint>>> = const { RefCell::new(None) };
}

pub(super) fn record(layer: Paint) {
    PAINTED.with_borrow_mut(|items| {
        if let Some(items) = items {
            items.push(layer);
        }
    });
}

// Runs in the actual card/frame paint, but adds neither pixels nor a hitbox.
pub(in crate::gpui_editor::canvas) fn mark(layer: Paint) -> impl IntoElement {
    canvas(|_, _, _| (), move |_, (), _, _| record(layer))
        .absolute()
        .size(px(1.))
}

fn link(from: NodeId, to: NodeId, slot: usize) -> Link {
    Link {
        from: Pin {
            node: from,
            slot: 0,
        },
        to: Pin { node: to, slot },
    }
}

#[test]
fn wire_focus_uses_exact_link_and_port_direction_not_a_neighborhood() {
    let wire = link(NodeId(1), NodeId(2), 1);
    let other = link(NodeId(1), NodeId(3), 1);
    let focus = WireFocus(Some(wire));
    assert_eq!(focus.node(NodeId(1)), 1.);
    assert_eq!(focus.node(NodeId(2)), 1.);
    assert_eq!(focus.node(NodeId(3)), WireFocus::DIM);
    assert!(focus.link(Some(wire)));
    assert!(!focus.link(Some(other)));
    assert!(!focus.link(None));
    assert!(focus.endpoint(wire.from, true));
    assert!(!focus.endpoint(wire.from, false));
    assert!(focus.endpoint(wire.to, false));
    assert!(!focus.endpoint(
        Pin {
            node: wire.to.node,
            slot: 0
        },
        false
    ));
    assert_eq!(WireFocus::default().opacity(false), 1.);
}

#[test]
#[ignore = "native paint and hover in a hidden, non-activating Windows window"]
fn native_wire_focus_crossings_viewport_and_gestures() -> Result<()> {
    let mut graph = Graph::empty();
    let start = NodeId(0);
    graph.nodes.get_mut(&start).unwrap().position = [28., 92.];
    let exec_end = graph.add(Kind::Print, [675., 94.])?;
    let data_start = graph.add(Kind::Integer, [28., 425.])?;
    let data_end = graph.add(Kind::Print, [675., 385.])?;
    let long_start = graph.add(Kind::Integer, [-430., 535.])?;
    let long_end = graph.add(Kind::Print, [1350., 540.])?;
    let exec = link(start, exec_end, 0);
    let data = link(data_start, data_end, 1);
    let long = link(long_start, long_end, 1);
    for wire in [exec, data, long] {
        graph.connect(wire)?;
    }
    let crossing = [324., 226.];
    let exec_spot = [506., 176.];
    let data_spot = [492., 361.];
    let long_spot = [516., 583.];
    graph.set_route(exec, vec![crossing, exec_spot])?;
    graph.set_route(data, vec![crossing, data_spot])?;
    graph.set_route(long, vec![long_spot])?;
    graph.frames.push(CommentFrame {
        key: 1,
        title: "Wire focus fixture".into(),
        note: "The curves cross inside".into(),
        position: [253., 59.],
        size: [370., 454.],
        color: 0xe59b61,
        move_contents: true,
    });
    graph.frames.push(CommentFrame {
        key: 2,
        title: "Nested custom comment".into(),
        note: "Note remains legible".into(),
        position: [322., 263.],
        size: [290., 220.],
        color: 0x9f77e5,
        move_contents: true,
    });
    let normal = wire_geometry(&graph, None)
        .wires
        .into_iter()
        .filter_map(|wire| wire.origin.map(|(link, _)| (link, wire.stroke.tint)))
        .collect::<Vec<_>>();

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
                anyhow::bail!("hidden fixture did not get a usable viewport")
            })
        },
        move |app, handle| {
            let window = AnyWindowHandle::from(handle);
            let render = |app: &mut gpui::App| -> Result<Vec<Paint>> {
                PAINTED.set(Some(Vec::new()));
                let drawn = window.update(app, |_, w, app| w.draw(app).clear(app));
                let paints = PAINTED.take().unwrap();
                drawn?;
                Ok(paints)
            };
            let at = |app: &mut gpui::App, world: [f32; 2]| {
                handle.update(app, |e, _, _| {
                    e.canvas_state.origin.get()
                        + point(
                            px(world[0] * e.zoom + e.pan[0]),
                            px(world[1] * e.zoom + e.pan[1]),
                        )
                })
            };
            let move_to = |app: &mut gpui::App, world: [f32; 2]| -> Result<()> {
                let position = at(app, world)?;
                window.update(app, |_, w, app| {
                    w.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers: Modifiers::default(),
                        }),
                        app,
                    );
                })?;
                Ok(())
            };
            let press = |app: &mut gpui::App, world, button| -> Result<()> {
                let position = at(app, world)?;
                window.update(app, |_, w, app| {
                    w.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button,
                            position,
                            modifiers: Modifiers::default(),
                            click_count: 1,
                            first_mouse: false,
                        }),
                        app,
                    );
                })?;
                Ok(())
            };
            let release = |app: &mut gpui::App, world, button| -> Result<()> {
                let position = at(app, world)?;
                window.update(app, |_, w, app| {
                    w.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button,
                            position,
                            modifiers: Modifiers::default(),
                            click_count: 1,
                        }),
                        app,
                    );
                })?;
                Ok(())
            };
            let verify = |paints: &[Paint],
                          focus: Option<Link>,
                          segment_count: Option<usize>|
             -> Result<()> {
                let expected_bg = if focus.is_some() { WireFocus::DIM } else { 1. };
                let mut segments = 0;
                let mut reached_focus = false;
                let mut seen_grid = false;
                let mut seen_comments = 0;
                let mut seen_node = false;
                for &paint in paints {
                    match paint {
                        Paint::Grid(alpha) => {
                            seen_grid = true;
                            ensure!(alpha == expected_bg, "{paints:?}");
                        }
                        Paint::Comment(index, active, strength) => {
                            seen_comments |= 1 << index;
                            // Check both the ordinary and selected frame go
                            // through the same focus transition when painted.
                            ensure!(strength == expected_bg, "{paints:?}");
                            ensure!(!active || index == 1, "{paints:?}");
                        }
                        Paint::Node(node, alpha) => {
                            seen_node = true;
                            let participates = focus
                                .is_some_and(|link| link.from.node == node || link.to.node == node);
                            ensure!(
                                alpha == if participates { 1. } else { expected_bg },
                                "{paints:?}"
                            );
                        }
                        Paint::Wire(Some((link, _)), alpha, tint) => {
                            let participates = focus == Some(link);
                            if participates {
                                segments += 1;
                                reached_focus = true;
                            } else {
                                ensure!(
                                    !reached_focus,
                                    "another wire painted over the focused one"
                                );
                            }
                            ensure!(
                                alpha == if participates { 1. } else { expected_bg },
                                "{paints:?}"
                            );
                            ensure!(
                                focus.is_none() || normal.contains(&(link, tint)),
                                "opacity changed the wire's type hue"
                            );
                            ensure!(!seen_node, "wire painted above a node");
                        }
                        Paint::Wire(None, alpha, _) => {
                            ensure!(alpha == 1., "active wiring preview was dimmed")
                        }
                    }
                }
                ensure!(seen_grid && seen_comments == 0b11 && seen_node, "{paints:?}");
                if let Some(count) = segment_count {
                    ensure!(count == segments, "{paints:?}");
                }
                if focus.is_some() {
                    ensure!(segments > 0, "{paints:?}");
                }
                Ok(())
            };
            handle.update(app, |e, _, cx| {
                e.set_graph(graph.clone());
                e.pan = [10., 7.];
                e.select_frame(1);
                cx.notify();
            })?;
            for zoom in [1., 0.65] {
                handle.update(app, |e, _, cx| {
                    e.zoom = zoom;
                    cx.notify();
                })?;
                verify(&render(app)?, None, None)?;

                for (position, wire) in [(exec_spot, exec), (data_spot, data)] {
                    move_to(app, position)?;
                    assert_eq!(handle.read(app)?.canvas_state.hovered_wire, Some(wire));
                    verify(&render(app)?, Some(wire), Some(3))?;
                    assert_eq!(handle.read(app)?.selected_frame(), Some(1));
                }
                move_to(app, crossing)?;
                let hovered = handle.read(app)?.canvas_state.hovered_wire;
                ensure!(matches!(hovered, Some(wire) if wire == exec || wire == data));
                verify(&render(app)?, hovered, Some(3))?;

                move_to(app, [680., 117.])?;
                verify(&render(app)?, None, None)?;
                move_to(app, [390., 48.])?;
                verify(&render(app)?, None, None)?;

                move_to(app, exec_spot)?;
                verify(&render(app)?, Some(exec), Some(3))?;
                move_to(app, [510., -30.])?;
                assert!(handle.read(app)?.canvas_state.hovered_wire.is_none());
                verify(&render(app)?, None, None)?;
            }

            handle.update(app, |e, _, cx| {
                e.zoom = 1.;
                e.pan = [10., 7.];
                cx.notify();
            })?;
            render(app)?;
            move_to(app, long_spot)?;
            let painted = render(app)?;
            ensure!(
                !painted.iter().any(
                    |p| matches!(p, Paint::Node(id, _) if *id == long_start || *id == long_end)
                )
            );
            verify(&painted, Some(long), Some(2))?;

            handle.update(app, |e, _, cx| {
                e.pan = [-472., 7.];
                cx.notify();
            })?;
            render(app)?;
            move_to(app, exec_spot)?;
            let painted = render(app)?;
            ensure!(
                !painted
                    .iter()
                    .any(|p| matches!(p, Paint::Node(id, _) if *id == start))
            );
            ensure!(
                painted
                    .iter()
                    .any(|p| matches!(p, Paint::Node(id, 1.) if *id == exec_end))
            );
            verify(&painted, Some(exec), None)?;

            handle.update(app, |e, _, cx| {
                e.pan = [10., 7.];
                cx.notify();
            })?;
            render(app)?;
            for button in [MouseButton::Middle, MouseButton::Left] {
                move_to(app, exec_spot)?;
                verify(&render(app)?, Some(exec), Some(3))?;
                press(app, exec_spot, button)?;
                verify(&render(app)?, None, None)?;
                release(app, exec_spot, button)?;
            }
            move_to(app, exec_spot)?;
            let position = at(app, exec_spot)?;
            window.update(app, |_, w, app| {
                w.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        modifiers: Modifiers::default(),
                        delta: ScrollDelta::Pixels(point(px(0.), px(15.))),
                        touch_phase: TouchPhase::Moved,
                        source: Default::default(),
                    }),
                    app,
                );
            })?;
            verify(&render(app)?, None, None)?;
            let pin = pin_offset(&graph.nodes[&start], 0, true);
            move_to(app, pin)?;
            verify(&render(app)?, None, None)?;
            assert_eq!(
                handle.read(app)?.canvas_state.hovered_pin,
                Some((true, exec.from))
            );
            press(app, pin, MouseButton::Left)?;
            assert_eq!(handle.read(app)?.canvas_state.connecting, Some(exec.from));
            verify(&render(app)?, None, None)?;
            let esc = Keystroke::parse("escape")?;
            window.update(app, |_, w, app| w.dispatch_keystroke(esc, app))?;
            ensure!(
                handle.read(app)?.session.graph() == &graph,
                "hover/gestures mutated graph"
            );

            println!(
                "Existing mouse hit test and real paint: crossing routed Exec/data, 100%/65%, one or both ends offscreen, pan/route/zoom/wiring/exit"
            );
            Ok(())
        },
    )
}
