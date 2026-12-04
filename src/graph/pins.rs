use std::borrow::Cow;

use anyhow::{Result, ensure};

use super::{Graph, Kind, Link, Node, NodeId, Operator, Signal};
use crate::rust_nodes::RustFunction;

impl Node {
    pub fn display_name(&self) -> Cow<'_, str> {
        if self.kind == Kind::RustLet
            && let Some(super::LocalBinding::Named { name, .. }) = &self.local_binding
        {
            return Cow::Owned(format!("Set · {name}"));
        }
        Cow::Borrowed(self.name())
    }

    pub fn name(&self) -> &str {
        if self.kind.has_syntax_pins()
            && let Some(syntax) = &self.syntax
        {
            return &syntax.title;
        }
        self.function.as_ref().map_or(self.kind.name(), |function| {
            function.path.rsplit("::").next().unwrap_or(&function.path)
        })
    }

    pub fn pin_count(&self, output: bool) -> usize {
        if output && self.kind == Kind::Start {
            return 1 + self.entry_inputs.len();
        }
        if !output
            && self.kind.has_syntax_pins()
            && let Some(syntax) = &self.syntax
        {
            return self.kind.inputs().len() + syntax.inputs.len();
        }
        if output && matches!(self.kind, Kind::RustMatch(_)) {
            return 1 + self.match_arms.len();
        }
        if self.has_json_fields(output) {
            return self.json_fields.len()
                + usize::from(self.kind == Kind::HttpAction(super::HttpAction::ReadJson));
        }
        match (&self.function, output) {
            (Some(function), false) => self.kind.inputs().len() + function.parameters.len(),
            (Some(function), true) if self.kind == Kind::RustCallExec => {
                1 + usize::from(function.returns != "()")
            }
            (_, false) => self.kind.inputs().len(),
            (_, true) => self.kind.outputs().len(),
        }
    }

    pub fn pin(&self, slot: usize, output: bool) -> Option<(&str, Signal)> {
        if !output && slot == 1 && !self.return_type.is_empty() {
            return Some((&self.return_type, rust_signal(&self.return_type)));
        }
        if !output
            && slot == 1
            && self.kind.inputs().get(slot).is_some()
            && let Some(super::LocalBinding::Named { rust_type, .. }) = &self.local_binding
            && !rust_type.is_empty()
        {
            return Some(("Value", rust_signal(rust_type)));
        }
        if output && let Some(input) = self.entry_input(slot) {
            return Some((&input.name, rust_signal(&input.rust_type)));
        }
        if output
            && self.kind == Kind::RustSyntax
            && slot == 0
            && let Some(ty) = self
                .syntax
                .as_ref()
                .and_then(|syntax| syntax.rust_type.as_deref())
        {
            return Some((ty, rust_signal(ty)));
        }
        if !output
            && self.kind.has_syntax_pins()
            && let Some(syntax) = &self.syntax
            && let Some(slot) = slot.checked_sub(self.kind.inputs().len())
        {
            return syntax.inputs.get(slot).map(|name| {
                let signal = if self.kind == Kind::VariableSet {
                    syntax
                        .rust_type
                        .as_deref()
                        .map_or(Signal::Value, rust_signal)
                } else {
                    syntax
                        .input_types
                        .get(slot)
                        .map_or(Signal::Value, |ty| rust_signal(ty))
                };
                (name.as_str(), signal)
            });
        }
        if output && matches!(self.kind, Kind::RustMatch(_)) && slot > 0 {
            return self
                .match_arms
                .get(slot - 1)
                .map(|arm| (arm.pattern.as_str(), Signal::Flow));
        }
        if self.has_json_fields(output) {
            let offset = usize::from(self.kind == Kind::HttpAction(super::HttpAction::ReadJson));
            if offset == 1 && slot == 0 {
                return Some(("Then", Signal::Flow));
            }
            return self
                .json_fields
                .get(slot.checked_sub(offset)?)
                .map(|field| (field.name.as_str(), field.kind.signal()));
        }
        if let Some(function) = &self.function {
            return if output {
                if self.kind == Kind::RustCallExec && slot == 0 {
                    Some(("Then", Signal::Flow))
                } else if slot == usize::from(self.kind == Kind::RustCallExec)
                    && (self.kind == Kind::RustCall || function.returns != "()")
                {
                    Some((function.returns.as_str(), rust_signal(&function.returns)))
                } else {
                    None
                }
            } else {
                input_at(self.kind, Some(function), slot).map(|input| (input.name, input.signal))
            };
        }
        if output {
            self.kind.outputs().get(slot).copied()
        } else {
            self.kind.inputs().get(slot).copied()
        }
    }
}

fn rust_signal(ty: &str) -> Signal {
    match ty {
        "bool" => Signal::Bool,
        "i64" => Signal::Int,
        "f64" => Signal::Float,
        "& str" | "&str" => Signal::Text,
        "serde_json :: Value" | "serde_json::Value" => Signal::Json,
        _ => Signal::Rust,
    }
}

impl Graph {
    pub fn set_operator(&mut self, id: NodeId, operator: Operator) -> Result<()> {
        use anyhow::Context;
        let node = self.nodes.get_mut(&id).context("Missing operator node")?;
        let Kind::Operator(previous) = node.kind else {
            anyhow::bail!("Selected node is not an operator");
        };
        ensure!(
            previous.is_unary() == operator.is_unary(),
            "Operator arity must stay the same"
        );
        node.kind = Kind::Operator(operator);
        let result = self
            .links
            .iter()
            .filter(|link| link.from.node == id || link.to.node == id)
            .try_for_each(|&link| self.check_link(link).map(|_| ()));
        if result.is_err()
            && let Some(node) = self.nodes.get_mut(&id)
        {
            node.kind = Kind::Operator(previous);
        }
        result
    }
    pub(super) fn check_saved_link(&self, link: Link) -> Result<Signal> {
        let (output, input) = self.link_types(link)?;
        ensure!(
            output.signal.connects_to(input.signal),
            "Incompatible pin types"
        );
        Ok(output.signal)
    }

    pub fn check_link(&self, link: Link) -> Result<Signal> {
        self.check_link_with_hint(link, None)
    }

    pub(super) fn check_link_with_hint(
        &self,
        link: Link,
        inferred: Option<&str>,
    ) -> Result<Signal> {
        let (output, input) = self.link_types(link)?;
        let output = output.with_inferred_type(inferred);
        ensure!(
            output.accepts(input),
            "Incompatible pins: {} to {}",
            output.label,
            input.ty.unwrap_or(input.name)
        );
        Ok(output.signal)
    }

    fn link_types(&self, link: Link) -> Result<(OutputType<'_>, InputType<'_>)> {
        let output = self
            .nodes
            .get(&link.from.node)
            .and_then(|node| OutputType::from_node(node, link.from.slot));
        let input = self
            .nodes
            .get(&link.to.node)
            .and_then(|node| input_on_node(node, link.to.slot));
        let (Some(mut output), Some(input)) = (output, input) else {
            anyhow::bail!("Connection references a missing pin");
        };
        if link.to.slot == 1
            && self
                .nodes
                .get(&link.to.node)
                .is_some_and(|node| !node.return_type.is_empty())
            && output.parsed.is_none()
            && primitive_number(output.label)
            && input.ty.is_some_and(primitive_number)
        {
            output.parsed = syn::parse_str(output.label).ok();
        }
        Ok((output, input))
    }
}

fn primitive_number(ty: &str) -> bool {
    matches!(
        ty,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
    )
}

impl Signal {
    const fn connects_to(self, target: Self) -> bool {
        match (self, target) {
            (Self::Flow, Self::Flow) => true,
            (Self::Flow, _) | (_, Self::Flow) => false,
            (Self::Router, Self::Router)
            | (Self::Route, Self::Route)
            | (Self::Listener, Self::Listener) => true,
            (Self::Router | Self::Route | Self::Listener, _)
            | (_, Self::Router | Self::Route | Self::Listener) => false,
            (Self::Text | Self::Json | Self::Rust, Self::JsonInput) => true,
            (_, Self::JsonInput) => false,
            (_, Self::Value | Self::Rust) | (Self::Rust, _) => true,
            (Self::Int, Self::Int)
            | (Self::Float, Self::Float)
            | (Self::Text, Self::Text)
            | (Self::Bool, Self::Bool)
            | (Self::Json, Self::Json) => true,
            _ => false,
        }
    }

    const fn rust_type(self) -> Option<&'static str> {
        match self {
            Self::Int => Some("i64"),
            Self::Float => Some("f64"),
            Self::Text => Some("&str"),
            Self::Bool => Some("bool"),
            Self::Json => Some("serde_json::Value"),
            Self::Flow
            | Self::Rust
            | Self::Value
            | Self::Router
            | Self::Route
            | Self::Listener
            | Self::JsonInput => None,
        }
    }
}

pub struct OutputType<'a> {
    pub label: &'a str,
    signal: Signal,
    parsed: Option<syn::Type>,
}

impl<'a> OutputType<'a> {
    pub fn with_inferred_type(mut self, hint: Option<&'a str>) -> Self {
        if self.parsed.is_none()
            && self.signal == Signal::Rust
            && let Some(ty) = hint
            && let Ok(parsed) = syn::parse_str::<syn::Type>(ty).or_else(|err| {
                if ty.contains("{unknown}") {
                    syn::parse_str(&ty.replace("{unknown}", "_"))
                } else {
                    Err(err)
                }
            })
        {
            self.label = ty;
            self.parsed = Some(parsed);
            self.signal = rust_signal(ty);
        }
        self
    }

    pub fn from_node(node: &'a Node, slot: usize) -> Option<Self> {
        let (label, signal) = node.pin(slot, true)?;
        if signal == Signal::Flow {
            return Some(Self {
                label,
                signal,
                parsed: None,
            });
        }
        let ty = node
            .entry_input(slot)
            .map(|input| input.rust_type.as_str())
            .filter(|ty| !ty.is_empty())
            .or_else(|| {
                node.function
                    .as_ref()
                    .map(|function| function.returns.as_str())
            })
            .or_else(|| node.syntax.as_ref()?.rust_type.as_deref())
            .or_else(|| match (node.kind, slot) {
                (
                    Kind::JsonOp(
                        super::JsonOp::Encode
                        | super::JsonOp::Pretty
                        | super::JsonOp::Get(super::JsonFieldType::Text)
                        | super::JsonOp::As(super::JsonFieldType::Text),
                    ),
                    0,
                ) => Some("String"),
                _ => signal.rust_type(),
            })
            .or_else(|| matches!(node.kind, Kind::Variant(_) | Kind::Unit).then_some(label));
        let parsed = if node.entry_input(slot).is_some() && signal == Signal::Rust {
            // A parameter's syntax may name a type alias whose definition lives in another file.
            None
        } else {
            ty.and_then(|ty| syn::parse_str(ty).ok())
        };
        Some(Self {
            label: ty.unwrap_or(label),
            signal,
            parsed,
        })
    }

    pub fn input_slot<'b>(
        &self,
        kind: Kind,
        function: Option<&'b RustFunction>,
    ) -> Option<(usize, &'b str)> {
        let count = kind.inputs().len() + function.map_or(0, |function| function.parameters.len());
        (0..count).find_map(|slot| {
            let input = input_at(kind, function, slot)?;
            self.accepts(input).then_some((slot, input.name))
        })
    }

    pub fn input_on<'b>(&self, node: &'b Node) -> Option<(usize, &'b str)> {
        (0..node.pin_count(false)).find_map(|slot| {
            let input = input_on_node(node, slot)?;
            self.accepts(input).then_some((slot, input.name))
        })
    }

    fn accepts(&self, target: InputType<'_>) -> bool {
        if target.ty == Some("impl AsRef<str>") {
            if self.signal == Signal::Text {
                return true;
            }
            if self.signal != Signal::Rust {
                return false;
            }
            return self.parsed.as_ref().is_none_or(|ty| matches!(ty, syn::Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "String")));
        }
        if !self.signal.connects_to(target.signal) {
            return false;
        }
        let Some(source) = &self.parsed else {
            return true;
        };
        let Some(target_type) = target
            .ty
            .and_then(|ty| syn::parse_str::<syn::Type>(ty).ok())
        else {
            return true;
        };
        let source = if target.receiver {
            let mut source = source;
            while let syn::Type::Reference(reference) = source {
                source = &reference.elem;
            }
            source
        } else {
            source
        };
        super::types::compatible(source, &target_type, target.receiver)
    }
}

#[derive(Clone, Copy)]
struct InputType<'a> {
    name: &'a str,
    signal: Signal,
    ty: Option<&'a str>,
    receiver: bool,
}

fn input_on_node(node: &Node, slot: usize) -> Option<InputType<'_>> {
    if !node.return_type.is_empty()
        || node.has_json_fields(false)
        || node.syntax.is_some()
        || node.local_binding.is_some()
    {
        let (name, signal) = node.pin(slot, false)?;
        Some(InputType {
            name,
            signal,
            ty: if slot == 1 && !node.return_type.is_empty() {
                Some(&node.return_type)
            } else if node.kind == Kind::VariableSet && slot == 1 {
                node.syntax.as_ref()?.rust_type.as_deref()
            } else if let Some(ty) = slot
                .checked_sub(node.kind.inputs().len())
                .and_then(|i| node.syntax.as_ref()?.input_types.get(i))
            {
                Some(ty.as_str())
            } else if slot == 1
                && let Some(super::LocalBinding::Named { rust_type, .. }) = &node.local_binding
            {
                (!rust_type.is_empty()).then_some(rust_type.as_str())
            } else {
                if node.has_json_fields(false) && signal == Signal::Text {
                    Some("impl AsRef<str>")
                } else {
                    signal.rust_type()
                }
            },
            receiver: false,
        })
    } else {
        input_at(node.kind, node.function.as_ref(), slot)
    }
}

fn input_at(kind: Kind, function: Option<&RustFunction>, slot: usize) -> Option<InputType<'_>> {
    if let Some(&(name, signal)) = kind.inputs().get(slot) {
        return Some(InputType {
            name,
            signal,
            ty: if matches!(
                kind,
                Kind::JsonOp(_) | Kind::HttpAction(super::HttpAction::ReadJson)
            ) && signal == Signal::Text
            {
                Some("impl AsRef<str>")
            } else {
                signal.rust_type()
            },
            receiver: false,
        });
    }
    if let Some(function) = function {
        let param = function.parameters.get(slot - kind.inputs().len())?;
        if param.name == "self" {
            return Some(InputType {
                name: "self",
                signal: Signal::Rust,
                ty: function.path.rsplit_once("::").map(|(owner, _)| owner),
                receiver: true,
            });
        }
        return Some(InputType {
            name: &param.name,
            signal: rust_signal(&param.rust_type),
            ty: Some(&param.rust_type),
            receiver: false,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use anyhow::Context;

    use super::*;

    #[test]
    fn picker_respects_execution_and_finds_later_rust_arguments() -> Result<()> {
        let graph = Graph::demo();
        let integer = graph
            .nodes
            .get(&super::super::NodeId(1))
            .context("Missing integer")?;
        let output = OutputType::from_node(integer, 0).context("Missing integer output")?;
        let module = crate::rust_nodes::import(
            "offset.rs".into(),
            "fn offset(label: &str, delta: i64) {} fn unsigned(n: u64) {}",
            0,
        )?;
        let offset = module.functions.first().context("Missing function")?;
        let unsigned = module
            .functions
            .get(1)
            .context("Missing unsigned function")?;
        assert_eq!(
            output.input_slot(Kind::RustCall, Some(offset)),
            Some((1, "delta"))
        );
        assert_eq!(output.input_slot(Kind::RustCall, Some(unsigned)), None);
        assert_eq!(output.input_slot(Kind::Print, None), Some((1, "Value")));
        assert_eq!(output.input_slot(Kind::Branch, None), None);

        let start = graph
            .nodes
            .get(&super::super::NodeId(0))
            .context("Missing start")?;
        let exec = OutputType::from_node(start, 0).context("Missing execution output")?;
        assert_eq!(exec.input_slot(Kind::Print, None), Some((0, "Exec")));
        assert_eq!(exec.input_slot(Kind::RustCall, Some(offset)), None);
        assert_eq!(
            exec.input_slot(Kind::RustCallExec, Some(offset)),
            Some((0, "Exec"))
        );
        assert_eq!(
            output.input_slot(Kind::RustCallExec, Some(offset)),
            Some((2, "delta"))
        );
        Ok(())
    }

    #[test]
    fn incompatible_connection_preserves_the_existing_wire() -> Result<()> {
        use super::super::{NodeId, Pin};

        let mut graph = Graph::demo();
        let module = crate::rust_nodes::import(
            "pins.rs".into(),
            r"
            fn source() -> Option<i64> { Some(42) }
            fn target(value: Option<String>) {}
        ",
            0,
        )?;
        let mut functions = module.functions.into_iter();
        let from = graph.add(Kind::RustCall, [0.0, 0.0])?;
        let to = graph.add(Kind::RustCall, [0.0, 0.0])?;
        graph
            .nodes
            .get_mut(&from)
            .context("Missing source")?
            .function = functions.next();
        graph.nodes.get_mut(&to).context("Missing target")?.function = functions.next();

        let original = graph.links.clone();
        for (from, to) in [
            (
                Pin {
                    node: from,
                    slot: 0,
                },
                Pin { node: to, slot: 0 },
            ),
            (
                Pin {
                    node: from,
                    slot: 0,
                },
                Pin {
                    node: NodeId(3),
                    slot: 0,
                },
            ),
        ] {
            assert!(graph.connect(Link { from, to }).is_err());
            assert_eq!(graph.links, original);
        }
        Ok(())
    }
}
