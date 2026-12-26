use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use anyhow::{Context, Result};
use syn::spanned::Spanned;

use super::{CompilerExtension, NodeSpans, missing_input};
use crate::{
    graph::{CallEvaluation, Graph, HttpAction, Kind, Node, NodeId, Pin, Variant},
    rust_nodes::validate_expression,
};

type OperandRanges = Vec<(std::ops::Range<usize>, Pin)>;

// These sites delimit a whole value. Opaque template fragments and nested
// operands retain their original grouping.
#[derive(Clone, Copy)]
pub(super) enum ValueSite {
    Grouped,
    Complete,
}

pub struct Values<'a> {
    pub graph: &'a Graph,
    pub inputs: &'a BTreeMap<Pin, Pin>,
    pub(super) statement: Option<NodeId>,
    emitted: BTreeSet<NodeId>,
    pub request: Option<NodeId>,
    extension: Option<&'a dyn CompilerExtension>,
    spans: &'a RefCell<NodeSpans>,
    // Byte offsets within expressions, before the enclosing statement is written.
    children: RefCell<BTreeMap<NodeId, OperandRanges>>,
    // A shared expression can occur both grouped and ungrouped in one statement.
    // Keep operand ranges in the grouped coordinates and normalize on lookup.
    generated_widths: RefCell<BTreeMap<NodeId, usize>>,
}

impl<'a> Values<'a> {
    pub(super) fn new(
        graph: &'a Graph,
        inputs: &'a BTreeMap<Pin, Pin>,
        request: Option<NodeId>,
        extension: Option<&'a dyn CompilerExtension>,
        spans: &'a RefCell<NodeSpans>,
    ) -> Self {
        Self {
            graph,
            inputs,
            statement: None,
            emitted: BTreeSet::new(),
            request,
            extension,
            spans,
            children: Default::default(),
            generated_widths: Default::default(),
        }
    }

    // Function calls already read Parameter::value in call_expression.
    fn fallback(&self, pin: Pin) -> Option<String> {
        self.graph
            .nodes
            .get(&pin.node)?
            .input_defaults
            .get(&pin.slot)
            .cloned()
    }

    pub fn connected(&mut self, pin: Pin, target: (&mut String, &str)) -> Result<Option<String>> {
        let Some(&root) = self.inputs.get(&pin) else {
            return Ok(self.fallback(pin));
        };
        let (code, indent) = target;
        let mut pending = vec![(root, false)];
        while let Some((pin, ready)) = pending.pop() {
            let id = pin.node;
            if self.emitted.contains(&id) {
                continue;
            }
            let node = self.graph.nodes.get(&id).context("Missing value node")?;
            if node.payload(pin.slot).is_some()
                || node.entry_input(pin.slot).is_some()
                || matches!(node.kind, Kind::Loop(crate::graph::LoopKind::For, _))
                || node.kind == Kind::Unit
                || matches!(
                    node.call_evaluation(),
                    Some(CallEvaluation::OnExec | CallEvaluation::PerUse)
                )
                || matches!(node.kind, Kind::HttpAction(action) if action != HttpAction::MakeJson)
            {
                continue;
            }
            if node.kind == Kind::BreakStruct {
                // A projection is a Rust place. Keep the receiver in place and never
                // materialize unused siblings (which may not implement Copy).
                if let Some(&source) = self.inputs.get(&Pin { node: id, slot: 0 })
                    && !is_projection_place(&self.graph.nodes[&source.node])
                {
                    pending.push((source, false));
                }
                continue;
            }
            if ready {
                let expression = self.expression(pin, node)?;
                let expression = self.at_site(pin, expression, ValueSite::Complete);
                let start = code.len();
                write!(code, "{indent}let v{} = ", id.0)?;
                self.record_children(id, code.len(), &expression);
                writeln!(code, "{expression};")?;
                self.spans.borrow_mut().insert(start..code.len(), id);
                self.emitted.insert(id);
            } else {
                pending.push((pin, true));
                let count = if matches!(
                    node.kind,
                    Kind::Select | Kind::RustSyntax | Kind::Operator(_)
                ) {
                    0
                } else {
                    self.extension
                        .map_or_else(|| node.pin_count(false), |plugin| plugin.value_slots(node))
                };
                pending.extend((0..count).rev().filter_map(|slot| {
                    self.inputs
                        .get(&Pin { node: id, slot })
                        .map(|arg| (*arg, false))
                }));
            }
        }
        Ok(Some(self.reference(root)?))
    }

    pub(super) fn inline_or_connected(
        &mut self,
        pin: Pin,
        target: (&mut String, &str),
    ) -> Result<Option<String>> {
        self.inline_or_connected_at(pin, target, ValueSite::Grouped)
    }

    pub(super) fn inline_or_connected_at(
        &mut self,
        pin: Pin,
        target: (&mut String, &str),
        site: ValueSite,
    ) -> Result<Option<String>> {
        if let Some(root) = self.inputs.get(&pin)
            && let Some(node) = self.graph.nodes.get(&root.node)
        {
            match node.kind {
                Kind::Variant(Variant::Some | Variant::Ok | Variant::Err)
                    if self
                        .inputs
                        .get(&Pin {
                            node: root.node,
                            slot: 0,
                        })
                        .and_then(|pin| self.graph.nodes.get(&pin.node))
                        .is_some_and(|node| node.kind == Kind::Unit) =>
                {
                    return self.inline_value(*root).map(Some);
                }
                Kind::RustExpr
                    if !self.inputs.contains_key(&Pin {
                        node: root.node,
                        slot: 0,
                    }) =>
                {
                    validate_expression(&node.value).with_context(|| {
                        format!("Invalid Rust expression on node #{}", root.node.0)
                    })?;
                    return Ok(Some(node.value.clone()));
                }
                Kind::Literal
                | Kind::RustSyntax
                | Kind::Operator(_)
                | Kind::Boolean
                | Kind::Variant(Variant::None) => {
                    return self.inline_value(*root).map(|value| Some(self.at_site(*root, value, site)));
                }
                _ => {}
            }
        }
        self.connected(pin, target)
    }

    pub fn reference(&self, pin: Pin) -> Result<String> {
        let node = self
            .graph
            .nodes
            .get(&pin.node)
            .context("Missing value node")?;
        if let Some((name, arm)) = node.payload(pin.slot) {
            let mut current = self.statement;
            while let Some(parent) = current.and_then(|id| self.inputs.get(&Pin { node: id, slot: 0 })) {
                if parent.node == pin.node && parent.slot == arm {
                    return Ok(name.to_owned());
                }
                if self.graph.nodes.get(&parent.node).is_some_and(|n|
                    n.result_binding(parent.slot + 2) == Some(name)
                    || (name == "value" && n.option_arm() == Some(parent.slot))) {
                    anyhow::bail!("Nested match hides {name}");
                }
                current = Some(parent.node);
            }
            anyhow::bail!("Match value {name} is only available inside its own arm");
        }
        if matches!(node.kind, Kind::Loop(crate::graph::LoopKind::For, _)) {
            use syn::parse::Parser;
            let syn::Pat::Ident(binding) = syn::Pat::parse_single.parse_str(node.value.trim())?
            else {
                anyhow::bail!("For Item requires a single binding name, e.g. value");
            };
            if let Some(mut current) = self.statement {
                loop {
                    let parent = self
                        .inputs
                        .get(&Pin {
                            node: current,
                            slot: 0,
                        })
                        .context("For Item is only available inside its Body")?;
                    if parent.node == pin.node && parent.slot == 0 {
                        break;
                    }
                    if parent.slot == 0
                        && let Some(outer) = self.graph.nodes.get(&parent.node)
                        && matches!(outer.kind, Kind::Loop(crate::graph::LoopKind::For, _))
                        && let Ok(syn::Pat::Ident(inner)) =
                            syn::Pat::parse_single.parse_str(outer.value.trim())
                        && inner.ident == binding.ident
                    {
                        anyhow::bail!("Nested For hides this Item. Choose distinct binding names");
                    }
                    current = parent.node;
                }
            }
            return Ok(binding.ident.to_string());
        }
        if let Kind::JsonOp(op) = node.kind
            && op.outputs().len() > 1
        {
            return Ok(format!("v{}.{}", pin.node.0, pin.slot));
        }
        if node.kind == Kind::BreakStruct {
            return self.expression_with(pin, node, |slot| {
                let input = Pin {
                    node: pin.node,
                    slot,
                };
                if self
                    .inputs
                    .get(&input)
                    .is_some_and(|p| is_projection_place(&self.graph.nodes[&p.node]))
                {
                    self.inline_input(input)
                } else {
                    self.input(input)
                }
            });
        }
        if node.kind == Kind::HttpAction(HttpAction::ReadJson) {
            return Ok(format!("v{}_{}", pin.node.0, pin.slot));
        }
        if let Some(input) = node.entry_input(pin.slot) {
            return Ok(input.name.clone());
        }
        if node.kind == Kind::Unit {
            return Ok("()".into());
        }
        if node.call_evaluation() == Some(CallEvaluation::PerUse) {
            return self.inline_value(pin);
        }
        Ok(self.extension.map_or_else(
            || format!("v{}", pin.node.0),
            |plugin| plugin.reference(pin, node),
        ))
    }

    pub fn input(&self, pin: Pin) -> Result<Option<String>> {
        match self.inputs.get(&pin) {
            Some(source) => self.reference(*source).map(Some),
            None => Ok(self.fallback(pin)),
        }
    }

    pub(super) fn inline_input(&self, pin: Pin) -> Result<Option<String>> {
        self.inline_input_at(pin, ValueSite::Grouped)
    }

    pub(super) fn inline_input_at(&self, pin: Pin, site: ValueSite) -> Result<Option<String>> {
        match self.inputs.get(&pin) {
            Some(&source) => self.inline_value(source).map(|value| Some(self.at_site(source, value, site))),
            None => Ok(self.fallback(pin)),
        }
    }

    fn at_site(&self, pin: Pin, mut value: String, site: ValueSite) -> String {
        if matches!(site, ValueSite::Complete)
            && self.generated_widths.borrow().get(&pin.node) == Some(&value.len())
        {
            // Only the pair inserted by our built-in operator or Select renderer.
            // The operands are still grouped, preserving the graph's tree even
            // for a - (b - c), chained comparisons, and cast/comparison tokens.
            value.pop();
            value.remove(0);
        }
        value
    }

    pub(super) fn record_input(&self, pin: Pin, start: usize, value: &str) {
        if let Some(from) = self.inputs.get(&pin) {
            self.spans
                .borrow_mut()
                .insert(start..start + value.len(), from.node);
            if !self.emitted.contains(&from.node) || value != format!("v{}", from.node.0) {
                self.record_children(from.node, start, value);
            }
        }
    }

    pub(super) fn record_children(&self, id: NodeId, start: usize, value: &str) {
        let children = self.children.borrow();
        let generated_widths = self.generated_widths.borrow();
        let mut spans = self.spans.borrow_mut();
        let mut pending = vec![(id, start, value)];
        while let Some((parent, base, text)) = pending.pop() {
            if let Some(parts) = children.get(&parent) {
                let removed_prefix =
                    usize::from(generated_widths.get(&parent) == Some(&(text.len() + 2)));
                for (range, from) in parts {
                    let range = range.start - removed_prefix..range.end - removed_prefix;
                    if let Some(child) = text.get(range.clone()) {
                        spans.insert(base + range.start..base + range.end, from.node);
                        if !self.emitted.contains(&from.node)
                            || child != format!("v{}", from.node.0)
                        {
                            pending.push((from.node, base + range.start, child));
                        }
                    }
                }
            }
        }
    }

    pub(super) fn expression(&self, pin: Pin, node: &Node) -> Result<String> {
        self.expression_with(pin, node, |slot| {
            self.input(Pin {
                node: pin.node,
                slot: slot + usize::from(node.kind == Kind::RustCallExec),
            })
        })
    }

    pub(super) fn exec_call(
        &mut self,
        id: NodeId,
        node: &Node,
        code: &mut String,
        indent: &str,
    ) -> Result<String> {
        let direct_arguments = (1..node.pin_count(false)).all(|slot| {
            self.inputs
                .get(&Pin { node: id, slot })
                .is_some_and(|source| {
                    let arg = &self.graph.nodes[&source.node];
                    arg.entry_input(source.slot).is_some() || is_variable_read(arg)
                })
        });
        let (expression, parts) = call_expression(id, node, |slot| {
            let pin = Pin {
                node: id,
                slot: slot + 1,
            };
            // Borrow the original receiver place, including for &mut self.
            if direct_arguments
                || slot == 0
                    && node
                        .function
                        .as_ref()
                        .is_some_and(|function| function.method)
            {
                self.inline_or_connected(pin, (code, indent))
            } else {
                self.connected(pin, (code, indent))
            }
        })?;
        self.track_slots(id, parts);
        Ok(expression)
    }

    fn track_slots(&self, id: NodeId, parts: Vec<(usize, std::ops::Range<usize>)>) {
        let ranges = parts
            .into_iter()
            .filter_map(|(slot, range)| {
                self.inputs
                    .get(&Pin { node: id, slot })
                    .map(|from| (range, *from))
            })
            .collect();
        self.children.borrow_mut().insert(id, ranges);
    }

    pub(super) fn inline_value(&self, pin: Pin) -> Result<String> {
        let node = self
            .graph
            .nodes
            .get(&pin.node)
            .context("Missing value node")?;
        if node.payload(pin.slot).is_some()
            || node.entry_input(pin.slot).is_some()
            || matches!(node.kind, Kind::Loop(crate::graph::LoopKind::For, _))
            || node.call_evaluation() == Some(CallEvaluation::OnExec)
            || matches!(node.kind, Kind::HttpAction(action) if action != HttpAction::MakeJson)
        {
            return self.reference(pin);
        }
        if node.kind == Kind::RustExpr
            && !self.inputs.contains_key(&Pin {
                node: pin.node,
                slot: 0,
            })
        {
            validate_expression(&node.value)?;
            return Ok(node.value.clone());
        }
        let expression = self.expression_with(pin, node, |slot| {
            self.inline_input(Pin {
                node: pin.node,
                slot,
            })
        })?;
        if let Kind::JsonOp(op) = node.kind
            && op.outputs().len() > 1
        {
            Ok(format!("({expression}).{}", pin.slot))
        } else {
            Ok(expression)
        }
    }

    fn expression_with(
        &self,
        pin: Pin,
        node: &Node,
        input: impl Fn(usize) -> Result<Option<String>>,
    ) -> Result<String> {
        let id = pin.node;
        let required = |slot| input(slot)?.with_context(|| missing_input(node, id, slot));
        Ok(match node.kind {
            Kind::JsonOp(op) => super::json_ops::expression(op, node, id, input)?,
            Kind::HttpAction(HttpAction::MakeJson) => super::api_nodes::object(node, id, input)?,
            Kind::HttpAction(_) => self.reference(pin)?,
            Kind::Literal => literal_source(&node.value)?,
            Kind::BreakStruct => {
                let field = node
                    .struct_fields
                    .get(pin.slot)
                    .context("Missing field projection")?;
                let value = required(0)?;
                let prefix = if field.borrow { "(&(" } else { "((" };
                self.track_slots(id, vec![(0, prefix.len()..prefix.len() + value.len())]);
                format!("{prefix}{value}).{})", field.name)
            }
            Kind::Unit => "()".into(),
            Kind::RustSyntax => self.syntax_expression(id, node)?,
            Kind::RustFunctionResult if node.syntax.is_some() => {
                self.syntax_expression(id, node)?
            }
            Kind::Select => {
                let condition_pin = Pin { node: id, slot: 0 };
                let condition = self
                    .inline_input(condition_pin)?
                    .with_context(|| missing_input(node, id, 0))?;
                let condition_len = condition.len();
                let condition = match self.inputs.get(&condition_pin) {
                    Some(&from) if matches!(self.graph.nodes[&from.node].kind, Kind::Operator(_)) => {
                        self.at_site(from, condition, ValueSite::Complete)
                    }
                    _ => condition,
                };
                let needs_wrapper = condition_len == condition.len();
                // Keep old grouping for conditions we did not construct. For
                // example an opaque condition can contain a struct expression.
                let mut text = if needs_wrapper { "(if (".to_owned() } else { "(if ".to_owned() };
                let start = text.len();
                text.push_str(&condition);
                let mut parts = vec![(0, start..text.len())];
                if needs_wrapper {
                    text.push(')');
                }
                for (slot, prefix) in [(1, " { "), (2, " } else { ")] {
                    let value = self
                        .inline_input(Pin { node: id, slot })?
                        .with_context(|| missing_input(node, id, slot))?;
                    text.push_str(prefix);
                    let start = text.len();
                    text.push_str(&value);
                    parts.push((slot, start..text.len()));
                }
                text.push_str(" })");
                self.track_slots(id, parts);
                self.generated_widths.borrow_mut().insert(id, text.len());
                text
            }
            Kind::Operator(operator) => {
                if node.syntax.is_some() && node.value == operator.symbol() {
                    self.syntax_expression(id, node)?
                } else {
                    let operand = |slot| {
                        self.inline_input(Pin { node: id, slot })?
                            .with_context(|| missing_input(node, id, slot))
                    };
                    let left = operand(0)?;
                    if matches!(
                        operator,
                        crate::graph::Operator::Await | crate::graph::Operator::Try
                    ) {
                        let group = !matches!(
                            syn::parse_str::<syn::Expr>(&left)?,
                            syn::Expr::Path(_)
                                | syn::Expr::Call(_)
                                | syn::Expr::MethodCall(_)
                                | syn::Expr::Field(_)
                                | syn::Expr::Await(_)
                                | syn::Expr::Try(_)
                                | syn::Expr::Paren(_)
                                | syn::Expr::Block(_)
                        );
                        let start = usize::from(group);
                        self.track_slots(id, vec![(0, start..start + left.len())]);
                        if group {
                            format!("({left}){}", operator.symbol())
                        } else {
                            format!("{left}{}", operator.symbol())
                        }
                    } else if operator.is_unary() {
                        let start = 2 + operator.symbol().len();
                        self.track_slots(id, vec![(0, start..start + left.len())]);
                        let grouped = format!("({}({left}))", operator.symbol());
                        self.generated_widths.borrow_mut().insert(id, grouped.len());
                        grouped
                    } else {
                        let right = operand(1)?;
                        let right_start = 6 + left.len() + operator.symbol().len();
                        self.track_slots(
                            id,
                            vec![
                                (0, 2..2 + left.len()),
                                (1, right_start..right_start + right.len()),
                            ],
                        );
                        let grouped = format!("(({left}) {} ({right}))", operator.symbol());
                        self.generated_widths.borrow_mut().insert(id, grouped.len());
                        grouped
                    }
                }
            }
            Kind::Integer => format!(
                "{}_i64",
                node.value
                    .parse::<i64>()
                    .with_context(|| format!("Integer #{} needs an i64 value", id.0))?
            ),
            Kind::Text => format!("{:?}", node.value),
            Kind::Boolean => node
                .value
                .parse::<bool>()
                .with_context(|| format!("Boolean #{} needs true or false", id.0))?
                .to_string(),
            Kind::Add => {
                let (left, right) = (required(0)?, required(1)?);
                let start = left.len() + ".wrapping_add(".len();
                self.track_slots(
                    id,
                    vec![(0, 0..left.len()), (1, start..start + right.len())],
                );
                format!("{left}.wrapping_add({right})")
            }
            Kind::Less
            | Kind::Greater
            | Kind::Equal
            | Kind::NotEqual
            | Kind::LessEqual
            | Kind::GreaterEqual => {
                let operator = node
                    .kind
                    .comparison()
                    .context("Missing comparison operator")?;
                let (left, right) = (required(0)?, required(1)?);
                let start = left.len() + operator.len() + 2;
                self.track_slots(
                    id,
                    vec![(0, 0..left.len()), (1, start..start + right.len())],
                );
                format!("{left} {operator} {right}")
            }
            Kind::Variant(variant) => {
                let ty = node.value.trim();
                if variant.type_hint().is_some() && !ty.is_empty() {
                    syn::parse_str::<syn::Type>(ty)
                        .with_context(|| format!("Invalid Rust type on node #{}", id.0))?;
                }
                let constructor = match variant {
                    Variant::Some => "Some".into(),
                    Variant::None if ty.is_empty() => return Ok("None".into()),
                    Variant::None => return Ok(format!("None::<{ty}>")),
                    Variant::Ok if ty.is_empty() => "Ok".into(),
                    Variant::Ok => format!("Ok::<_, {ty}>"),
                    Variant::Err if ty.is_empty() => "Err".into(),
                    Variant::Err => format!("Err::<{ty}, _>"),
                };
                let arg = required(0)?;
                let start = constructor.len() + 1;
                self.track_slots(id, vec![(0, start..start + arg.len())]);
                format!("{constructor}({arg})")
            }
            Kind::RustExpr => {
                validate_expression(&node.value)
                    .with_context(|| format!("Invalid Rust expression on node #{}", id.0))?;
                let binding =
                    input(0)?.map_or_else(String::new, |arg| format!("let input = {arg};"));
                format!("{{ {binding}\n{}\n}}", node.value)
            }
            Kind::RustCall | Kind::RustCallExec | Kind::RustFunctionResult => {
                let (expression, parts) = call_expression(id, node, input)?;
                self.track_slots(id, parts);
                expression
            }
            Kind::HttpRoute(_)
            | Kind::HttpBind
            | Kind::HttpRegister
            | Kind::HttpRouter
            | Kind::HttpJsonObject
            | Kind::HttpJsonRead
            | Kind::HttpResponse(_)
            | Kind::HttpServe => self
                .extension
                .context("Missing node plugin")?
                .value(self, pin, node)?,
            Kind::Start
            | Kind::Print
            | Kind::Println
            | Kind::Sequence(_)
            | Kind::Branch
            | Kind::RustBlock
            | Kind::RustStatement
            | Kind::RustAction(_)
            | Kind::RustAssign(_, _)
            | Kind::RustLet
            | Kind::VariableSet
            | Kind::RustLetElse
            | Kind::RustIf
            | Kind::RustElseIf
            | Kind::RustMatch(_)
            | Kind::RustInvoke
            | Kind::SetMembers
            | Kind::RustLoop
            | Kind::Loop(_, _) => {
                anyhow::bail!("Node #{} has no value", id.0)
            }
        })
    }

    pub(super) fn syntax_expression(&self, id: NodeId, node: &Node) -> Result<String> {
        Ok({
            let syntax = node.syntax.as_ref().context("Missing Rust syntax data")?;
            if let Some((first, rest)) = syntax.fragments.split_first() {
                let mut source = first.clone();
                let whole_arguments = if matches!(node.kind, Kind::RustInvoke | Kind::RustCallExec)
                    && (1..node.pin_count(false)).any(|slot| {
                        self.inputs.get(&Pin { node: id, slot })
                            .and_then(|from| self.graph.nodes.get(&from.node))
                            .is_some_and(|node| matches!(node.kind, Kind::Operator(_) | Kind::Select))
                    })
                {
                    delimited_call_arguments(&syntax.fragments)
                } else {
                    BTreeSet::new()
                };
                let mut children = Vec::new();
                for (slot, fragment) in rest.iter().enumerate() {
                    let slot = slot
                        + usize::from(matches!(
                            node.kind,
                            Kind::RustInvoke
                                | Kind::RustCallExec
                                | Kind::Println
                                | Kind::VariableSet
                        ));
                    let pin = Pin { node: id, slot };
                    let start = source.len();
                    let site = if node.kind == Kind::VariableSet
                        && slot == 1
                        && has_assignment_rhs(&syntax.fragments)
                            || slot.checked_sub(1).is_some_and(|index| whole_arguments.contains(&index))
                    {
                        ValueSite::Complete
                    } else {
                        ValueSite::Grouped
                    };
                    source.push_str(
                        &self
                            .inline_input_at(pin, site)?
                            .with_context(|| missing_input(node, id, slot))?,
                    );
                    if let Some(&from) = self.inputs.get(&pin) {
                        children.push((start..source.len(), from));
                    }
                    source.push_str(fragment);
                }
                self.children.borrow_mut().insert(id, children);
                source
            } else if syntax.title == "Literal" {
                literal_source(&node.value)?
            } else {
                syn::parse_str::<syn::ExprPath>(&node.value)
                    .context("Invalid Rust name or path")?;
                node.value.clone()
            }
        })
    }
}

fn delimited_call_arguments(fragments: &[String]) -> BTreeSet<usize> {
    let Some((first, rest)) = fragments.split_first() else { return BTreeSet::new() };
    let mut example = first.clone();
    let mut holes = Vec::new();
    for fragment in rest {
        let start = example.len();
        example.push_str("__blueprint_argument");
        holes.push(start..example.len());
        example.push_str(fragment);
    }
    let args = match syn::parse_str::<syn::Stmt>(&example) {
        Ok(syn::Stmt::Expr(syn::Expr::Call(call), _)) => call.args,
        Ok(syn::Stmt::Expr(syn::Expr::MethodCall(call), _)) => call.args,
        _ => return BTreeSet::new(),
    };
    // Never ungroup a receiver or a hole embedded in another expression.
    args.iter()
        .filter_map(|arg| holes.iter().position(|range| arg.span().byte_range() == *range))
        .collect()
}

fn has_assignment_rhs(fragments: &[String]) -> bool {
    let [prefix, suffix] = fragments else { return false };
    // Prove that the hole is the entire right side, not a receiver, operand,
    // or another subexpression in an older/custom serialized template.
    matches!(suffix.trim(), "" | ";")
        && matches!(
            syn::parse_str::<syn::Expr>(&format!("{prefix} __blueprint_rhs")),
            Ok(syn::Expr::Assign(assign))
                if matches!(&*assign.right, syn::Expr::Path(path) if path.path.is_ident("__blueprint_rhs"))
        )
}

type CallSource = (String, Vec<(usize, std::ops::Range<usize>)>);

fn is_projection_place(node: &Node) -> bool {
    is_variable_read(node)
        || (node.kind == Kind::RustExpr && syn::parse_str::<syn::ExprPath>(&node.value).is_ok())
}

pub fn is_variable_read(node: &Node) -> bool {
    node.kind == Kind::RustSyntax
        && node.syntax.as_ref().is_some_and(|syntax| {
            syntax.title.starts_with("Get · ")
                && syntax.fragments.is_empty()
                && syntax.inputs.is_empty()
        })
}

fn call_expression(
    id: NodeId,
    node: &Node,
    mut input: impl FnMut(usize) -> Result<Option<String>>,
) -> Result<CallSource> {
    let function = node.function.as_ref().context("Missing Rust signature")?;
    syn::parse_str::<syn::ExprPath>(&function.path).context("Invalid Rust function path")?;
    let mut arguments = Vec::new();
    for (slot, param) in function.parameters.iter().enumerate() {
        if let Some(arg) = input(slot)? {
            arguments.push(arg);
        } else {
            anyhow::ensure!(
                !param.value.trim().is_empty(),
                "{} or enter a Rust expression in Inspector",
                missing_input(
                    node,
                    id,
                    slot + usize::from(node.kind == Kind::RustCallExec)
                )
            );
            validate_expression(&param.value).with_context(|| {
                format!("Invalid Rust argument `{}` on node #{}", param.name, id.0)
            })?;
            arguments.push(format!("{{\n{}\n}}", param.value));
        }
    }
    let first = usize::from(node.kind == Kind::RustCallExec);
    let mut spans = Vec::new();
    let mut args = arguments.iter().enumerate();
    let mut code = if function.method {
        let (_, receiver) = args.next().context("Missing method receiver")?;
        let (_, method) = function
            .path
            .rsplit_once("::")
            .context("Missing method name")?;
        spans.push((first, 1..1 + receiver.len()));
        format!("({receiver}).{method}(")
    } else {
        format!("{}(", function.path)
    };
    for (index, arg) in args {
        if index > usize::from(function.method) {
            code.push_str(", ");
        }
        let start = code.len();
        code.push_str(arg);
        spans.push((first + index, start..code.len()));
    }
    code.push(')');
    Ok((code, spans))
}

fn literal_source(value: &str) -> Result<String> {
    syn::parse_str::<syn::Lit>(value).context("Invalid Rust literal")?;
    Ok(value.to_owned())
}
