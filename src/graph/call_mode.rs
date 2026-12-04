use anyhow::{Context, Result};

use super::{Graph, Kind, Link, Node, NodeId, Pin, RustAction, Signal};

impl Node {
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
        node.kind = mode;
        let position = node.position;
        let exec = Pin { node: id, slot: 0 };
        if as_exec {
            for link in &mut changed.links {
                if link.to.node == id {
                    link.to.slot += 1;
                }
                if link.from.node == id {
                    link.from.slot += 1;
                }
            }
            changed.insert_before_consumer(exec)?;
        } else {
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

    fn insert_before_consumer(&mut self, exec: Pin) -> Result<()> {
        let result = Pin { slot: 1, ..exec };
        let mut consumers = self.links.iter().filter(|link| link.from == result);
        let Some(consumer) = consumers.next() else {
            return Ok(());
        };
        if consumers.any(|other| other.to.node != consumer.to.node) {
            return Ok(());
        }
        let node = &self.nodes[&consumer.to.node];
        if node
            .pin(0, false)
            .is_none_or(|(_, signal)| signal != Signal::Flow)
            || matches!(
                node.kind,
                Kind::Loop(..) | Kind::RustLoop | Kind::RustElseIf
            )
        {
            return Ok(());
        }
        let to = Pin {
            slot: 0,
            ..consumer.to
        };
        if let Some(index) = self.links.iter().position(|link| link.to == to) {
            let from = self.links[index].from;
            self.connect(Link { from, to: exec })?;
            self.connect(Link { from: exec, to })?;
            self.links[index..].rotate_right(2);
        }
        Ok(())
    }
}
