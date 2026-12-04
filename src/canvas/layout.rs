use super::{Card, Graph, Kind, NodeId, Pos2};
use std::collections::{BTreeMap, VecDeque};

#[cfg(test)]
mod tests;

/// Place every producer to the left of its consumers, including on the execution chain.
pub(super) fn arrange(graph: &mut Graph) {
    let mut incoming: BTreeMap<_, usize> = graph.nodes.keys().map(|&id| (id, 0)).collect();
    let mut outgoing = BTreeMap::<NodeId, Vec<NodeId>>::new();
    let mut first_input = BTreeMap::new();
    for link in &graph.links {
        if let Some(count) = incoming.get_mut(&link.to.node) {
            *count += 1;
            outgoing
                .entry(link.from.node)
                .or_default()
                .push(link.to.node);
            let destination = (link.to.node, link.to.slot);
            first_input
                .entry(link.from.node)
                .and_modify(|old| {
                    *old = destination.min(*old);
                })
                .or_insert(destination);
        }
    }
    let mut ready: VecDeque<_> = incoming
        .iter()
        .filter_map(|(&id, &n)| (n == 0).then_some(id))
        .collect();
    let mut levels = BTreeMap::new();
    let mut order = Vec::with_capacity(graph.nodes.len());
    while let Some(id) = ready.pop_front() {
        order.push(id);
        let next = *levels.entry(id).or_insert(0_usize) + 1;
        for target in outgoing.get(&id).into_iter().flatten() {
            let level = levels.entry(*target).or_default();
            *level = next.max(*level);
            if let Some(count) = incoming.get_mut(target) {
                *count -= 1;
                if *count == 0 {
                    ready.push_back(*target);
                }
            }
        }
    }
    // Keep a literal or an expression near its first consumer in a long execution chain.
    for id in order.into_iter().rev() {
        if !is_flow(&graph.nodes[&id])
            && let Some(first) = outgoing
                .get(&id)
                .into_iter()
                .flatten()
                .filter_map(|target| levels.get(target))
                .min()
                .copied()
        {
            levels.insert(id, first.saturating_sub(1));
        }
    }
    let mut columns: BTreeMap<_, Vec<NodeId>> = BTreeMap::new();
    for (&id, level) in &levels {
        columns.entry(*level).or_default().push(id);
    }
    let mut x = 40.0;
    for ids in columns.values_mut() {
        // Data cards are stacked upwards. Place producers in the same visual order as their pins.
        ids.sort_by_key(|id| {
            (
                is_flow(&graph.nodes[id]),
                std::cmp::Reverse(first_input.get(id).copied()),
            )
        });
        let mut top = 54.0;
        let mut bottom = 86.0;
        let mut width = 0.0_f32;
        for id in ids {
            let Some(node) = graph.nodes.get_mut(id) else {
                continue;
            };
            let rect = Card::new(Pos2::ZERO, node, 1.0).rect;
            width = width.max(rect.width());
            let y = if is_flow(node) {
                let y = bottom;
                bottom += rect.height() + 26.0;
                y
            } else {
                top -= rect.height();
                let y = top;
                top -= 26.0;
                y
            };
            node.position = [x, y];
        }
        x += width + 62.0;
    }
    untangle_branches(graph, &columns);
}

// Keep the horizontal ranks fixed. Only compare wires in overlapping horizontal spans.
// Bound the refinement work so Arrange stays responsive in very dense functions.
fn untangle_branches(graph: &mut Graph, columns: &BTreeMap<usize, Vec<NodeId>>) {
    if !graph.nodes.values().any(|n| {
        matches!(
            n.kind,
            Kind::Branch | Kind::RustIf | Kind::RustElseIf | Kind::RustMatch(_)
        )
    }) {
        return;
    }
    let edges = graph.links.len();
    if edges
        .saturating_mul(edges)
        .saturating_mul(graph.nodes.len())
        > 2_000_000
    {
        return;
    }
    let mut cards: BTreeMap<_, _> = graph
        .nodes
        .iter()
        .map(|(&id, node)| (id, Card::new(Pos2::ZERO, node, 1.0)))
        .collect();
    let score = |cards: &BTreeMap<NodeId, Card>| {
        let lines: Vec<_> = graph
            .links
            .iter()
            .filter_map(|edge| {
                Some((
                    cards.get(&edge.from.node)?.pin(edge.from.slot, true),
                    cards.get(&edge.to.node)?.pin(edge.to.slot, false),
                ))
            })
            .collect();
        let mut crossings = 0;
        for (i, &(a, b)) in lines.iter().enumerate() {
            for &(c, d) in &lines[..i] {
                let left = a.x.max(c.x);
                let right = b.x.min(d.x);
                if right <= left {
                    continue;
                }
                let height = |p: Pos2, q: Pos2, x| {
                    let t = (x - p.x) / (q.x - p.x);
                    p.y + (q.y - p.y) * t * t * (3.0 - 2.0 * t)
                };
                let delta = |x| height(a, b, x) - height(c, d, x);
                if delta(left) * delta(right) < 0.0 {
                    crossings += 1;
                }
            }
        }
        crossings
    };
    let mut best = score(&cards);
    for ids in columns.values() {
        for &id in ids {
            let original = cards[&id].rect;
            let pitch = original.height() + 26.0;
            let mut chosen = original;
            for offset in [-1.0, 1.0, -2.0, 2.0] {
                let candidate = original.translate(eframe::egui::vec2(0.0, pitch * offset));
                if ids.iter().any(|other| {
                    *other != id && cards[other].rect.expand(10.0).intersects(candidate)
                }) {
                    continue;
                }
                if let Some(card) = cards.get_mut(&id) {
                    card.rect = candidate;
                }
                let cost = score(&cards);
                if cost < best {
                    best = cost;
                    chosen = candidate;
                }
            }
            if let Some(card) = cards.get_mut(&id) {
                card.rect = chosen;
            }
        }
    }
    for (id, card) in cards {
        if let Some(node) = graph.nodes.get_mut(&id) {
            node.position[1] = card.rect.top();
        }
    }
}

fn is_flow(node: &crate::graph::Node) -> bool {
    node.kind == Kind::Start
        || node
            .pin(0, false)
            .is_some_and(|(_, signal)| signal == crate::graph::Signal::Flow)
}
