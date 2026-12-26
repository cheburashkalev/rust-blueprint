use super::*;
#[cfg(test)]
#[path = "pin_literal_tests.rs"]
mod tests;
use crate::gpui_editor::input::TextInput;
use crate::graph::Operator;
use anyhow::{Context as _, Result, ensure};
use gpui::{Entity, Focusable, Window};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::gpui_editor) enum Literal {
    Boolean,
    Number(String),
    Text(bool),
    TextPattern,
    Char,
    Enum(Vec<String>),
}
pub(super) struct Edit {
    pin: Pin,
    original: String,
    kind: Literal,
    original_source: Option<String>,
    _changes: gpui::Subscription,
    input: Entity<TextInput>,
}

impl Edit {
    fn inline(&self, cx: &gpui::App) -> bool {
        !matches!(self.kind, Literal::Enum(_))
            && !self.input.read(cx).is_multiline()
    }
}

impl Literal {
    pub(in crate::gpui_editor) fn is_text(&self) -> bool {
        matches!(self, Self::Text(_) | Self::TextPattern)
    }

    pub(in crate::gpui_editor) fn preserves_newlines(&self) -> bool {
        self.is_text() || matches!(self, Self::Char)
    }

    fn multiline(&self, displayed: &str) -> bool {
        self.preserves_newlines() && displayed.contains(['\n', '\r'])
    }

    fn edits_inline(&self, displayed: &str) -> bool {
        !matches!(self, Self::Boolean | Self::Enum(_)) && !self.multiline(displayed)
    }

    /// Decode only representations that this typed editor owns. Arbitrary
    /// existing Rust stays verbatim in the graph and is never editable text.
    pub(in crate::gpui_editor) fn stored_text(&self, raw: &str) -> Option<String> {
        match self {
            Self::Text(owned) => string_literal_value(raw, *owned),
            Self::TextPattern => string_literal_value(raw, false),
            Self::Boolean => syn::parse_str::<syn::LitBool>(raw).ok().map(|v| v.value.to_string()),
            Self::Char => syn::parse_str::<syn::LitChar>(raw).ok()
                .filter(|v| v.suffix().is_empty()).map(|v| v.value().to_string()),
            Self::Number(ty) => {
                let expr = syn::parse_str::<syn::Expr>(raw).ok()?;
                let (lit, minus) = match expr {
                    syn::Expr::Lit(v) => (v.lit, ""),
                    syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_)) => {
                        let syn::Expr::Lit(v) = *u.expr else { return None };
                        (v.lit, "-")
                    }
                    _ => return None,
                };
                let (value, suffix) = match &lit {
                    syn::Lit::Int(v) => (v.base10_digits(), v.suffix()),
                    syn::Lit::Float(v) => (v.base10_digits(), v.suffix()),
                    _ => return None,
                };
                if !(suffix.is_empty() || suffix == ty || ty == "number") {
                    return None;
                }
                let value = format!("{minus}{value}");
                self.parse(&value).ok().map(|_| value)
            }
            Self::Enum(options) => options.iter().find(|option| option.as_str() == raw.trim()).cloned(),
        }
    }

    pub(in crate::gpui_editor) fn caption(&self, source: Option<&str>) -> String {
        if let Some(raw) = source {
            return self.stored_text(raw).map_or_else(|| "Replace value…".into(), |value| {
                if value.is_empty() { "\"\"".into() } else { value.escape_debug().to_string() }
            });
        }
        match self {
            Self::TextPattern => "+ text (&str)".into(),
            Self::Text(_) => "+ text".into(),
            Self::Char => "+ char".into(),
            Self::Boolean => "Set true".into(),
            Self::Number(ty) => format!("+ {ty}"),
            Self::Enum(_) => "Choose value".into(),
        }
    }

    pub(in crate::gpui_editor) fn parse(&self, raw: &str) -> Result<String> {
        let text = raw.trim();
        match self {
            Self::Text(_) | Self::TextPattern => {
                let quoted = format!("{raw:?}");
                Ok(if matches!(self, Self::Text(true)) {
                    format!("::std::string::String::from({quoted})")
                } else {
                    quoted
                })
            }
            Self::Char => {
                let mut characters = raw.chars();
                let ch = characters.next().context("Enter one character")?;
                ensure!(characters.next().is_none(), "Enter one character without quotes");
                Ok(format!("{ch:?}"))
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

fn string_literal_value(raw: &str, owned: bool) -> Option<String> {
    let raw = raw.trim();
    if !owned {
        return syn::parse_str::<syn::LitStr>(raw).ok().map(|s| s.value());
    }
    let syn::Expr::Call(call) = syn::parse_str::<syn::Expr>(raw).ok()? else { return None };
    let syn::Expr::Path(path) = *call.func else { return None };
    let path = quote::ToTokens::to_token_stream(&path).to_string().replace(' ', "");
    if !matches!(path.as_str(), "String::from" | "::std::string::String::from"
        | "std::string::String::from" | "::alloc::string::String::from" | "alloc::string::String::from")
        || call.args.len() != 1 { return None; }
    let syn::Expr::Lit(arg) = call.args.first()? else { return None };
    let syn::Lit::Str(text) = &arg.lit else { return None };
    Some(text.value())
}

fn string_kind(raw: &str, nominal: super::super::pin_palette::Nominal) -> Option<Literal> {
    let ty = syn::parse_str::<syn::Type>(raw).ok()?;
    if matches!(&ty, syn::Type::Reference(r) if r.mutability.is_none()
        && matches!(&*r.elem, syn::Type::Path(p) if p.qself.is_none() && p.path.is_ident("str")))
    {
        return Some(Literal::Text(false));
    }
    (super::super::pin_palette::tone(raw, nominal)
        .is_some_and(|tone| !tone.collection && tone.rgb == super::super::pin_palette::STRING))
        .then_some(Literal::Text(true))
}

pub(in crate::gpui_editor) fn standard_replace_pattern(node: &crate::graph::Node) -> Option<(usize, usize)> {
    let function = node.function.as_ref()?;
    let names = function.parameters.iter().map(|p| p.name.as_str());
    if function.path != "str::replace" || !function.method || !names.eq(["self", "from", "to"])
        || !function.docs.url.as_deref().is_some_and(|url| url.starts_with("https://doc.rust-lang.org/")
            && url.ends_with("/std/primitive.str.html#method.replace"))
    {
        return None;
    }
    let receiver = node.kind.inputs().len();
    Some((receiver, receiver + 1))
}

impl Editor {
    pub(in crate::gpui_editor) fn literal_kind(&self, pin: Pin) -> Option<Literal> {
        self.literal_kind_with_type(pin, self.graph_pin_types().label(pin, false))
    }

    pub(in crate::gpui_editor) fn literal_kind_with_type(&self, pin: Pin, inferred: Option<&str>) -> Option<Literal> {
        let node = self.graph.nodes.get(&pin.node)?;
        let (_, signal) = node.pin(pin.slot, false)?;
        if signal == Signal::Flow {
            return None;
        }
        let raw = inferred.or_else(|| node.input_type(pin.slot)).unwrap_or("");
        if let Some(kind) = string_kind(raw, self.pin_nominal(pin, false)) {
            return Some(kind);
        }
        if standard_replace_pattern(node).is_some_and(|(receiver, slot)| {
            slot == pin.slot && node.default_at(slot).is_none()
                && !self.graph.links.iter().any(|link| link.to == pin)
                && self.graph.links.iter().find(|link| link.to == Pin { node: pin.node, slot: receiver })
                    .is_some_and(|link| {
                        let types = self.graph_pin_types();
                        let source = link.from;
                        types.label(source, true)
                            .or_else(|| self.graph.nodes.get(&source.node)?.pin_declared_type(source.slot, true))
                            .and_then(|ty| string_kind(ty, self.pin_nominal(source, true)))
                            .is_some()
                    })
        }) {
            // An explicit textual default is one legal choice of Pattern.
            // Keep the signature generic until the user makes that choice.
            return Some(Literal::TextPattern);
        }
        let ty = raw.replace(' ', "");
        match ty.as_str() {
            "bool" => Some(Literal::Boolean),
            "char" => Some(Literal::Char),
            "f32" | "f64" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16"
            | "u32" | "u64" | "u128" | "usize" => Some(Literal::Number(ty)),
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

    pub(in crate::gpui_editor) fn change_literal(&mut self, pin: Pin, text: Option<&str>) -> Result<()> {
        ensure!(!self.graph.links.iter().any(|link| link.to == pin), "Disconnect this input before editing");
        let kind = self.literal_kind(pin).context("Connect a value or wait for a concrete type")?;
        let value = if let Some(text) = text {
            Some(kind.parse(text)?)
        } else {
            ensure!(self.graph.nodes.get(&pin.node).and_then(|node| node.default_at(pin.slot))
                .is_none_or(|raw| kind.stored_text(raw).is_some()),
                "Saved expressions are read-only; replace with a typed value or connect a wire");
            None
        };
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
        if self.graph.links.iter().any(|link| link.to == pin) {
            return;
        }
        let stored = self.graph.nodes[&pin.node].default_at(pin.slot).map(str::to_owned);
        let old = stored.as_deref().unwrap_or("");
        if kind == Literal::Boolean {
            let next = if old == "true" { "false" } else { "true" };
            if let Err(err) = self.change_literal(pin, Some(next)) {
                self.canvas_state.error = Some(err.to_string());
            }
            window.focus(&self.focus, cx);
            return;
        }
        let original = kind.stored_text(old).unwrap_or_default();
        let inline = kind.edits_inline(&original);
        let multiline = kind.multiline(&original);
        let zoom = self.zoom;
        let input = cx.new(|cx| {
            if inline {
                if kind.preserves_newlines() {
                    TextInput::canvas_text_property(original.clone(), zoom, cx)
                        .with_placeholder(if kind.is_text() { "Plain text" } else { "One character" })
                } else {
                    TextInput::canvas_property(original.clone(), zoom, cx)
                }
            } else if multiline {
                if kind.preserves_newlines() {
                    TextInput::multiline_canvas_text(original.clone(), cx)
                } else {
                    TextInput::multiline_property(original.clone(), cx)
                }
            } else {
                TextInput::property(original.clone(), cx)
            }
        });
        input.update(cx, |input, cx| input.focus_and_select_all(window, cx));
        self.canvas_state.literal = Some(Edit {
            pin,
            original,
            kind,
            original_source: stored,
            _changes: cx.subscribe(&input, |_, _, _: &super::super::input::Change, cx| cx.notify()),
            input,
        });
    }

    pub(super) fn has_inline_literal(&self, cx: &gpui::App) -> bool {
        self.canvas_state.literal.as_ref().is_some_and(|edit| edit.inline(cx))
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
                && !(explicit && text.is_empty() && edit.kind.is_text()
                    && edit.original_source.as_deref().and_then(|raw| edit.kind.stored_text(raw)).is_none())
            {
                return;
            }
            if self.literal_kind(edit.pin).as_ref() != Some(&edit.kind)
                || self.graph.nodes.get(&edit.pin.node).and_then(|node| node.default_at(edit.pin.slot))
                    != edit.original_source.as_deref()
            {
                self.canvas_state.error = Some("Input changed; reopen its field before editing".into());
                return;
            }
            if let Err(err) = self.change_literal(edit.pin, Some(text)) {
                self.canvas_state.error = Some(err.to_string());
            }
        }
    }

    pub(super) fn literal_field(
        &self,
        pin: Pin,
        kind: Literal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (height, font, inset) = canvas_literal_size(self.zoom);
        if let Some(edit) = self.canvas_state.literal.as_ref()
            .filter(|edit| edit.inline(cx) && edit.pin == pin)
        {
            return div()
                .id(("pin-literal", pin.slot))
                .flex_1()
                .min_w_0()
                .h(px(height))
                .child(edit.input.clone())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_action(cx.listener(|e, _: &super::super::Save, w, cx| {
                    e.apply_literal(true, cx);
                    w.focus(&e.focus, cx);
                    e.save_current();
                    cx.stop_propagation();
                    cx.notify();
                }))
                .on_key_down(cx.listener(|e, event: &gpui::KeyDownEvent, w, cx| {
                    match event.keystroke.key.as_str() {
                        "enter" => e.apply_literal(true, cx),
                        "escape" => e.canvas_state.literal = None,
                        _ => return,
                    }
                    w.focus(&e.focus, cx);
                    cx.stop_propagation();
                    cx.notify();
                }));
        }
        let raw = self.graph.nodes[&pin.node].default_at(pin.slot);
        let stored = raw.and_then(|value| kind.stored_text(value));
        let legacy = raw.filter(|_| stored.is_none()).map(str::to_owned);
        let label = if legacy.is_some() && kind == Literal::Boolean {
            "Replace with true".into()
        } else {
            kind.caption(raw)
        };
        let edits_inline = kind.edits_inline(stored.as_deref().unwrap_or_default());
        div()
            .id(("pin-literal", pin.slot))
            .flex_1()
            .min_w_0()
            .h(px(height))
            .flex()
            .items_center()
            .rounded_sm()
            .px(px(inset))
            .border_1()
            .border_color(rgb(0x56616b))
            .bg(rgb(0x101317))
            .text_color(rgb(0xdceaf8))
            .line_height(px(height - 4.))
            .text_size(px(font))
            .cursor(if edits_inline { CursorStyle::IBeam } else { CursorStyle::PointingHand })
            .hover(|d| d.bg(rgb(0x202c37)).border_color(rgb(0x91baf1)))
            .when_some(legacy.clone(), |field, source| field.tooltip(move |_, cx| {
                cx.new(|_| style::Hint(format!("Saved expression (read-only): {source}"))).into()
            }))
            .when(legacy.is_none() && kind.is_text(), |field| field.tooltip(|_, cx| {
                cx.new(|_| style::Hint("Plain text · no quotes needed · Shift+Enter for a new line".into())).into()
            }))
            .child(div().min_w_0().truncate().child(label))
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
        let Some(edit) = self.canvas_state.literal.as_ref().filter(|edit| !edit.inline(cx)) else {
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
        let multiline = edit.input.read(cx).is_multiline();
        let extra = if multiline {
            20. * edit.input.read(cx).value().lines().count().clamp(3, 8) as f32
        } else {
            (choices.len() as f32 * 25.).min(156.)
        };
        let height = 56. + extra;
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
                .on_action(cx.listener(|e, _: &super::super::Save, w, cx| {
                    e.apply_literal(true, cx);
                    w.focus(&e.focus, cx);
                    e.save_current();
                    cx.stop_propagation();
                    cx.notify();
                }))
                .on_key_down(cx.listener(move |e, event: &gpui::KeyDownEvent, w, cx| {
                    match event.keystroke.key.as_str() {
                        "enter" if !multiline || event.keystroke.modifiers.control => e.apply_literal(true, cx),
                        "escape" => e.canvas_state.literal = None,
                        _ => return,
                    }
                    w.focus(&e.focus, cx);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .when(!multiline, |d| d.child(edit.input.clone()));
        if multiline {
            popup = popup.child(
                super::super::scroll::ScrollArea::new("pin-multiline", div().child(edit.input.clone()))
                    .axis(gpui::Axis::Vertical)
                    .max_h(px(160.)),
            );
        }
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
        if edit.kind.is_text() {
            popup = popup.child(div().text_size(px(11.)).text_color(rgb(0xb3c3d5))
                .child("Plain text (no quotes needed)"));
        }
        popup.child(
            div()
                .text_size(px(11.))
                .text_color(rgb(0xb3c3d5))
                .child(if multiline { "Ctrl+Enter to apply · Esc to cancel" } else { "Enter to apply · Esc to cancel" }),
        )
    }
}

#[cfg(all(test, windows))]
#[path = "variable_set_native_tests.rs"]
mod variable_set_native_tests;
