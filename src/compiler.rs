use std::{cell::RefCell, collections::BTreeMap, fmt::Write, ops::Range};

use anyhow::{Context, Result};
use syn::parse::Parser;

use crate::graph::{Graph, Kind, LocalBinding, LoopKind, Node, NodeId, Pin, RustAction};

mod api_nodes;
mod json_ops;
mod values;
pub use values::Values;

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct NodeSpans(Vec<(Range<usize>, NodeId)>);

impl NodeSpans {
    pub fn entries(&self) -> impl Iterator<Item = (&Range<usize>, NodeId)> {
        self.0.iter().map(|(range, node)| (range, *node))
    }

    pub fn nodes_in(&self, selection: Range<usize>) -> std::collections::BTreeSet<NodeId> {
        if selection.is_empty() {
            return self.node_at(selection.start).into_iter().collect();
        }
        // Each part of the selection belongs to the narrowest enclosing expression.
        let mut events = Vec::new();
        for (index, (range, _)) in self.0.iter().enumerate() {
            let start = range.start.max(selection.start);
            let end = range.end.min(selection.end);
            if start < end {
                events.push((start, true, (range.len(), index)));
                events.push((end, false, (range.len(), index)));
            }
        }
        events.sort_unstable();
        let mut active = std::collections::BTreeSet::<(usize, usize)>::new();
        let mut result = std::collections::BTreeSet::new();
        let mut previous = selection.start;
        for (at, enter, span) in events {
            if previous < at
                && let Some(&(_, index)) = active.first()
            {
                result.insert(self.0[index].1);
            }
            if enter {
                active.insert(span);
            } else {
                active.remove(&span);
            }
            previous = at;
        }
        result
    }
    pub fn insert(&mut self, range: Range<usize>, node: NodeId) {
        if !range.is_empty() {
            self.0.push((range, node));
        }
    }

    pub fn node_at(&self, offset: usize) -> Option<NodeId> {
        self.0
            .iter()
            .filter(|(range, _)| range.contains(&offset))
            .min_by_key(|(range, _)| range.len())
            .map(|(_, id)| *id)
    }

    pub fn shift(&mut self, bytes: usize) {
        for (range, _) in &mut self.0 {
            range.start += bytes;
            range.end += bytes;
        }
    }
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct Compilation {
    pub code: String,
    pub nodes: NodeSpans,
}

pub trait CompilerExtension {
    fn program(&self, flow: &Flow<'_>, start: NodeId, code: &mut String) -> Result<()>;
    fn endpoint_tail(&self) -> &str;
    fn statement(&self, context: Statement<'_, '_>) -> Result<Effect>;
    fn value(&self, values: &Values<'_>, pin: Pin, node: &Node) -> Result<String>;
    fn reference(&self, pin: Pin, _node: &Node) -> String {
        format!("v{}", pin.node.0)
    }
    fn value_slots(&self, node: &Node) -> usize {
        node.pin_count(false)
    }
}

pub struct Statement<'a, 'g> {
    pub flow: &'a Flow<'g>,
    pub values: &'a mut Values<'g>,
    pub node: &'g Node,
    pub id: NodeId,
    pub code: &'a mut String,
    pub indent: &'a str,
}

pub enum Effect {
    Continue,
    Terminal,
    EntryAction,
}

pub fn generate(graph: &Graph) -> Result<String> {
    generate_with(graph, None)
}

pub fn generate_with(graph: &Graph, extension: Option<&dyn CompilerExtension>) -> Result<String> {
    generate_mapped(graph, extension).map(|compiled| compiled.code)
}

pub fn generate_mapped(
    graph: &Graph,
    extension: Option<&dyn CompilerExtension>,
) -> Result<Compilation> {
    let (flow, start) = program_flow(graph, extension)?;
    let mut code = module_source(graph)?;
    if let Some(extension) = extension {
        extension.program(&flow, start, &mut code)?;
    } else {
        let header = code.len();
        code.push_str("fn main() {\n");
        flow.record(header..code.len(), start);
        flow.emit(start, None, &mut code)?;
        code.push_str("}\n");
    }
    Ok(Compilation {
        code,
        nodes: flow.nodes.into_inner(),
    })
}

pub fn module_source(graph: &Graph) -> Result<String> {
    let mut code = String::new();
    for (index, module) in graph.modules.iter().enumerate() {
        writeln!(
            code,
            "mod blueprint_module_{index} {{\n    {}\n}}\n",
            module.source
        )?;
    }
    Ok(code)
}

pub fn generate_body(graph: &Graph) -> Result<String> {
    generate_body_mapped(graph).map(|compiled| compiled.code)
}

pub fn generate_body_mapped(graph: &Graph) -> Result<Compilation> {
    let (flow, start) = program_flow(graph, None)?;
    let mut code = String::new();
    flow.emit(start, None, &mut code)?;
    Ok(Compilation {
        code,
        nodes: flow.nodes.into_inner(),
    })
}

fn program_flow<'a>(
    graph: &'a Graph,
    extension: Option<&'a dyn CompilerExtension>,
) -> Result<(Flow<'a>, NodeId)> {
    graph.validate()?;
    if extension.is_none() {
        anyhow::ensure!(
            graph.plugin_id().is_none(),
            "Install and enable the plugin required by this graph"
        );
    }
    let flow = Flow {
        graph,
        extension,
        nodes: RefCell::default(),
        inputs: graph
            .links
            .iter()
            .map(|edge| (edge.to, edge.from))
            .collect(),
        outputs: graph
            .links
            .iter()
            .map(|edge| (edge.from, edge.to.node))
            .collect(),
    };
    let start = graph
        .nodes
        .iter()
        .find(|(_, node)| node.kind == Kind::Start)
        .map(|(&id, _)| id)
        .context("Missing Start node")?;
    Ok((flow, start))
}

pub struct Flow<'a> {
    pub graph: &'a Graph,
    extension: Option<&'a dyn CompilerExtension>,
    nodes: RefCell<NodeSpans>,
    pub inputs: BTreeMap<Pin, Pin>,
    pub outputs: BTreeMap<Pin, NodeId>,
}

enum Step {
    Visit(Option<NodeId>, usize),
    Else(usize),
    End(usize),
    EndStatement(usize),
    ElseChain(usize),
    Arm(usize, NodeId, usize),
    EndArm(usize, bool, usize, NodeId, usize),
}

impl Flow<'_> {
    pub fn record(&self, range: Range<usize>, node: NodeId) {
        self.nodes.borrow_mut().insert(range, node);
    }

    pub fn emit(&self, entry: NodeId, request: Option<NodeId>, code: &mut String) -> Result<bool> {
        let destination = |node, slot| self.outputs.get(&Pin { node, slot }).copied();
        let mut pending = vec![Step::Visit(destination(entry, 0), 1)];
        let mut serves = false;
        while let Some(step) = pending.pop() {
            let (id, depth) = match step {
                Step::Visit(Some(id), depth) => (id, depth),
                Step::Visit(None, depth) => {
                    if request.is_some()
                        && !matches!(pending.last(),Some(Step::Visit(Some(_),next)) if *next==depth)
                        && let Some(extension) = self.extension
                    {
                        writeln!(
                            code,
                            "{}{}",
                            "    ".repeat(depth),
                            extension.endpoint_tail()
                        )?;
                    }
                    continue;
                }
                Step::Else(depth) => {
                    writeln!(code, "{}}} else {{", "    ".repeat(depth))?;
                    continue;
                }
                Step::End(depth) => {
                    writeln!(code, "{}}}", "    ".repeat(depth))?;
                    continue;
                }
                Step::EndStatement(depth) => {
                    writeln!(code, "{}}};", "    ".repeat(depth))?;
                    continue;
                }
                Step::ElseChain(depth) => {
                    write!(code, "{}}} else ", "    ".repeat(depth))?;
                    continue;
                }
                Step::Arm(depth, id, index) => {
                    let start = code.len();
                    let arm = &self.graph.nodes[&id].match_arms[index];
                    let indent = "    ".repeat(depth);
                    let separator = code_separator(&arm.pattern, &indent, " ");
                    let checked = syn::parse_str::<syn::ExprMatch>(&format!(
                        "match () {{ {}{separator}=> () }}",
                        arm.pattern
                    ))
                    .with_context(|| {
                        format!(
                            "Invalid pattern or guard on match #{} arm {}",
                            id.0,
                            index + 1
                        )
                    })?;
                    anyhow::ensure!(
                        checked.arms.len() == 1,
                        "Enter only one pattern per match arm"
                    );
                    let body = destination(id, index + 1);
                    writeln!(
                        code,
                        "{indent}{}{separator}=> {}",
                        arm.pattern,
                        if arm.block {
                            "{"
                        } else if body.is_none() {
                            "()"
                        } else {
                            ""
                        }
                    )?;
                    self.record(start..code.len(), id);
                    pending.extend([
                        Step::EndArm(depth, arm.block, code.len(), id, index),
                        Step::Visit(body, depth + 1),
                    ]);
                    continue;
                }
                Step::EndArm(depth, block, start, id, index) => {
                    if !block && !code[start..].trim().is_empty() {
                        syn::parse_str::<syn::Expr>(&code[start..]).with_context(|| {
                            format!("Match #{} arm {} needs a single expression. Choose Block for statements.", id.0,index+1)
                        })?;
                    }
                    writeln!(
                        code,
                        "{}{},",
                        "    ".repeat(depth),
                        if block { "}" } else { "" }
                    )?;
                    continue;
                }
            };
            let indent = "    ".repeat(depth);
            let node = self
                .graph
                .nodes
                .get(&id)
                .context("Missing execution node")?;
            let mut start = code.len();
            let mut emitter = Values::new(
                self.graph,
                &self.inputs,
                request,
                self.extension,
                &self.nodes,
            );
            let then = destination(id, 0);
            match node.kind {
                Kind::Print => {
                    let pin = Pin { node: id, slot: 1 };
                    let value = emitter.connected(pin, (code, &indent))?;
                    let value = value.with_context(|| missing_input(node, id, 1))?;
                    start = code.len();
                    write!(code, "{indent}println!(\"{{}}\", ")?;
                    emitter.record_input(pin, code.len(), &value);
                    writeln!(code, "{value});")?;
                }
                Kind::Sequence(_) => {
                    // The work stack is LIFO. Empty outputs do not start new paths.
                    let before = pending.len();
                    pending.extend((0..node.pin_count(true)).rev().filter_map(|slot| {
                        destination(id, slot).map(|next| Step::Visit(Some(next), depth))
                    }));
                    if pending.len() == before {
                        pending.push(Step::Visit(None, depth));
                    }
                    continue;
                }
                Kind::Branch => {
                    let condition = emitter
                        .connected(Pin { node: id, slot: 1 }, (code, &indent))?
                        .with_context(|| missing_input(node, id, 1))?;

                    start = code.len();
                    write!(code, "{indent}if ")?;
                    emitter.record_input(Pin { node: id, slot: 1 }, code.len(), &condition);
                    writeln!(code, "{condition} {{")?;
                    pending.extend([
                        Step::Visit(destination(id, 2), depth),
                        Step::End(depth),
                        Step::Visit(destination(id, 1), depth + 1),
                        Step::Else(depth),
                        Step::Visit(then, depth + 1),
                    ]);
                    self.record(start..code.len(), id);
                    continue;
                }
                Kind::RustBlock => {
                    let value = emitter.connected(Pin { node: id, slot: 1 }, (code, &indent))?;
                    syn::parse_str::<syn::Block>(&format!("{{\n{}\n}}", node.value))
                        .with_context(|| format!("Invalid Rust block on node #{}", id.0))?;
                    writeln!(code, "{indent}{{ // Rust block #{}", id.0)?;
                    if let Some(value) = value {
                        write!(code, "{indent}    let input = ")?;
                        emitter.record_input(Pin { node: id, slot: 1 }, code.len(), &value);
                        writeln!(code, "{value};")?;
                    }
                    writeln!(code, "{indent}    {}\n{indent}}};", node.value)?;
                }
                Kind::RustInvoke if node.syntax.is_none() => {
                    writeln!(code, "{indent}{}", node.value)?
                }
                Kind::RustInvoke | Kind::Println | Kind::VariableSet => {
                    let invocation = emitter.syntax_expression(id, node)?;
                    emitter.record_children(id, code.len() + indent.len(), &invocation);
                    writeln!(code, "{indent}{invocation}")?;
                }
                Kind::SetMembers => {
                    let target_pin = Pin { node: id, slot: 1 };
                    let target = emitter
                        .inline_or_connected(target_pin, (code, &indent))?
                        .with_context(|| missing_input(node, id, 1))?;
                    start = code.len();
                    let target_name = format!("__struct_{}_target", id.0);
                    write!(code, "{indent}let {target_name} = &mut (",)?;
                    emitter.record_input(target_pin, code.len(), &target);
                    writeln!(code, "{target});")?;
                    for (index, field) in node.struct_fields.iter().enumerate() {
                        if !field.selected {
                            continue;
                        }
                        let slot = 2 + index;
                        let value_pin = Pin { node: id, slot };
                        let value = emitter
                            .inline_or_connected(value_pin, (code, &indent))?
                            .with_context(|| missing_input(node, id, slot))?;
                        write!(code, "{indent}{target_name}.{} = ", field.name)?;
                        emitter.record_input(value_pin, code.len(), &value);
                        writeln!(code, "{value};")?;
                    }
                }
                Kind::RustCallExec => {
                    let result = Pin { node: id, slot: 1 };
                    let invocation = if node.syntax.is_some() {
                        emitter.syntax_expression(id, node)?
                    } else {
                        emitter.exec_call(id, node, code, &indent)?
                    };
                    start = code.len();
                    write!(code, "{indent}")?;
                    if self.outputs.contains_key(&result) {
                        let variable = emitter.reference(result)?;
                        write!(code, "let {variable} = ")?;
                    }
                    emitter.record_children(id, code.len(), &invocation);
                    writeln!(code, "{invocation};")?;
                }
                Kind::RustStatement => writeln!(code, "{indent}{}", node.value)?,
                Kind::RustAction(action) => {
                    let (required, semicolon) = match action {
                        RustAction::FunctionReturn { .. } => {
                            let implicit_tail = self.graph.has_tail_before_return(id);
                            let pin = Pin { node: id, slot: 1 };
                            if self.inputs.contains_key(&pin)
                                || node.input_defaults.contains_key(&pin.slot)
                            {
                                if implicit_tail {
                                    writeln!(code, "{indent};")?;
                                }
                                let value = emitter
                                    .inline_or_connected(pin, (code, &indent))?
                                    .context("Missing return value")?;
                                write!(code, "{indent}return ")?;
                                emitter.record_input(pin, code.len(), &value);
                                writeln!(code, "{value};")?;
                            } else {
                                anyhow::ensure!(
                                    implicit_tail,
                                    "Connect a value of type {} to Return (node #{})",
                                    node.return_type,
                                    id.0
                                );
                            }
                            self.record(start..code.len(), id);
                            continue;
                        }
                        RustAction::Assign(semicolon) | RustAction::Evaluate(semicolon) => {
                            (true, semicolon)
                        }
                        RustAction::Return(semicolon) | RustAction::Break(semicolon) => {
                            (false, semicolon)
                        }
                        RustAction::Continue
                        | RustAction::Declaration
                        | RustAction::Item
                        | RustAction::Comment
                        | RustAction::Empty => {
                            if let Some(binding) = &node.local_binding {
                                writeln!(code, "{indent}{};", binding_source(binding)?)?;
                            } else {
                                writeln!(code, "{indent}{}", node.value)?;
                            }
                            pending.push(Step::Visit(then, depth));
                            self.record(start..code.len(), id);
                            continue;
                        }
                    };
                    let value =
                        emitter.inline_or_connected(Pin { node: id, slot: 1 }, (code, &indent))?;
                    anyhow::ensure!(
                        value.is_some() || !required,
                        "{}",
                        missing_input(node, id, 1)
                    );
                    write!(code, "{indent}{}", node.value)?;
                    if let Some(value) = &value {
                        let separator = code_separator(
                            &node.value,
                            &indent,
                            if node.value.is_empty() { "" } else { " " },
                        );
                        write!(code, "{separator}")?;
                        emitter.record_input(Pin { node: id, slot: 1 }, code.len(), value);
                        write!(code, "{value}")?;
                    }
                    if semicolon {
                        let separator =
                            code_separator(value.as_deref().unwrap_or(&node.value), &indent, "");
                        write!(code, "{separator};")?;
                    }
                    writeln!(code)?;
                }
                Kind::RustAssign(operator, semicolon) => {
                    let target = emitter
                        .inline_input(Pin { node: id, slot: 2 })?
                        .with_context(|| missing_input(node, id, 2))?;
                    let value = emitter
                        .inline_input(Pin { node: id, slot: 1 })?
                        .with_context(|| missing_input(node, id, 1))?;
                    let separator = code_separator(&target, &indent, " ");
                    write!(code, "{indent}")?;
                    emitter.record_input(Pin { node: id, slot: 2 }, code.len(), &target);
                    write!(code, "{target}{separator}{} ", operator.symbol())?;
                    emitter.record_input(Pin { node: id, slot: 1 }, code.len(), &value);
                    write!(code, "{value}")?;
                    if semicolon {
                        let separator = code_separator(&value, &indent, "");
                        write!(code, "{separator};")?;
                    }
                    writeln!(code)?;
                }
                Kind::RustLet | Kind::RustLetElse => {
                    let value = emitter
                        .inline_or_connected(Pin { node: id, slot: 1 }, (code, &indent))?
                        .with_context(|| missing_input(node, id, 1))?;
                    let declaration = node
                        .local_binding
                        .as_ref()
                        .map(binding_source)
                        .transpose()?;
                    let declaration = declaration.as_deref().unwrap_or(&node.value);
                    let binding = code_separator(declaration, &indent, " ");
                    start = code.len();
                    write!(code, "{indent}{declaration}{binding}= ")?;
                    emitter.record_input(Pin { node: id, slot: 1 }, code.len(), &value);
                    write!(code, "{value}")?;
                    if node.kind == Kind::RustLetElse {
                        let expression = code_separator(&value, &indent, " ");
                        writeln!(code, "{expression}else {{")?;
                        pending.extend([
                            Step::Visit(then, depth),
                            Step::EndStatement(depth),
                            Step::Visit(destination(id, 1), depth + 1),
                        ]);
                        self.record(start..code.len(), id);
                        continue;
                    }
                    let expression = code_separator(&value, &indent, "");
                    writeln!(code, "{expression};")?;
                }
                Kind::RustIf | Kind::RustElseIf => {
                    let condition =
                        emitter.inline_or_connected(Pin { node: id, slot: 1 }, (code, &indent))?;
                    let condition = condition.as_deref().unwrap_or(&node.value);
                    let separator = code_separator(condition, &indent, " ");
                    let prefix = if node.kind == Kind::RustElseIf {
                        ""
                    } else {
                        indent.as_str()
                    };
                    write!(code, "{prefix}if ")?;
                    emitter.record_input(Pin { node: id, slot: 1 }, code.len(), condition);
                    writeln!(code, "{condition}{separator}{{")?;
                    pending.push(Step::Visit(destination(id, 2), depth));
                    match destination(id, 1) {
                        Some(otherwise)
                            if self.graph.nodes[&otherwise].kind == Kind::RustElseIf =>
                        {
                            pending.extend([
                                Step::Visit(Some(otherwise), depth),
                                Step::ElseChain(depth),
                            ]);
                        }
                        Some(otherwise) => {
                            pending.extend([
                                Step::End(depth),
                                Step::Visit(Some(otherwise), depth + 1),
                                Step::Else(depth),
                            ]);
                        }
                        None => pending.push(Step::End(depth)),
                    }
                    pending.push(Step::Visit(then, depth + 1));
                    self.record(start..code.len(), id);
                    continue;
                }
                Kind::RustMatch(semicolon) => {
                    let subject =
                        emitter.inline_or_connected(Pin { node: id, slot: 1 }, (code, &indent))?;
                    let subject = subject.as_deref().unwrap_or(&node.value);
                    crate::rust_nodes::validate_expression(subject)
                        .with_context(|| format!("Invalid match input on node #{}", id.0))?;
                    let separator = code_separator(subject, &indent, " ");
                    write!(code, "{indent}match ")?;
                    emitter.record_input(Pin { node: id, slot: 1 }, code.len(), subject);
                    writeln!(code, "{subject}{separator}{{")?;
                    pending.push(Step::Visit(then, depth));
                    pending.push(if semicolon {
                        Step::EndStatement(depth)
                    } else {
                        Step::End(depth)
                    });
                    pending.extend(
                        (0..node.match_arms.len())
                            .rev()
                            .map(|index| Step::Arm(depth + 1, id, index)),
                    );
                    self.record(start..code.len(), id);
                    continue;
                }
                Kind::RustLoop | Kind::Loop(_, _) => {
                    let header;
                    let (header, semicolon) = if let Kind::Loop(kind, semicolon) = node.kind {
                        let label = node.loop_label.trim();
                        if !label.is_empty() {
                            syn::parse_str::<syn::Lifetime>(label)
                                .context("Enter a loop label such as 'outer")?;
                            write!(code, "{indent}{label}: ")?;
                        } else {
                            write!(code, "{indent}")?;
                        }
                        header = match kind {
                            LoopKind::Infinite => "loop".into(),
                            LoopKind::While | LoopKind::For => {
                                let value = emitter
                                    .inline_input(Pin { node: id, slot: 1 })?
                                    .with_context(|| missing_input(node, id, 1))?;
                                if kind == LoopKind::While {
                                    emitter.record_input(
                                        Pin { node: id, slot: 1 },
                                        code.len() + "while ".len(),
                                        &value,
                                    );
                                    format!("while {value}")
                                } else {
                                    let pattern = node.value.trim();
                                    syn::Pat::parse_single
                                        .parse_str(pattern)
                                        .context("Enter a valid loop binding pattern")?;
                                    emitter.record_input(
                                        Pin { node: id, slot: 1 },
                                        code.len() + "for ".len() + pattern.len() + " in ".len(),
                                        &value,
                                    );
                                    format!("for {pattern} in {value}")
                                }
                            }
                        };
                        (header.as_str(), semicolon)
                    } else {
                        write!(code, "{indent}")?;
                        (node.value.as_str(), false)
                    };
                    let separator = code_separator(header, &indent, " ");
                    writeln!(code, "{header}{separator}{{")?;
                    pending.extend([
                        Step::Visit(destination(id, 1), depth),
                        if semicolon {
                            Step::EndStatement(depth)
                        } else {
                            Step::End(depth)
                        },
                        Step::Visit(then, depth + 1),
                    ]);
                    self.record(start..code.len(), id);
                    continue;
                }
                Kind::HttpAction(action) => {
                    match api_nodes::statement(
                        Statement {
                            flow: self,
                            values: &mut emitter,
                            node,
                            id,
                            code,
                            indent: &indent,
                        },
                        action,
                    )? {
                        Effect::Continue | Effect::EntryAction => {}
                        Effect::Terminal => {
                            self.record(start..code.len(), id);
                            continue;
                        }
                    }
                }
                Kind::HttpJsonObject
                | Kind::HttpJsonRead
                | Kind::HttpResponse(_)
                | Kind::HttpServe
                | Kind::HttpRoute(_)
                | Kind::HttpBind
                | Kind::HttpRegister
                | Kind::HttpRouter => {
                    let extension = self.extension.context("Missing node plugin")?;
                    match extension.statement(Statement {
                        flow: self,
                        values: &mut emitter,
                        node,
                        id,
                        code,
                        indent: &indent,
                    })? {
                        Effect::Continue => {}
                        Effect::EntryAction => serves = true,
                        Effect::Terminal => {
                            self.record(start..code.len(), id);
                            continue;
                        }
                    }
                }
                Kind::Start
                | Kind::JsonOp(_)
                | Kind::Select
                | Kind::Literal
                | Kind::Unit
                | Kind::Integer
                | Kind::Text
                | Kind::Boolean
                | Kind::Add
                | Kind::Less
                | Kind::Greater
                | Kind::Equal
                | Kind::NotEqual
                | Kind::LessEqual
                | Kind::GreaterEqual
                | Kind::Variant(_)
                | Kind::RustExpr
                | Kind::RustSyntax
                | Kind::RustFunctionResult
                | Kind::Operator(_)
                | Kind::BreakStruct
                | Kind::RustCall => anyhow::bail!("Node #{} cannot receive execution", id.0),
            }
            self.record(start..code.len(), id);
            pending.push(Step::Visit(then, depth));
        }
        Ok(serves)
    }
}

fn binding_source(binding: &LocalBinding) -> Result<String> {
    match binding {
        LocalBinding::Named {
            name,
            rust_type,
            mutable,
            by_ref,
        } => {
            let name = name.trim();
            syn::parse_str::<syn::Ident>(name).context("Enter a valid variable name")?;
            let borrow = if *by_ref { "ref " } else { "" };
            let mutable = if *mutable { "mut " } else { "" };
            let mut source = format!("let {borrow}{mutable}{name}");
            let ty = rust_type.trim();
            if !ty.is_empty() {
                syn::parse_str::<syn::Type>(ty).context("Enter a valid variable type")?;
                write!(source, ": {ty}")?;
            }
            Ok(source)
        }
        LocalBinding::Pattern(pattern) => {
            let source = format!("let {}", pattern.trim());
            let statement = syn::parse_str::<syn::Stmt>(&format!("{source};"))
                .context("Enter a valid binding pattern")?;
            anyhow::ensure!(
                matches!(statement, syn::Stmt::Local(local) if local.init.is_none()),
                "The binding pattern must not contain an initializer"
            );
            Ok(source)
        }
    }
}

fn code_separator(code: &str, indent: &str, default: &str) -> String {
    if code.lines().last().is_some_and(|line| line.contains("//")) {
        format!("\n{indent}")
    } else {
        default.into()
    }
}

pub fn missing_input(node: &Node, id: NodeId, slot: usize) -> String {
    let (label, _) = node
        .pin(slot, false)
        .unwrap_or(("?", crate::graph::Signal::Value));
    format!("Connect `{label}` on {} #{}", node.name(), id.0)
}
