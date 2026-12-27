#[cfg(test)] use crate::graph::{Kind,Link,Pin};
use crate::gpui_editor::graphite as theme;
use anyhow::Result;
use gpui::{AppContext, Context, Div, IntoElement, Render, Stateful, Window, div, prelude::*, rgb};

pub(crate) use blueprint_application::symbol::Symbol;
struct DragPreview(Symbol);
impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let title = match &self.0 {
            Symbol::Call(call) => call.path.clone(),
            Symbol::Value { name, .. } | Symbol::Field { name, .. } => name.clone(),
            Symbol::Macro(syntax) | Symbol::Constructor(syntax) => syntax.title.clone(),
        };
        div()
            .p_2()
            .bg(rgb(theme::BORDER))
            .text_color(rgb(theme::TEXT))
            .child(title)
    }
}

pub(crate) fn symbol_row(row: Stateful<Div>, payload: Symbol) -> Stateful<Div> {
    row.cursor_grab()
        .on_drag(payload, |symbol: &Symbol, _, _, cx| {
            cx.new(|_| DragPreview(symbol.clone()))
        })
}

pub(super) struct DropChoice {
    symbol: Symbol,
    position: [f32; 2],
}

impl super::Editor {
    pub(super) fn drop_symbol(
        &mut self,
        symbol: &Symbol,
        position: [f32; 2],
        ctrl: bool,
        alt: bool,
    ) {
        self.clear_wire();
        self.canvas_state.context = None;
        self.canvas_state.symbol_drop = None;
        self.canvas_state.error = None;
        if matches!(symbol, Symbol::Field { .. } | Symbol::Value { .. }) && ctrl == alt {
            self.canvas_state.symbol_drop = Some(DropChoice {
                symbol: symbol.clone(),
                position,
            });
            return;
        }
        if let Err(err) = self.place_symbol(symbol, position, alt) {
            self.canvas_state.error = Some(err.to_string());
        }
    }

    fn place_symbol(&mut self, symbol: &Symbol, position: [f32; 2], set: bool) -> Result<()> {
        let fields = if matches!(symbol, Symbol::Field{..}) { self.draggable_fields() } else { vec![] };
        let id = self.session.place_symbol(symbol,position,set,fields,super::node_size)?;
        self.selected = Some(id);
        self.canvas_state.selection.clear();
        self.record_change(if set { "Place Set" } else { "Place node" }, Vec::new());
        Ok(())
    }

    pub(super) fn symbol_drop_menu(&self, cx: &mut Context<Self>) -> Div {
        use gpui::{MouseButton, px};
        let Some(choice) = &self.canvas_state.symbol_drop else {
            return div();
        };
        let name = match &choice.symbol {
            Symbol::Field { name, .. } | Symbol::Value { name, .. } => name.clone(),
            _ => return div(),
        };
        let width = self.bounds[0].min(320.);
        let mut menu = div()
            .absolute()
            .occlude()
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .shadow_lg()
            .w(px(width))
            .p_2()
            .bg(rgb(theme::CARD))
            .left(px((choice.position[0] * self.zoom + self.pan[0])
                .clamp(0., (self.bounds[0] - width).max(0.))))
            .top(px((choice.position[1] * self.zoom + self.pan[1])
                .clamp(0., (self.bounds[1] - 190.).max(0.))))
            .text_size(px(13.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().truncate().text_color(rgb(theme::ACCENT_TEXT)).child(name));
        for (id, caption, set) in [
            ("drop-get", "Get    ·    Ctrl", false),
            ("drop-set", "Set    ·    Alt", true),
        ] {
            let row = div().id(id).p_1().rounded(gpui::px(theme::CONTROL_RADIUS)).child(caption);
            if let Err(error) = choice.symbol.template(set) {
                menu = menu
                    .child(row.text_color(rgb(theme::QUIET)))
                    .child(div().text_color(rgb(theme::WARNING)).child(error.to_string()));
            } else {
                menu = menu.child(
                    row.cursor_pointer()
                        .hover(|d| d.bg(rgb(theme::EDGE)))
                        .on_click(cx.listener(move |e, _, w, cx| {
                            if let Some(drop) = e.canvas_state.symbol_drop.take() {
                                e.drop_symbol(&drop.symbol, drop.position, !set, set);
                            }
                            w.focus(&e.focus, cx);
                            cx.notify();
                        })),
                );
            }
        }
        menu
    }
}
#[cfg(all(test, windows))]
#[path = "drag_tests.rs"]
mod tests;
