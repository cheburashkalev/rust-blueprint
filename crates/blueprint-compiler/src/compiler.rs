use std::{cell::RefCell, collections::BTreeMap, fmt::Write, ops::Range};

use anyhow::{Context, Result};
use syn::parse::Parser;

use crate::graph::{
    CallEvaluation, EventReentryPolicy, Graph, Kind, LocalBinding, LoopKind, Node, NodeId, Pin,
    RustAction, Signal,
};

mod api_nodes;
mod json_ops;
mod values;
use values::ValueSite;
pub use values::{Values, is_variable_read};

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

/// Return the Rust expression used by the debugger to inspect a graph output pin.
/// A `RustFunctionResult` may be returned for a trace-only watch that instruments
/// the original evaluation site; callers must never send it to DAP `evaluate`.
pub fn debug_pin_expression(graph: &Graph, pin: Pin) -> Result<Option<String>> {
    let Some(node) = graph.nodes.get(&pin.node) else {
        return Ok(None);
    };
    let per_use_result = node.call_evaluation() == Some(CallEvaluation::PerUse)
        && node.kind == Kind::RustFunctionResult
        && (node.function.is_some() || node.syntax.is_some());
    if node
        .pin(pin.slot, true)
        .is_none_or(|(_, signal)| signal == Signal::Flow)
        || node.call_evaluation() == Some(CallEvaluation::PerUse) && !per_use_result
    {
        return Ok(None);
    }
    let inputs = graph
        .links
        .iter()
        .map(|link| (link.to, link.from))
        .collect();
    let spans = RefCell::default();
    let values = Values::new(graph, &inputs, None, None, &spans);
    // Imported local reads refer to their Rust binding, not a generated vN temporary.
    let expression = if values::is_variable_read(node)
        || matches!(
            node.kind,
            Kind::Literal | Kind::Integer | Kind::Text | Kind::Boolean | Kind::Unit
        ) {
        values.inline_value(pin)?
    } else {
        values.reference(pin)?
    };
    let Ok(parsed) = syn::parse_str::<syn::Expr>(&expression) else {
        return Ok(None);
    };
    if !per_use_result && debug_expression_has_calls(&parsed) {
        return Ok(None);
    }
    Ok(Some(expression))
}

/// Recover inline arithmetic for a hover when no generated temporary exists.
/// Keep saved watches and materialized values on their original bindings.
pub fn debug_inline_offset(graph: &Graph, pin: Pin, output: bool) -> Option<String> {
    use crate::graph::Operator;
    let source = if output {
        pin
    } else {
        graph.links.iter().find(|link| link.to == pin)?.from
    };
    let node = graph.nodes.get(&source.node)?;
    if source.slot != 0
        || !matches!(
            node.kind,
            Kind::Operator(Operator::Add | Operator::Subtract | Operator::Multiply)
        )
    {
        return None;
    }
    // Count each occurrence before inlining. A shared subgraph can expand
    // exponentially even if the graph has no cycles.
    let mut pending = vec![source.node];
    let mut remaining = 32usize;
    while let Some(id) = pending.pop() {
        remaining = remaining.checked_sub(1)?;
        for link in graph.links.iter().filter(|link| link.to.node == id) {
            if pending.len() >= remaining {
                return None;
            }
            pending.push(link.from.node);
        }
    }
    let inputs = graph
        .links
        .iter()
        .map(|link| (link.to, link.from))
        .collect();
    let spans = RefCell::default();
    Values::new(graph, &inputs, None, None, &spans)
        .inline_value(source)
        .ok()
}

/// Inline a bounded value graph for language analysis, never to execute it.
pub fn analysis_value_expression(graph: &Graph, pin: Pin) -> Option<String> {
    let inputs: BTreeMap<_, _> = graph.links.iter().map(|link| (link.to, link.from)).collect();
    let mut pending = vec![pin];
    let mut remaining = 32usize;
    while let Some(pin) = pending.pop() {
        remaining = remaining.checked_sub(1)?;
        let node = graph.nodes.get(&pin.node)?;
        if node.entry_input(pin.slot).is_some()
            || matches!(node.kind, Kind::Literal | Kind::Integer | Kind::Text | Kind::Boolean | Kind::Unit)
        {
            continue;
        }
        if !matches!(node.kind, Kind::RustCall | Kind::RustFunctionResult) {
            return None;
        }
        let f = node.function.as_ref()?;
        if !f.method && syn::parse_str::<syn::ExprPath>(&f.path).ok()?.path.segments.len() < 2 {
            return None;
        }
        for slot in 0..node.pin_count(false) {
            if let Some(&from) = inputs.get(&Pin { node: pin.node, slot }) {
                if pending.len() >= remaining {
                    return None;
                }
                pending.push(from);
            } else {
                match syn::parse_str::<syn::Expr>(node.default_at(slot)?).ok()? {
                    syn::Expr::Lit(_) => {},
                    syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_))
                        && matches!(*u.expr, syn::Expr::Lit(_)) => {},
                    _ => return None,
                }
            }
        }
    }
    let spans = RefCell::default();
    let expr = Values::new(graph, &inputs, None, None, &spans).inline_value(pin).ok()?;
    (expr.len() <= 4096).then_some(expr)
}

fn debug_expression_has_calls(expression: &syn::Expr) -> bool {
    struct Calls(bool);
    impl<'ast> syn::visit::Visit<'ast> for Calls {
        fn visit_expr_call(&mut self, expression: &'ast syn::ExprCall) {
            self.0 = true;
            syn::visit::visit_expr_call(self, expression);
        }

        fn visit_expr_method_call(&mut self, expression: &'ast syn::ExprMethodCall) {
            self.0 = true;
            syn::visit::visit_expr_method_call(self, expression);
        }

        fn visit_expr_macro(&mut self, _: &'ast syn::ExprMacro) {
            self.0 = true;
        }
    }

    let mut calls = Calls(false);
    syn::visit::Visit::visit_expr(&mut calls, expression);
    calls.0
}

/// Return a non-side-effecting expression for an input pin's current value.
pub fn debug_input_expression(graph: &Graph, pin: Pin) -> Result<Option<String>> {
    if let Some(link) = graph.links.iter().find(|link| link.to == pin) {
        return debug_pin_expression(graph, link.from);
    }
    let Some(source) = graph
        .nodes
        .get(&pin.node)
        .and_then(|node| node.input_defaults.get(&pin.slot))
    else {
        return Ok(None);
    };
    let Ok(expression) = syn::parse_str::<syn::Expr>(source) else {
        return Ok(None);
    };
    fn literal(expression: &syn::Expr) -> bool {
        match expression {
            syn::Expr::Lit(_) => true,
            syn::Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Neg(_)) => {
                matches!(&*unary.expr, syn::Expr::Lit(_))
            }
            _ => false,
        }
    }
    Ok(literal(&expression).then(|| source.clone()))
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

/// Emits the generated service shutdown channel used by HTTP server nodes.
/// The stdin listener lets the IDE request graceful shutdown on every OS; Ctrl+C
/// remains available when the generated service is run from a terminal.
pub(crate) fn emit_shutdown_signal(code: &mut String, indent: &str, id: NodeId) -> Result<String> {
    let sender = format!("__rust_blueprint_stop_sender_{}", id.0);
    let receiver = format!("__rust_blueprint_stop_receiver_{}", id.0);
    writeln!(
        code,
        "{indent}let ({sender}, {receiver}) = tokio::sync::oneshot::channel::<()>();"
    )?;
    writeln!(
        code,
        "{indent}std::thread::spawn(move || {{\n{indent}    let stdin = std::io::stdin();\n{indent}    let mut input = stdin.lock();\n{indent}    loop {{\n{indent}        let mut line = String::new();\n{indent}        match std::io::BufRead::read_line(&mut input, &mut line) {{\n{indent}            Ok(0) | Err(_) => std::thread::park(),\n{indent}            Ok(_) if line.trim_end_matches(|character| matches!(character, '\\r' | '\\n')) == \"RUST_BLUEPRINT_STOP\" => {{ let _ = {sender}.send(()); break; }}\n{indent}            Ok(_) => {{}}\n{indent}        }}\n{indent}    }}\n{indent}}});"
    )?;
    Ok(receiver)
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
    anyhow::ensure!(
        graph.user_event.is_none(),
        "User event functions require their Rust signature and cannot compile as a standalone entry point"
    );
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
    let mut nodes = flow.nodes.into_inner();
    if graph.user_event.is_some() {
        let (wrapped, body_start) = user_event_body(graph, start, &code)?;
        code = wrapped;
        nodes.shift(body_start);
    }
    Ok(Compilation { code, nodes })
}

fn user_event_body(graph: &Graph, start: NodeId, body: &str) -> Result<(String, usize)> {
    let event = graph
        .user_event
        .as_ref()
        .context("Missing user event settings")?;
    let start = graph.nodes.get(&start).context("Missing Start node")?;
    let mut names = Vec::new();
    let mut types = Vec::new();
    for input in &start.entry_inputs {
        syn::parse_str::<syn::Ident>(&input.name)
            .with_context(|| format!("Invalid user event parameter name `{}`", input.name))?;
        syn::parse_str::<syn::Type>(&input.rust_type)
            .with_context(|| format!("Invalid type for user event parameter `{}`", input.name))?;
        names.push(input.name.as_str());
        types.push(input.rust_type.as_str());
    }
    let payload_type = match types.as_slice() {
        [] => "()".to_owned(),
        [ty] => format!("({ty},)"),
        _ => format!("({},)", types.join(", ")),
    };
    let payload = match names.as_slice() {
        [] => "()".to_owned(),
        [name] => format!("({name},)"),
        _ => format!("({},)", names.join(", ")),
    };
    let unpack = match names.as_slice() {
        [] => "()".to_owned(),
        [name] => format!("({name},)"),
        _ => format!("({},)", names.join(", ")),
    };
    let mut code = String::new();
    let mut suffix = 0usize;
    let [
        dispatch_name,
        queue_name,
        active_name,
        enqueue_name,
        payload_name,
        guard_type,
        guard_name,
    ] = loop {
        let candidates = [
            format!("__rust_blueprint_dispatch_event_{suffix}"),
            format!("__RUST_BLUEPRINT_EVENT_QUEUE_{suffix}"),
            format!("__RUST_BLUEPRINT_EVENT_ACTIVE_{suffix}"),
            format!("__rust_blueprint_enqueue_event_{suffix}"),
            format!("__rust_blueprint_event_payload_{suffix}"),
            format!("__RustBlueprintEventGuard_{suffix}"),
            format!("__rust_blueprint_event_guard_{suffix}"),
        ];
        if candidates.iter().all(|candidate| {
            !body.contains(candidate)
                && !names.contains(&candidate.as_str())
                && !types.iter().any(|ty| ty.contains(candidate))
        }) {
            break candidates;
        }
        suffix += 1;
    };
    writeln!(
        code,
        "fn {dispatch_name}({}) {{",
        names
            .iter()
            .zip(&types)
            .map(|(name, ty)| format!("{name}: {ty}"))
            .collect::<Vec<_>>()
            .join(", ")
    )?;
    let body_start = code.len();
    code.push_str(body);
    if !body.ends_with('\n') {
        code.push('\n');
    }
    code.push_str("}\n");
    code.push_str(
        "std::thread_local! {\n\
             static __RUST_BLUEPRINT_EVENT_QUEUE: std::cell::RefCell<std::collections::VecDeque<Box<dyn std::any::Any>>> = std::cell::RefCell::new(std::collections::VecDeque::new());\n\
             static __RUST_BLUEPRINT_EVENT_ACTIVE: std::cell::Cell<bool> = std::cell::Cell::new(false);\n\
         }\n",
    );
    writeln!(
        code,
        "fn __rust_blueprint_enqueue_event(payload: Box<dyn std::any::Any>) {{\n\
             __RUST_BLUEPRINT_EVENT_QUEUE.with(|queue| {{\n\
                 let mut queue = queue.borrow_mut();\n\
                 if queue.len() >= {} {{ panic!(\"User event queue exceeded its dispatch limit\"); }}\n\
                 queue.push_back(payload);\n\
             }});\n\
         }}",
        event.dispatch_limit
    )?;
    writeln!(code, "let __rust_blueprint_event_payload = {payload};")?;
    code.push_str("if __RUST_BLUEPRINT_EVENT_ACTIVE.with(|active| active.get()) {\n");
    match event.reentry {
        EventReentryPolicy::Queue => {
            code.push_str(
                "    __rust_blueprint_enqueue_event(Box::new(__rust_blueprint_event_payload));\n    return;\n",
            );
        }
        EventReentryPolicy::Ignore => code.push_str("    return;\n"),
        EventReentryPolicy::Error => {
            code.push_str("    panic!(\"User event was called while already dispatching\");\n")
        }
    }
    code.push_str("}\n");
    code.push_str(
        "__rust_blueprint_enqueue_event(Box::new(__rust_blueprint_event_payload));\n\
         __RUST_BLUEPRINT_EVENT_ACTIVE.with(|active| active.set(true));\n\
         struct __RustBlueprintEventGuard;\n\
         impl Drop for __RustBlueprintEventGuard {\n\
             fn drop(&mut self) {\n\
                 __RUST_BLUEPRINT_EVENT_QUEUE.with(|queue| queue.borrow_mut().clear());\n\
                 __RUST_BLUEPRINT_EVENT_ACTIVE.with(|active| active.set(false));\n\
             }\n\
         }\n\
         let __rust_blueprint_event_guard = __RustBlueprintEventGuard;\n",
    );
    writeln!(code, "for _ in 0..{} {{", event.dispatch_limit)?;
    code.push_str(
        "    let __rust_blueprint_event_payload = __RUST_BLUEPRINT_EVENT_QUEUE.with(|queue| queue.borrow_mut().pop_front());\n\
             let Some(__rust_blueprint_event_payload) = __rust_blueprint_event_payload else { break; };\n\
             let __rust_blueprint_event_payload = match __rust_blueprint_event_payload.downcast::<",
    );
    code.push_str(&payload_type);
    code.push_str(
        ">() { Ok(payload) => *payload, Err(_) => panic!(\"Invalid user event payload\") };\n",
    );
    writeln!(code, "    let {unpack} = __rust_blueprint_event_payload;")?;
    writeln!(code, "    {dispatch_name}({});", names.join(", "))?;
    code.push_str("}\n");
    code.push_str(
        "if __RUST_BLUEPRINT_EVENT_QUEUE.with(|queue| !queue.borrow().is_empty()) {\n\
             panic!(\"User event exceeded its synchronous dispatch limit\");\n\
         }\n\
         drop(__rust_blueprint_event_guard);\n",
    );
    for (placeholder, replacement) in [
        ("__RUST_BLUEPRINT_EVENT_QUEUE", queue_name),
        ("__RUST_BLUEPRINT_EVENT_ACTIVE", active_name),
        ("__rust_blueprint_enqueue_event", enqueue_name),
        ("__rust_blueprint_event_payload", payload_name),
        ("__RustBlueprintEventGuard", guard_type),
        ("__rust_blueprint_event_guard", guard_name),
    ] {
        code = code.replace(placeholder, &replacement);
    }
    Ok((code, body_start))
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
    LeaveBreakScope,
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
        let mut break_scopes = Vec::new();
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
                Step::LeaveBreakScope => {
                    break_scopes.pop();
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
                    let pattern = match (body, self.graph.nodes[&id].result_binding(index + 3)) {
                        (None, Some("value")) => "Ok(_)",
                        (None, Some("error")) => "Err(_)",
                        _ => arm.pattern.as_str(),
                    };
                    writeln!(
                        code,
                        "{indent}{}{separator}=> {}",
                        pattern,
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
            emitter.statement = Some(id);
            let then = destination(id, 0);
            match node.kind {
                Kind::Print => {
                    let pin = Pin { node: id, slot: 1 };
                    let value = emitter.connected(pin, (code, &indent))?;
                    let value = value.with_context(|| missing_input(node, id, 1))?;
                    start = code.len();
                    let format = if node.print_debug { "{:?}" } else { "{}" };
                    write!(code, "{indent}println!(\"{format}\", ")?;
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
                            .inline_or_connected_at(value_pin, (code, &indent), ValueSite::Complete)?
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
                                    .inline_or_connected_at(pin, (code, &indent), ValueSite::Complete)?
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
                        RustAction::Return(semicolon) => (false, semicolon),
                        RustAction::Break(semicolon) => {
                            if let Some(targets) = self.graph.break_targets_in_scopes(id, &break_scopes)
                                && let Some(problem) = targets.diagnostic
                            {
                                anyhow::bail!(problem);
                            }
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
                    let site = if matches!(action, RustAction::Assign(_) | RustAction::Return(_) | RustAction::Break(_)) {
                        ValueSite::Complete
                    } else {
                        ValueSite::Grouped
                    };
                    let value =
                        emitter.inline_or_connected_at(Pin { node: id, slot: 1 }, (code, &indent), site)?;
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
                        .inline_input_at(Pin { node: id, slot: 1 }, ValueSite::Complete)?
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
                    // let-else forbids a top-level &&/|| initializer.
                    let site = if node.kind == Kind::RustLetElse { ValueSite::Grouped } else { ValueSite::Complete };
                    let value = emitter
                        .inline_or_connected_at(Pin { node: id, slot: 1 }, (code, &indent), site)?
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
                        emitter.inline_or_connected_at(Pin { node: id, slot: 1 }, (code, &indent), ValueSite::Complete)?;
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
                    start = code.len();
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
                                let site = if kind == LoopKind::While { ValueSite::Complete } else { ValueSite::Grouped };
                                let value = emitter
                                    .inline_input_at(Pin { node: id, slot: 1 }, site)?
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
                    break_scopes.push(id);
                    pending.extend([
                        Step::Visit(destination(id, 1), depth),
                        if semicolon {
                            Step::EndStatement(depth)
                        } else {
                            Step::End(depth)
                        },
                        Step::LeaveBreakScope,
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

#[cfg(test)]
mod debug_pin_tests {
    use super::*;

    #[test]
    fn inline_offset_follows_operator_wires_without_changing_watch_binding() -> Result<()> {
        use crate::graph::{Link, Operator};
        let mut graph = Graph::empty();
        let product = graph.add(Kind::Operator(Operator::Multiply), [0., 0.])?;
        let sum = graph.add(Kind::Operator(Operator::Add), [0., 0.])?;
        let target = Pin { node: sum, slot: 0 };
        let result = Pin {
            node: product,
            slot: 0,
        };
        graph.connect(Link {
            from: result,
            to: target,
        })?;
        for (slot, name) in ["y", "width"].into_iter().enumerate() {
            let mut node = Node::new(Kind::RustExpr);
            node.value = name.into();
            let id = graph.place(node, [0., 0.])?;
            graph.connect(Link {
                from: Pin { node: id, slot: 0 },
                to: Pin {
                    node: product,
                    slot,
                },
            })?;
        }
        assert_eq!(
            debug_inline_offset(&graph, result, true).as_deref(),
            Some("((y) * (width))")
        );
        assert_eq!(
            debug_inline_offset(&graph, target, false),
            debug_inline_offset(&graph, result, true)
        );
        assert_eq!(
            debug_input_expression(&graph, target)?,
            Some(format!("v{}", product.0))
        );
        Ok(())
    }

    #[test]
    fn debug_expressions_use_literal_values_and_materialized_node_names() -> Result<()> {
        let mut graph = Graph::demo();
        graph.nodes.insert(NodeId(0), Node::new(Kind::Start));
        assert_eq!(
            debug_pin_expression(
                &graph,
                Pin {
                    node: NodeId(1),
                    slot: 0,
                },
            )?,
            Some("19_i64".into())
        );
        assert_eq!(
            debug_pin_expression(
                &graph,
                Pin {
                    node: NodeId(3),
                    slot: 0,
                },
            )?,
            Some("v3".into())
        );
        Ok(())
    }

    #[test]
    fn debug_expressions_reject_execution_pins() -> Result<()> {
        let mut graph = Graph::demo();
        graph.nodes.insert(NodeId(0), Node::new(Kind::Start));
        assert_eq!(
            debug_pin_expression(
                &graph,
                Pin {
                    node: NodeId(0),
                    slot: 0,
                },
            )?,
            None
        );
        graph
            .nodes
            .insert(NodeId(90), Node::new(Kind::RustFunctionResult));
        assert_eq!(
            debug_pin_expression(
                &graph,
                Pin {
                    node: NodeId(90),
                    slot: 0,
                },
            )?,
            None,
            "watch evaluation must not call a per-use function again"
        );
        Ok(())
    }

    #[test]
    fn debug_input_expressions_follow_wires_without_re_evaluating_calls() -> Result<()> {
        let graph = Graph::demo();
        assert_eq!(
            debug_input_expression(
                &graph,
                Pin {
                    node: NodeId(4),
                    slot: 1,
                },
            )?,
            Some("v3".into())
        );
        Ok(())
    }
}
