use crate::gpui_editor::graphite as theme;
use super::*;

#[cfg(test)]
#[path = "comment_palette_tests.rs"]
mod palette_tests;

const OUTSIDE: f32 = 4.;

#[derive(Clone, Copy, Debug, PartialEq)]
struct FramePaint {
    fill: gpui::Rgba,
    header: gpui::Rgba,
    outline: gpui::Rgba,
    marker: gpui::Rgba,
    title: gpui::Rgba,
    note: gpui::Rgba,
    grip: gpui::Rgba,
}

fn frame_paint(color: u32, selected: bool, strength: f32) -> FramePaint {
    let tint = rgb(color);
    let mix = |base: gpui::Rgba, amount| base.blend(tint.alpha(amount));
    // Fade pigment toward the canvas rather than changing coverage. This
    // still works on nested comments and leaves their wires above the fill.
    let dim = |color: gpui::Rgba| color.blend(rgb(theme::BG).alpha(1. - strength));
    let border_base = if selected { theme::TEXT } else { theme::BORDER };
    FramePaint {
        fill: dim(mix(gpui::rgba(0x202023d9), 0.16)),
        header: dim(mix(rgb(theme::SUBTLE), 0.49)),
        outline: dim(mix(rgb(border_base), 0.76)),
        marker: dim(tint),
        title: dim(rgb(style::TEXT)),
        note: dim(rgb(theme::BODY)),
        grip: dim(rgb(style::SELECTED)),
    }
}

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
        let frames = &self.session.graph().frames;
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
        strength: f32,
        cx: &mut Context<Self>,
    ) -> T {
        let zoom = self.zoom;
        let draft = self.canvas_state.comments.edit.as_ref().and_then(|draft| {
            match draft.target {
                Target::Frame(index) => Some((index, draft.color)),
                Target::Node(_) => None,
            }
        });
        let mut frames: Vec<_> = self.session.graph().frames.iter().enumerate().collect();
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
            let tint = draft.filter(|(target, _)| *target == index).map_or(f.color, |(_, color)| color);
            let paint = frame_paint(tint, active, strength);
            let heading = f.title.clone();
            let note = f.note.clone();
            let frame = div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .rounded(gpui::px(theme::PANEL_RADIUS))
                    .border_1()
                    .border_color(paint.outline)
                    .bg(paint.fill)
                    .child(
                        div()
                            .id(("comment-title", index))
                            .flex()
                            .items_center()
                            .px_2()
                            .h(px(header))
                            .rounded_tl(px(5.))
                            .rounded_tr(px(5.))
                            .bg(paint.header)
                            .text_color(paint.title)
                            .text_size(px((15. * zoom).clamp(12., 19.)))
                            .truncate()
                            .cursor(CursorStyle::OpenHand)
                            .gap_2()
                            .child(div().flex_shrink_0().w(px(3.)).h(px(12.)).rounded(gpui::px(theme::CONTROL_RADIUS)).bg(paint.marker))
                            .child(div().flex_shrink_0().max_w(gpui::relative(0.60)).truncate()
                                .font_weight(gpui::FontWeight::SEMIBOLD).child(heading))
                            .when(!note.is_empty(), |row| {
                                row.child(div().min_w_0().flex_1().truncate().text_color(paint.note)
                                    .text_size(px((13. * zoom).max(11.))).child(note))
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
                    );
            #[cfg(all(test, windows))]
            let frame = frame.child(super::super::layer_tests::mark(
                super::super::layer_tests::Paint::Comment(index, active),
            ));
            #[cfg(all(test, windows))]
            let frame = frame.child(super::super::wire_focus_tests::mark(
                super::super::wire_focus_tests::Paint::Comment(index, active, strength),
            ));
            #[cfg(all(test, windows))]
            let frame = frame.child(palette_tests::observe(palette_tests::Target::Frame(index, active, paint)));
            surface = surface.child(frame);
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
                                .bg(paint.grip),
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
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .shadow_lg()
            .bg(rgb(theme::CARD))
            .text_color(rgb(theme::TEXT))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation());
        if matches!(d.target, Target::Frame(_)) {
            let mut colors = div().flex().gap_2();
            for (i, color) in COLORS.into_iter().enumerate() {
                let swatch = div()
                        .id(("frame-color", i))
                        .size(px(26.))
                        .rounded(gpui::px(theme::CONTROL_RADIUS))
                        .bg(rgb(color))
                        .border_2()
                        .border_color(rgb(if color == d.color { 0xffffff } else { color }))
                        .cursor_pointer()
                        .on_click(cx.listener(move |e, _, _, cx| {
                            if let Some(d) = &mut e.canvas_state.comments.edit {
                                d.color = color;
                            }
                            cx.notify();
                        }));
                #[cfg(all(test, windows))]
                let swatch = swatch.relative().child(palette_tests::observe(palette_tests::Target::Swatch(i)));
                colors = colors.child(swatch);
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
        let apply = div()
            .id("apply-annotation")
            .px_3()
            .py_1()
            .rounded(gpui::px(theme::CONTROL_RADIUS))
            .bg(rgb(theme::STRONG_ACCENT))
            .cursor_pointer()
            .child("Apply")
            .on_click(cx.listener(move |e, _, w, cx| {
                e.apply_annotation(cx);
                w.focus(&e.focus, cx);
                cx.notify();
            }));
        let cancel = div()
            .id("cancel-annotation")
            .px_3()
            .py_1()
            .cursor_pointer()
            .child("Cancel · Esc")
            .on_click(cx.listener(|e, _, w, cx| {
                e.canvas_state.comments.edit = None;
                w.focus(&e.focus, cx);
                cx.notify();
            }));
        #[cfg(all(test, windows))]
        let apply = apply.relative().child(palette_tests::observe(palette_tests::Target::Apply));
        #[cfg(all(test, windows))]
        let cancel = cancel.relative().child(palette_tests::observe(palette_tests::Target::Cancel));
        form.child("Canvas note").child(d.note.clone()).child(
            div()
                .flex()
                .gap_2()
                .child(apply)
                .child(cancel),
        )
    }
}
