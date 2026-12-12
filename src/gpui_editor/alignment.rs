use super::{node_size, pin_offset};
use crate::graph::{Graph, Link, NodeId};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(super) enum Alignment {
    Align(usize, f32),
    Space(usize),
    Straighten(Link),
}

impl Alignment {
    pub(super) const MENU: [(&'static str, Self); 8] = [
        ("Align left", Self::Align(0, 0.)),
        ("Align horizontal centers", Self::Align(0, 0.5)),
        ("Align right", Self::Align(0, 1.)),
        ("Align top", Self::Align(1, 0.)),
        ("Align vertical centers", Self::Align(1, 0.5)),
        ("Align bottom", Self::Align(1, 1.)),
        ("Space horizontally", Self::Space(0)),
        ("Space vertically", Self::Space(1)),
    ];

    pub(super) fn apply(self, graph: &mut Graph, selection: &BTreeSet<NodeId>, anchor: NodeId) {
        let Some(reference) = graph.nodes.get(&anchor) else {
            return;
        };
        let movable = |id: &NodeId| {
            graph
                .nodes
                .get(id)
                .is_some_and(|n| !n.kind.is_signature_node())
        };
        let mut group: Vec<_> = selection
            .iter()
            .copied()
            .filter(|id| *id == anchor || movable(id))
            .collect();
        if !group.contains(&anchor) {
            return;
        }
        match self {
            Self::Align(axis, fraction) => {
                let edge = reference.position[axis] + node_size(reference)[axis] * fraction;
                for id in group {
                    if id != anchor
                        && let Some(node) = graph.nodes.get_mut(&id)
                    {
                        node.position[axis] = edge - node_size(node)[axis] * fraction;
                    }
                }
            }
            Self::Space(axis) => {
                if group.len() < 3 {
                    return;
                }
                group.sort_by(|a, b| {
                    graph.nodes[a].position[axis].total_cmp(&graph.nodes[b].position[axis])
                });
                let first = &graph.nodes[&group[0]];
                let last = &graph.nodes[&group[group.len() - 1]];
                let span = last.position[axis] + node_size(last)[axis] - first.position[axis];
                let sizes: Vec<_> = group
                    .iter()
                    .map(|id| node_size(&graph.nodes[id])[axis])
                    .collect();
                let gap = ((span - sizes.iter().sum::<f32>()) / (group.len() - 1) as f32).max(0.);
                let Some(pivot) = group.iter().position(|id| *id == anchor) else {
                    return;
                };
                let mut cursor = reference.position[axis]
                    - sizes[..pivot].iter().sum::<f32>()
                    - gap * pivot as f32;
                for (id, size) in group.into_iter().zip(sizes) {
                    if id != anchor
                        && let Some(node) = graph.nodes.get_mut(&id)
                    {
                        node.position[axis] = cursor;
                    }
                    cursor += size + gap;
                }
            }
            Self::Straighten(link) => {
                if !graph.links.contains(&link)
                    || !group.contains(&link.from.node)
                    || !group.contains(&link.to.node)
                    || link.from.node == link.to.node
                {
                    return;
                }
                let from = pin_offset(&graph.nodes[&link.from.node], link.from.slot, true);
                let to = pin_offset(&graph.nodes[&link.to.node], link.to.slot, false);
                let (id, dy) = if link.from.node == anchor {
                    (link.to.node, from[1] - to[1])
                } else if link.to.node == anchor {
                    (link.from.node, to[1] - from[1])
                } else {
                    return;
                };
                if let Some(node) = graph.nodes.get_mut(&id) {
                    node.position[1] += dy;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_anchor_signature_and_wiring_for_different_card_heights() {
        let mut graph = Graph::demo();
        let original = graph.clone();
        let anchor = NodeId(3);
        let ids = graph.nodes.keys().copied().collect();
        let y = |g: &Graph, i| g.nodes[&NodeId(i)].position[1];
        let bottom = |g: &Graph, i| y(g, i) + node_size(&g.nodes[&NodeId(i)])[1];
        Alignment::Align(1, 1.).apply(&mut graph, &ids, anchor);
        assert_eq!(bottom(&graph, 1), bottom(&graph, 3));
        Alignment::Space(1).apply(&mut graph, &ids, anchor);
        let mut sorted = [1, 2, 3, 4];
        sorted.sort_by(|a, b| y(&graph, *a).total_cmp(&y(&graph, *b)));
        let gaps: Vec<_> = sorted
            .windows(2)
            .map(|w| y(&graph, w[1]) - bottom(&graph, w[0]))
            .collect();
        assert!(
            gaps.windows(2)
                .all(|w| w[0] >= 0. && (w[0] - w[1]).abs() < 0.01)
        );
        let link = graph.links[2];
        Alignment::Straighten(link).apply(&mut graph, &ids, anchor);
        assert_eq!(
            pin_offset(&graph.nodes[&NodeId(2)], 0, true)[1],
            pin_offset(&graph.nodes[&anchor], 1, false)[1]
        );
        assert_eq!(graph.nodes[&anchor], original.nodes[&anchor]);
        assert_eq!(graph.nodes[&NodeId(0)], original.nodes[&NodeId(0)]);
        assert_eq!(graph.links, original.links);
    }
}
