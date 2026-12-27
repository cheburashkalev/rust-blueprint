use crate::graph::{BreakTargets, Kind, Node, NodeId, RustAction};

pub(in crate::gpui_editor) fn is_break(node: &Node) -> bool {
    matches!(node.kind, Kind::RustAction(RustAction::Break(_)))
}

/// One projection keeps the canvas, hit testing and Details in agreement.
/// Invalid old values remain visible so their wires can still be disconnected.
pub(in crate::gpui_editor) struct Display {
    pub title: String,
    pub diagnostic: Option<String>,
    pub supports_value: bool,
    pub has_saved_value: bool,
}

impl Display {
    pub fn new(node: &Node, targets: &BreakTargets, wired_value: bool) -> Self {
        let resolved = targets.resolved.as_ref();
        Self {
            title: resolved.map_or_else(|| "Break → No target".into(), |target| {
                format!("Break → {}", target.caption())
            }),
            diagnostic: targets.diagnostic.clone(),
            supports_value: resolved.is_some_and(|target| target.supports_value()),
            has_saved_value: wired_value || node.default_at(1).is_some(),
        }
    }

    pub fn has_value(&self) -> bool {
        self.supports_value || self.has_saved_value
    }

    pub fn shows_pin(&self, output: bool, slot: usize) -> bool {
        !output && (slot == 0 || (slot == 1 && self.has_value()))
    }
}

pub(in crate::gpui_editor) fn current_target(node: &Node, targets: &BreakTargets) -> String {
    match (node.jump_label(), &targets.resolved) {
        (Some(""), Some(target)) => format!("Nearest loop · {}", target.caption()),
        (Some(label), None) if !label.is_empty() => format!("Unresolved · {label}"),
        (_, Some(target)) => target.caption(),
        _ => "No enclosing target".into(),
    }
}

pub(in crate::gpui_editor) fn target_options(
    targets: &BreakTargets,
    has_saved_value: bool,
) -> Vec<(String, Option<NodeId>)> {
    let mut options = Vec::new();
    if let Some(nearest) = targets.nearest_unlabeled
        && let Some(target) = targets.targets.iter().find(|target| target.id == nearest)
        && (!has_saved_value || target.supports_value())
    {
        options.push((format!("Nearest loop · {}", target.caption()), None));
    }
    options.extend(targets.targets.iter()
        .filter(|target| target.addressable && (target.label.is_some() || target.can_label()) && (!has_saved_value || target.supports_value()))
        // A menu caption must be unique even if several enclosing loops
        // have the same kind and do not yet have Rust labels.
        .map(|target| {
            let label = if target.label.is_some() {
                target.caption()
            } else {
                format!("{} · #{}", target.caption(), target.id.0)
            };
            (label, Some(target.id))
        }));
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Graph, Link, LoopKind, Pin};

    #[test]
    fn break_details_and_canvas_agree_on_target_visibility_and_legacy_value() {
        let mut graph = Graph::empty();
        let outer = NodeId(1);
        let middle = NodeId(2);
        let nearest = NodeId(3);
        let exit = NodeId(4);
        let mut while_node = Node::new(Kind::Loop(LoopKind::While, false));
        while_node.loop_label = "'game".into();
        let mut node = Node::new(Kind::RustAction(RustAction::Break(true)));
        node.set_jump_label("'game");
        graph.nodes.insert(outer, Node::new(Kind::Loop(LoopKind::Infinite, false)));
        graph.nodes.insert(middle, Node::new(Kind::Loop(LoopKind::Infinite, false)));
        graph.nodes.insert(nearest, while_node);
        graph.nodes.insert(exit, node.clone());
        graph.links.extend([(NodeId(0), outer), (outer, middle), (middle, nearest), (nearest, exit)].map(|(from, to)| Link {
            from: Pin { node: from, slot: 0 },
            to: Pin { node: to, slot: 0 },
        }));
        let Some(targets) = graph.break_targets(exit) else { panic!("Break targets are missing") };
        let view = Display::new(&node, &targets, false);
        assert!(view.title.contains("While") && view.title.contains("'game"));
        assert!(view.shows_pin(false, 0));
        assert!(!view.shows_pin(false, 1) && !view.shows_pin(true, 0));
        assert!(Display::new(&node, &targets, true).shows_pin(false, 1));
        let options = target_options(&targets, false);
        assert_eq!(options.first().map(|(_, target)| *target), Some(None));
        assert_ne!(options[2].0, options[3].0);
        assert_eq!(target_options(&targets, true).iter().map(|(_, target)| *target).collect::<Vec<_>>(),
            vec![Some(middle), Some(outer)]);
        let value_loop = BreakTargets { resolved: targets.targets.iter().find(|target| target.id == middle).cloned(), ..targets };
        assert!(Display::new(&node, &value_loop, false).shows_pin(false, 1));
    }
}
