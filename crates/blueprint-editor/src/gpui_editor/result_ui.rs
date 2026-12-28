//! Shared controls for results in docked and floating panes.
use super::{
    Editor,
    graphite::{Icon, glyph},
    shell::Command,
};
use gpui::{Context, Div, Stateful, div, prelude::*, px, rgb};
pub(super) const BLUE: u32 = 0x91c5ff;
pub(super) const SUB: u32 = 0xa5adbc;
pub(super) const EDGE: u32 = 0x383b42;
pub(super) const SHEET: u32 = 0x202226;
pub(super) const INK: u32 = 0xd7dbe2;
pub(super) const WHITE: u32 = 0xf1f3f7;

pub(super) fn row(h: f32) -> Div {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .flex_shrink_0()
        .h(px(h))
}
pub(super) fn cell(w: f32, s: impl Into<String>) -> Div {
    div()
        .w(px(w))
        .flex_shrink_0()
        .pr_2()
        .truncate()
        .child(s.into())
}
pub(super) fn btn(
    id: impl Into<gpui::ElementId>,
    text: &str,
    icon: Option<Icon>,
    active: bool,
) -> Stateful<Div> {
    flat_btn(id, text, icon, active).hover(|s| s.bg(rgb(0x3c4c62)))
}
pub(super) fn flat_btn(
    id: impl Into<gpui::ElementId>,
    text: &str,
    icon: Option<Icon>,
    active: bool,
) -> Stateful<Div> {
    row(30.)
        .id(id)
        .gap_1()
        .px_2()
        .rounded(px(5.))
        .cursor_pointer()
        .bg(rgb(if active { 0x30445c } else { 0x30333a }))
        .text_color(rgb(if active { 0xc2dfff } else { INK }))
        .when_some(icon, |d, i| {
            d.child(glyph(i, if active { BLUE } else { INK }))
        })
        .when(!text.is_empty(), |d| d.child(text.to_owned()))
}
pub(super) fn command(
    cx: &mut Context<Editor>,
    id: &'static str,
    text: &str,
    icon: Option<Icon>,
    active: bool,
    cmd: Command,
) -> Stateful<Div> {
    btn(id, text, icon, active)
        .on_click(cx.listener(move |e, _, w, cx| e.dispatch(cmd.clone(), w, cx)))
}
