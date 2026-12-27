use super::*;
use crate::graph::Graph;

/// A canvas-only selection, never persisted. The coordinate guards against a
/// shifted index accidentally deleting a different point after a graph edit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RoutePoint {
    wire: Link,
    index: usize,
    position: [f32; 2],
}

impl RoutePoint {
    fn at(graph: &Graph, wire: Link, index: usize) -> Option<Self> {
        Some(Self { wire, index, position: *graph.route_points(wire).get(index)? })
    }

    fn remove(self, graph: &mut Graph) -> bool {
        if !graph.links.contains(&self.wire) {
            return false;
        }
        let Some(route) = graph.routes.iter().position(|route| route.link == self.wire) else {
            return false;
        };
        let points = &mut graph.routes[route].points;
        if points.get(self.index) != Some(&self.position) {
            return false;
        }
        points.remove(self.index);
        if points.is_empty() {
            graph.routes.remove(route);
        }
        true
    }
}

pub(super) struct PointDrag {
    point: RoutePoint,
    grabbed_at: [f32; 2],
    active: bool,
}

impl PointDrag {
    fn target(&mut self, pointer: [f32; 2], zoom: f32) -> Option<[f32; 2]> {
        let delta = [pointer[0] - self.grabbed_at[0], pointer[1] - self.grabbed_at[1]];
        // Tiny pointer jitter while selecting a handle is not a drag.
        self.active |= delta[0].hypot(delta[1]) * zoom >= 4.;
        self.active.then(|| {
            snap_waypoint([self.point.position[0] + delta[0], self.point.position[1] + delta[1]])
        })
    }
}

pub(super) fn snap_waypoint(p: [f32; 2]) -> [f32; 2] {
    p.map(|v| (v / GRID_MINOR_STEP).round() * GRID_MINOR_STEP + 0.)
}

pub(super) struct PointMenu {
    point: RoutePoint,
    at: Point<Pixels>,
}

impl Editor {
    pub(in crate::gpui_editor) fn clear_route_point(&mut self) {
        self.canvas_state.selected_point = None;
        self.canvas_state.point_menu = None;
    }

    fn select_route_point(&mut self, point: RoutePoint) {
        self.selected = None;
        self.canvas_state.selection.clear();
        self.canvas_state.focused_watch = None;
        self.clear_comments();
        self.canvas_state.context = None;
        self.canvas_state.selected_point = Some(point);
    }

    pub(super) fn add_point(&mut self, p: [f32; 2]) -> bool {
        let Some((wire, segment)) = self.wire_hit(None, p) else {
            return false;
        };
        // Pick the drawn wire under the raw pointer, not the snapped point,
        // which can be outside that wire's screen-space hit radius.
        let p = snap_waypoint(p);
        let mut points = self.session.graph.route_points(wire).to_vec();
        if let Some(index) = points.iter().position(|point| *point == p) {
            self.select_route_point(RoutePoint { wire, index, position: p });
            return true;
        }
        points.insert(segment, p);
        if let Err(err) = self.session.graph.set_route(wire, points) {
            self.canvas_state.error = Some(err.to_string());
            return false;
        }
        self.record_change("Add wire bend", Vec::new());
        self.select_route_point(RoutePoint { wire, index: segment, position: p });
        true
    }

    pub(super) fn press_point(&mut self, wire: Link, index: usize, remove: bool, grabbed_at: [f32; 2]) {
        self.cancel_canvas_gesture();
        let Some(point) = RoutePoint::at(&self.session.graph, wire, index) else {
            return;
        };
        self.select_route_point(point);
        if remove {
            self.remove_route_point(point);
        } else {
            self.canvas_state.point_drag = Some(PointDrag { point, grabbed_at, active: false });
        }
    }

    fn remove_route_point(&mut self, point: RoutePoint) {
        self.clear_route_point();
        let graph = &mut self.session.graph;
        if folds::View::new(graph, self.canvas_state.scope).direct(point.wire)
            && point.remove(graph)
        {
            self.record_change("Remove reroute point", Vec::new());
        }
    }

    /// Even a stale selection consumes Delete; never fall through to a node.
    pub(super) fn delete_route_point_selection(&mut self) -> bool {
        let Some(point) = self.canvas_state.selected_point else {
            return false;
        };
        self.remove_route_point(point);
        true
    }

    fn route_points_mut(&mut self, wire: Link) -> Option<&mut Vec<[f32; 2]>> {
        self.session.graph.routes.iter_mut()
            .find(|route| route.link == wire)
            .map(|route| &mut route.points)
    }

    pub(super) fn move_point(&mut self, p: [f32; 2]) {
        let Some(drag) = self.canvas_state.point_drag.as_mut() else {
            return;
        };
        let Some(p) = drag.target(p, self.zoom) else {
            return;
        };
        let RoutePoint { wire, index, .. } = drag.point;
        if let Some(points) = self.route_points_mut(wire)
            && !points.iter().enumerate().any(|(i, point)| i != index && *point == p)
            && let Some(point) = points.get_mut(index)
        {
            *point = p;
        }
    }

    pub(super) fn finish_point(&mut self, cancel: bool) {
        let Some(drag) = self.canvas_state.point_drag.take() else {
            return;
        };
        let point = drag.point;
        if cancel {
            // Escape must restore exact legacy metadata, even if off-grid.
            if let Some(pos) = self.route_points_mut(point.wire).and_then(|points| points.get_mut(point.index)) {
                *pos = point.position;
            }
            return;
        }
        if let Some(current) = RoutePoint::at(&self.session.graph, point.wire, point.index)
            && current != point
        {
            self.record_change("Move wire bend", Vec::new());
            self.canvas_state.selected_point = Some(current);
        }
    }

    pub(super) fn open_point_menu(&mut self, point: RoutePoint, mouse: Point<Pixels>) {
        self.cancel_canvas_gesture();
        if RoutePoint::at(&self.session.graph, point.wire, point.index) != Some(point) {
            return;
        }
        self.select_route_point(point);
        self.canvas_state.point_menu = Some(PointMenu {
            point,
            at: mouse - self.canvas_state.origin.get(),
        });
    }

    pub(super) fn point_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(menu) = &self.canvas_state.point_menu else {
            return div();
        };
        let target = menu.point;
        let width = self.bounds[0].min(208.);
        div()
            .absolute()
            .occlude()
            .left(px(f32::from(menu.at.x).clamp(0., (self.bounds[0] - width).max(0.))))
            .top(px(f32::from(menu.at.y).clamp(0., (self.bounds[1] - 36.).max(0.))))
            .w(px(width))
            .p_1()
            .bg(rgb(0x262c34))
            .rounded_md()
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("remove-reroute-point")
                    .px_2()
                    .py_1()
                    .truncate()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(style::HIGHLIGHT)))
                    .child("Remove reroute point")
                    .on_click(cx.listener(move |e, _, _, cx| {
                        if e.canvas_state.point_menu.as_ref().is_some_and(|menu| menu.point == target) {
                            e.remove_route_point(target);
                        }
                        cx.notify();
                    })),
            )
    }

    pub(super) fn route_handles<T: ParentElement>(
        &self,
        mut surface: T,
        cx: &mut Context<Self>,
    ) -> T {
        let mut key = 0usize;
        let view = folds::View::new(&self.session.graph, self.canvas_state.scope);
        for route in &self.session.graph.routes {
            if !view.direct(route.link) {
                continue;
            }
            let wire = route.link;
            for (index, &position) in route.points.iter().enumerate() {
                let target = RoutePoint { wire, index, position };
                let selected = self.canvas_state.selected_point
                    .is_some_and(|point| point.wire == wire && point.index == index);
                surface = surface.child(
                    div()
                        .id(("wire-point", key))
                        .absolute()
                        .left(px(position[0] * self.zoom + self.pan[0] - 6.))
                        .top(px(position[1] * self.zoom + self.pan[1] - 6.))
                        .w(px(12.))
                        .h(px(12.))
                        .rounded_full()
                        .bg(rgb(if selected { style::SELECTED } else { 0xc6dbe5 }))
                        .border_1()
                        .border_color(rgb(if selected { 0xffffff } else { 0x171717 }))
                        .cursor(CursorStyle::OpenHand)
                        .tooltip(|_, cx| cx.new(|_| style::Hint("Reroute point · Delete or right-click".into())).into())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |e, event: &gpui::MouseDownEvent, window, cx| {
                                window.focus(&e.focus, cx);
                                let grabbed_at = e.canvas_position(event.position);
                                e.press_point(wire, index, event.modifiers.alt || event.click_count == 2, grabbed_at);
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |e, event: &gpui::MouseDownEvent, window, cx| {
                                window.focus(&e.focus, cx);
                                e.begin_right_press(event.position, RightTarget::Point(target));
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                );
                key += 1;
            }
        }
        surface
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context as _, Result};

    fn fixture() -> Result<(Graph, Link, Link, [[f32; 2]; 3])> {
        let mut graph = Graph::demo();
        let wire = graph.links[0];
        let other = graph.links[3];
        let points = [[277., 114.], [316., 141.], [412., 112.]];
        graph.set_route(wire, points.to_vec())?;
        graph.set_route(other, vec![[490., 256.]])?;
        Ok((graph, wire, other, points))
    }

    #[test]
    fn waypoint_grid_uses_fixed_world_step_including_negative_coordinates() {
        assert_eq!(snap_waypoint([-25., 23.9]), [-32., 16.]);
        assert_eq!(snap_waypoint([-8., 8.]), [-16., 16.]);
        assert_eq!(snap_waypoint([-1., 0.])[0].to_bits(), 0_f32.to_bits());
        for zoom in [0.18, 0.5, 0.65, 1., 1.5] {
            let step = drawn_grid_pitch(zoom);
            assert!(step >= 9.);
            let stride = (step / (GRID_MINOR_STEP * zoom)) as u32;
            assert!(stride.is_power_of_two());
            let [x, y] = snap_waypoint([-25., 23.9]);
            assert_eq!([x / GRID_MINOR_STEP, y / GRID_MINOR_STEP], [-2., 1.]);
        }
        // Selecting from the edge of a legacy off-grid point doesn't move it.
        let g = Graph::demo();
        let mut drag = PointDrag {
            point: RoutePoint { wire: g.links[0], index: 0, position: [-31., -62.] },
            grabbed_at: [-36., -61.],
            active: false,
        };
        assert_eq!(drag.target([-35., -61.], 1.5), None);
        assert_eq!(drag.target([-25., -40.], 1.5), Some([-16., -48.]));
    }

    #[test]
    fn reroute_removes_only_the_exact_point_and_keeps_the_connection() -> Result<()> {
        let (mut graph, wire, other, [a, b, c]) = fixture()?;
        let original = graph.clone();
        let stale = RoutePoint { wire, index: 1, position: a };
        assert!(!stale.remove(&mut graph));
        assert_eq!(graph, original);
        assert!(RoutePoint::at(&graph, wire, 1).context("middle point")?.remove(&mut graph));
        assert_eq!(graph.route_points(wire), [a, c]);
        assert_eq!(graph.routes[0].link, wire, "preserves the route order");
        assert_eq!(graph.routes[1].link, other);
        assert!(!RoutePoint { wire, index: 1, position: b }.remove(&mut graph));
        assert!(RoutePoint::at(&graph, wire, 1).context("last position")?.remove(&mut graph));
        assert!(RoutePoint::at(&graph, wire, 0).context("final bend")?.remove(&mut graph));
        assert_eq!(graph.routes, original.routes[1..]);
        assert_eq!(graph.nodes, original.nodes);
        assert_eq!(graph.links, original.links);
        assert!(graph.validate_saved().is_ok());
        Ok(())
    }

    #[test]
    fn reroute_history_and_saved_graph_restore_only_waypoint_metadata() -> Result<()> {
        use blueprint_application::{analysis::Analyzer, plugins::Plugins, session::EditorSession};
        let (graph, wire, other, [a, _, c]) = fixture()?;
        let mut session = EditorSession::new(graph.clone(), Plugins::default(), Analyzer::default());
        let documents = blueprint_infrastructure::services().documents;
        let point = RoutePoint::at(&session.graph, wire, 1).context("middle point")?;
        assert!(point.remove(&mut session.graph));
        assert!(!session.checkpoint("Remove reroute point", Vec::new())?, "a waypoint edit is layout only");
        assert_eq!(session.edit_history.undo_len(), 1);
        assert_eq!(session.graph.route_points(wire), [a, c]);
        assert!(session.navigate_history(documents, false)?.is_some());
        assert_eq!(session.graph, graph);
        assert!(session.navigate_history(documents, true)?.is_some());
        assert_eq!(session.graph.route_points(wire), [a, c]);
        assert_eq!(session.graph.route_points(other), graph.route_points(other));
        assert_eq!(session.graph.links, graph.links);
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("reroute.blueprint");
        crate::project::save(&session.graph, &path)?;
        let reopened = crate::project::open_using(documents, &path, &session.plugins)?;
        assert_eq!(reopened, session.graph);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "native GPUI event dispatch in a non-shown, non-activating test window"]
    fn reroute_native_click_delete_context_and_focus() -> Result<()> {
        use super::super::super::{input, run_window_test, shortcuts};
        use gpui::{AnyWindowHandle, Keystroke, Modifiers, MouseDownEvent, MouseUpEvent, PlatformInput, WindowOptions};

        let (graph, wire, other, [a, b, c]) = fixture()?;
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("native-reroute.blueprint");
        run_window_test(
            |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                let opened = cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                            point(px(0.), px(0.)),
                            gpui::size(px(1440.), px(900.)),
                        ))),
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| {
                        let mut editor = Editor::new(w, cx);
                        editor.welcome = false;
                        editor.settings = Default::default();
                        editor
                    }),
                );
                cx.spawn(async move |cx| {
                    let handle = opened.await?;
                    // A Windows hidden HWND can report an unset viewport until
                    // it receives its size notification. The scratch launcher
                    // posts only that layout event to this test's own HWND.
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
                let window = AnyWindowHandle::from(handle);
                let click_count = |cx: &mut gpui::App, position, button, click_count| -> Result<()> {
                    window.update(cx, |_, w, cx| {
                        w.dispatch_event(PlatformInput::MouseDown(MouseDownEvent {
                            button, position, modifiers: Modifiers::default(), click_count, first_mouse: false,
                        }), cx);
                        w.dispatch_event(PlatformInput::MouseUp(MouseUpEvent {
                            button, position, modifiers: Modifiers::default(), click_count,
                        }), cx);
                    })?;
                    Ok(())
                };
                let click = |cx: &mut gpui::App, position, button| click_count(cx, position, button, 1);
                let key = |cx: &mut gpui::App, shortcut| -> Result<()> {
                    let key = Keystroke::parse(shortcut)?;
                    window.update(cx, |_, w, cx| {
                        w.draw(cx).clear(cx);
                        w.dispatch_keystroke(key, cx);
                    })?;
                    Ok(())
                };
                handle.update(cx, |editor, _, cx| {
                    editor.set_graph(graph.clone());
                    editor.session.standalone = Some(path.clone());
                    editor.zoom = 1.;
                    editor.pan = [24., 32.];
                    editor.selected = Some(NodeId(4));
                    cx.notify();
                })?;
                let viewport = window.update(cx, |_, w, cx| { w.draw(cx).clear(cx); w.viewport_size() })?;
                let extent = handle.update(cx, |e, _, _| e.canvas_state.extent.get())?;
                anyhow::ensure!(extent[0] > 450. && extent[1] > 250., "hidden GPUI viewport {viewport:?} produced canvas {extent:?}");
                let position = |cx: &mut gpui::App, [x, y]: [f32; 2]| -> Result<_> {
                    window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                    Ok(handle.update(cx, |editor, _, _| {
                        editor.canvas_state.origin.get()
                            + point(px(x * editor.zoom + editor.pan[0]), px(y * editor.zoom + editor.pan[1]))
                    })?)
                };
                let at = position(cx, b)?;
                click(cx, at, MouseButton::Left)?;
                handle.update(cx, |editor, _, _| {
                    anyhow::ensure!(
                        editor.canvas_state.selected_point == RoutePoint::at(&graph, wire, 1),
                        "click {at:?} did not select the waypoint (canvas origin {:?}, extent {:?}; node {:?})",
                        editor.canvas_state.origin.get(), editor.canvas_state.extent.get(), editor.selected,
                    );
                    anyhow::ensure!(editor.canvas_state.point_drag.is_none(), "mouse-up did not end the drag");
                    anyhow::ensure!(editor.selected.is_none(), "a point and a node must not both be selected");
                    anyhow::ensure!(editor.session.graph == graph, "selecting a waypoint mutated the graph");
                    Ok::<(), anyhow::Error>(())
                })??;

                key(cx, "ctrl-f")?;
                key(cx, "delete")?;
                handle.update(cx, |editor, _, _| {
                    assert!(editor.find.visible(), "the search input should own Delete");
                    assert_eq!(editor.session.graph, graph);
                })?;
                key(cx, "escape")?;
                let at = position(cx, b)?;
                click(cx, at, MouseButton::Left)?;
                key(cx, "delete")?;
                handle.update(cx, |editor, _, _| {
                    assert_eq!(editor.session.graph.route_points(wire), [a, c]);
                    assert_eq!(editor.session.graph.nodes, graph.nodes);
                    assert_eq!(editor.session.graph.links, graph.links);
                    assert_eq!(editor.session.edit_history.undo_len(), 1);
                })?;
                key(cx, "ctrl-z")?;
                handle.update(cx, |editor, _, _| assert_eq!(editor.session.graph, graph))?;
                key(cx, "ctrl-y")?;
                let at = position(cx, a)?;
                click(cx, at, MouseButton::Right)?;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                let menu_button = handle.update(cx, |editor, _, _| -> Result<_> {
                    let menu = editor.canvas_state.point_menu.as_ref().context("point context menu")?;
                    assert_eq!(Some(menu.point), RoutePoint::at(&editor.session.graph, wire, 0));
                    Ok(editor.canvas_state.origin.get() + menu.at + point(px(25.), px(12.)))
                })??;
                click(cx, menu_button, MouseButton::Left)?;
                handle.update(cx, |editor, _, cx| {
                    assert_eq!(editor.session.graph.route_points(wire), [c]);
                    editor.zoom = 0.65;
                    cx.notify();
                })?;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                let at = position(cx, c)?;
                click(cx, at, MouseButton::Left)?;
                key(cx, "delete")?;
                key(cx, "ctrl-s")?;
                handle.update(cx, |editor, _, _| -> Result<()> {
                    let reopened = crate::project::open_using(editor.services.documents, &path, &editor.session.plugins)?;
                    assert!(reopened.route_points(wire).is_empty());
                    assert_eq!(reopened.route_points(other), graph.route_points(other));
                    assert_eq!(reopened.links, graph.links);
                    assert_eq!(reopened.nodes, graph.nodes);
                    Ok(())
                })??;

                for (case, (zoom, pan)) in [(1., [500., 244.]), (0.5, [343., 197.])].into_iter().enumerate() {
                    let mut graph = Graph::demo();
                    let wire = graph.links[0];
                    graph.nodes.get_mut(&wire.from.node).context("wire source")?.position = [-510., -150.];
                    graph.nodes.get_mut(&wire.to.node).context("wire target")?.position = [20., -150.];
                    let old_point = [-202.25, -125.5];
                    graph.set_route(wire, vec![old_point])?;
                    let end = pin_offset(&graph.nodes[&wire.to.node], wire.to.slot, false);
                    let raw = [(old_point[0] + end[0]) / 2., (old_point[1] + end[1]) / 2.];
                    let aligned = snap_waypoint(raw);
                    assert!(raw != aligned && aligned[0] < 0. && aligned[1] < 0.);

                    let saved_path = path.with_file_name(format!("snap-{case}.blueprint"));
                    handle.update(cx, |editor, _, cx| {
                        editor.set_graph(graph.clone());
                        editor.session.standalone = Some(saved_path.clone());
                        editor.zoom = zoom;
                        editor.pan = pan;
                        cx.notify();
                    })?;

                    let send_drag = |cx: &mut gpui::App, from: [f32; 2], to: [f32; 2], cancel: bool| -> Result<()> {
                        let at = position(cx, from)?;
                        let end = at + point(px((to[0] - from[0]) * zoom), px((to[1] - from[1]) * zoom));
                        window.update(cx, |_, w, cx| -> Result<()> {
                            let button = MouseButton::Left;
                            let modifiers = Modifiers::default();
                            w.dispatch_event(PlatformInput::MouseDown(MouseDownEvent {
                                button, position: at, modifiers, click_count: 1, first_mouse: false,
                            }), cx);
                            w.dispatch_event(PlatformInput::MouseMove(gpui::MouseMoveEvent {
                                position: end, pressed_button: Some(button), modifiers,
                            }), cx);
                            if cancel {
                                w.dispatch_keystroke(Keystroke::parse("escape")?, cx);
                            }
                            w.dispatch_event(PlatformInput::MouseUp(MouseUpEvent {
                                button, position: end, modifiers, click_count: 1,
                            }), cx);
                            Ok(())
                        })??;
                        Ok(())
                    };
                    // A click with 1px of motion and a canceled drag leave
                    // the non-grid coordinates exactly as they were.
                    send_drag(cx, old_point, [old_point[0] + 1. / zoom, old_point[1]], false)?;
                    send_drag(cx, old_point, [-157., -53.], true)?;
                    handle.update(cx, |editor, _, _| {
                        assert_eq!(editor.session.graph, graph);
                        assert!(!editor.session.edit_history.can_undo());
                    })?;
                    let at = position(cx, raw)?;
                    click_count(cx, at, MouseButton::Left, 2)?;
                    handle.update(cx, |editor, _, _| {
                        assert_eq!(editor.session.graph.route_points(wire), [old_point, aligned]);
                        assert_eq!(editor.session.graph.links, graph.links);
                        assert_eq!(editor.session.edit_history.undo_len(), 1);
                        // Some off-handle clicks share a snapped cell. This
                        // must never insert duplicate metadata on this wire.
                        assert!(editor.add_point(raw));
                        assert_eq!(editor.session.graph.route_points(wire), [old_point, aligned]);
                        assert_eq!(editor.session.edit_history.undo_len(), 1);
                    })?;

                    let raw_destination = [-179., -104.75];
                    let destination = snap_waypoint(raw_destination);
                    send_drag(cx, aligned, raw_destination, false)?;
                    handle.update(cx, |editor, _, _| {
                        assert_eq!(editor.session.graph.route_points(wire), [old_point, destination]);
                        assert_eq!(editor.session.graph.nodes, graph.nodes);
                        assert_eq!(editor.session.graph.links, graph.links);
                        assert_eq!(editor.session.edit_history.undo_len(), 2);
                    })?;
                    key(cx, "ctrl-z")?;
                    handle.update(cx, |editor, _, _| {
                        assert_eq!(editor.session.graph.route_points(wire), [old_point, aligned]);
                    })?;
                    key(cx, "ctrl-y")?;
                    key(cx, "ctrl-s")?;
                    handle.update(cx, |editor, _, _| -> Result<()> {
                        let reopened = crate::project::open_using(editor.services.documents, &saved_path, &editor.session.plugins)?;
                        assert_eq!(reopened.route_points(wire), [old_point, destination]);
                        assert_eq!(reopened.nodes, graph.nodes);
                        assert_eq!(reopened.links, graph.links);
                        Ok(())
                    })??;
                }
                Ok(())
            },
        )
    }
}
