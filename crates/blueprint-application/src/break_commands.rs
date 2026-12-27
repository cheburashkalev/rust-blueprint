//! User edits for a structured Break. Resolving a target never edits Rust.
use crate::{Document, graph::{Graph, Kind, Link, NodeId, Pin, RustAction}, session::EditorSession};
use anyhow::{Context as _, Result, ensure};
use syn::spanned::Spanned as _;

fn is_break(graph: &Graph, id: NodeId) -> bool {
    graph.nodes.get(&id).is_some_and(|node| matches!(node.kind, Kind::RustAction(RustAction::Break(_))))
}

fn parse_prefix(value: &str) -> Result<syn::ExprBreak> {
    let trimmed = value.trim_end();
    syn::parse_str::<syn::ExprBreak>(trimmed.strip_suffix(';').unwrap_or(trimmed))
        .context("This saved Rust break cannot be retargeted without rewriting its source")
}

/// Replace only the label token. Keep comments, a legacy inline expression,
/// and any verbatim trailing semicolon.
fn retarget_prefix(value: &str, label: Option<&str>) -> Result<String> {
    let jump = parse_prefix(value)?;
    if jump.label.is_none() && label.is_none() {
        return Ok(value.to_owned());
    }
    let mut updated = value.to_owned();
    if let Some(previous) = jump.label {
        let range = previous.span().byte_range();
        ensure!(updated.get(range.clone()).is_some(), "Invalid saved break label range");
        updated.replace_range(range, label.unwrap_or(""));
    } else if let Some(label) = label {
        let at = jump.break_token.span().byte_range().end;
        ensure!(updated.is_char_boundary(at), "Invalid saved break token range");
        updated.insert_str(at, &format!(" {label}"));
    }
    parse_prefix(&updated)?;
    Ok(updated)
}

impl EditorSession {
    fn ensure_break_writable(&self) -> Result<()> {
        if let Some(reason) = self.document.as_ref().and_then(Document::read_only_reason) {
            anyhow::bail!("Read only. {reason}");
        }
        Ok(())
    }

    /// None uses Rust's unlabeled destination. An explicit unlabeled outer
    /// loop receives a fresh label in the same graph edit, not on preview.
    pub fn set_break_target(&mut self, id: NodeId, selected: Option<NodeId>) -> Result<bool> {
        self.ensure_break_writable()?;
        let scope = self.graph.break_targets(id).context("Select a Break node")?;
        let desired = selected.or(scope.nearest_unlabeled)
            .context("An unlabeled Break cannot leave this scope")?;
        let target = scope.targets.iter().find(|target| target.id == desired)
            .context("This target does not enclose the Break")?;
        let node = self.graph.nodes.get(&id).context("Missing Break")?;
        let inline = parse_prefix(&node.value)?.expr.is_some();
        let has_value = inline || node.default_at(1).is_some()
            || self.graph.links.iter().any(|link| link.to == (Pin { node: id, slot: 1 }));
        ensure!(!has_value || target.supports_value(),
            "{} cannot receive a break value. Disconnect or clear Value first.", target.caption());
        let mut updated = self.graph.clone();
        let label = if selected.is_none() {
            None
        } else if let Some(label) = &target.label {
            ensure!(target.addressable, "{label} is shadowed by a nearer target. Rename one of the labels first.");
            Some(label.clone())
        } else if scope.nearest_unlabeled == Some(desired) {
            None
        } else {
            ensure!(target.can_label(), "Add a Rust label to this target before selecting it");
            // Include fragments, raw Rust, and existing jumps. An auto-label
            // must not capture a reference which previously had another target.
            let existing = serde_json::to_string(&self.graph)?;
            let label = (1_u64..).map(|suffix| format!("'bp_loop_{suffix}"))
                .find(|candidate| !existing.contains(candidate) && !existing.contains(&format!("'r#{}", &candidate[1..])))
                .context("No unused Rust loop label")?;
            updated.nodes.get_mut(&desired).context("Missing enclosing target")?.loop_label = label.clone();
            Some(label)
        };
        updated.nodes.get_mut(&id).context("Missing Break")?.value =
            retarget_prefix(&node.value, label.as_deref())?;
        let resolved = updated.break_targets(id).context("Missing Break after edit")?;
        ensure!(
            resolved.diagnostic.is_none() && resolved.resolved.is_some_and(|target| target.id == desired),
            "{}", resolved.diagnostic.as_deref().unwrap_or("The chosen Rust target cannot be addressed")
        );
        if updated == self.graph {
            return Ok(false);
        }
        self.graph = updated;
        Ok(true)
    }

    /// An invalid imported fallback is never removed implicitly. The explicit
    /// repair is limited to a saved default; existing wires and opaque text
    /// still use their respective disconnect/retarget flows.
    pub fn clear_break_saved_value(&mut self, id: NodeId) -> Result<bool> {
        self.ensure_break_writable()?;
        let target = self.graph.break_targets(id).context("Select a Break node")?;
        ensure!(target.resolved.is_none_or(|target| !target.supports_value()),
            "Use the Value field when the target accepts a value");
        let node = self.graph.nodes.get_mut(&id).context("Missing Break")?;
        if node.default_at(1).is_none() {
            return Ok(false);
        }
        node.set_default(1, None)?;
        Ok(true)
    }

    pub(crate) fn validate_break_value(&self, pin: Pin) -> Result<()> {
        if pin.slot != 1 || !is_break(&self.graph, pin.node) {
            return Ok(());
        }
        let scope = self.graph.break_targets(pin.node).context("Missing Break")?;
        let target = scope.resolved.context("Connect Break to a value-producing loop or labeled block first")?;
        ensure!(target.supports_value(), "{} cannot receive a break value", target.caption());
        ensure!(
            !self.graph.nodes.get(&pin.node).is_some_and(|node| parse_prefix(&node.value).is_ok_and(|jump| jump.expr.is_some())),
            "The saved Break already has a Rust value"
        );
        Ok(())
    }

    pub(super) fn validate_break_link(&self, link: Link, moving: Option<Link>) -> Result<()> {
        if moving == Some(link) {
            return Ok(());
        }
        ensure!(!is_break(&self.graph, link.from.node), "Break is terminal; continue from the enclosing scope instead");
        self.validate_break_value(link.to)
    }

    pub fn check_break_targets(&self) -> Result<()> {
        if let Some(reason) = self.graph.break_target_index().into_values()
            .filter(|target| target.reachable).find_map(|target| target.diagnostic)
        {
            anyhow::bail!("{reason}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis::Analyzer, graph::{LoopKind, Node}, plugins::Plugins};

    fn pin(node: NodeId, slot: usize) -> Pin { Pin { node, slot } }

    fn nested() -> Result<(EditorSession, NodeId, NodeId, NodeId)> {
        let mut graph = Graph::empty();
        let outer = graph.add(Kind::Loop(LoopKind::Infinite, false), [1., 4.])?;
        let inner = graph.add(Kind::Loop(LoopKind::While, false), [-20., -16.])?;
        let exit = graph.place(Node::palette(Kind::RustAction(RustAction::Break(true))), [0., 0.])?;
        for (from, to) in [(NodeId(0), outer), (outer, inner), (inner, exit)] {
            graph.connect(Link { from: pin(from, 0), to: pin(to, 0) })?;
        }
        Ok((EditorSession::new(graph, Plugins::default(), Analyzer::default()), outer, inner, exit))
    }

    #[test]
    fn break_target_edit_labels_outer_once_without_capturing_existing_labels() -> Result<()> {
        let (mut session, outer, inner, exit) = nested()?;
        session.graph.nodes.get_mut(&inner).context("inner loop")?.loop_label = "'bp_loop_1".into();
        session.graph.nodes.get_mut(&exit).context("exit")?.value = "break /* retain me */".into();
        let opaque = session.graph.add(Kind::RustStatement, [3., 3.])?;
        session.graph.nodes.get_mut(&opaque).context("opaque Rust")?.value = "// 'r#bp_loop_2".into();
        session.set_graph(session.graph.clone());
        assert!(session.set_break_target(exit, Some(outer))?);
        assert_eq!(session.graph.nodes[&outer].loop_label, "'bp_loop_3");
        assert!(session.graph.nodes[&exit].value.contains("/* retain me */"));
        assert!(session.checkpoint("Change Break target", vec![])?);
        assert_eq!(session.edit_history.undo_len(), 1);
        let transaction = session.edit_history.undo().context("undo")?;
        let before = transaction.undo_graph().context("undo graph")?;
        assert!(before.nodes[&outer].loop_label.is_empty());
        assert_eq!(before.break_targets(exit).and_then(|x| x.resolved).map(|target| target.id), Some(inner));
        assert_eq!(session.graph.break_targets(exit).and_then(|x| x.resolved).map(|target| target.id), Some(outer));
        assert!(!session.set_break_target(exit, Some(outer))?);
        Ok(())
    }

    #[test]
    fn break_target_preserves_values_and_refuses_dead_output_and_unknown_targets() -> Result<()> {
        let (mut session, outer, inner, exit) = nested()?;
        let literal = session.graph.add(Kind::Integer, [0., 0.])?;
        let edge = Link { from: pin(literal, 0), to: pin(exit, 1) };
        assert!(session.plan_wire(edge, None, None).is_err());
        session.set_break_target(exit, Some(outer))?;
        let value = session.plan_wire(edge, None, None)?;
        session.apply_wire(value, None);
        let old = session.graph.clone();
        assert!(session.set_break_target(exit, Some(inner)).is_err());
        assert!(session.set_break_target(exit, Some(literal)).is_err());
        assert_eq!(session.graph, old);
        assert_eq!(session.graph.nodes[&exit].pin_count(true), 0);
        let spare = session.graph.add(Kind::Print, [0., 0.])?;
        assert!(session.plan_wire(Link { from: pin(exit, 0), to: pin(spare, 0) }, None, None).is_err());
        session.check_break_targets()?;
        Ok(())
    }

    #[test]
    fn break_preflight_flags_reached_invalid_value_but_not_dormant_break() -> Result<()> {
        let (mut session, _, _, exit) = nested()?;
        let dormant = session.graph.place(Node::palette(Kind::RustAction(RustAction::Break(true))), [0., 0.])?;
        session.graph.nodes.get_mut(&exit).context("exit")?.set_default(1, Some("42".into()))?;
        let error = session.check_break_targets().err().context("invalid reached Break")?;
        assert!(error.to_string().contains("While cannot receive a break value"));
        session.refresh_node_issues();
        assert!(session.node_issues[&exit].starts_with("Error:"));
        assert!(session.node_issues[&dormant].starts_with("Warning:"));
        assert!(session.clear_break_saved_value(exit)?);
        assert!(!session.clear_break_saved_value(exit)?);
        session.check_break_targets()?;
        session.refresh_node_issues();
        assert!(!session.node_issues.contains_key(&exit));
        assert!(session.node_issues.contains_key(&dormant));
        Ok(())
    }
}
