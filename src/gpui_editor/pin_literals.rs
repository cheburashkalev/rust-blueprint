use super::*;
#[cfg(test)]
#[path = "pin_literal_tests.rs"]
mod tests;
use crate::gpui_editor::input::TextInput;
use crate::graph::Operator;
use anyhow::{Context as _, Result, ensure};
use gpui::{Entity, Focusable, Window};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Literal {
    Boolean,
    Number(String),
    Text(bool),
    Enum(Vec<String>),
}
pub(super) struct Edit {
    pin: Pin,
    original: String,
    kind: Literal,
    input: Entity<TextInput>,
}

impl Literal {
    fn display(&self, raw: &str) -> String {
        match self {
            Self::Text(owned) => {
                let source = if *owned {
                    raw.strip_prefix("String::from(")
                        .and_then(|s| s.strip_suffix(')'))
                        .unwrap_or(raw)
                } else {
                    raw
                };
                syn::parse_str::<syn::LitStr>(source).map_or_else(|_| raw.to_owned(), |s| s.value())
            }
            _ => raw.to_owned(),
        }
    }

    fn parse(&self, raw: &str) -> Result<String> {
        let text = raw.trim();
        match self {
            Self::Text(owned) => {
                let quoted = format!("{raw:?}");
                Ok(if *owned {
                    format!("String::from({quoted})")
                } else {
                    quoted
                })
            }
            Self::Boolean => Ok(text
                .parse::<bool>()
                .context("Use true or false")?
                .to_string()),
            Self::Enum(options) => options
                .iter()
                .find(|o| o.as_str() == text || o.rsplit("::").next() == Some(text))
                .cloned()
                .context("Choose a listed variant"),
            Self::Number(ty) => {
                ensure!(
                    !text.starts_with('_') && !text.starts_with("+_") && !text.starts_with("-_"),
                    "Expected a number"
                );
                let number = text.replace('_', "");
                let valid = match ty.as_str() {
                    "f32" => number.parse::<f32>().is_ok_and(f32::is_finite),
                    "f64" => number.parse::<f64>().is_ok_and(f64::is_finite),
                    "number" => {
                        number.parse::<i128>().is_ok()
                            || number.parse::<u128>().is_ok()
                            || (number.contains(['.', 'e', 'E'])
                                && number.parse::<f64>().is_ok_and(f64::is_finite))
                    }
                    "i8" => number.parse::<i8>().is_ok(),
                    "i16" => number.parse::<i16>().is_ok(),
                    "i32" => number.parse::<i32>().is_ok(),
                    "i64" => number.parse::<i64>().is_ok(),
                    "i128" => number.parse::<i128>().is_ok(),
                    "isize" => number.parse::<isize>().is_ok(),
                    "u8" => number.parse::<u8>().is_ok(),
                    "u16" => number.parse::<u16>().is_ok(),
                    "u32" => number.parse::<u32>().is_ok(),
                    "u64" => number.parse::<u64>().is_ok(),
                    "u128" => number.parse::<u128>().is_ok(),
                    "usize" => number.parse::<usize>().is_ok(),
                    _ => false,
                };
                ensure!(valid, "Invalid or out-of-range {ty} value");
                let mut source = number.trim_start_matches('+').to_owned();
                if source.starts_with('.') {
                    source.insert(0, '0');
                } else if source.starts_with("-.") {
                    source.insert(1, '0');
                }
                if ty.starts_with('f') && !source.contains(['.', 'e', 'E']) {
                    source.push_str(".0");
                }
                ensure!(
                    matches!(
                        syn::parse_str::<syn::Expr>(&source)?,
                        syn::Expr::Lit(_) | syn::Expr::Unary(_)
                    ),
                    "Expected a numeric literal"
                );
                Ok(source)
            }
        }
    }
}

impl Editor {
    pub(super) fn literal_kind(&self, pin: Pin) -> Option<Literal> {
        let node = self.graph.nodes.get(&pin.node)?;
        let (_, signal) = node.pin(pin.slot, false)?;
        if signal == Signal::Flow {
            return None;
        }
        let ty = node.input_type(pin.slot).unwrap_or("").replace(' ', "");
        match ty.as_str() {
            "bool" => Some(Literal::Boolean),
            "f32" | "f64" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16"
            | "u32" | "u64" | "u128" | "usize" => Some(Literal::Number(ty)),
            "String" | "std::string::String" | "alloc::string::String" => Some(Literal::Text(true)),
            "&str" | "implAsRef<str>" => Some(Literal::Text(false)),
            _ if ty.starts_with("&'") && ty.ends_with("str") => Some(Literal::Text(false)),
            "" if matches!(
                node.kind,
                Kind::Operator(
                    Operator::Add
                        | Operator::Subtract
                        | Operator::Multiply
                        | Operator::Divide
                        | Operator::Remainder
                        | Operator::Negate
                        | Operator::Greater
                        | Operator::GreaterEqual
                        | Operator::Less
                        | Operator::LessEqual
                        | Operator::Equal
                        | Operator::NotEqual
                )
            ) =>
            {
                Some(Literal::Number("number".into()))
            }
            "" => None,
            _ => {
                let doc = self.document.as_ref()?;
                let module = doc.functions.items.get(self.function)?.module_path();
                let values = doc
                    .functions
                    .enum_values
                    .get(module)?
                    .iter()
                    .find(|v| ty == v.ty || ty == v.prefix)?;
                Some(Literal::Enum(
                    values
                        .members
                        .iter()
                        .map(|m| format!("{}::{m}", values.prefix))
                        .collect(),
                ))
            }
        }
    }

    pub(super) fn change_literal(&mut self, pin: Pin, text: Option<&str>) -> Result<()> {
        ensure!(
            !self.graph.links.iter().any(|l| l.to == pin),
            "Disconnect this input before editing"
        );
        let kind = self
            .literal_kind(pin)
            .context("Input has no literal editor")?;
        let value = text.map(|t| kind.parse(t)).transpose()?;
        let node = self
            .graph
            .nodes
            .get_mut(&pin.node)
            .context("Missing node")?;
        if node.default_at(pin.slot) == value.as_deref() {
            return Ok(());
        }
        node.set_default(pin.slot, value)?;
        if self.selected == Some(pin.node) {
            self.panel.fields.clear();
        }
        self.record_change("Edit pin literal", Vec::new());
        self.canvas_state.error = None;
        Ok(())
    }

    pub(super) fn open_literal(&mut self, pin: Pin, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_literal(cx);
        let Some(kind) = self.literal_kind(pin) else {
            return;
        };
        let old = self.graph.nodes[&pin.node]
            .default_at(pin.slot)
            .unwrap_or("");
        if kind == Literal::Boolean {
            let next = if old == "true" { "false" } else { "true" };
            if let Err(err) = self.change_literal(pin, Some(next)) {
                self.canvas_state.error = Some(err.to_string());
            }
            window.focus(&self.focus, cx);
            return;
        }
        let original = kind.display(old);
        let input = cx.new(|cx| TextInput::property(original.clone(), cx));
        input.update(cx, |input, cx| input.focus_and_select_all(window, cx));
        self.canvas_state.literal = Some(Edit {
            pin,
            original,
            kind,
            input,
        });
    }

    pub(in crate::gpui_editor) fn commit_blurred_literal(
        &mut self,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .canvas_state
            .literal
            .as_ref()
            .is_some_and(|edit| !edit.input.read(cx).focus_handle(cx).is_focused(w))
        {
            self.finish_literal(cx);
        }
    }
    pub(in crate::gpui_editor) fn finish_literal(&mut self, cx: &mut Context<Self>) {
        self.apply_literal(false, cx);
    }
    fn apply_literal(&mut self, explicit: bool, cx: &mut Context<Self>) {
        if let Some(edit) = self.canvas_state.literal.take() {
            let text = edit.input.read(cx).value();
            if text == edit.original
                && !(explicit && text.is_empty() && matches!(edit.kind, Literal::Text(_)))
            {
                return;
            }
            if let Err(err) = self.change_literal(edit.pin, Some(text)) {
                self.canvas_state.error = Some(err.to_string());
            }
        }
    }

    pub(super) fn literal_chip(
        &self,
        pin: Pin,
        kind: Literal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let raw = self.graph.nodes[&pin.node].default_at(pin.slot);
        let label = match (&kind, raw) {
            (Literal::Boolean, Some("true")) => "☑ true".into(),
            (Literal::Boolean, Some("false")) => "☐ false".into(),
            (Literal::Boolean, None) => "□ bool".into(),
            (Literal::Text(_), None) => "+ text".into(),
            (Literal::Number(ty), None) => format!("+ {ty}"),
            (Literal::Enum(_), value) => format!(
                "{} ▾",
                value
                    .and_then(|v| v.rsplit("::").next())
                    .unwrap_or("Select")
            ),
            (Literal::Text(_), Some(value)) => format!("{:?}", kind.display(value)),
            (_, Some(value)) => value.to_owned(),
        };
        div()
            .id(("pin-literal", pin.slot))
            .rounded_sm()
            .line_height(px(14. * self.zoom))
            .px_1()
            .bg(rgb(0x161b22))
            .hover(|d| d.bg(rgb(0x364e62)))
            .text_color(rgb(0xdceaf8))
            .text_size(px((11. * self.zoom).max(10.)))
            .truncate()
            .cursor_pointer()
            .child(label)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |e, _, w, cx| {
                    e.open_literal(pin, w, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |e, _, _, cx| {
                    if let Err(err) = e.change_literal(pin, None) {
                        e.canvas_state.error = Some(err.to_string());
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    pub(super) fn literal_popup(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(edit) = &self.canvas_state.literal else {
            return div();
        };
        let pin = edit.pin;
        let Some(node) = self.graph.nodes.get(&pin.node) else {
            return div();
        };
        let p = pin_offset(node, pin.slot, false);
        let width = self.bounds[0].min(235.);
        let choices = if let Literal::Enum(options) = &edit.kind {
            options.as_slice()
        } else {
            &[]
        };
        let height = 56. + (choices.len() as f32 * 25.).min(156.);
        let mut popup =
            div()
                .absolute()
                .occlude()
                .w(px(width))
                .rounded_md()
                .shadow_lg()
                .bg(rgb(0x242b35))
                .p_1()
                .left(px((p[0] * self.zoom + self.pan[0] + 12.)
                    .clamp(0., (self.bounds[0] - width).max(0.))))
                .top(px((p[1] * self.zoom + self.pan[1] - 16.)
                    .clamp(0., (self.bounds[1] - height).max(0.))))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_key_down(cx.listener(|e, event: &gpui::KeyDownEvent, w, cx| {
                    if event.keystroke.key == "enter" {
                        e.apply_literal(true, cx);
                        w.focus(&e.focus, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(edit.input.clone());
        if !choices.is_empty() {
            let mut list = div().max_h(px(156.)).flex().flex_col();
            for (i, option) in choices.iter().enumerate() {
                let value = option.clone();
                list = list.child(
                    div()
                        .id(("pin-choice", i))
                        .px_2()
                        .h(px(25.))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(0x40556b)))
                        .child(option.clone())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |e, _, w, cx| {
                                e.canvas_state.literal = None;
                                if let Err(err) = e.change_literal(pin, Some(&value)) {
                                    e.canvas_state.error = Some(err.to_string());
                                }
                                w.focus(&e.focus, cx);
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                );
            }
            popup = popup.child(
                super::super::scroll::ScrollArea::new("pin-choices", list)
                    .axis(gpui::Axis::Vertical),
            );
        }
        popup.child(
            div()
                .text_size(px(11.))
                .text_color(rgb(0xb3c3d5))
                .child("Enter to apply · Esc to cancel"),
        )
    }
}
