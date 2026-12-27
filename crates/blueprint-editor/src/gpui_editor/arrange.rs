//! Blueprint-style execution lanes and owner-local parameter layout.
use super::node_size;
use crate::gpui_editor::canvas::{pin_offset, pin_y};
use crate::graph::{Graph, Kind, Link, NodeId, Signal};
use std::collections::{BTreeMap, BTreeSet};

const FLOW_X: f32 = 80.;
const BRANCH_Y: f32 = 150.;
const DATA_X: f32 = 40.;
const DATA_Y: f32 = 25.;
const TREE_GAP: f32 = 80.;
const FRAME_PAD: [f32; 4] = [30., 54., 30., 30.];

type Ids = BTreeSet<NodeId>;
type Points = BTreeMap<NodeId, [f32; 2]>;

#[derive(Clone, Copy)]
pub(in crate::gpui_editor) enum Mode {
    Connected,
    Selected,
}

#[derive(Clone, Copy)]
struct Rect {
    lo: [f32; 2],
    hi: [f32; 2],
}

impl Rect {
    fn new(p: [f32; 2], size: [f32; 2]) -> Self {
        Self {
            lo: p,
            hi: [p[0] + size[0], p[1] + size[1]],
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            lo: [self.lo[0].min(other.lo[0]), self.lo[1].min(other.lo[1])],
            hi: [self.hi[0].max(other.hi[0]), self.hi[1].max(other.hi[1])],
        }
    }

    fn translate(self, by: [f32; 2]) -> Self {
        Self {
            lo: add(self.lo, by),
            hi: add(self.hi, by),
        }
    }

    fn padded(self, [l, t, r, b]: [f32; 4]) -> Self {
        Self {
            lo: [self.lo[0] - l, self.lo[1] - t],
            hi: [self.hi[0] + r, self.hi[1] + b],
        }
    }

    fn touches(self, other: Self, gap: f32) -> bool {
        (0..2).all(|a| self.lo[a] < other.hi[a] + gap && other.lo[a] < self.hi[a] + gap)
    }
}

fn add(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] + b[0], a[1] + b[1]]
}
fn sub(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

struct Net<'a> {
    graph: &'a Graph,
    inputs: BTreeMap<NodeId, Vec<Link>>,
    outputs: BTreeMap<NodeId, Vec<Link>>,
    boxes: BTreeMap<NodeId, Rect>,
}

impl<'a> Net<'a> {
    fn new(graph: &'a Graph) -> Self {
        let mut inputs = BTreeMap::<_, Vec<_>>::new();
        let mut outputs = BTreeMap::<_, Vec<_>>::new();
        for &link in &graph.links {
            if graph.nodes.contains_key(&link.from.node) && graph.nodes.contains_key(&link.to.node)
            {
                inputs.entry(link.to.node).or_default().push(link);
                outputs.entry(link.from.node).or_default().push(link);
            }
        }
        for edges in inputs.values_mut() {
            edges.sort_by_key(|l| (l.to.slot, l.from.node, l.from.slot));
        }
        for edges in outputs.values_mut() {
            edges.sort_by_key(|l| (l.from.slot, l.to.node, l.to.slot));
        }
        let boxes = graph
            .nodes
            .iter()
            .map(|(&id, node)| {
                let mut rect = Rect::new([0., 0.], node_size(node));
                if graph.notes.contains_key(&id) {
                    rect.lo[1] = -36.;
                }
                (id, rect)
            })
            .collect();
        Self {
            graph,
            inputs,
            outputs,
            boxes,
        }
    }

    fn outgoing(&self, id: NodeId) -> impl Iterator<Item = Link> + '_ {
        self.outputs.get(&id).into_iter().flatten().copied()
    }

    fn incoming(&self, id: NodeId) -> impl Iterator<Item = Link> + '_ {
        self.inputs.get(&id).into_iter().flatten().copied()
    }

    fn flow(&self, link: Link) -> bool {
        self.graph.nodes[&link.from.node]
            .pin(link.from.slot, true)
            .is_some_and(|(_, signal)| signal == Signal::Flow)
    }

    fn execution(&self, id: NodeId) -> bool {
        let node = &self.graph.nodes[&id];
        [true, false].into_iter().any(|out| {
            (0..node.pin_count(out))
                .any(|slot| node.pin(slot, out).is_some_and(|(_, s)| s == Signal::Flow))
        })
    }

    fn gather(&self, ids: &Ids, mut pending: Vec<NodeId>, downstream: bool) -> Ids {
        let mut seen = Ids::new();
        while let Some(id) = pending.pop() {
            if ids.contains(&id) && seen.insert(id) {
                pending.extend(self.outgoing(id).map(|l| l.to.node));
                if !downstream {
                    pending.extend(self.incoming(id).map(|l| l.from.node));
                }
            }
        }
        seen
    }

    fn components(&self, ids: &Ids) -> Vec<Ids> {
        let mut rest = ids.clone();
        let mut parts = Vec::new();
        while let Some(&seed) = rest.first() {
            let part = self.gather(&rest, vec![seed], false);
            for id in &part {
                rest.remove(id);
            }
            if part.len() > 1 {
                parts.push(part);
            }
        }
        parts
    }

    fn footprint(&self, points: &Points) -> Option<Rect> {
        points
            .iter()
            .map(|(&id, &p)| self.boxes[&id].translate(p))
            .reduce(Rect::union)
    }
}

fn ordered(ids: &Ids, edges: &BTreeMap<NodeId, Ids>) -> Option<Vec<NodeId>> {
    let mut counts: BTreeMap<_, usize> = ids.iter().map(|&id| (id, 0)).collect();
    for to in edges.values().flatten() {
        *counts.get_mut(to)? += 1;
    }
    let mut ready: Ids = counts
        .iter()
        .filter_map(|(&id, &n)| (n == 0).then_some(id))
        .collect();
    let mut result = Vec::new();
    while let Some(id) = ready.pop_first() {
        result.push(id);
        for child in edges.get(&id).into_iter().flatten() {
            let count = counts.get_mut(child)?;
            *count -= 1;
            if *count == 0 {
                ready.insert(*child);
            }
        }
    }
    (result.len() == ids.len()).then_some(result)
}

struct Block {
    points: Points,
    bounds: Rect,
}

fn parameters(net: &Net, root: NodeId, ids: &Ids, order: &[NodeId]) -> Option<Block> {
    let links_in = |id| net.incoming(id).filter(|l| ids.contains(&l.from.node));
    let links_out = |id| net.outgoing(id).filter(|l| ids.contains(&l.to.node));
    let can_helix = ids
        .iter()
        .all(|&id| links_in(id).count() <= 1 && links_out(id).count() <= 1)
        && ids
            .iter()
            .filter(|&&id| id != root)
            .all(|id| net.boxes[id].hi[1] <= 300.)
        && ids
            .iter()
            .filter(|&&id| id != root)
            .map(|id| net.boxes[id].hi[1])
            .sum::<f32>()
            <= 500.;
    let mut points = Points::from([(root, [0., 0.])]);
    if can_helix {
        let mut parent = root;
        while let Some(l) = links_in(parent).next() {
            let id = l.from.node;
            points.insert(
                id,
                add(
                    points[&parent],
                    [
                        -12.,
                        net.boxes[&parent].hi[1] + DATA_Y - net.boxes[&id].lo[1],
                    ],
                ),
            );
            parent = id;
        }
    } else {
        // Reverse data depth assigns columns to the left of the consuming node.
        // The target pin order, not creation order, determines the row order.
        let mut depth = BTreeMap::from([(root, 0)]);
        let mut columns = BTreeMap::<usize, Vec<NodeId>>::new();
        for &id in order
            .iter()
            .rev()
            .filter(|id| ids.contains(id) && **id != root)
        {
            let d = 1 + links_out(id)
                .filter_map(|l| depth.get(&l.to.node).copied())
                .max()?;
            depth.insert(id, d);
            columns.entry(d).or_default().push(id);
        }
        let mut right = -DATA_X;
        for (_, mut nodes) in columns {
            let desired = |id| {
                links_out(id)
                    .filter_map(|l| {
                        Some(points.get(&l.to.node)?[1]
                            + pin_y(&net.graph.nodes[&l.to.node], l.to.slot, false)
                            - pin_y(&net.graph.nodes[&l.from.node], l.from.slot, true))
                    })
                    .min_by(f32::total_cmp)
                    .unwrap_or(0.)
            };
            let mut rows: Vec<_> = nodes.drain(..).map(|id| (desired(id), id)).collect();
            rows.sort_by(|(a, aa), (b, bb)| a.total_cmp(b).then(aa.cmp(bb)));
            let mut y: f32 = f32::NEG_INFINITY;
            let mut left: f32 = right;
            for (want_y, id) in rows {
                let rect = net.boxes[&id];
                let pos = [right - rect.hi[0], want_y.max(y - rect.lo[1])];
                points.insert(id, pos);
                left = left.min(pos[0]);
                y = pos[1] + rect.hi[1] + DATA_Y;
            }
            right = left - DATA_X;
        }
    }
    let bounds = net.footprint(&points)?;
    Some(Block { points, bounds })
}

/// Assign a pure node to its only eventual consumer, not its nearest node ID.
/// A shared producer stays one independent block, never cloned into branches.
fn blocks(
    net: &Net,
    ids: &Ids,
    order: &[NodeId],
) -> Option<(BTreeMap<NodeId, NodeId>, BTreeMap<NodeId, Block>)> {
    let mut owners = BTreeMap::new();
    for &id in order.iter().rev() {
        let consumers: Ids = net
            .outgoing(id)
            .filter(|l| ids.contains(&l.to.node))
            .map(|l| owners[&l.to.node])
            .collect();
        let owner = if !net.execution(id) && consumers.len() == 1 {
            *consumers.first()?
        } else {
            id
        };
        owners.insert(id, owner);
    }
    let mut groups = BTreeMap::<NodeId, Ids>::new();
    for (&id, &root) in &owners {
        groups.entry(root).or_default().insert(id);
    }
    let blocks = groups
        .into_iter()
        .map(|(root, ids)| Some((root, parameters(net, root, &ids, order)?)))
        .collect::<Option<_>>()?;
    Some((owners, blocks))
}

/// Keep an exec run horizontal. Pack later branches below the portions of
/// earlier runs they actually share space with, not below the tallest block
/// anywhere on the previous run.
fn place_flow_rows(
    rows: &[Vec<(NodeId, f32)>],
    x: &BTreeMap<NodeId, f32>,
    blocks: &BTreeMap<NodeId, Block>,
    y: &mut BTreeMap<NodeId, f32>,
    occupied: &mut Vec<Rect>,
) {
    let mut next_top = 0.;
    for row in rows {
        let top = row
            .iter()
            .map(|(id, local)| local + blocks[id].bounds.lo[1])
            .fold(f32::INFINITY, f32::min);
        let mut shift = next_top - top;
        for &(id, local) in row {
            let rect = blocks[&id].bounds.translate([x[&id], local]);
            for prior in occupied.iter().filter(|r| overlaps_x(rect, **r)) {
                shift = shift.max(prior.hi[1] + BRANCH_Y - rect.lo[1]);
            }
        }
        for &(id, local) in row {
            let at = shift + local;
            y.insert(id, at);
            occupied.push(blocks[&id].bounds.translate([x[&id], at]));
        }
        next_top = shift + top + FLOW_X;
    }
}

fn overlaps_x(a: Rect, b: Rect) -> bool {
    a.lo[0] < b.hi[0] + DATA_Y && b.lo[0] < a.hi[0] + DATA_Y
}

/// Sockets of already placed neighbors, expressed relative to the root of
/// the movable data block. No graph content or links are duplicated.
struct Lead {
    here: [f32; 2],
    peer: [f32; 2],
    outgoing: bool,
}

fn shared_row(
    rect: Rect,
    mut wants: Vec<f32>,
    occupied: &[Rect],
    wire_cost: impl Fn(f32) -> f32,
) -> (f32, f32) {
    wants.sort_by(f32::total_cmp);
    let target = wants.get(wants.len() / 2).copied().unwrap_or(0.);
    let upper = occupied.iter().map(|r| r.lo[1]).fold(0., f32::min);
    let lower = occupied.iter().map(|r| r.hi[1]).fold(0., f32::max);
    let mut intervals: Vec<_> = occupied
        .iter()
        .filter(|&&r| overlaps_x(rect, r))
        .map(|r| (r.lo[1] - DATA_Y - rect.hi[1], r.hi[1] + DATA_Y - rect.lo[1]))
        .collect();
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut blocked: Vec<(f32, f32)> = Vec::new();
    for (lo, hi) in intervals {
        if let Some(last) = blocked.last_mut()
            && last.1 > lo
        {
            last.1 = last.1.max(hi);
        } else {
            blocked.push((lo, hi));
        }
    }
    let cost = |v: f32| {
        let expansion = (upper - (v + rect.lo[1])).max(0.) + ((v + rect.hi[1]) - lower).max(0.);
        wire_cost(v) + expansion * 1.4
    };
    std::iter::once(target)
        .chain(wants)
        .chain(blocked.iter().flat_map(|&(lo, hi)| [lo, hi]))
        .filter(|&at| {
            let i = blocked.partition_point(|&(_, hi)| hi <= at);
            blocked.get(i).is_none_or(|&(lo, hi)| at <= lo || at >= hi)
        })
        .map(|at| (cost(at), (at - target).abs(), at))
        .min_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| a.1.total_cmp(&b.1))
                .then_with(|| a.2.total_cmp(&b.2))
        })
        .map_or_else(|| (target, cost(target)), |(score, _, at)| (at, score))
}

#[expect(clippy::too_many_arguments, reason = "Keep the view builder inputs explicit at the call site")]
fn place_shared(
    net: &Net,
    order: &[NodeId],
    dag: &BTreeMap<NodeId, Ids>,
    owners: &BTreeMap<NodeId, NodeId>,
    blocks: &BTreeMap<NodeId, Block>,
    x: &mut BTreeMap<NodeId, f32>,
    y: &mut BTreeMap<NodeId, f32>,
    occupied: &mut Vec<Rect>,
) {
    for &id in order.iter().rev() {
        if y.contains_key(&id) {
            continue;
        }
        let block = &blocks[&id];
        let min_x = x[&id];
        let first_consumer = dag
            .get(&id)
            .into_iter()
            .flatten()
            .map(|to| x[to] + blocks[to].bounds.lo[0] - DATA_X - block.bounds.hi[0])
            .min_by(f32::total_cmp)
            .unwrap_or(min_x)
            .max(min_x);
        let mut anchors = Vec::new();
        let mut uses = BTreeMap::<NodeId, f32>::new();
        for &member in block.points.keys() {
            for (link, outgoing) in net
                .outgoing(member)
                .map(|l| (l, true))
                .chain(net.incoming(member).map(|l| (l, false)))
            {
                let (local, other) = if outgoing {
                    (link.from, link.to)
                } else {
                    (link.to, link.from)
                };
                let Some(&neighbor) = owners.get(&other.node) else {
                    continue;
                };
                let Some(&oy) = y.get(&neighbor) else {
                    continue;
                };
                let lp = &net.graph.nodes[&local.node];
                let op = &net.graph.nodes[&other.node];
                let here = add(
                    block.points[&local.node],
                    sub(pin_offset(lp, local.slot, outgoing), lp.position),
                );
                let peer = add(
                    add(blocks[&neighbor].points[&other.node], [x[&neighbor], oy]),
                    sub(pin_offset(op, other.slot, !outgoing), op.position),
                );
                if outgoing {
                    let left = peer[0] - block.bounds.hi[0] - DATA_X;
                    uses.entry(neighbor)
                        .and_modify(|pos| *pos = pos.min(left))
                        .or_insert(left);
                }
                anchors.push(Lead {
                    here,
                    peer,
                    outgoing,
                });
            }
        }
        // For ordinary fan-out keep every data edge forward. A producer
        // genuinely shared across distant parts of a large flow is different:
        // one short backwards link is better than many spanning the graph.
        // Only movable DATA blocks can trade direction for locality.
        let extent = uses
            .values()
            .copied()
            .reduce(f32::max)
            .unwrap_or(first_consumer)
            - uses
                .values()
                .copied()
                .reduce(f32::min)
                .unwrap_or(first_consumer);
        let mut columns = vec![first_consumer];
        if extent > 1000. {
            columns.extend(uses.values().map(|p| p.max(min_x)));
        }
        columns.sort_by(f32::total_cmp);
        columns.dedup();
        // Keep layout work bounded on heavily reused outputs.
        if columns.len() > 13 {
            let last = columns.len() - 1;
            columns = (0..=12).map(|i| columns[last * i / 12]).collect();
        }
        let right = occupied.iter().map(|r| r.hi[0]).fold(0., f32::max);
        let left = occupied.iter().map(|r| r.lo[0]).fold(0., f32::min);
        let best = columns
            .into_iter()
            .map(|cx| {
                let rect = block.bounds.translate([cx, 0.]);
                let wants = anchors.iter().map(|l| l.peer[1] - l.here[1]).collect();
                let (cy, score) = shared_row(rect, wants, occupied, |cy| {
                    anchors
                        .iter()
                        .map(|l| {
                            let dx = if l.outgoing {
                                l.peer[0] - (cx + l.here[0])
                            } else {
                                cx + l.here[0] - l.peer[0]
                            };
                            let dy = l.peer[1] - (cy + l.here[1]);
                            dx.hypot(dy) + if dx < 0. { 65. - 0.25 * dx } else { 0. }
                        })
                        .sum()
                });
                let expansion = (left - rect.lo[0]).max(0.) + (rect.hi[0] - right).max(0.);
                (score + expansion * 1.4, cx, cy)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        let (_, cx, cy) = best.unwrap_or((0., first_consumer, 0.));
        x.insert(id, cx);
        y.insert(id, cy);
        occupied.push(block.bounds.translate([cx, cy]));
    }
}

fn component(net: &Net, ids: &Ids) -> Option<(Points, NodeId)> {
    let raw: BTreeMap<_, _> = ids
        .iter()
        .map(|&id| {
            (
                id,
                net.outgoing(id)
                    .map(|l| l.to.node)
                    .filter(|id| ids.contains(id))
                    .collect(),
            )
        })
        .collect();
    let order = ordered(ids, &raw)?;
    let (owners, blocks) = blocks(net, ids, &order)?;
    let roots: Ids = blocks.keys().copied().collect();
    let mut dag = BTreeMap::<NodeId, Ids>::new();
    let mut before = BTreeMap::<NodeId, BTreeMap<NodeId, f32>>::new();
    let mut flow = BTreeMap::<NodeId, Vec<Link>>::new();
    let mut flow_children = Ids::new();
    for &id in ids {
        for l in net.outgoing(id).filter(|l| ids.contains(&l.to.node)) {
            let (a, b) = (owners[&id], owners[&l.to.node]);
            if a != b {
                let is_flow = net.flow(l);
                let gap = if is_flow { FLOW_X } else { DATA_X };
                if is_flow {
                    flow.entry(a).or_default().push(l);
                    flow_children.insert(b);
                }
                dag.entry(a).or_default().insert(b);
                before
                    .entry(b)
                    .or_default()
                    .entry(a)
                    .and_modify(|g| *g = g.max(gap))
                    .or_insert(gap);
            }
        }
    }
    let sorted = ordered(&roots, &dag)?;
    let mut x = BTreeMap::new();
    for &id in &sorted {
        let left = before
            .get(&id)
            .into_iter()
            .flatten()
            .map(|(pred, gap): (&NodeId, &f32)| x[pred] + blocks[pred].bounds.hi[0] + gap)
            .fold(0., f32::max);
        x.insert(id, left - blocks[&id].bounds.lo[0]);
    }

    let mut entries: Vec<_> = roots
        .iter()
        .copied()
        .filter(|id| net.execution(*id) && !flow_children.contains(id))
        .collect();
    entries.sort_by_key(|id| (net.graph.nodes[id].kind != Kind::Start, *id));
    let anchor = entries.first().copied().or_else(|| roots.last().copied())?;
    // Traverse each first exec output on the current row; defer sibling
    // subtrees to later rows. Straighten actual socket centres, not card tops.
    let mut rows: Vec<Vec<(NodeId, f32)>> = Vec::new();
    let mut seen = Ids::new();
    let mut pending: Vec<_> = entries.into_iter().rev().collect();
    while let Some(mut id) = pending.pop() {
        let mut row = Vec::new();
        let mut y = 0.;
        while seen.insert(id) {
            row.push((id, y));
            let mut children = flow
                .get(&id)
                .into_iter()
                .flatten()
                .filter(|l| !seen.contains(&l.to.node));
            let Some(first) = children.next() else { break };
            pending.extend(children.rev().map(|l| l.to.node));
            y += pin_y(&net.graph.nodes[&first.from.node], first.from.slot, true)
                - pin_y(&net.graph.nodes[&first.to.node], first.to.slot, false);
            id = first.to.node;
        }
        if !row.is_empty() {
            rows.push(row);
        }
    }
    let mut y = BTreeMap::new();
    let mut occupied = Vec::new();
    place_flow_rows(&rows, &x, &blocks, &mut y, &mut occupied);
    place_shared(
        net,
        &sorted,
        &dag,
        &owners,
        &blocks,
        &mut x,
        &mut y,
        &mut occupied,
    );
    let points = blocks
        .into_iter()
        .flat_map(|(id, block)| {
            let shift = [x[&id], y[&id]];
            block
                .points
                .into_iter()
                .map(move |(member, p)| (member, add(p, shift)))
        })
        .collect();

    Some((points, anchor))
}

pub(in crate::gpui_editor) fn format(
    graph: &mut Graph,
    visible: &Ids,
    selected: &Ids,
    mode: Mode,
    protected_boxes: impl IntoIterator<Item = ([f32; 2], [f32; 2])>,
) -> bool {
    let net = Net::new(graph);
    let selected_visible: Ids = selected.intersection(visible).copied().collect();
    if !selected.is_empty() && selected_visible.is_empty() {
        return false;
    }
    let selected = selected_visible;
    let scope = match mode {
        Mode::Connected if selected.is_empty() => visible.clone(),
        Mode::Connected => net.gather(visible, selected.iter().copied().collect(), false),
        Mode::Selected if selected.len() == 1 => {
            net.gather(visible, selected.iter().copied().collect(), true)
        }
        Mode::Selected => selected,
    };
    let initial = net.components(&scope);
    let members: Vec<Ids> = graph
        .frames
        .iter()
        .map(|frame| {
            net.graph
                .nodes
                .iter()
                .filter_map(|(&id, n)| frame.contains(n.position, node_size(n)).then_some(id))
                .collect()
        })
        .collect();
    let mut movable_frames = BTreeMap::new();
    let mut fixed = Ids::new();
    for (i, ids) in members.iter().enumerate() {
        // Resize only an exclusive frame covering a whole formatted island.
        // Nested/partial/manual frames retain their geometry and membership.
        if graph.frames[i].move_contents
            && initial.iter().any(|part| part == ids)
            && members
                .iter()
                .enumerate()
                .all(|(j, other)| i == j || ids.is_disjoint(other))
        {
            if let Some(&first) = ids.first() {
                movable_frames.insert(first, i);
            }
        } else {
            fixed.extend(ids);
        }
    }
    let movable: Ids = scope.difference(&fixed).copied().collect();
    let parts = net.components(&movable);
    let mut moves = Vec::new();
    for part in &parts {
        if let Some((points, anchor)) = component(&net, part) {
            moves.push((
                points,
                anchor,
                part.first().and_then(|id| movable_frames.get(id)).copied(),
            ));
        }
    }
    let moving: Ids = moves
        .iter()
        .flat_map(|(points, _, _)| points.keys().copied())
        .collect();
    let frames: BTreeSet<_> = moves.iter().filter_map(|(_, _, frame)| *frame).collect();
    let mut occupied: Vec<_> = net
        .graph
        .nodes
        .iter()
        .filter(|(id, _)| !moving.contains(id))
        .map(|(id, n)| net.boxes[id].translate(n.position))
        .chain(
            graph
                .frames
                .iter()
                .enumerate()
                .filter(|(i, _)| !frames.contains(i))
                .map(|(_, f)| Rect::new(f.position, f.size)),
        )
        .chain(
            protected_boxes
                .into_iter()
                .map(|(p, size)| Rect::new(p, size)),
        )
        .collect();
    let mut positions = Points::new();
    let mut updated_frames = BTreeMap::new();
    for (points, anchor, frame) in moves {
        let Some(mut bounds) = net.footprint(&points) else {
            continue;
        };
        if frame.is_some() {
            bounds = bounds.padded(FRAME_PAD);
        }
        let mut offset = sub(net.graph.nodes[&anchor].position, points[&anchor]);
        loop {
            let area = bounds.translate(offset);
            let next_y = occupied
                .iter()
                .filter(|r| area.touches(**r, TREE_GAP))
                .map(|r| r.hi[1] + TREE_GAP - bounds.lo[1])
                .fold(offset[1], f32::max);
            if next_y <= offset[1] || !next_y.is_finite() {
                break;
            }
            offset[1] = next_y;
        }
        let bounds = bounds.translate(offset);
        occupied.push(bounds);
        if let Some(i) = frame {
            updated_frames.insert(i, bounds);
        }
        positions.extend(points.into_iter().map(|(id, p)| (id, add(p, offset))));
    }

    let deltas: Points = positions
        .iter()
        .map(|(&id, &p)| (id, sub(p, graph.nodes[&id].position)))
        .filter(|(_, delta)| delta[0].abs() > 0.001 || delta[1].abs() > 0.001)
        .collect();
    for &id in deltas.keys() {
        if let Some(node) = graph.nodes.get_mut(&id) {
            node.position = positions[&id];
        }
    }
    let mut changed = !deltas.is_empty();
    for (i, bounds) in updated_frames {
        let frame = &mut graph.frames[i];
        let size = [
            (bounds.hi[0] - bounds.lo[0]).max(160.),
            (bounds.hi[1] - bounds.lo[1]).max(96.),
        ];
        if frame.position != bounds.lo || frame.size != size {
            frame.position = bounds.lo;
            frame.size = size;
            changed = true;
        }
    }
    for route in &mut graph.routes {
        let from = deltas
            .get(&route.link.from.node)
            .copied()
            .unwrap_or([0., 0.]);
        let to = deltas.get(&route.link.to.node).copied().unwrap_or([0., 0.]);
        if from == [0., 0.] && to == [0., 0.] {
            continue;
        }
        let a = &graph.nodes[&route.link.from.node];
        let b = &graph.nodes[&route.link.to.node];
        let new_a = pin_offset(a, route.link.from.slot, true);
        let new_b = pin_offset(b, route.link.to.slot, false);
        let old_a = sub(new_a, from);
        let old_b = sub(new_b, to);
        let flipped = (new_b[0] - new_a[0]) * (old_b[0] - old_a[0]) < 0.;
        let segments = (route.points.len() + 1) as f32;
        for (i, p) in route.points.iter_mut().enumerate() {
            let t = (i + 1) as f32 / segments;
            if flipped {
                // A former backwards wire should not retain a horizontal loop
                // just because its hand-placed bends predate the new order.
                let old_y = old_a[1] * (1. - t) + old_b[1] * t;
                let bend_y = (p[1] - old_y).clamp(-FLOW_X, FLOW_X);
                *p = [
                    new_a[0] * (1. - t) + new_b[0] * t,
                    new_a[1] * (1. - t) + new_b[1] * t + bend_y,
                ];
            } else {
                for axis in 0..2 {
                    p[axis] += from[axis] * (1. - t) + to[axis] * t;
                }
            }
        }
    }
    changed
}

#[cfg(test)]
#[path = "arrange_tests.rs"]
mod tests;
