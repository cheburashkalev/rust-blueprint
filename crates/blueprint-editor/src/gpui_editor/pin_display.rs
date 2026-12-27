use super::{Editor, pin_palette::{self, Tone}};
use crate::graph::{CollectionShape, InferredPins, Node, NodeId, Pin, Signal};
use std::{borrow::Cow, cell::OnceCell, collections::BTreeMap};

#[path = "pin_borrow.rs"]
mod borrow;
pub(super) use borrow::MutableBorrow;

#[cfg(all(test, windows))]
#[path = "add_pin_tint_tests.rs"]
pub(super) mod add_pin_tint_tests;
pub(super) struct PinView<'a> {
    pub(super) name: &'a str,
    pub(super) signal: Signal,
    ty: Option<Cow<'a, str>>,
    pub(super) tone: Option<Tone>,
    pub(super) mutable_borrow: Option<MutableBorrow>,
}

impl<'a> PinView<'a> {
    pub(super) fn new(
        node: &'a Node,
        slot: usize,
        output: bool,
        hint: Option<&'a str>,
    ) -> Option<Self> {
        let (name, signal) = node.pin(slot, output)?;
        let ty = (signal != Signal::Flow)
            .then(|| {
                hint.or_else(|| node.pin_declared_type(slot, output))
                    .map(str::trim)
                    .filter(|ty| !ty.is_empty() && *ty != "_" && *ty != "{unknown}")
            })
            .flatten()
            .map(Cow::Borrowed);
        let tone = ty.as_deref().and_then(|raw| pin_palette::tone(raw, Default::default()));
        let receiver = node.function.as_ref().filter(|f| {
            f.method && !output && slot == node.kind.inputs().len()
        });
        let declared = node.pin_declared_type(slot, output);
        let mutable_borrow = if signal == Signal::Flow {
            None
        } else if let Some(method) = receiver {
            method.parameters.first()
                .filter(|parameter| parameter.name == "self")
                .and_then(|parameter| borrow::receiver_borrow(&parameter.rust_type))
        } else if declared.is_some_and(borrow::explicit_not_mutable) {
            None
        } else {
            declared.and_then(borrow::direct_borrow)
                .or_else(|| ty.as_deref().and_then(borrow::direct_borrow))
        };
        Some(Self { name, signal, ty, tone, mutable_borrow })
    }

    pub(super) fn data_type(&self) -> Option<&str> {
        self.ty.as_deref()
    }

    pub(super) fn type_text(&self) -> &str {
        self.data_type().unwrap_or(match self.signal {
            Signal::Flow => "Flow",
            Signal::JsonInput => "JSON value or text",
            Signal::Router => "HTTP router",
            Signal::Route => "HTTP route",
            Signal::Listener => "HTTP listener",
            _ => "?",
        })
    }

    pub(super) fn main_canvas_label(&self, inline: bool, type_tint: Option<u32>) -> (&str, Option<u32>) {
        if self.signal == Signal::Flow {
            (self.name, None)
        } else if inline {
            // The argument name replaces the type as the row's primary label.
            (self.name, type_tint)
        } else {
            (self.type_text(), type_tint)
        }
    }

    pub(super) fn caption(&self) -> Option<&str> {
        (self.signal != Signal::Flow && !self.name.is_empty() && self.name != self.type_text())
            .then_some(self.name)
    }

    pub(super) fn compact(&self) -> String {
        if self.signal == Signal::Flow {
            return if self.name.is_empty() {
                "Flow"
            } else {
                self.name
            }
            .into();
        }
        self.caption().map_or_else(
            || self.type_text().into(),
            |name| format!("{name}: {}", self.type_text()),
        )
    }

    pub(super) fn tooltip(&self) -> String {
        if self.type_text() == "?" {
            if self.name.is_empty() {
                "Type undetermined".into()
            } else {
                format!("{} · Type undetermined", self.name)
            }
        } else {
            self.compact()
        }
    }
}

pub(super) struct PinViews<'a> {
    editor: &'a Editor,
    inferred: &'a InferredPins,
    incoming: OnceCell<BTreeMap<Pin, Pin>>,
}

impl<'a> PinViews<'a> {
    pub(super) fn new(editor: &'a Editor, inferred: &'a InferredPins) -> Self {
        Self {
            editor,
            inferred,
            incoming: OnceCell::new(),
        }
    }

    /// Text tint for an Add pin control follows the *new input*, not the
    /// container icon. Do not extrapolate from a tuple's or a map's slots.
    pub(super) fn add_pin_tint(&self, id: NodeId) -> Option<u32> {
        let node = self.editor.session.graph().nodes.get(&id)?;
        let syntax = node.syntax.as_ref()?;
        syntax.variadic.as_ref()?;
        let shape = node.collection_shape()?;
        if !matches!(shape, CollectionShape::Vec | CollectionShape::Array | CollectionShape::Set) {
            return None;
        }
        let input = |index| self.get(Pin { node: id, slot: node.kind.inputs().len() + index }, false);
        let tone = if syntax.inputs.is_empty() {
            let output = Pin { node: id, slot: 0 };
            let exact = self.inferred.label(output, true).or_else(|| node.pin_declared_type(0, true));
            exact
                .and_then(|ty| shape.homogeneous_element_type(ty))
                .and_then(|element| pin_palette::tone(&element, Default::default()))
                // A resolved Vec or structural array palette already derives
                // the element hue, including short Vec verified by analysis.
                .or_else(|| {
                    self.get(output, true)?.tone.filter(|tone| tone.collection)
                })?
        } else {
            let first = input(0)?;
            let ty = first.data_type()?;
            let tone = first.tone?;
            (1..syntax.inputs.len()).all(|index| {
                input(index).is_some_and(|other| {
                    other.tone == Some(tone) && other.data_type().is_some_and(|other_type| {
                        ty.chars().filter(|ch| !ch.is_whitespace())
                            .eq(other_type.chars().filter(|ch| !ch.is_whitespace()))
                    })
                })
            }).then_some(tone)?
        };
        Some(match tone.rgb {
            // The raw pin hues for bool and String do not meet text contrast
            // on hover/focus backgrounds. Reuse their readable palette shades.
            pin_palette::BOOLEAN | pin_palette::STRING => tone.label_rgb(true),
            _ => tone.rgb,
        })
    }

    fn source(&self, pin: Pin) -> Option<Pin> {
        self.incoming
            .get_or_init(|| {
                self.editor.session.graph()
                    .links
                    .iter()
                    .map(|link| (link.to, link.from))
                    .collect()
            })
            .get(&pin)
            .copied()
    }

    pub(super) fn get(&self, pin: Pin, output: bool) -> Option<PinView<'a>> {
        let node = self.editor.session.graph().nodes.get(&pin.node)?;
        let hint = self.inferred.label(pin, output);
        let mut view = PinView::new(node, pin.slot, output, hint)?;
        if view.mutable_borrow.is_none()
            && view.signal != Signal::Flow
            && let Some(declared) = node.pin_declared_type(pin.slot, output)
        {
            view.mutable_borrow = borrow::alias_borrow(self.editor, node, pin, output, declared);
        }
        let mut nominal = self.editor.pin_nominal(pin, output);
        if output && pin.slot == 0 {
            nominal.string |= node.empty_string_card_source().is_some()
                || matches!(node.kind, crate::graph::Kind::JsonOp(
                    crate::graph::JsonOp::Encode | crate::graph::JsonOp::Pretty
                    | crate::graph::JsonOp::Get(crate::graph::JsonFieldType::Text)
                    | crate::graph::JsonOp::As(crate::graph::JsonFieldType::Text)
                ));
            nominal.vec |= view.data_type().is_some_and(pin_palette::needs_definition)
                && node.collection_shape() == Some(crate::graph::CollectionShape::Vec);
        }
        if output
            && node.pin_declared_type(pin.slot, output).is_none()
            && pin.slot == 0
            && node
                .syntax
                .as_ref()
                .is_some_and(|s| s.title.starts_with("Field · "))
            && let Some(receiver) = self.source(pin)
            && let Some(ty) = self.editor.field_pin_type(pin, receiver, self.inferred)
        {
            view.tone = pin_palette::tone(&ty, nominal);
            view.mutable_borrow = borrow::direct_borrow(&ty);
            view.ty = Some(Cow::Owned(self.editor.display_pin_type(&ty).unwrap_or(ty)));
        } else if !output && hint.is_none()
            && (view.type_text() == "?" || node.function.as_ref().is_some_and(|function| {
                function.method && pin.slot == node.kind.inputs().len()
            }))
            && let Some(source) = self.source(pin).and_then(|pin| self.get(pin, true))
            && let Some(ty) = source.ty
        {
            view.ty = Some(ty);
            view.tone = source.tone;
        } else if let Some(raw) = view.data_type() {
            let displayed = self.editor.display_pin_type(raw);
            let tone = pin_palette::tone(raw, nominal);
            view.tone = tone.or(view.tone);
            if let Some(ty) = displayed {
                view.ty = Some(Cow::Owned(ty));
            }
        }
        if !output && view.tone.is_none() && node.pin_declared_type(pin.slot, false).is_none()
            && let Some(source) = self.source(pin).and_then(|pin| self.get(pin, true))
            && view.data_type() == source.data_type()
        {
            view.tone = source.tone;
        }
        Some(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{EntryInput, Graph, Kind, Link, NODE_TEMPLATES, NodeId};
    use anyhow::{Context as _, Result};

    #[test]
    fn unresolved_pins_do_not_invent_type_names() -> Result<()> {
        let select = Node::new(Kind::Select);
        let row = PinView::new(&select, 0, true, None).context("Select output")?;
        assert_eq!(row.type_text(), "T");
        let node = Node::new(Kind::Print);
        let row = PinView::new(&node, 1, false, None).context("Print value")?;
        assert_eq!(row.type_text(), "?");
        assert_eq!(row.tooltip(), "Value · Type undetermined");
        assert_eq!(row.caption(), Some("Value"));
        let flow = PinView::new(&node, 0, false, None).context("exec input")?;
        assert_eq!(flow.compact(), "Exec");
        assert_eq!(flow.type_text(), "Flow");
        let unknown_result = Node::new(Kind::Operator(crate::graph::Operator::Add));
        let out = PinView::new(&unknown_result, 0, true, None).context("operator result")?;
        assert_eq!(out.name, "Result");
        assert_eq!(out.type_text(), "?");
        assert_eq!(out.tooltip(), "Result · Type undetermined");
        let condition = PinView::new(&select, 0, false, None).context("Select condition")?;
        assert_eq!(condition.type_text(), "bool");
        Ok(())
    }

    #[test]
    fn inline_argument_name_uses_the_same_tint_as_the_type_at_compact_zoom() -> Result<()> {
        use crate::rust_nodes::{Parameter, RustFunction};

        let mut call = Node::new(Kind::RustFunctionResult);
        call.function = Some(RustFunction {
            path: "std::time::Duration::from_millis".into(),
            parameters: vec![Parameter { name: "millis".into(), rust_type: "u64".into(), value: "300".into() }],
            returns: "Duration".into(),
            method: false,
            docs: Default::default(),
        });
        let input = PinView::new(&call, 0, false, None).context("millis input")?;
        let tone = input.tone.context("u64 color")?;
        assert_eq!(tone.rgb, pin_palette::INTEGER);
        for hovered in [false, true] {
            let tint = Some(tone.label_rgb(hovered));
            assert_eq!(input.main_canvas_label(true, tint), ("millis", tint));
            assert_eq!(input.main_canvas_label(false, tint), ("u64", tint));
        }
        assert_eq!(input.caption(), Some("millis"));
        assert_eq!(call.default_at(0), Some("300"));
        let out = PinView::new(&call, 0, true, None).context("Duration output")?;
        assert!(out.tone.is_none());
        assert_eq!(out.main_canvas_label(false, None), ("Duration", None));

        let function = call.function.as_mut().context("library call")?;
        function.path = "self::outside_axis".into();
        function.parameters = vec![
            Parameter { name: "value".into(), rust_type: "i64".into(), value: String::new() },
            Parameter { name: "limit".into(), rust_type: "i64".into(), value: "20".into() },
        ];
        function.returns = "bool".into();
        let value = PinView::new(&call, 0, false, None).context("wired i64")?;
        let limit = PinView::new(&call, 1, false, None).context("inline i64")?;
        let tone = value.tone.context("value color")?;
        assert_eq!(tone.rgb, pin_palette::INTEGER);
        assert_eq!(limit.tone, Some(tone));
        let tint = Some(tone.label_rgb(false));
        assert_eq!(value.main_canvas_label(false, tint), ("i64", tint));
        assert_eq!(value.caption(), Some("value"));
        assert_eq!(limit.main_canvas_label(true, tint), ("limit", tint));
        assert_eq!(limit.main_canvas_label(false, tint), ("i64", tint));
        let out = PinView::new(&call, 0, true, None).context("bool output")?;
        assert_eq!(out.tone.map(|t| t.rgb), Some(pin_palette::BOOLEAN));
        assert_eq!(call.default_at(1), Some("20"));
        Ok(())
    }

    #[test]
    fn declared_reference_generic_and_unit_live_with_their_pin_names() -> Result<()> {
        let mut node = Node::new(Kind::Start);
        node.entry_inputs = [
            ("items", "&mut Vec<i64>"),
            ("empty", "()"),
            ("Rust", "Rust"),
        ]
        .into_iter()
        .map(|(name, ty)| EntryInput {
            name: name.into(),
            rust_type: ty.into(),
        })
        .collect();
        for (slot, (name, ty)) in [
            ("items", "&mut Vec<i64>"),
            ("empty", "()"),
            ("Rust", "Rust"),
        ]
        .into_iter()
        .enumerate()
        {
            let row = PinView::new(&node, slot + 1, true, None).context("entry output")?;
            assert_eq!(row.name, name);
            assert_eq!(row.type_text(), ty);
        }
        let mut node = Node::new(Kind::RustAction(crate::graph::RustAction::Return(true)));
        node.return_type = "Result<T, E>".into();
        let row = PinView::new(&node, 1, false, None).context("typed return input")?;
        assert_eq!(row.type_text(), "Result<T, E>");
        let partial = NODE_TEMPLATES
            .as_ref()
            .context("templates")?
            .iter()
            .find(|template| template.label == "Vec · Get")
            .context("Vec · Get")?;
        assert_eq!(
            PinView::new(&partial.node, 0, true, None)
                .context("Vec output")?
                .type_text(),
            "Option<&_>"
        );
        Ok(())
    }

    #[test]
    fn select_pins_reflect_inference_then_restore_the_type_variable() -> Result<()> {
        let mut graph = Graph::empty();
        let id = graph.place(Node::new(Kind::Select), [0., 0.])?;
        let n = graph.place(Node::new(Kind::Integer), [0., 0.])?;
        let from = Pin { node: n, slot: 0 };
        let to = Pin { node: id, slot: 1 };
        let render = |g: &Graph, id: NodeId, slot, output| -> Result<String> {
            let inferred = g.inferred_pins()?;
            Ok(PinView::new(
                &g.nodes[&id],
                slot,
                output,
                inferred.label(Pin { node: id, slot }, output),
            )
            .context("Select pin")?
            .type_text()
            .into())
        };
        assert_eq!(render(&graph, id, 1, false)?, "T");
        assert_eq!(render(&graph, id, 0, true)?, "T");
        graph.connect(Link { from, to })?;
        assert_eq!(render(&graph, id, 2, false)?, "i64");
        assert_eq!(render(&graph, id, 0, true)?, "i64");
        graph.links.clear();
        assert_eq!(render(&graph, id, 1, false)?, "T");
        assert_eq!(render(&graph, id, 0, true)?, "T");
        Ok(())
    }
}
