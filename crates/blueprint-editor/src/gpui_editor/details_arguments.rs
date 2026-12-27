//! Inline Details drafts are bound to the original pin, source, and type.
use crate::gpui_editor::graphite as theme;
use super::{Editor, action, checkbox};
use crate::{
    gpui_editor::{
        canvas::pin_literals::Literal,
        input::{Commit, TextInput},
    },
    graph::{Pin, Signal},
};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Entity, Subscription, div, prelude::*, px, rgb};

pub(super) struct Draft {
    kind: Literal,
    source: Option<String>,
    initial: String,
    input: Entity<TextInput>,
    _commit: Subscription,
    _cancel: Subscription,
    #[cfg(test)]
    bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
}

impl Draft {
    fn pending(&self, cx: &gpui::App) -> bool {
        let input = self.input.read(cx);
        input.argument_edited() || input.value() != self.initial
    }
}

fn same_editor(a: &Literal, b: &Literal) -> bool {
    a == b
        || matches!(
            (a, b),
            (Literal::Text(false), Literal::TextPattern)
                | (Literal::TextPattern, Literal::Text(false))
        )
}

fn initial(kind: &Literal, source: Option<&str>) -> (String, &'static str) {
    match source {
        Some(raw) => match kind.stored_text(raw) {
            Some(text) if text.is_empty() => (text, "Empty string"),
            Some(text) => (text, "Not set"),
            None => (
                String::new(),
                if kind.is_text() {
                    "Replace with text"
                } else {
                    "Replace value"
                },
            ),
        },
        None => (
            String::new(),
            if *kind == Literal::TextPattern {
                "Text (&str)"
            } else {
                "Not set"
            },
        ),
    }
}

impl Editor {
    #[cfg(test)]
    fn argument_type(&self, pin: Pin) -> String {
        let types = self.graph_pin_types();
        crate::gpui_editor::pin_display::PinViews::new(self, &types)
            .get(pin, false)
            .map_or_else(|| "?".into(), |view| view.type_text().into())
    }

    fn inline_argument(
        &mut self,
        pin: Pin,
        kind: Literal,
        source: Option<String>,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let (value, placeholder) = initial(&kind, source.as_deref());
        if let Some(field) = self.panel.arguments.get_mut(&pin) {
            if field.pending(cx) || (field.kind == kind && field.source == source) {
                return field.input.clone();
            }
            if field.kind.preserves_newlines() == kind.preserves_newlines() {
                field.kind = kind;
                field.source = source;
                field.initial.clone_from(&value);
                field.input.update(cx, |input, cx| {
                    input.reset_argument_value(value, placeholder, cx)
                });
                return field.input.clone();
            }
        }
        let input = cx.new(|cx| {
            TextInput::argument_field(value.clone(), kind.preserves_newlines(), placeholder, cx)
        });
        let commit = cx.subscribe(&input, move |e, input, event: &Commit, cx| {
            if e.panel
                .arguments
                .get(&pin)
                .is_none_or(|field| field.input != input)
            {
                return;
            }
            let result = if event.save_document {
                e.apply_argument(cx)
            } else {
                e.commit_inline_argument(pin, true, cx)
            };
            if result.is_ok() && event.save_document {
                e.save_current();
            }
            e.property_result(result, cx);
        });
        let cancel = cx.subscribe(&input, move |e, input, _: &crate::gpui_editor::input::CancelArgument, cx| {
            if e.panel.arguments.get(&pin).is_some_and(|field| field.input == input) {
                e.cancel_inline_argument(pin, cx);
            }
        });
        self.panel.arguments.insert(
            pin,
            Draft {
                kind,
                source,
                initial: value,
                input: input.clone(),
                _commit: commit,
                _cancel: cancel,
                #[cfg(test)]
                bounds: Default::default(),
            },
        );
        input
    }

    fn commit_inline_argument(
        &mut self,
        pin: Pin,
        explicit: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(field) = self.panel.arguments.get(&pin) else {
            return Ok(());
        };
        let text = field.input.read(cx).value().to_owned();
        let pending = field.pending(cx);
        let source = field.source.clone();
        let previous_kind = field.kind.clone();
        let empty_text = text.is_empty()
            && previous_kind.is_text()
            && (source.is_none()
                || (pending
                    && source
                        .as_deref()
                        .and_then(|raw| previous_kind.stored_text(raw))
                        .is_none()));
        if text == field.initial && !(empty_text && (explicit || pending)) {
            let (value, placeholder) = initial(&previous_kind, source.as_deref());
            field.input.update(cx, |input, cx| {
                input.reset_argument_value(value, placeholder, cx)
            });
            return Ok(());
        }
        let node = self.session.graph()
            .nodes
            .get(&pin.node)
            .context("This pin no longer exists")?;
        ensure!(
            node.default_at(pin.slot) == source.as_deref(),
            "The value changed; press Esc to restore it"
        );
        ensure!(
            !self.session.graph().links.iter().any(|link| link.to == pin),
            "This input is connected; disconnect it before editing"
        );
        let kind = self
            .literal_kind(pin)
            .filter(|kind| same_editor(kind, &previous_kind))
            .context("Input type changed or is still being resolved; retry or press Esc")?;
        self.change_literal(
            pin,
            (kind.is_text() || !text.is_empty()).then_some(text.as_str()),
        )?;
        self.sync_argument_field(pin, kind, cx);
        Ok(())
    }

    fn sync_argument_field(&mut self, pin: Pin, kind: Literal, cx: &mut Context<Self>) {
        let source = self.session.graph()
            .nodes
            .get(&pin.node)
            .and_then(|n| n.default_at(pin.slot))
            .map(str::to_owned);
        let (value, placeholder) = initial(&kind, source.as_deref());
        if let Some(field) = self.panel.arguments.get_mut(&pin) {
            field.kind = kind;
            field.source = source;
            field.initial.clone_from(&value);
            field.input.update(cx, |input, cx| {
                input.reset_argument_value(value, placeholder, cx)
            });
        }
    }

    fn cancel_inline_argument(&mut self, pin: Pin, cx: &mut Context<Self>) {
        if let Some(kind) = self.literal_kind(pin) {
            self.sync_argument_field(pin, kind, cx);
        } else {
            self.panel.arguments.remove(&pin);
        }
        cx.notify();
    }

    pub(in crate::gpui_editor) fn apply_argument(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let pending: Vec<_> = self
            .panel
            .arguments
            .iter()
            .filter_map(|(&pin, f)| f.pending(cx).then_some(pin))
            .collect();
        for pin in pending {
            self.commit_inline_argument(pin, false, cx)?;
        }
        Ok(())
    }

    fn clear_argument(&mut self, pin: Pin, cx: &mut Context<Self>) -> Result<()> {
        let kind = self
            .literal_kind(pin)
            .context("Wait for this input's type")?;
        self.change_literal(pin, None)?;
        self.sync_argument_field(pin, kind, cx);
        Ok(())
    }

    pub(super) fn argument_control(&mut self, pin: Pin, cx: &mut Context<Self>) -> gpui::Div {
        use crate::gpui_editor::canvas::Hint;
        let row = div().flex().flex_col().w_full().gap(px(3.)).min_w_0();
        if self.session.graph().links.iter().any(|link| link.to == pin) {
            return row.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::BODY))
                    .child("Connected"),
            );
        }
        let Some(node) = self.session.graph().nodes.get(&pin.node) else {
            return row;
        };
        if node
            .pin(pin.slot, false)
            .is_none_or(|(_, signal)| signal == Signal::Flow)
        {
            return row;
        }
        let source = node.default_at(pin.slot).map(str::to_owned);
        let resolved = self.literal_kind(pin);
        let saved_read_only = source.as_deref().filter(|raw| {
            resolved
                .as_ref()
                .and_then(|kind| kind.stored_text(raw))
                .is_none()
        });
        let row = if let Some(raw) = saved_read_only {
            let hint = format!("Saved value (read-only): {raw}");
            row.child(
                div()
                    .id(("argument-read-only", pin.slot))
                    .min_w_0()
                    .truncate()
                    .text_size(px(10.))
                    .text_color(rgb(theme::BODY))
                    .child(format!("Saved: {raw}"))
                    .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into()),
            )
        } else {
            row
        };
        // Keep an existing draft during type refresh. Its cached kind alone
        // is never enough to apply it.
        let Some(kind) = resolved.clone().or_else(|| {
            self.panel
                .arguments
                .get(&pin)
                .filter(|f| f.pending(cx) || f.input.read(cx).argument_focused())
                .map(|f| f.kind.clone())
        }) else {
            return row.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::BODY))
                    .child("Connect a typed value"),
            );
        };
        let mut line = div().flex().items_center().gap(px(3.)).w_full().min_w_0();
        match &kind {
            Literal::Boolean => {
                let checked = source.as_deref() == Some("true");
                line = line.child(checkbox(("argument-bool", pin.slot), checked).on_click(
                    cx.listener(move |e, _, _, cx| {
                        let result = (|| {
                            ensure!(
                                e.literal_kind(pin) == Some(Literal::Boolean),
                                "Input type changed"
                            );
                            let checked = e.session.graph()
                                .nodes
                                .get(&pin.node)
                                .and_then(|n| n.default_at(pin.slot))
                                == Some("true");
                            e.change_literal(pin, Some(if checked { "false" } else { "true" }))
                        })();
                        e.property_result(result, cx);
                    }),
                ));
            }
            Literal::Enum(options) => {
                let choices = options
                    .iter()
                    .map(|option| (option.clone(), option.clone()))
                    .collect();
                let current = source
                    .as_deref()
                    .filter(|raw| kind.stored_text(raw).is_some())
                    .unwrap_or("Choose value");
                line = line.child(div().flex_1().min_w_0().child(self.select_option(
                    ("argument-enum", pin.slot),
                    current,
                    choices,
                    cx,
                    move |e, value, _, cx| {
                        let result = (|| {
                            ensure!(
                                matches!(e.literal_kind(pin), Some(Literal::Enum(_))),
                                "Input type changed"
                            );
                            e.change_literal(pin, Some(&value))
                        })();
                        e.property_result(result, cx);
                    },
                )));
            }
            _ => {
                let input = self.inline_argument(pin, kind.clone(), source.clone(), cx);
                let wrapper = div().flex_1().min_w_0().child(input);
                #[cfg(test)]
                let wrapper = {
                    let bounds = self.panel.arguments[&pin].bounds.clone();
                    wrapper.on_children_prepainted(move |children, _, _| {
                        bounds.set(children.first().copied());
                    })
                };
                line = line.child(wrapper.id(("argument-input", pin.slot)));
            }
        }
        // Erasing a number/char unsets it. An empty string is still a value.
        if resolved.is_some()
            && saved_read_only.is_none()
            && source.is_some()
            && (kind.is_text() || matches!(kind, Literal::Boolean | Literal::Enum(_)))
        {
            line = line.child(
                action(("argument-clear", pin.slot), "×")
                    .w(px(23.))
                    .flex_shrink_0()
                    .tooltip(|_, cx| cx.new(|_| Hint("Unset default value".into())).into())
                    .on_click(cx.listener(move |e, _, _, cx| {
                        let result = e.clear_argument(pin, cx);
                        e.property_result(result, cx);
                    })),
            );
        }
        row.on_key_down(cx.listener(move |e, event: &gpui::KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                e.cancel_inline_argument(pin, cx);
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .child(line)
    }
}

#[cfg(all(test, windows))]
#[path = "details_argument_tests.rs"]
mod tests;
