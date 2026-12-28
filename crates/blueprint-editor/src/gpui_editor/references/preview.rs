//! Read-only projection of the actual consumer and its input pins.
use super::*;
use gpui::{PathBuilder, point};
fn pin() -> Div {
    div()
        .size(px(9.))
        .rounded_full()
        .bg(rgb(MINT))
        .border_1()
        .border_color(rgb(0x17232d))
        .flex_shrink_0()
}
fn caption(s: &str, tint: u32) -> Div {
    div()
        .font_family("Consolas")
        .text_color(rgb(tint))
        .truncate()
        .child(s.to_owned())
}
fn source(label: &str, id: Option<NodeId>, ty: &str, active: bool, w: f32) -> Div {
    div()
        .w(px(w))
        .h(px(56.))
        .rounded(px(7.))
        .bg(rgb(if active { 0x252f3b } else { 0x24262b }))
        .border(px(if active { 2. } else { 1. }))
        .border_color(rgb(if active { BLUE } else { 0x4b515b }))
        .px_2()
        .child(
            row(27.)
                .gap_1()
                .child(
                    caption(label, WHITE)
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .when_some(id, |d, id| {
                    d.child(
                        caption(&format!("#{}", id.0), if active { BLUE } else { SUB })
                            .flex_shrink_0(),
                    )
                }),
        )
        .child(row(24.).gap_2().justify_end().child(caption(ty, MINT)))
}
pub(super) fn standalone(r: &GraphReference) -> Div {
    row(114.)
        .justify_center()
        .bg(rgb(0x191d23))
        .rounded(px(7.))
        .child(source(&r.label, Some(r.node), &r.rust_type, true, 240.))
}
pub(super) fn diagram(c: &Connection, w: f32) -> Div {
    let count = c.inputs.len();
    let height = (count as f32 * 78. + 20.).max(136.);
    let node_width = (w * 0.38).min(254.);
    let margin = ((w - node_width * 2.) * 0.2).max(12.);
    let x = w - margin - node_width;
    let top = (height - count as f32 * 78.) / 2. + 11.;
    let head = if c.flow { 54. } else { 30. };
    let target_height = head + count as f32 * 39. + 8.;
    let y = (height - target_height) * 0.5;
    let mut bg = div()
        .relative()
        .w(px(w))
        .h(px(height))
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(0x41454f));
    let mut wires = vec![];
    let mut target = div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(node_width))
        .h(px(target_height))
        .rounded(px(7.))
        .overflow_hidden()
        .bg(rgb(0x26272b))
        .border_1()
        .border_color(rgb(0x4d525b))
        .child(
            row(30.)
                .px_2()
                .gap_1()
                .bg(rgb(0x315170))
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(rgb(WHITE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(c.label.clone()),
                )
                .child(caption(&format!("#{}", c.target.0), 0xc8d3e0)),
        )
        .when(c.flow, |d| {
            d.child(
                row(24.)
                    .px_1()
                    .gap_1()
                    .text_size(px(12.))
                    .child(glyph(Icon::Run, WHITE))
                    .child("Exec")
                    .child(div().flex_1())
                    .child("Then")
                    .child(glyph(Icon::Run, WHITE)),
            )
        });
    for (i, input) in c.inputs.iter().enumerate() {
        let sy = top + 78. * i as f32;
        let ey = y + head + 39. * i as f32 + 20.;
        let x1 = margin + node_width;
        bg = bg.child(
            source(
                &input.label,
                input.from,
                &input.ty,
                input.selected,
                node_width,
            )
            .absolute()
            .left(px(margin))
            .top(px(sy))
            .id(("reference-input", i))
            .tooltip({
                let h = format!("{} · {} → {}", input.label, input.ty, input.pin);
                move |_, cx| cx.new(|_| Hint(h.clone())).into()
            }),
        );
        if input.from.is_some() {
            wires.push((x1, sy + 39., x, ey, input.selected));
        }
        target = target.child(
            row(39.)
                .px_2()
                .gap_1()
                .child(
                    div()
                        .truncate()
                        .text_color(rgb(if input.selected { WHITE } else { INK }))
                        .child(input.pin.clone()),
                )
                .child(div().flex_1())
                .child(caption(&input.ty, MINT)),
        );
    }
    bg = bg.child(target);
    for &(a, b, x, y, _) in &wires {
        bg = bg
            .child(pin().absolute().left(px(a - 4.5)).top(px(b - 4.5)))
            .child(pin().absolute().left(px(x - 4.5)).top(px(y - 4.5)));
    }
    let surface = gpui::canvas(
        |_, _, _| (),
        move |bounds, (), win, _| {
            let pt = |a: f32, b: f32| bounds.origin + point(px(a), px(b));
            let mut grid = PathBuilder::stroke(px(0.8));
            for i in (10..w as usize).step_by(20) {
                grid.move_to(pt(i as f32, 0.));
                grid.line_to(pt(i as f32, height));
            }
            for i in (10..height as usize).step_by(20) {
                grid.move_to(pt(0., i as f32));
                grid.line_to(pt(w, i as f32));
            }
            if let Ok(path) = grid.build() {
                win.paint_path(path, rgb(0x252a31));
            }
            for &(a, b, x, y, active) in &wires {
                let mut wire = PathBuilder::stroke(px(if active { 3. } else { 2. }));
                wire.move_to(pt(a, b));
                for j in 1..=32 {
                    let t = j as f32 / 32.;
                    wire.line_to(pt(a + t * (x - a), b + (y - b) * t * t * (3. - 2. * t)));
                }
                if let Ok(path) = wire.build() {
                    win.paint_path(path, rgb(if active { MINT } else { 0x79afac }));
                }
            }
        },
    )
    .absolute()
    .size_full();
    div()
        .relative()
        .h(px(height))
        .flex_shrink_0()
        .w(px(w))
        .bg(rgb(0x191d23))
        .child(surface)
        .child(bg)
}
