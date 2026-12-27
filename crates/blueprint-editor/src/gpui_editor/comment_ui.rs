use super::*;

impl Editor {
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
                                            false,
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
                    })
                    .child(
                        div()
                            .id(("resize-comment", index))
                            .absolute()
                            .right_0()
                            .bottom_0()
                            .size(px(15.))
                            .bg(rgb(if active { style::SELECTED } else { f.color }))
                            .cursor(CursorStyle::Crosshair)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |e, event: &gpui::MouseDownEvent, w, cx| {
                                    w.focus(&e.focus, cx);
                                    e.begin_comment(index, e.canvas_position(event.position), true);
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            ),
                    ),
            );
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
