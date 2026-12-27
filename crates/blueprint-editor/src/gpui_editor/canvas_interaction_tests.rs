use super::*;
use crate::gpui_editor::{input, run_window_test, shortcuts};
use crate::graph::Graph;
use anyhow::{Context as _, Result};
use gpui::{AnyWindowHandle, Keystroke, WindowOptions};

#[test]
#[ignore = "uses the native Windows GPUI renderer"]
fn group_drag_cancel_duplicate_and_frame_shortcuts() -> Result<()> {
    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                        point(px(0.), px(0.)),
                        gpui::size(px(1280.), px(800.)),
                    ))),
                    ..Default::default()
                },
                |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.welcome = false;
                        e.settings = Default::default();
                        e
                    })
                },
            )
        },
        |cx, handle| {
            let window = AnyWindowHandle::from(handle);
            let key = |cx: &mut gpui::App, key: &'static str| -> Result<()> {
                let stroke = Keystroke::parse(key)?;
                window.update(cx, |_, w, cx| {
                    w.draw(cx).clear(cx);
                    w.dispatch_keystroke(stroke, cx);
                })?;
                Ok(())
            };
            let mut graph = Graph::empty();
            let mut ids = std::collections::BTreeSet::new();
            for i in 0..20 {
                ids.insert(graph.add(Kind::Integer, [13. + 257. * i as f32, 42.])?);
            }
            let first = *ids.first().context("twenty selected nodes")?;
            handle.update(cx, |e, w, cx| {
                e.set_graph(graph.clone());
                w.focus(&e.focus, cx);
                e.zoom = 1.;
                e.canvas_state.selection = ids.clone();
                e.selected = Some(first);
                e.begin_drag(Some(first), point(px(0.), px(0.)));
                e.update_drag(point(px(2.), px(1.)), false);
                assert_eq!(e.session.graph(), &graph);
                e.update_drag(point(px(20.), px(16.)), false);
                assert_eq!(e.session.graph().nodes[&first].position, [32., 64.]);
                for id in &ids {
                    assert_eq!(
                        e.session.graph().nodes[id].position[0],
                        graph.nodes[id].position[0] + 19.
                    );
                }
                e.update_drag(point(px(20.), px(16.)), true);
                assert_eq!(e.session.graph().nodes[&first].position, [33., 58.]);
                e.bounds = [800., 600.];
                e.canvas_state.pointer = e.canvas_state.origin.get() + point(px(794.), px(18.));
                let delta = e.edge_delta();
                assert_eq!(delta, [-10., 6.]);
                e.pan[0] += delta[0];
                e.pan[1] += delta[1];
                e.update_drag(point(px(20.), px(16.)), true);
                assert_eq!(e.session.graph().nodes[&first].position, [43., 52.]);
            })?;
            key(cx, "escape")?;
            handle.update(cx, |e, _, _| {
                assert_eq!(e.session.graph(), &graph);
                assert!(!e.session.history().can_undo());
                e.begin_drag(Some(first), point(px(0.), px(0.)));
                for i in 5..55 {
                    e.update_drag(point(px(i as f32), px(16.)), false);
                }
                e.finish_canvas_drag();
                assert_eq!(e.session.history().undo_len(), 1);
                e.history(false);
                assert_eq!(e.session.graph(), &graph);
                e.canvas_state.selection.clear();
                e.selected = Some(first);
            })?;
            for (frame, duplicate) in [("f", "ctrl-d"), ("а", "ctrl-в")] {
                key(cx, "home")?;
                let e = handle.read(cx)?;
                assert_eq!(
                    (e.pan, e.zoom),
                    crate::gpui_editor::layout::fit(&graph, e.bounds)
                );
                let whole = e.pan;
                key(cx, frame)?;
                let e = handle.read(cx)?;
                assert_ne!(e.pan, whole, "{frame}");
                assert_eq!(
                    Some((e.pan, e.zoom)),
                    crate::gpui_editor::layout::fit_nodes(
                        std::iter::once(&graph.nodes[&first]),
                        e.bounds,
                    )
                );
                key(cx, duplicate)?;
                assert_eq!(handle.read(cx)?.session.graph().nodes.len(), graph.nodes.len() + 1);
                handle.update(cx, |e, _, _| {
                    e.history(false);
                    e.selected = Some(first);
                    assert_eq!(e.session.graph(), &graph);
                })?;
            }
            handle.update(cx, |e, w, cx| {
                e.open_palette(e.canvas_center(), None, w, cx);
            })?;
            let camera = (handle.read(cx)?.pan, handle.read(cx)?.zoom);
            for k in ["f", "c", "home", "ctrl-d"] {
                key(cx, k)?;
            }
            let e = handle.read(cx)?;
            assert_eq!(e.session.graph(), &graph);
            assert_eq!((e.pan, e.zoom), camera);
            key(cx, "escape")?;
            let original = Graph::demo();
            let first = original.links[1];
            let second = original.links[2];
            let start = original.links[0];
            let cursor = point(px(30.), px(50.));
            handle.update(cx, |e, w, cx| {
                e.set_graph(original.clone());
                w.focus(&e.focus, cx);
                e.start_wire(first.to, false, false, true, cursor);
                assert_eq!(e.canvas_state.moving_wire, Some(first));
                assert_eq!(e.session.graph(), &original);
            })?;
            key(cx, "escape")?;
            handle.update(cx, |e, _, _| -> Result<()> {
                assert!(e.canvas_state.moving_wire.is_none());
                assert_eq!(e.session.graph(), &original);
                e.start_wire(first.to, false, false, true, cursor);
                assert!(e.wire_preview(start.to, false).is_err());
                e.complete_wire(start.to, false);
                assert_eq!(e.session.graph(), &original);
                assert!(!e.session.history().can_undo());
                e.start_wire(first.to, false, false, true, cursor);
                assert_eq!(
                    e.wire_preview(second.to, false)?.label,
                    "Replace existing connection"
                );
                e.complete_wire(second.to, false);
                assert!(e.session.graph().links.contains(&Link {
                    from: first.from,
                    to: second.to
                }));
                assert_eq!(e.session.history().undo_len(), 1);
                e.history(false);
                assert_eq!(e.session.graph(), &original);
                e.start_wire(first.from, true, false, true, cursor);
                e.complete_wire(second.from, true);
                assert!(e.session.graph().links.contains(&second));
                assert!(e.session.graph().links.contains(&Link {
                    from: second.from,
                    to: first.to
                }));
                e.start_wire(second.from, true, true, false, cursor);
                assert!(e.canvas_state.wire_menu.is_some());
                Ok(())
            })??;
            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
            handle.update(cx, |e, _, _| {
                e.disconnect_wire(second);
                assert!(!e.session.graph().links.contains(&second));
                assert!(e.session.graph().links.contains(&Link {
                    from: second.from,
                    to: first.to
                }));
                e.history(false);
                e.history(false);
                assert_eq!(e.session.graph(), &original);
                e.start_wire(start.from, true, true, false, cursor);
                assert!(!e.session.graph().links.contains(&start));
                e.history(false);
                assert_eq!(e.session.graph(), &original);
            })?;
            let mut fixture = original.clone();
            for id in [NodeId(3), NodeId(4)] {
                if let Some(node) = fixture.nodes.get_mut(&id) {
                    node.position[0] += 350.;
                }
            }
            let add = fixture.add(Kind::Add, [400., 500.])?;
            let drop_on_wire = |e: &mut Editor| {
                e.pan = [0., 0.];
                e.zoom = 1.;
                let a = pin_offset(&fixture.nodes[&first.from.node], first.from.slot, true);
                let b = pin_offset(&fixture.nodes[&first.to.node], first.to.slot, false);
                let origin = e.canvas_state.origin.get();
                e.begin_drag(Some(add), origin + point(px(460.), px(510.)));
                e.update_drag(
                    origin + point(px((a[0] + b[0]) * 0.5), px((a[1] + b[1]) * 0.5)),
                    false,
                );
                assert!(e.canvas_state.insertion.is_some());
                e.finish_canvas_drag();
                assert_eq!(e.session.graph(), &fixture);
                assert!(!e.session.history().can_undo());
            };
            handle.update(cx, |e, _, _| {
                e.set_graph(fixture.clone());
                drop_on_wire(e);
            })?;
            key(cx, "escape")?;
            handle.update(cx, |e, _, _| {
                assert!(e.canvas_state.insertion.is_none());
                assert_eq!(e.session.graph(), &fixture);
                drop_on_wire(e);
                e.insert_choice((1, 0));
                assert_eq!(e.session.history().undo_len(), 1);
                assert!(!e.session.graph().links.contains(&first));
                assert!(e.session.graph().links.contains(&Link {
                    from: first.from,
                    to: Pin { node: add, slot: 1 }
                }));
                e.history(false);
                assert_eq!(e.session.graph(), &fixture);
                e.history(true);
                e.selected = Some(add);
                e.delete_canvas_selection();
                assert!(e.session.graph().links.contains(&first));
                let a = pin_offset(&e.session.graph().nodes[&first.from.node], first.from.slot, true);
                let b = pin_offset(&e.session.graph().nodes[&first.to.node], first.to.slot, false);
                let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];

                assert!(e.add_point(mid));
                let snapped = wire_routes::snap_waypoint(mid);
                assert_eq!(e.session.graph().route_points(first), &[snapped]);
                e.press_point(first, 0, false, snapped);
                e.move_point([400., 48.]);
            })?;
            key(cx, "escape")?;
            handle.update(cx, |e, _, _| {
                let before = e.session.graph().clone();
                assert_ne!(before.route_points(first), &[[400., 48.]]);
                let existing = before.route_points(first)[0];
                e.press_point(first, 0, false, existing);
                e.move_point([400., 48.]);
                e.finish_canvas_drag();
                assert_eq!(e.session.graph().route_points(first), &[[400., 48.]]);
                e.history(false);
                assert_eq!(e.session.graph(), &before);
                e.press_point(first, 0, true, [0., 0.]);
                assert!(e.session.graph().route_points(first).is_empty());
                assert_eq!(e.session.graph().links, before.links);
                e.history(false);
                assert_eq!(e.session.graph(), &before);
            })?;
            handle.update(cx, |e, w, cx| {
                e.set_graph(Graph::demo());
                e.selected = Some(NodeId(1));
                e.canvas_state.selection.extend([NodeId(1), NodeId(3)]);
                w.focus(&e.focus, cx);
            })?;
            key(cx, "c")?;
            key(cx, "с")?;
            let nested = handle.read(cx)?.session.graph().clone();
            assert_eq!(nested.frames.len(), 2);
            assert!(nested.frames[1].contains(nested.frames[0].position, nested.frames[0].size));
            handle.update(cx, |e, _, _| {
                e.begin_comment(1, [10., 10.], None);
                e.move_comment([110., 45.]);
                e.move_comment([210., 45.]);
                for id in [NodeId(1), NodeId(3)] {
                    assert_eq!(
                        e.session.graph().nodes[&id].position[0],
                        nested.nodes[&id].position[0] + 200.
                    );
                }
                assert_eq!(
                    e.session.graph().nodes[&NodeId(2)].position,
                    nested.nodes[&NodeId(2)].position
                );
                assert_eq!(
                    e.session.graph().frames[0].position[0],
                    nested.frames[0].position[0] + 200.
                );
            })?;
            key(cx, "escape")?;
            assert_eq!(handle.read(cx)?.session.graph(), &nested);
            handle.update(cx, |e, _, _| {
                e.begin_comment(1, [0., 0.], Some(comments::ResizeHandle::BottomRight));
                e.move_comment([45., 25.]);
                e.finish_canvas_drag();
                assert_eq!(e.session.graph().frames[1].size[0], nested.frames[1].size[0] + 45.);
                assert_eq!(e.session.graph().nodes, nested.nodes);
                e.history(false);
                assert_eq!(e.session.graph(), &nested);
                e.select_frame(1);
            })?;
            key(cx, "ctrl-d")?;
            handle.update(cx, |e, _, _| {
                assert_eq!(e.session.graph().frames.len(), 4);
                assert_eq!(e.session.graph().nodes.len(), nested.nodes.len() + 2);
                assert_eq!(e.session.graph().links.len(), nested.links.len() + 1);
                assert_eq!(e.selected_frame(), Some(2));
            })?;
            key(cx, "delete")?;
            handle.update(cx, |e, _, _| {
                assert_eq!(e.session.graph().frames.len(), 3);
                assert_eq!(e.session.graph().nodes.len(), nested.nodes.len() + 2);
                e.history(false);
                e.history(false);
                assert_eq!(e.session.graph(), &nested);
                e.session.fixture_graph_mut().frames[1].move_contents = false;
                e.record_change("Toggle", vec![]);
                e.begin_comment(1, [0., 0.], None);
                e.move_comment([60., 70.]);
                e.finish_canvas_drag();
                assert_eq!(e.session.graph().frames[0], nested.frames[0]);
                assert_eq!(e.session.graph().nodes, nested.nodes);
                e.clear_comments();
                e.selected = Some(NodeId(1));
            })?;
            key(cx, "shift-n")?;
            handle.update(cx, |e, _, _| {
                assert!(e.canvas_state.comments.edit.is_some())
            })?;
            key(cx, "escape")?;
            handle.update(cx, |e, _, _| {
                assert!(e.canvas_state.comments.edit.is_none());
                e.set_graph(nested.clone());
                e.selected = Some(NodeId(1));
                e.pan = [-62., 88.];
                e.zoom = 0.72;
            })?;
            key(cx, "ctrl-b")?;
            key(cx, "alt-b")?;
            handle.update(cx, |e, _, _| {
                assert!(e.canvas_state.navigation.open);
                assert_eq!(e.session.graph().bookmarks.len(), 1);
                assert_eq!(e.session.graph().bookmarks[0].parents.len(), 2);
                e.pan = [123., 456.];
                e.zoom = 1.;
                e.jump_bookmark(0);
                assert_eq!(e.pan, [-62., 88.]);
                assert_eq!(e.zoom, 0.72);
            })?;
            key(cx, "alt-left")?;
            assert_eq!(handle.read(cx)?.pan, [123., 456.]);
            key(cx, "alt-right")?;
            assert_eq!(handle.read(cx)?.pan, [-62., 88.]);
            handle.update(cx, |e, _, _| {
                e.delete_canvas_selection();
                e.jump_bookmark(0);
                assert_eq!(e.selected_frame(), Some(0));
                e.delete_canvas_selection();
                e.jump_bookmark(0);
                assert_eq!(e.selected_frame(), Some(0));
                assert_eq!(e.session.graph().frames[0].key, nested.frames[1].key);
                e.delete_canvas_selection();
                e.jump_bookmark(0);
                assert!(e.selected_frame().is_none());
                assert!(e.status.contains("function"));
                e.create_frame([25., 35.]);
                assert_eq!(e.session.graph().frames[0].position, [25., 35.]);
                assert!(nested.frames.iter().all(|f| f.key != e.session.graph().frames[0].key));
                e.delete_canvas_selection();
                e.selected = Some(NodeId(2));
            })?;
            key(cx, "shift-n")?;
            handle.update(cx, |e, w, cx| {
                if let Some(draft) = &e.canvas_state.comments.edit {
                    draft
                        .note
                        .update(cx, |input, cx| input.set_value("Tax amount", cx));
                }
                e.apply_annotation(cx);
                w.focus(&e.focus, cx);
                assert_eq!(e.session.graph().notes[&NodeId(2)], "Tax amount");
                e.history(false);
                assert!(!e.session.graph().notes.contains_key(&NodeId(2)));
            })?;
            Ok(())
        },
    )
}

#[test]
#[ignore = "uses the native Windows GPUI renderer and edge-scroll timer"]
fn edge_autoscroll_repeats_at_the_canvas_edge_and_stops_inside() -> Result<()> {
    use std::{cell::Cell, rc::Rc, time::Duration};

    let result = Rc::new(Cell::new(None));
    let finished = result.clone();
    gpui_platform::application().run(move |cx| {
        input::init(cx);
        shortcuts::bind(cx);
        let handle = cx.open_window(
            WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            },
            |w, cx| {
                cx.new(|cx| {
                    let mut editor = Editor::new(w, cx);
                    editor.welcome = false;
                    editor.settings = Default::default();
                    editor
                })
            },
        );
        cx.spawn(async move |cx| {
            let check: Result<()> = async {
                let handle = handle.await?;
                cx.update(|cx| -> Result<()> {
                    handle.update(cx, |editor, _, cx| -> Result<()> {
                        let mut graph = Graph::empty();
                        let id = graph.add(Kind::Integer, [100., 100.])?;
                        editor.set_graph(graph);
                        editor.bounds = [800., 600.];
                        editor.canvas_state.origin.set(point(px(0.), px(0.)));
                        editor.canvas_state.extent.set([800., 600.]);
                        editor.canvas_state.pointer = point(px(799.), px(300.));
                        editor.selected = Some(id);
                        editor.canvas_state.selection.insert(id);
                        editor.begin_drag(Some(id), point(px(100.), px(100.)));
                        editor.update_drag(point(px(110.), px(100.)), true);
                        editor.track_edge(cx);
                        Ok(())
                    })??;
                    Ok(())
                })?;

                let initial_pan = cx.update(|cx| -> Result<f32> {
                    Ok(handle.read(cx)?.pan[0])
                })?;
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let edge_pan = cx.update(|cx| -> Result<f32> {
                    Ok(handle.read(cx)?.pan[0])
                })?;
                anyhow::ensure!(
                    edge_pan < initial_pan - 20.,
                    "edge scrolling did not repeat: pan moved from {initial_pan} to {edge_pan}"
                );

                cx.update(|cx| -> Result<()> {
                    handle.update(cx, |editor, _, cx| {
                        editor.canvas_state.pointer = point(px(400.), px(300.));
                        editor.track_edge(cx);
                        assert!(
                            editor
                                .canvas_state
                                .drag
                                .as_ref()
                                .is_some_and(|drag| drag.scrolling.is_none())
                        );
                    })?;
                    Ok(())
                })?;
                let stopped_pan = cx.update(|cx| -> Result<f32> {
                    Ok(handle.read(cx)?.pan[0])
                })?;
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let final_pan = cx.update(|cx| -> Result<f32> {
                    Ok(handle.read(cx)?.pan[0])
                })?;
                anyhow::ensure!(
                    final_pan == stopped_pan,
                    "edge scrolling continued after the pointer left the edge: {stopped_pan} to {final_pan}"
                );
                cx.update(|cx| {
                    handle.update(cx, |editor, _, _| editor.cancel_canvas_gesture())
                })?;
                Ok(())
            }
            .await;
            finished.set(Some(check));
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    result
        .take()
        .context("GPUI closed before edge-scroll verification")?
}
