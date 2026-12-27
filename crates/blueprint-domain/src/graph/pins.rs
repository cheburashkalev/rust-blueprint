use std::borrow::Cow;

use anyhow::{Result, ensure};

use super::{Graph, Kind, Link, Node, NodeId, Operator, Pin, Signal};
use crate::rust_nodes::RustFunction;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinFit {
    Direct,
    Unknown,
    NumericAdapter,
    Forbidden,
}

impl PinFit {
    fn can_wire(self) -> bool {
        matches!(self, Self::Direct | Self::Unknown)
    }
}

impl Node {
    pub(super) fn shift_defaults(&mut self, at: usize, inserting: bool) {
        self.input_defaults = std::mem::take(&mut self.input_defaults)
            .into_iter()
            .filter_map(|(slot, text)| {
                if slot < at {
                    Some((slot, text))
                } else if inserting {
                    Some((slot + 1, text))
                } else if slot == at {
                    None
                } else {
                    Some((slot - 1, text))
                }
            })
            .collect();
    }
    pub fn input_type(&self, slot: usize) -> Option<&str> {
        let input = input_on_node(self, slot)?;
        if input.receiver
            || input.signal == Signal::Flow
            || (input.name == "Target" && self.syntax.is_some())
        {
            return None;
        }
        input
            .ty
            .filter(|ty| !ty.is_empty())
            .or_else(|| input.signal.rust_type())
    }

    /// Types for display, not compatibility: a pin name is not evidence of a type.
    pub fn pin_declared_type(&self, slot: usize, output: bool) -> Option<&str> {
        let (label, signal) = self.pin(slot, output)?;
        if signal == Signal::Flow {
            return None;
        }
        if self.kind == Kind::Select && (output || slot != 0) {
            return Some("T");
        }
        if output {
            if self.kind == Kind::BreakStruct {
                return self.struct_fields.get(slot).map(|field| field.rust_type.as_str());
            }
            self.output_type_label(slot, label, signal)
        } else {
            let input = input_on_node(self, slot)?;
            let receiver = self.function.as_ref()
                .and_then(|f| f.parameters.get(slot.checked_sub(self.kind.inputs().len())?))
                .filter(|p| p.name == "self")
                .map(|p| p.rust_type.as_str()).filter(|ty| !ty.is_empty());
            receiver.or(input.ty).filter(|ty| !ty.is_empty()).or_else(|| signal.rust_type())
        }
    }

    fn output_type_label<'a>(&'a self, slot: usize, label: &'a str, signal: Signal) -> Option<&'a str> {
        self
            .entry_input(slot)
            .map(|input| input.rust_type.as_str())
            .filter(|ty| !ty.is_empty())
            .or_else(|| {
                self.function
                    .as_ref()
                    .map(|function| function.returns.as_str())
            })
            .or_else(|| self.syntax.as_ref()?.rust_type.as_deref())
            .or_else(|| match (self.kind, slot) {
                (
                    Kind::JsonOp(
                        super::JsonOp::Encode
                        | super::JsonOp::Pretty
                        | super::JsonOp::Get(super::JsonFieldType::Text)
                        | super::JsonOp::As(super::JsonFieldType::Text),
                    ),
                    0,
                ) => Some("String"),
                _ => literal_type(self).or_else(|| signal.rust_type()),
            })
            .or_else(|| matches!(self.kind, Kind::Variant(_) | Kind::Unit).then_some(label))
    }

    pub fn default_at(&self, slot: usize) -> Option<&str> {
        if let Some(arg) = self.function.as_ref().and_then(|f| {
            f.parameters
                .get(slot.checked_sub(self.kind.inputs().len())?)
        }) {
            return (!arg.value.is_empty()).then_some(arg.value.as_str());
        }
        self.input_defaults.get(&slot).map(String::as_str)
    }

    pub fn set_default(&mut self, slot: usize, value: Option<String>) -> Result<()> {
        ensure!(
            self.pin(slot, false)
                .is_some_and(|(_, s)| s != Signal::Flow),
            "Missing value pin"
        );
        ensure!(
            self.pin(slot, false)
                .is_none_or(|(name, _)| name != "Target" || self.syntax.is_none()),
            "A field target requires a receiver"
        );
        if let Some(text) = &value {
            crate::rust_nodes::validate_expression(text)?;
        }
        if let Some(arg) = self.function.as_mut().and_then(|f| {
            f.parameters
                .get_mut(slot.checked_sub(self.kind.inputs().len())?)
        }) {
            ensure!(arg.name != "self", "Cannot replace the receiver");
            arg.value = value.unwrap_or_default();
        } else if let Some(text) = value {
            self.input_defaults.insert(slot, text);
        } else {
            self.input_defaults.remove(&slot);
        }
        Ok(())
    }

    pub fn display_name(&self) -> Cow<'_, str> {
        if matches!(self.kind, Kind::BreakStruct | Kind::SetMembers) && !self.value.is_empty() {
            return Cow::Owned(format!("{} · {}", self.kind.name(), self.value));
        }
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

    // Keep existing flow indices stable. Only expose unambiguous template bindings.
    pub fn result_binding(&self, slot: usize) -> Option<&'static str> {
        if !matches!(self.kind, Kind::RustMatch(_)) || self.match_arms.len() != 2 {
            return None;
        }
        let first = self.match_arms[0].pattern.trim();
        let second = self.match_arms[1].pattern.trim();
        match (first, second, slot) {
            ("Ok(value)", "Err(error)", 3) | ("Err(error)", "Ok(value)", 4) => Some("value"),
            ("Ok(value)", "Err(error)", 4) | ("Err(error)", "Ok(value)", 3) => Some("error"),
            _ => None,
        }
    }

    pub fn option_arm(&self) -> Option<usize> {
        if !matches!(self.kind, Kind::RustMatch(_)) || self.match_arms.len() != 2 {
            return None;
        }
        match (self.match_arms[0].pattern.trim(), self.match_arms[1].pattern.trim()) {
            ("Some(value)", "None") => Some(1),
            ("None", "Some(value)") => Some(2),
            _ => None,
        }
    }

    /// Name and owning execution-arm slot of an exposed match payload.
    pub fn payload(&self, slot: usize) -> Option<(&'static str, usize)> {
        if let Some(name) = self.result_binding(slot) {
            Some((name, slot - 2))
        } else if slot == 3 {
            self.option_arm().map(|arm| ("value", arm))
        } else {
            None
        }
    }

    pub fn pin_count(&self, output: bool) -> usize {
        if output && self.break_terminal && matches!(self.kind, Kind::RustAction(super::RustAction::Break(_))) {
            return 0;
        }
        if self.kind == Kind::BreakStruct {
            return if output { self.struct_fields.len() } else { 1 };
        }
        if self.kind == Kind::SetMembers && !output {
            return 2 + self.struct_fields.len();
        }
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
            return 1 + self.match_arms.len() + if self.result_binding(3).is_some() { 2 } else { usize::from(self.option_arm().is_some()) };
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
        if output && self.break_terminal && matches!(self.kind, Kind::RustAction(super::RustAction::Break(_))) {
            return None;
        }
        if self.kind == Kind::BreakStruct && output {
            let field = self.struct_fields.get(slot)?;
            return Some((&field.name, rust_signal(&field.rust_type)));
        }
        if self.kind == Kind::BreakStruct && !output && slot == 0 {
            return Some(("Struct", rust_signal(&self.struct_type)));
        }
        if self.kind == Kind::SetMembers && !output {
            if slot == 1 {
                return Some(("Target", rust_signal(&self.struct_type)));
            }
            if slot >= 2 {
                let field = self.struct_fields.get(slot - 2)?;
                if !field.selected {
                    return None;
                }
                return Some((&field.name, rust_signal(&field.rust_type)));
            }
        }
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
                let signal = if slot == 0 && name == "Target" && !self.struct_type.is_empty() {
                    rust_signal(&self.struct_type)
                } else if self.kind == Kind::VariableSet {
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
            if let Some((name, _)) = self.payload(slot) {
                return Some((name, Signal::Value));
            }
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

pub(super) fn rust_signal(ty: &str) -> Signal {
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
        ensure!(
            node.input_defaults.is_empty()
                || node.kind.inputs() == Kind::Operator(operator).inputs(),
            "Clear input literals before changing the operator input types"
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
        let (signal, _) = self.check_link_with_hint(link, None)?;
        if [link.from.node, link.to.node].iter().any(|id| {
            self.nodes
                .get(id)
                .and_then(|n| n.syntax.as_ref())
                .and_then(|s| s.index_mode())
                .is_some()
        }) {
            let mut links = self.links.clone();
            links.retain(|l| l.to != link.to);
            links.push(link);
            self.index_labels(&links, None, |_| None)?;
        }
        Ok(signal)
    }

    /// Find an output on `source` that can feed the selected input pin.
    pub fn output_slot_to(&self, target: Pin, source: &Node) -> Option<usize> {
        self.output_slot_to_with_type(target, source, None)
    }

    pub fn output_slot_to_with_type(&self, target: Pin, source: &Node, expected: Option<&str>) -> Option<usize> {
        let mut input = self.nodes.get(&target.node).and_then(|node| input_on_node(node, target.slot))?;
        if let Some(ty) = expected && input.ty.is_none() && input.signal != Signal::Flow {
            input.ty = Some(ty);
        }
        (0..source.pin_count(true))
            .filter_map(|slot| {
                let output = OutputType::from_node(source, slot)?;
                let fit = output.fit_on(input, &self.nodes[&target.node], target.slot);
                fit.can_wire().then_some((fit == PinFit::Unknown, slot))
            })
            .min()
            .map(|(_, slot)| slot)
    }

    pub(super) fn check_link_with_hint(
        &self,
        link: Link,
        inferred: Option<&str>,
    ) -> Result<(Signal, PinFit)> {
        let (output, input) = self.link_types(link)?;
        let output = output.with_inferred_type(inferred);
        if self.nodes[&link.to.node]
            .syntax
            .as_ref()
            .is_some_and(|s| s.title.starts_with("Borrow Mut Field · "))
            && let Ok(syn::Type::Reference(r)) = syn::parse_str::<syn::Type>(output.label)
        {
            ensure!(
                r.mutability.is_some(),
                "Mutable field access requires a mutable receiver"
            );
        }
        let mut fit = output.fit_on(input, &self.nodes[&link.to.node], link.to.slot);
        // Handle descriptive type parameters on a generic return value.
        if fit == PinFit::Forbidden
            && output.signal.connects_to(input.signal)
            && let Some(ty) = input.ty
            && super::inference::generic_type(&self.nodes[&link.from.node], output.label)
            && super::inference::compatible_patterns(
                &self.nodes[&link.from.node],
                output.label,
                &self.nodes[&link.to.node],
                ty,
            )
        {
            fit = PinFit::Direct;
        }
        ensure!(
            fit != PinFit::NumericAdapter,
            "Explicit numeric conversion required: {} to {}",
            output.label,
            input.ty.unwrap_or(input.name)
        );
        ensure!(
            fit.can_wire(),
            "Incompatible pins: {} to {}",
            output.label,
            input.ty.unwrap_or(input.name)
        );
        Ok((output.signal, fit))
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
        let (Some(output), Some(input)) = (output, input) else {
            anyhow::bail!("Connection references a missing pin");
        };
        Ok((output, input))
    }
}

pub(super) fn primitive_number(ty: &str) -> bool {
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
    pub fn resolved(label: &'a str) -> Option<Self> {
        Some(Self {
            label,
            signal: rust_signal(label),
            parsed: Some(syn::parse_str(label).ok()?),
        })
    }

    pub(super) fn declared_type(&self) -> Option<&str> {
        self.parsed.as_ref().map(|_| self.label)
    }

    pub fn with_inferred_type(mut self, hint: Option<&'a str>) -> Self {
        if self.parsed.is_none()
            && matches!(self.signal, Signal::Rust | Signal::Value)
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
        if node.kind == Kind::BreakStruct {
            let field = node.struct_fields.get(slot)?;
            let parsed = syn::parse_str(&field.rust_type).ok();
            return Some(Self {
                label: &field.rust_type,
                signal: rust_signal(&field.rust_type),
                parsed,
            });
        }
        let (label, signal) = node.pin(slot, true)?;
        if signal == Signal::Flow {
            return Some(Self {
                label,
                signal,
                parsed: None,
            });
        }
        let ty = node.output_type_label(slot, label, signal);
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
        (0..node.pin_count(false))
            .filter_map(|slot| {
                let input = input_on_node(node, slot)?;
                let fit = self.fit_on(input, node, slot);
                fit.can_wire()
                    .then_some((slot, input.name, fit == PinFit::Unknown))
            })
            .min_by_key(|(slot, _, unknown)| (*unknown, *slot))
            .map(|(slot, name, _)| (slot, name))
    }

    fn fit_on(&self, input: InputType<'_>, node: &Node, slot: usize) -> PinFit {
        if slot == 1
            && !node.return_type.is_empty()
            && self.parsed.is_none()
            && primitive_number(self.label)
            && input.ty.is_some_and(primitive_number)
        {
            return OutputType {
                label: self.label,
                signal: self.signal,
                parsed: syn::parse_str(self.label).ok(),
            }
            .fit(input);
        }
        let fit = self.fit(input);
        if fit == PinFit::Forbidden
            && self.signal.connects_to(input.signal)
            && input
                .ty
                .is_some_and(|ty| super::inference::generic_type(node, ty))
            && let Some(ty) = input.ty
            && let Some(source) = &self.parsed
            && super::inference::accepts_generic(node, ty, source)
        {
            return PinFit::Direct;
        }
        fit
    }

    pub fn unresolved_on(&self, node: &Node, slot: usize) -> bool {
        input_on_node(node, slot)
            .is_some_and(|input| self.fit_on(input, node, slot) == PinFit::Unknown)
    }

    pub fn is_known_slice_receiver(&self) -> bool {
        let Ok(mut ty) = syn::parse_str::<syn::Type>(self.label) else {
            return false;
        };
        while let syn::Type::Reference(reference) = ty {
            ty = *reference.elem;
        }
        match ty {
            syn::Type::Slice(_) | syn::Type::Array(_) => true,
            syn::Type::Path(path) if path.qself.is_none() => {
                let name = path.path.segments.iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>().join("::");
                super::types::is_vec_owner(&name)
            }
            _ => false,
        }
    }

    pub fn receiver_matches(ty: &str, owner: &str) -> bool {
        let (Ok(mut source), Ok(target)) = (
            syn::parse_str::<syn::Type>(ty),
            syn::parse_str::<syn::Type>(owner),
        ) else {
            return true;
        };
        while let syn::Type::Reference(r) = source {
            source = *r.elem;
        }
        super::types::compatible(&source, &target, true)
    }

    pub fn accepts_slot(&self, node: &Node, slot: usize) -> bool {
        input_on_node(node, slot).is_some_and(|input| self.fit_on(input, node, slot).can_wire())
    }

    fn accepts(&self, target: InputType<'_>) -> bool {
        self.fit(target).can_wire()
    }

    fn fit(&self, target: InputType<'_>) -> PinFit {
        if !self.matches_type(target) {
            return if primitive_number(self.label) && target.ty.is_some_and(primitive_number) {
                PinFit::NumericAdapter
            } else {
                PinFit::Forbidden
            };
        }
        if (matches!(self.signal, Signal::Rust | Signal::Value) && self.parsed.is_none())
            || (target.signal == Signal::Rust && target.ty.is_none())
            || matches!(self.parsed, Some(syn::Type::Infer(_)))
            || target.ty == Some("_")
        {
            PinFit::Unknown
        } else {
            PinFit::Direct
        }
    }

    fn matches_type(&self, target: InputType<'_>) -> bool {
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

/// Infer literals whose type is explicit or unambiguous. Unsuffixed numbers
/// remain unconstrained so Rust can infer them from their destination.
fn literal_type(node: &Node) -> Option<&'static str> {
    if !matches!(node.kind, Kind::Literal | Kind::RustExpr) {
        return None;
    }
    if node.kind == Kind::RustExpr
        && matches!(syn::parse_str::<syn::Expr>(&node.value), Ok(syn::Expr::Tuple(tuple)) if tuple.elems.is_empty())
    {
        return Some("()");
    }
    let literal = syn::parse_str::<syn::Lit>(&node.value).ok()?;
    Some(match literal {
        syn::Lit::Bool(_) => "bool",
        syn::Lit::Char(_) => "char",
        syn::Lit::Byte(_) => "u8",
        syn::Lit::Str(_) => "&'static str",
        syn::Lit::ByteStr(_) => "&'static [u8]",
        syn::Lit::Int(value) => match value.suffix() {
            "i8" => "i8",
            "i16" => "i16",
            "i32" => "i32",
            "i64" => "i64",
            "i128" => "i128",
            "isize" => "isize",
            "u8" => "u8",
            "u16" => "u16",
            "u32" => "u32",
            "u64" => "u64",
            "u128" => "u128",
            "usize" => "usize",
            _ => return None,
        },
        syn::Lit::Float(value) => match value.suffix() {
            "f32" => "f32",
            "f64" => "f64",
            _ => return None,
        },
        _ => return None,
    })
}

#[derive(Clone, Copy)]
struct InputType<'a> {
    name: &'a str,
    signal: Signal,
    ty: Option<&'a str>,
    receiver: bool,
}

fn input_on_node(node: &Node, slot: usize) -> Option<InputType<'_>> {
    if node.kind == Kind::BreakStruct && slot == 0 {
        return Some(InputType {
            name: "Struct",
            signal: rust_signal(&node.struct_type),
            ty: Some(&node.struct_type),
            receiver: false,
        });
    }
    if node.kind == Kind::SetMembers {
        if slot == 1 {
            return Some(InputType {
                name: "Target",
                signal: rust_signal(&node.struct_type),
                ty: Some(&node.struct_type),
                receiver: false,
            });
        }
        if slot >= 2 {
            let field = node.struct_fields.get(slot - 2)?;
            if !field.selected {
                return None;
            }
            return Some(InputType {
                name: &field.name,
                signal: rust_signal(&field.rust_type),
                ty: Some(&field.rust_type),
                receiver: false,
            });
        }
    }
    if !node.return_type.is_empty()
        || node.has_json_fields(false)
        || node.syntax.is_some()
        || node.local_binding.is_some()
    {
        let (name, signal) = node.pin(slot, false)?;
        if name == "Target" && slot == node.kind.inputs().len() && !node.struct_type.is_empty() {
            return Some(InputType {
                name,
                signal,
                ty: Some(&node.struct_type),
                receiver: true,
            });
        }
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
                ty: function.receiver_owner(),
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
    fn field_menu_checks_the_receiver_separately_from_the_field_value() -> Result<()> {
        let mut graph = Graph::demo();
        let mut source = Node::field_get("customer", "&Customer");
        source.struct_type = "Order".into();
        let from = graph.place(source, [0., 0.])?;
        for mut node in [
            Node::field_get("active", "bool"),
            Node::field_set("active", "bool"),
        ] {
            node.struct_type = "Customer".into();
            let slot = node.kind.inputs().len();
            let output =
                OutputType::from_node(&graph.nodes[&from], 0).context("missing receiver")?;
            assert!(output.accepts_slot(&node, slot));
            assert!(!output.accepts_slot(&node, slot + 1));
            let to = graph.place(node, [0., 0.])?;
            graph.connect(Link {
                from: Pin {
                    node: from,
                    slot: 0,
                },
                to: Pin { node: to, slot },
            })?;
        }
        graph.validate_saved()
    }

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
        let unsigned_arg = input_at(Kind::RustCall, Some(unsigned), 0).context("missing number")?;
        assert_eq!(output.fit(unsigned_arg), PinFit::NumericAdapter);
        let unknown = OutputType {
            label: "_",
            signal: Signal::Rust,
            parsed: None,
        };
        assert_eq!(unknown.fit(unsigned_arg), PinFit::Unknown);
        let mut candidate = graph.clone();
        let id = candidate.place(Node::call(unsigned.clone()), [0., 0.])?;
        let conversion = Link {
            from: graph.links[1].from,
            to: Pin {
                node: id,
                slot: Kind::RustCallExec.inputs().len(),
            },
        };
        let before = candidate.clone();
        assert!(
            candidate
                .connect(conversion)
                .is_err_and(|e| e.to_string().contains("numeric conversion"))
        );
        assert_eq!(candidate, before);
        assert_eq!(candidate.output_slot_to(conversion.to, integer), None);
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
    fn transfer_checks_cycles_stale_endpoints_and_flow_before_replacing() -> Result<()> {
        let mut graph = Graph::demo();
        let flow = graph.links[0];
        let sum = graph.links[3];
        let input = graph.links[1];
        let print = graph.add(Kind::Print, [800., 100.])?;
        let another = Link {
            from: flow.from,
            to: Pin {
                node: print,
                slot: 0,
            },
        };
        let cycle = Link {
            from: sum.from,
            to: input.to,
        };
        let original = graph.clone();
        assert!(graph.connection_plan(cycle, None, Some(sum)).is_err());
        assert!(graph.connection_plan(another, None, Some(input)).is_err());
        assert!(graph.connection_plan(flow, None, Some(another)).is_err());
        assert_eq!(graph, original);
        let planned = graph.connection_plan(another, None, Some(flow))?;
        assert_eq!(graph, original);
        assert!(planned.contains(&another) && !planned.contains(&flow));
        assert_eq!(planned.len(), original.links.len());
        graph.links = planned;
        graph.validate_saved()?;
        Ok(())
    }

    #[test]
    fn validate_rejects_a_cycle_in_a_graph_with_otherwise_valid_links() -> Result<()> {
        let mut graph = Graph::demo();
        let first = super::super::NodeId(3);
        let second = graph.add(Kind::Add, [900., 200.])?;
        graph
            .links
            .retain(|link| !(link.to.node == first && link.to.slot == 0));
        graph.links.extend([
            Link {
                from: Pin {
                    node: first,
                    slot: 0,
                },
                to: Pin {
                    node: second,
                    slot: 0,
                },
            },
            Link {
                from: Pin {
                    node: second,
                    slot: 0,
                },
                to: Pin {
                    node: first,
                    slot: 0,
                },
            },
        ]);

        assert!(
            graph
                .validate()
                .is_err_and(|error| error.to_string().contains("cycle"))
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
