use super::*;

const OUTSIDE: f32 = 4.;

pub(super) fn resize_zones(w: f32, h: f32) -> [(ResizeHandle, [f32; 4]); 8] {
    use ResizeHandle::*;
    // Fixed logical screen-pixel targets, not scaled with the graph; the
    // corners own the ends of the edge strips, even on small zoomed-out boxes.
    let corner = 12_f32.min(w * 0.5).min(h * 0.5);
    let inside = 4_f32.min(corner);
    let reach = corner + OUTSIDE;
    let edge = inside + OUTSIDE;
    [
        (Top, [corner, -OUTSIDE, w - 2. * corner, edge]),
        (Left, [-OUTSIDE, corner, edge, h - 2. * corner]),
        (Right, [w - inside, corner, edge, h - 2. * corner]),
        (Bottom, [corner, h - inside, w - 2. * corner, edge]),
        (TopLeft, [-OUTSIDE, -OUTSIDE, reach, reach]),
        (TopRight, [w - corner, -OUTSIDE, reach, reach]),
        (BottomLeft, [-OUTSIDE, h - corner, reach, reach]),
        (BottomRight, [w - corner, h - corner, reach, reach]),
    ]
}

impl Editor {
    fn frame_in_front_at(&self, index: usize, at: [f32; 2]) -> bool {
        let frames = &self.session.graph.frames;
        let Some(frame) = frames.get(index) else { return true };
        let area = frame.size[0] * frame.size[1];
        frames.iter().enumerate().any(|(other_index, other)| {
            let other_area = other.size[0] * other.size[1];
            (other_area < area || (other_area == area && other_index > index))
                && self.frame_visible_in_scope(other_index)
                && other.contains(at, [0., 0.])
        })
    }

    pub(in crate::gpui_editor::canvas) fn comment_layer<T: ParentElement>(
        &self,
        mut surface: T,
        cx: &mut Context<Self>,
    ) -> T {
        let zoom = self.zoom;
        let mut frames: Vec<_> = self.session.graph.frames.iter().enumerate().collect();
        frames
            .sort_by(|(_, a), (_, b)| (b.size[0] * b.size[1]).total_cmp(&(a.size[0] * a.size[1])));
        for (index, f) in frames {
            if !self.frame_visible_in_scope(index) {
                continue;
            }
            let x = f.position[0] * zoom + self.pan[0];
            let y = f.position[1] * zoom + self.pan[1];
            let w = f.size[0] * zoom;
            let h = f.size[1] * zoom;
            if x + w < 0. || y + h < 0. || x > self.bounds[0] || y > self.bounds[1] {
                continue;
            }
            let active = self.selected_frame() == Some(index);
            let header = (30. * zoom).clamp(20., 36.);
            surface = surface.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .rounded_md()
                    .border_2()
                    .border_color(rgb(if active { style::SELECTED } else { f.color }))
                    .bg(gpui::rgba((f.color << 8) | 0x36))
                    .child(
                        div()
                            .id(("comment-title", index))
                            .flex()
                            .items_center()
                            .px_2()
                            .h(px(header))
                            .bg(rgb(f.color))
                            .text_color(rgb(0xffffff))
                            .text_size(px((15. * zoom).clamp(12., 19.)))
                            .truncate()
                            .cursor(CursorStyle::OpenHand)
                            .child(if zoom < 0.7 && !f.note.is_empty() {
                                format!("{} · {}", f.title, f.note)
                            } else {
                                f.title.clone()
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |e, event: &gpui::MouseDownEvent, w, cx| {
                                    w.focus(&e.focus, cx);
                                    if event.click_count == 2 {
                                        e.select_frame(index);
                                        e.edit_annotation(w, cx);
                                    } else {
                                        e.begin_comment(
                                            index,
                                            e.canvas_position(event.position),
                                            None,
                                        );
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            ),
                    )
                    .when(!f.note.is_empty() && zoom >= 0.7, |d| {
                        d.child(
                            div()
                                .px_2()
                                .truncate()
                                .text_color(rgb(0xdce7f2))
                                .text_size(px((13. * zoom).max(11.)))
                                .child(f.note.clone()),
                        )
                    }),
            );
            if self.canvas_state.connecting.is_some() || self.canvas_state.connecting_input.is_some()
                || self.canvas_state.moving_wire.is_some()
            {
                continue;
            }
            for (key, (handle, [left, top, width, height])) in resize_zones(w, h).into_iter().enumerate() {
                if width <= 0. || height <= 0. {
                    continue;
                }
                let [side_x, side_y] = handle.sides();
                surface = surface.child(
                    div()
                        .id(("comment-resize", index * 8 + key))
                        .absolute()
                        .left(px(x + left))
                        .top(px(y + top))
                        .w(px(width))
                        .h(px(height))
                        .cursor(handle.cursor())
                        .when(active && side_x != 0 && side_y != 0, |zone| zone.child(
                            div()
                                .absolute()
                                .left(px(if side_x < 0 { OUTSIDE - 2.5 } else { width - OUTSIDE - 2.5 }))
                                .top(px(if side_y < 0 { OUTSIDE - 2.5 } else { height - OUTSIDE - 2.5 }))
                                .size(px(5.))
                                .rounded(px(1.))
                                .bg(rgb(style::SELECTED)),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |e, event: &gpui::MouseDownEvent, w, cx| {
                                let at = e.canvas_position(event.position);
                                if e.frame_in_front_at(index, at)
                                    || (event.click_count == 2 && e.wire_hit(None, at).is_some())
                                {
                                    return;
                                }
                                w.focus(&e.focus, cx);
                                e.begin_comment(index, at, Some(handle));
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                );
            }
        }
        surface
    }

    pub(in crate::gpui_editor::canvas) fn annotation_form(
        &self,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let Some(d) = &self.canvas_state.comments.edit else {
            return div();
        };
        let mut form = div()
            .absolute()
            .top_2()
            .right_2()
            .w(px(self.bounds[0].min(320.)))
            .occlude()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .shadow_lg()
            .bg(rgb(0x252c35))
            .text_color(rgb(0xeaf0f7))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation());
        if matches!(d.target, Target::Frame(_)) {
            let mut colors = div().flex().gap_2();
            for (i, color) in COLORS.into_iter().enumerate() {
                colors = colors.child(
                    div()
                        .id(("frame-color", i))
                        .size(px(26.))
                        .rounded_sm()
                        .bg(rgb(color))
                        .border_2()
                        .border_color(rgb(if color == d.color { 0xffffff } else { color }))
                        .cursor_pointer()
                        .on_click(cx.listener(move |e, _, _, cx| {
                            if let Some(d) = &mut e.canvas_state.comments.edit {
                                d.color = color;
                            }
                            cx.notify();
                        })),
                );
            }
            form = form
                .child("Comment title")
                .child(d.title.clone())
                .child(colors)
                .child(
                    div()
                        .id("frame-mode")
                        .cursor_pointer()
                        .child(if d.move_contents {
                            "✓ Move contents"
                        } else {
                            "□ Move contents"
                        })
                        .on_click(cx.listener(|e, _, _, cx| {
                            if let Some(d) = &mut e.canvas_state.comments.edit {
                                d.move_contents = !d.move_contents;
                            }
                            cx.notify();
                        })),
                );
        }
        form.child("Canvas note").child(d.note.clone()).child(
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .id("apply-annotation")
                        .px_3()
                        .py_1()
                        .rounded_sm()
                        .bg(rgb(0x326397))
                        .cursor_pointer()
                        .child("Apply")
                        .on_click(cx.listener(|e, _, w, cx| {
                            e.apply_annotation(cx);
                            w.focus(&e.focus, cx);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("cancel-annotation")
                        .px_3()
                        .py_1()
                        .cursor_pointer()
                        .child("Cancel · Esc")
                        .on_click(cx.listener(|e, _, w, cx| {
                            e.canvas_state.comments.edit = None;
                            w.focus(&e.focus, cx);
                            cx.notify();
                        })),
                ),
        )
    }
}
