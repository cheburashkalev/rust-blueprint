use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

use super::{Graph, Kind, Link, Node, NodeId, Pin, RustAction, Signal};

/// Evaluation is a property of the graph operation, independent of the Rust
/// return type. No Rust signature is sufficient evidence of purity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallEvaluation {
    /// Exactly once each time execution reaches the card, even without a result.
    OnExec,
    /// Re-evaluated at each use that Rust actually reaches.
    PerUse,
    /// Old RustCall graphs share materialized arguments within one statement,
    /// but expressions nested in syntax can still be inlined.
    LegacyValue,
}

impl CallEvaluation {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::OnExec => "1× Exec",
            Self::PerUse => "Each use",
            Self::LegacyValue => "Legacy",
        }
    }
    pub const fn explanation(self) -> &'static str {
        match self {
            Self::OnExec => {
                "Runs once each time Exec reaches this call. Connected consumers share the result."
            }
            Self::PerUse => {
                "Runs at each evaluated use. Unused results are skipped. Effects may repeat."
            }
            Self::LegacyValue => {
                "Legacy value call. A statement can share its temporary, but inline uses may repeat effects."
            }
        }
    }
}

impl Node {
    pub fn call_evaluation(&self) -> Option<CallEvaluation> {
        match self.kind {
            Kind::RustCallExec | Kind::RustInvoke => Some(CallEvaluation::OnExec),
            Kind::RustFunctionResult => Some(CallEvaluation::PerUse),
            Kind::RustCall => Some(CallEvaluation::LegacyValue),
            _ => None,
        }
    }

    pub fn call_switch_label(&self) -> Option<&'static str> {
        self.other_call_mode().map(|mode| {
            if mode == Kind::RustCallExec {
                "Run on Exec"
            } else {
                "Run at each use"
            }
        })
    }

    pub fn call_name(&self) -> Option<&str> {
        if let Some(function) = &self.function {
            return function.path.rsplit("::").next();
        }
        let syntax = self.syntax.as_ref()?;
        if !matches!(
            self.kind,
            Kind::RustInvoke | Kind::RustCallExec | Kind::RustFunctionResult
        ) {
            return None;
        }
        let (kind, path) = syntax.title.split_once(" · ")?;
        match kind {
            "Call" | "Method" | "Result" => path.rsplit("::").next(),
            _ => None,
        }
    }

    pub fn other_call_mode(&self) -> Option<Kind> {
        match self.kind {
            Kind::RustCall | Kind::RustFunctionResult
                if self
                    .function
                    .as_ref()
                    .is_none_or(crate::rust_nodes::RustFunction::has_result) =>
            {
                Some(Kind::RustCallExec)
            }
            Kind::RustCallExec
                if self
                    .function
                    .as_ref()
                    .is_none_or(crate::rust_nodes::RustFunction::has_result) =>
            {
                Some(Kind::RustFunctionResult)
            }
            Kind::RustInvoke
                if self.syntax.as_ref().is_some_and(|syntax| {
                    syntax.title == "Call"
                        || syntax.title.starts_with("Call · ")
                        || syntax.title.starts_with("Method · ")
                }) =>
            {
                Some(Kind::RustFunctionResult)
            }
            _ => None,
        }
    }
}

impl Graph {
    pub fn switch_call_mode(&mut self, id: NodeId) -> Result<()> {
        let mut changed = self.clone();
        let node = changed.nodes.get_mut(&id).context("Missing call node")?;
        let mode = node
            .other_call_mode()
            .context("This node has no other call mode")?;
        let as_exec = mode == Kind::RustCallExec;
        let mut tail = false;
        if let Some(syntax) = &mut node.syntax {
            let name = syntax
                .title
                .split_once(" · ")
                .map(|(_, name)| name.to_owned());
            let label = if as_exec { "Call" } else { "Result" };
            syntax.title = name.map_or_else(
                || {
                    if as_exec {
                        "Call".into()
                    } else {
                        "Function result".into()
                    }
                },
                |name| format!("{label} · {name}"),
            );
            if node.kind == Kind::RustInvoke {
                let last = syntax
                    .fragments
                    .last_mut()
                    .context("Missing call expression")?;
                if last.ends_with(';') {
                    last.pop();
                } else {
                    tail = true;
                }
            }
        }
        node.shift_defaults(0, as_exec);
        node.kind = mode;
        let position = node.position;
        let exec = Pin { node: id, slot: 0 };
        if as_exec {
            for link in changed
                .links
                .iter_mut()
                .chain(changed.routes.iter_mut().map(|route| &mut route.link))
            {
                if link.to.node == id {
                    link.to.slot += 1;
                }
                if link.from.node == id {
                    link.from.slot += 1;
                }
            }
            changed.insert_before_consumer(exec)?;
        } else {
            changed.routes.retain_mut(|route| {
                let link = &mut route.link;
                if link.to == exec || link.from == exec {
                    return false;
                }
                if link.to.node == id {
                    link.to.slot -= 1;
                }
                if link.from.node == id {
                    link.from.slot -= 1;
                }
                true
            });
            let mut before = None;
            let mut after = None;
            let mut kept = 0;
            changed.links.retain_mut(|link| {
                if link.to == exec {
                    before = Some((kept, link.from));
                    return false;
                }
                if link.from == exec {
                    after = Some(link.to);
                    return false;
                }
                if link.to.node == id {
                    link.to.slot -= 1;
                }
                if link.from.node == id {
                    link.from.slot -= 1;
                }
                kept += 1;
                true
            });
            if tail {
                let node = changed.add(
                    Kind::RustAction(RustAction::Evaluate(false)),
                    [position[0] + 212.0, position[1]],
                )?;
                let result = Pin { node, slot: 0 };
                changed.connect(Link {
                    from: exec,
                    to: Pin { node, slot: 1 },
                })?;
                if let Some((_, from)) = before {
                    changed.connect(Link { from, to: result })?;
                }
                if let Some(to) = after {
                    changed.connect(Link { from: result, to })?;
                }
            } else if let (Some((index, from)), Some(to)) = (before, after) {
                changed.connect(Link { from, to })?;
                changed.links[index..].rotate_right(1);
            }
        }
        *self = changed;
        Ok(())
    }

    /// Find execution statements that demand a value. Moving a call into
    /// execution must not turn conditional evaluation into eager evaluation.
    pub fn evaluation_consumers(&self, targets: &[Pin]) -> Result<BTreeSet<NodeId>> {
        let mut uses: BTreeMap<NodeId, Vec<Pin>> = BTreeMap::new();
        for link in &self.links {
            if self.nodes[&link.from.node]
                .pin(link.from.slot, true)
                .is_some_and(|(_, s)| s != Signal::Flow)
            {
                uses.entry(link.from.node).or_default().push(link.to);
            }
        }
        let mut visited = BTreeSet::new();
        let mut pending = targets.to_vec();
        let mut statements = BTreeSet::new();
        while let Some(to) = pending.pop() {
            if !visited.insert(to) {
                continue;
            }
            let node = self.nodes.get(&to.node).context("Missing consumer")?;
            ensure!(
                !(to.slot == 1 && node.lazy_default()),
                "Keep Default inline. It runs only for None or Err."
            );
            ensure!(
                node.kind != Kind::Select || to.slot == 0,
                "Keep Select alternatives inline. Only the selected expression runs."
            );
            ensure!(
                !(to.slot == 1
                    && node
                        .adapter()
                        .is_some_and(|a| a.conversion == super::Conversion::Checked)),
                "Keep On error inline. It only runs when TryFrom fails."
            );
            ensure!(
                !(to.slot == 1
                    && matches!(
                        node.kind,
                        Kind::Operator(super::Operator::And | super::Operator::Or)
                    )),
                "Keep the right side of && or || inline. Exec would run even when Rust skips it."
            );
            ensure!(
                !matches!(
                    node.kind,
                    Kind::Loop(super::LoopKind::While, _) | Kind::RustElseIf
                ),
                "Keep this condition inline to preserve conditional or repeated evaluation."
            );
            if node.pin(0, false).is_some_and(|(_, s)| s == Signal::Flow) {
                statements.insert(to.node);
            } else if let Some(next) = uses.get(&to.node) {
                pending.extend(next);
            }
        }
        Ok(statements)
    }

    fn insert_before_consumer(&mut self, exec: Pin) -> Result<()> {
        let result = Pin { slot: 1, ..exec };
        let targets = self
            .links
            .iter()
            .filter(|l| l.from == result)
            .map(|l| l.to)
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return Ok(());
        }
        let consumers = self.evaluation_consumers(&targets)?;
        ensure!(
            !consumers.is_empty(),
            "Connect a consumer to execution before changing mode."
        );
        let parents = self
            .links
            .iter()
            .filter(|l| {
                self.nodes[&l.from.node]
                    .pin(l.from.slot, true)
                    .is_some_and(|(_, s)| s == Signal::Flow)
            })
            .map(|l| (l.to.node, *l))
            .collect::<BTreeMap<_, _>>();
        // The earliest consumer must itself dominate every other consumer.
        // Hoisting above a branch would execute effects on the untaken path.
        let mut first = None;
        for &consumer in &consumers {
            let mut id = consumer;
            let mut earliest = consumer;
            for _ in 0..self.nodes.len() {
                if self.nodes[&id].kind == Kind::Start {
                    break;
                }
                id = parents
                    .get(&id)
                    .context("Connect consumers to execution before changing mode.")?
                    .from
                    .node;
                if consumers.contains(&id) {
                    earliest = id;
                }
            }
            ensure!(self.nodes[&id].kind == Kind::Start, "Cyclic execution path");
            ensure!(
                first.is_none_or(|n| n == earliest),
                "Consumers are on independent branches. Choose an explicit execution path."
            );
            first = Some(earliest);
        }
        let first = first.context("Missing first consumer")?;
        let before = parents[&first];
        self.check_call_order(result, first)?;
        self.insert_into_wire_at(
            before,
            exec.node,
            (0, 0),
            self.route_points(before).len() / 2,
        )
    }

    // Check earlier arguments on the first path only. Their evaluation
    // cannot be moved after an unknown call without evidence of purity.
    fn check_call_order(&self, result: Pin, first: NodeId) -> Result<()> {
        let inputs = self
            .links
            .iter()
            .map(|l| (l.to, l.from))
            .collect::<BTreeMap<_, _>>();
        let mut downstream: BTreeMap<Pin, Vec<Pin>> = BTreeMap::new();
        for link in &self.links {
            downstream.entry(link.from).or_default().push(link.to);
        }
        let mut path = BTreeSet::new();
        let mut pending = vec![result];
        while let Some(pin) = pending.pop() {
            if let Some(next) = downstream.get(&pin) {
                for &to in next {
                    if !path.insert(to) {
                        continue;
                    }
                    let n = &self.nodes[&to.node];
                    if n.pin(0, false).is_none_or(|(_, s)| s != Signal::Flow) {
                        pending.extend((0..n.pin_count(true)).map(|slot| Pin {
                            node: to.node,
                            slot,
                        }));
                    }
                }
            }
        }
        let mut id = first;
        for _ in 0..self.nodes.len() {
            let node = &self.nodes[&id];
            let target = (0..node.pin_count(false))
                .map(|slot| Pin { node: id, slot })
                .find(|p| path.contains(p))
                .context("Missing call argument path")?;
            ensure!(
                node.kind != Kind::RustSyntax,
                "This Rust expression may delay evaluation. Keep the nested call inline."
            );
            for slot in 0..target.slot {
                let safe = if let Some(arg) = inputs.get(&Pin { node: id, slot }) {
                    let input = &self.nodes[&arg.node];
                    input
                        .pin(arg.slot, true)
                        .is_some_and(|(_, s)| s == Signal::Flow)
                        || matches!(
                            input.kind,
                            Kind::Start
                                | Kind::Literal
                                | Kind::Integer
                                | Kind::Boolean
                                | Kind::Text
                                | Kind::Unit
                                | Kind::RustCallExec
                        )
                } else {
                    node.default_at(slot)
                        .is_none_or(|v| syn::parse_str::<syn::Lit>(v).is_ok())
                };
                ensure!(
                    safe,
                    "An earlier argument may have side effects. Keep this call inline or sequence the earlier argument first."
                );
            }
            let arg = inputs[&target];
            if arg == result {
                return Ok(());
            }
            id = arg.node;
        }
        anyhow::bail!("Cyclic call dependency")
    }
}

#[cfg(test)]
#[path = "call_mode_tests.rs"]
mod tests;
