use super::*;

impl Editor {
    pub(super) fn add_point(&mut self, p: [f32; 2]) -> bool {
        let Some((wire, segment)) = self.wire_hit(None, p) else {
            return false;
        };
        let mut points = self.session.graph.route_points(wire).to_vec();
        points.insert(segment, p);
        if let Err(err) = self.session.graph.set_route(wire, points) {
            self.canvas_state.error = Some(err.to_string());
            return false;
        }
        self.record_change("Add wire bend", Vec::new());
        true
    }

    pub(super) fn press_point(&mut self, wire: Link, index: usize, remove: bool) {
        let mut points = self.session.graph.route_points(wire).to_vec();
        let Some(&start) = points.get(index) else {
            return;
        };
        self.cancel_canvas_gesture();
        if remove {
            points.remove(index);
            if self.session.graph.set_route(wire, points).is_ok() {
                self.record_change("Remove wire bend", Vec::new());
            }
        } else {
            self.canvas_state.point_drag = Some((wire, index, start));
        }
    }

    pub(super) fn move_point(&mut self, p: [f32; 2]) {
        if let Some((wire, index, _)) = self.canvas_state.point_drag
            && let Some(point) = self.session
                .graph
                .routes
                .iter_mut()
                .find(|route| route.link == wire)
                .and_then(|route| route.points.get_mut(index))
        {
            *point = p;
        }
    }

    pub(super) fn finish_point(&mut self, cancel: bool) {
        let Some((wire, index, start)) = self.canvas_state.point_drag else {
            return;
        };
        if cancel {
            self.move_point(start);
        }
        self.canvas_state.point_drag = None;
        if self.session
            .graph
            .route_points(wire)
            .get(index)
            .is_some_and(|p| *p != start)
        {
            self.record_change("Move wire bend", Vec::new());
        }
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
            for (index, p) in route.points.iter().enumerate() {
                surface = surface.child(
                    div()
                        .id(("wire-point", key))
                        .absolute()
                        .left(px(p[0] * self.zoom + self.pan[0] - 6.))
                        .top(px(p[1] * self.zoom + self.pan[1] - 6.))
                        .w(px(12.))
                        .h(px(12.))
                        .rounded_full()
                        .bg(rgb(0xc6dbe5))
                        .border_1()
                        .border_color(rgb(0x171717))
                        .cursor(CursorStyle::OpenHand)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |e, event: &gpui::MouseDownEvent, window, cx| {
                                window.focus(&e.focus, cx);
                                e.press_point(
                                    wire,
                                    index,
                                    event.modifiers.alt || event.click_count == 2,
                                );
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
