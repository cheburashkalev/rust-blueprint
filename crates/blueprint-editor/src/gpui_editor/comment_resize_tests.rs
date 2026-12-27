use super::*;
use anyhow::{Context as _, Result};

#[test]
fn comment_resize_anchors_all_edges_and_clamps_without_changing_the_other_axis() {
    use ResizeHandle::*;
    let pos = [45., -30.];
    let size = [360., 260.];
    let examples = [
        (TopLeft, [75., -50.], [330., 280.]),
        (Top, [45., -50.], [360., 280.]),
        (TopRight, [45., -50.], [390., 280.]),
        (Left, [75., -30.], [330., 260.]),
        (Right, [45., -30.], [390., 260.]),
        (BottomLeft, [75., -30.], [330., 240.]),
        (Bottom, [45., -30.], [360., 240.]),
        (BottomRight, [45., -30.], [390., 240.]),
    ];
    for (handle, expected_pos, expected_size) in examples {
        assert_eq!(handle.resize(pos, size, [30., -20.]), (expected_pos, expected_size));
    }
    assert_eq!(TopLeft.resize(pos, size, [500., 500.]), ([245., 134.], [160., 96.]));
    assert_eq!(BottomRight.resize(pos, size, [-500., -500.]), (pos, [160., 96.]));
    assert_eq!(TopLeft.resize(pos, [120., 65.], [0., 0.]), (pos, [120., 65.]));
    assert_eq!(Left.resize(pos, [250., 65.], [40., 800.]), ([85., -30.], [210., 65.]));
    assert_eq!(TopLeft.cursor(), CursorStyle::ResizeUpLeftDownRight);
    assert_eq!(TopRight.cursor(), CursorStyle::ResizeUpRightDownLeft);
    assert_eq!(Left.cursor(), CursorStyle::ResizeLeftRight);
    assert_eq!(Top.cursor(), CursorStyle::ResizeUpDown);
}

#[test]
fn comment_resize_zones_cover_corners_and_edges_without_taking_the_title() {
    use ResizeHandle::*;
    for zoom in [0.25, 0.65, 1., 2.] {
        let w = 260. * zoom;
        let h = 170. * zoom;
        let zones = ui::resize_zones(w, h);
        let hit = |[x, y]: [f32; 2]| zones.iter().rev().find_map(|(handle, [a, b, c, d])| {
            ((x >= *a && x <= a + c) && (y >= *b && y <= b + d)).then_some(*handle)
        });
        for (p, handle) in [
            ([0., 0.], TopLeft), ([w / 2., -3.], Top), ([w, 0.], TopRight),
            ([-3., h / 2.], Left), ([w + 3., h / 2.], Right),
            ([0., h], BottomLeft), ([w / 2., h + 3.], Bottom), ([w, h], BottomRight),
        ] {
            assert_eq!(hit(p), Some(handle));
        }
        assert_eq!(hit([w / 2., 11.]), None);
        assert_eq!(hit([w / 2., h / 2.]), None);
    }
}

#[cfg(windows)]
#[test]
#[ignore = "native paint/dispatch in a non-shown, non-activating GPUI window"]
fn comment_resize_native_all_sides_selection_history_and_persistence() -> Result<()> {
    use crate::gpui_editor::{input, run_window_test, shortcuts};
    use gpui::{AnyWindowHandle, Keystroke, Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, WindowOptions};
    use ResizeHandle::*;

    let temp = tempfile::tempdir()?;
    let path = temp.path().join("resize.blueprint");
    let mut graph = Graph::demo();
    for (id, at) in [(0, [32., 145.]), (1, [253., 178.]), (2, [262., 312.]), (3, [459., 188.]), (4, [760., 190.])] {
        graph.nodes.get_mut(&NodeId(id)).context("fixture node")?.position = at;
    }
    let covered_edge = graph.add(Kind::Integer, [129., 297.])?;
    for (key, title, position, size) in [
        (1, "Outer", [200., 120.], [500., 390.]),
        (2, "Nested", [430., 371.], [170., 100.]),
        (3, "Foreground", [671., 314.], [172., 105.]),
    ] {
        graph.frames.push(CommentFrame {
            key, title: title.into(), note: "note".into(), color: 0x365c81,
            position, size, move_contents: true,
        });
    }
    let wire = graph.links[1];
    let waypoints = [[397., 267.], [200., 473.]];
    graph.set_route(wire, waypoints.to_vec())?;

    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            let opened = cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                        point(px(0.), px(0.)), gpui::size(px(1440.), px(900.)),
                    ))),
                    ..Default::default()
                },
                |w, cx| cx.new(|cx| {
                    let mut e = Editor::new(w, cx);
                    e.welcome = false;
                    e.settings = Default::default();
                    e
                }),
            );
            cx.spawn(async move |cx| {
                let handle = opened.await?;
                if std::env::var_os("REROUTE_HIDDEN_LAYOUT").is_some() {
                    for _ in 0..50 {
                        if cx.update(|app| handle.update(app, |_, w, _| w.viewport_size().width > px(600.)))? {
                            break;
                        }
                        cx.background_executor().timer(std::time::Duration::from_millis(25)).await;
                    }
                }
                Ok(handle)
            })
        },
        move |cx, handle| {
            let w = AnyWindowHandle::from(handle);
            let render = |cx: &mut gpui::App| w.update(cx, |_, window, cx| window.draw(cx).clear(cx));
            let reset = |cx: &mut gpui::App, zoom| -> Result<()> {
                handle.update(cx, |e, _, cx| {
                    e.set_graph(graph.clone());
                    e.session.standalone = Some(path.clone());
                    e.zoom = zoom;
                    e.pan = [37., 25.];
                    cx.notify();
                })?;
                render(cx)?;
                Ok(())
            };
            let key = |cx: &mut gpui::App, key| -> Result<()> {
                let key = Keystroke::parse(key)?;
                render(cx)?;
                w.update(cx, |_, window, cx| window.dispatch_keystroke(key, cx))?;
                Ok(())
            };
            let gesture = |cx: &mut gpui::App, p: [f32; 2], d: [f32; 2], click_count: usize, cancel: bool| -> Result<_> {
                render(cx)?;
                let (at, dst) = handle.update(cx, |e, _, _| {
                    let at = e.canvas_state.origin.get()
                        + point(px(p[0] * e.zoom + e.pan[0]), px(p[1] * e.zoom + e.pan[1]));
                    (at, at + point(px(d[0] * e.zoom), px(d[1] * e.zoom)))
                })?;
                let button = MouseButton::Left;
                let modifiers = Modifiers::default();
                w.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent {
                    button, position: at, modifiers, click_count, first_mouse: false,
                }), cx))?;
                let resize = handle.update(cx, |e, _, _| e.canvas_state.comments.drag.as_ref().and_then(|drag| drag.resize))?;
                w.update(cx, |_, window, cx| -> Result<()> {
                    if d != [0., 0.] {
                        window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent {
                            position: dst, pressed_button: Some(button), modifiers,
                        }), cx);
                    }
                    if cancel {
                        window.dispatch_keystroke(Keystroke::parse("escape")?, cx);
                    }
                    window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent {
                        button, position: dst, modifiers, click_count,
                    }), cx);
                    Ok(())
                })??;
                Ok(resize)
            };
            let cases = [
                (TopLeft, [200., 120.]), (Top, [422., 120.]), (TopRight, [700., 120.]),
                (Left, [200., 254.]), (Right, [700., 453.]),
                (BottomLeft, [200., 510.]), (Bottom, [404., 510.]), (BottomRight, [700., 510.]),
            ];
            for zoom in [1., 0.65] {
                for (side, p) in cases {
                    reset(cx, zoom)?;
                    let d = [32., 20.];
                    anyhow::ensure!(gesture(cx, p, d, 1, false)? == Some(side), "{side:?} did not arm at {zoom}");
                    let before = &graph.frames[0];
                    let (position, size) = side.resize(before.position, before.size, d);
                    handle.update(cx, |e, _, _| -> Result<()> {
                        let actual = &e.session.graph().frames[0];
                        for axis in 0..2 {
                            anyhow::ensure!((actual.position[axis] - position[axis]).abs() < 0.01);
                            anyhow::ensure!((actual.size[axis] - size[axis]).abs() < 0.01);
                        }
                        anyhow::ensure!(e.selected_frame() == Some(0));
                        anyhow::ensure!(e.session.history().undo_len() == 1);
                        anyhow::ensure!(e.session.graph().frames[1..] == graph.frames[1..]);
                        anyhow::ensure!(e.session.graph().nodes == graph.nodes);
                        anyhow::ensure!(e.session.graph().links == graph.links && e.session.graph().routes == graph.routes);
                        Ok(())
                    })??;
                    key(cx, "ctrl-z")?;
                    handle.update(cx, |e, _, _| -> Result<()> {
                        anyhow::ensure!(e.session.graph() == &graph, "one Undo did not restore comment");
                        Ok(())
                    })??;
                }
            }

            reset(cx, 1.)?;
            anyhow::ensure!(gesture(cx, [200., 120.], [414., 348.], 1, true)? == Some(TopLeft));
            handle.update(cx, |e, _, _| -> Result<()> {
                anyhow::ensure!(e.session.graph() == &graph && !e.session.history().can_undo(), "Esc changed the graph");
                Ok(())
            })??;
            anyhow::ensure!(gesture(cx, [200., 120.], [414., 348.], 1, false)? == Some(TopLeft));
            handle.update(cx, |e, _, _| -> Result<()> {
                let f = &e.session.graph().frames[0];
                anyhow::ensure!(f.position == [540., 414.] && f.size == [160., 96.], "min size or fixed anchor changed");
                Ok(())
            })??;
            key(cx, "ctrl-z")?;
            key(cx, "ctrl-y")?;
            key(cx, "ctrl-s")?;
            handle.update(cx, |e, _, _| -> Result<()> {
                let loaded = crate::project::open_using(e.services.documents, &path, &e.session.plugins)?;
                anyhow::ensure!(&loaded == e.session.graph() && loaded.links == graph.links, "save/reopen mismatch");
                Ok(())
            })??;

            // Foreground cards, waypoint handles, and overlapping frames
            // don't become comment-resize targets.
            reset(cx, 1.)?;
            anyhow::ensure!(gesture(cx, [200., 331.], [0., 0.], 1, false)?.is_none());
            handle.update(cx, |e, _, _| -> Result<()> {
                anyhow::ensure!(e.selected == Some(covered_edge), "edge eclipsed a node");
                Ok(())
            })??;
            anyhow::ensure!(gesture(cx, waypoints[1], [0., 0.], 1, false)?.is_none());
            handle.update(cx, |e, _, _| -> Result<()> {
                anyhow::ensure!(e.canvas_state.selected_point.is_some(), "edge eclipsed a waypoint");
                Ok(())
            })??;
            anyhow::ensure!(gesture(cx, [700., 359.], [20., 12.], 1, false)?.is_none());
            let (wire_point, hit_wire) = handle.update(cx, |e, _, _| -> Result<_> {
                (160..300).find_map(|y| {
                    let at = [700., y as f32];
                    e.wire_hit(None, at).map(|(wire, _)| (at, wire))
                }).context("wire crossing the comment edge")
            })??;
            anyhow::ensure!(gesture(cx, wire_point, [0., 0.], 2, false)?.is_none());
            handle.update(cx, |e, _, _| -> Result<()> {
                anyhow::ensure!(e.session.graph().route_points(hit_wire).len()
                    == graph.route_points(hit_wire).len() + 1, "comment edge stole the wire's double-click");
                anyhow::ensure!(e.session.graph().frames == graph.frames);
                Ok(())
            })??;
            key(cx, "ctrl-z")?;
            anyhow::ensure!(gesture(cx, [407., 133.], [0., 0.], 2, false)?.is_none());
            handle.update(cx, |e, _, _| -> Result<()> {
                anyhow::ensure!(e.selected_frame() == Some(0) && e.canvas_state.comments.edit.is_some(), "title no longer opens editor");
                anyhow::ensure!(e.session.graph() == &graph);
                Ok(())
            })??;
            key(cx, "escape")?;
            anyhow::ensure!(gesture(cx, [407., 133.], [16., 14.], 1, false)?.is_none());
            handle.update(cx, |e, _, _| -> Result<()> {
                anyhow::ensure!(e.session.graph().frames[0].position == [216., 134.]);
                anyhow::ensure!(e.session.graph().frames[0].size == graph.frames[0].size);
                anyhow::ensure!(e.session.graph().frames[1].position == [446., 385.]);
                anyhow::ensure!(e.session.graph().nodes[&NodeId(1)].position == [269., 192.]);
                anyhow::ensure!(e.session.graph().route_points(wire) == [[413., 281.], [216., 487.]]);
                Ok(())
            })??;
            Ok(())
        },
    )
}
