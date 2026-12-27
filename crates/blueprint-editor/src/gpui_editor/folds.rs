//! Collapsed graphs are presentation metadata. All links still refer to real pins.
use super::*;
#[cfg(test)]
#[path = "fold_tests.rs"]
mod tests;
use crate::gpui_editor::layout;
use crate::graph::{Fold, Graph};
use anyhow::{Context as _, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

const WIDTH: f32 = 244.;
const TOP: f32 = 39.;
const LINE: f32 = 30.;
const FOOT: f32 = 30.;

#[derive(Default)]
pub(super) struct View {
    // Missing = ordinary node, None = outside the active subgraph.
    hidden: BTreeMap<NodeId, Option<u64>>,
    cards: Vec<Card>,
    ends: BTreeMap<(u64, bool, Pin), [f32; 2]>,
    scope: Option<u64>,
}
struct Card {
    key: u64,
    title: String,
    pos: [f32; 2],
    size: [f32; 2],
    // Tunnels are inside the open graph and face the opposite way.
    tunnel: bool,
    ports: [Vec<Pin>; 2],
}

fn bounds(graph: &Graph, ids: &BTreeSet<NodeId>) -> ([f32; 2], [f32; 2]) {
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    for n in ids.iter().filter_map(|id| graph.nodes.get(id)) {
        let size = node_size(n);
        for a in 0..2 {
            lo[a] = lo[a].min(n.position[a]);
            hi[a] = hi[a].max(n.position[a] + size[a]);
        }
    }
    (lo, hi)
}

fn boundary(graph: &Graph, fold: &Fold) -> [Vec<Pin>; 2] {
    let mut ports = [BTreeSet::new(), BTreeSet::new()];
    for link in &graph.links {
        match (
            fold.members.contains(&link.from.node),
            fold.members.contains(&link.to.node),
        ) {
            (false, true) => {
                ports[0].insert(link.to);
            }
            (true, false) => {
                ports[1].insert(link.from);
            }
            _ => {}
        }
    }
    ports.map(|pins| pins.into_iter().collect())
}
fn scope_fold(graph: &Graph, scope: Option<u64>) -> Option<&Fold> {
    graph.folds.iter().find(|f| Some(f.key) == scope)
}
impl View {
    pub(super) fn new(graph: &Graph, scope: Option<u64>) -> Self {
        let mut view = Self::default();
        if graph.folds.is_empty() {
            return view;
        }
        let open = scope_fold(graph, scope);
        if let Some(f) = open {
            view.scope = Some(f.key);
            for &id in graph.nodes.keys().filter(|id| !f.members.contains(id)) {
                view.hidden.insert(id, None);
            }
        }
        let mut children = graph
            .folds
            .iter()
            .filter(|f| open.is_none_or(|o| o.key != f.key && f.members.is_subset(&o.members)))
            .collect::<Vec<_>>();
        children.sort_by_key(|f| std::cmp::Reverse(f.members.len()));
        for fold in children {
            if fold.members.iter().any(|id| view.hidden.contains_key(id)) {
                continue;
            }
            for &id in &fold.members {
                view.hidden.insert(id, Some(fold.key));
            }
            let (lo, hi) = bounds(graph, &fold.members);
            let ports = boundary(graph, fold);
            let height = TOP + LINE * ports[0].len().max(ports[1].len()).max(1) as f32 + FOOT;
            view.push(Card {
                key: fold.key,
                title: fold.title.clone(),
                pos: [
                    (lo[0] + hi[0] - WIDTH) * 0.5,
                    (lo[1] + hi[1] - height) * 0.5,
                ],
                size: [WIDTH, height],
                tunnel: false,
                ports,
            });
        }
        if let Some(f) = open {
            let (lo, hi) = bounds(graph, &f.members);
            for (side, pins) in boundary(graph, f).into_iter().enumerate() {
                if pins.is_empty() {
                    continue;
                }
                let height = TOP + LINE * pins.len() as f32 + 6.;
                let mut ports = [Vec::new(), Vec::new()];
                ports[1 - side] = pins;
                view.push(Card {
                    key: f.key,
                    title: if side == 0 { "Inputs" } else { "Outputs" }.into(),
                    pos: [
                        if side == 0 {
                            lo[0] - WIDTH - 80.
                        } else {
                            hi[0] + 80.
                        },
                        lo[1],
                    ],
                    size: [WIDTH, height],
                    tunnel: true,
                    ports,
                });
            }
        }
        view
    }
    fn push(&mut self, card: Card) {
        for (side, ports) in card.ports.iter().enumerate() {
            for (i, &pin) in ports.iter().enumerate() {
                self.ends.insert(
                    (card.key, side == 1, pin),
                    [
                        card.pos[0] + if side == 1 { WIDTH - 11. } else { 11. },
                        card.pos[1] + TOP + LINE * (i as f32 + 0.5),
                    ],
                );
            }
        }
        self.cards.push(card);
    }
    pub(super) fn port_point(&self, output: bool, pin: Pin) -> Option<[f32; 2]> {
        let key = self.hidden.get(&pin.node)?.as_ref()?;
        self.ends.get(&(*key, output, pin)).copied()
    }
    pub(super) fn port_at(&self, world: [f32; 2]) -> Option<(bool, Pin)> {
        self.ends.iter().find_map(|(&(key, output, pin), p)| {
            (Some(key) != self.scope
                && (world[0] - p[0]).abs() <= 11.
                && (world[1] - p[1]).abs() <= LINE / 2.)
                .then_some((output, pin))
        })
    }
    pub(super) fn covers_card(&self, p: [f32; 2]) -> bool {
        self.cards.iter().any(|card| (0..2).all(|axis| {
            (card.pos[axis]..=card.pos[axis] + card.size[axis]).contains(&p[axis])
        }))
    }

    pub(super) fn arrange_obstacles(&self) -> impl Iterator<Item = ([f32; 2], [f32; 2])> + '_ {
        self.cards.iter().filter(|c| !c.tunnel).map(|c| (c.pos, c.size))
    }

    pub(super) fn visible(&self, id: NodeId) -> bool {
        !self.hidden.contains_key(&id)
    }
    pub(super) fn direct(&self, link: Link) -> bool {
        self.visible(link.from.node) && self.visible(link.to.node)
    }
    pub(super) fn endpoints(
        &self,
        link: Link,
        a: [f32; 2],
        b: [f32; 2],
    ) -> Option<([f32; 2], [f32; 2])> {
        let from = self.hidden.get(&link.from.node);
        let to = self.hidden.get(&link.to.node);
        if from.is_some() && from == to {
            return None;
        }
        let start = match from {
            None => a,
            Some(Some(key)) => *self.ends.get(&(*key, true, link.from))?,
            Some(None) => *self.ends.get(&(self.scope?, true, link.to))?,
        };
        let end = match to {
            None => b,
            Some(Some(key)) => *self.ends.get(&(*key, false, link.to))?,
            Some(None) => *self.ends.get(&(self.scope?, false, link.from))?,
        };
        Some((start, end))
    }
    pub(super) fn marquee(&self, start: [f32; 2], end: [f32; 2]) -> impl Iterator<Item = u64> + '_ {
        self.cards
            .iter()
            .filter(move |c| {
                !c.tunnel
                    && (0..2).all(|i| {
                        c.pos[i] <= start[i].max(end[i])
                            && c.pos[i] + c.size[i] >= start[i].min(end[i])
                    })
            })
            .map(|c| c.key)
    }
}

impl Editor {
    pub(super) fn frame_visible_in_scope(&self, index: usize) -> bool {
        if self.session.graph.folds.is_empty() {
            return true;
        }
        let (ids, _) = super::enclosed(&self.session.graph, index);
        if ids.is_empty() {
            return self.canvas_state.scope.is_none();
        }
        self.session.graph
            .folds
            .iter()
            .filter(|f| ids.is_subset(&f.members))
            .min_by_key(|f| f.members.len())
            .map(|f| f.key)
            == self.canvas_state.scope
    }
    pub(in crate::gpui_editor) fn fold_path(&self) -> Vec<(u64, String)> {
        let Some(open) = scope_fold(&self.session.graph, self.canvas_state.scope) else {
            return vec![];
        };
        let mut levels = self.session
            .graph
            .folds
            .iter()
            .filter(|f| open.members.is_subset(&f.members))
            .collect::<Vec<_>>();
        levels.sort_by_key(|f| std::cmp::Reverse(f.members.len()));
        levels
            .into_iter()
            .map(|f| (f.key, f.title.clone()))
            .collect()
    }
    pub(in crate::gpui_editor) fn selected_fold(&self) -> Option<u64> {
        if self.session.graph.folds.is_empty() {
            return None;
        }
        let mut ids = self.canvas_state.selection.clone();
        ids.extend(self.selected);
        self.session.graph
            .folds
            .iter()
            .find(|f| f.members == ids && Some(f.key) != self.canvas_state.scope)
            .map(|f| f.key)
    }
    pub(in crate::gpui_editor) fn collapse_selection(&mut self) -> Result<()> {
        if let Some(doc) = &self.session.document {
            doc.ensure_writable()?
        }
        let mut members = self.canvas_state.selection.clone();
        members.extend(self.selected);
        ensure!(members.len() >= 2, "Select at least two nodes");
        ensure!(
            members.iter().all(|id| self.session
                .graph
                .nodes
                .get(id)
                .is_some_and(|n| !n.kind.is_signature_node())),
            "Keep function entry and return outside the selection"
        );
        if let Some(open) = scope_fold(&self.session.graph, self.canvas_state.scope) {
            ensure!(
                members.is_subset(&open.members) && members != open.members,
                "Select part of the current graph"
            );
        }
        for f in &self.session.graph.folds {
            ensure!(
                f.members.is_disjoint(&members)
                    || (members != f.members
                        && (members.is_subset(&f.members) || f.members.is_subset(&members))),
                "Select a whole group or open it first"
            );
        }
        let key = (1..)
            .find(|key| self.session.graph.folds.iter().all(|f| f.key != *key))
            .context("No group identifier")?;
        self.session.graph.folds.push(Fold {
            key,
            title: format!("Graph {key}"),
            members: members.clone(),
        });
        self.selected = None;
        self.canvas_state.selection = members;
        self.clear_comments();
        self.record_change("Collapse nodes", vec![]);
        self.set_status(format!("Collapsed Graph {key} · Double-click to open"));
        Ok(())
    }
    pub(in crate::gpui_editor) fn enter_fold(&mut self, key: Option<u64>) {
        if key.is_some() && scope_fold(&self.session.graph, key).is_none() {
            return;
        }
        self.cancel_canvas_gesture();
        self.clear_wire();
        self.clear_comments();
        self.canvas_state.context = None;
        self.clear_route_point();
        self.canvas_state.scope = key;
        self.canvas_state.hovered_pin = None;
        self.status = scope_fold(&self.session.graph, key).map_or_else(
            || "Graph".into(),
            |f| format!("{} · {} nodes", f.title, f.members.len()),
        );
        self.canvas_state.selection.clear();
        self.selected = None;
        self.fit();
    }
    pub(in crate::gpui_editor) fn expand_fold(&mut self, key: u64) -> Result<()> {
        if let Some(doc) = &self.session.document {
            doc.ensure_writable()?
        }
        let index = self.session
            .graph
            .folds
            .iter()
            .position(|f| f.key == key)
            .context("Group removed")?;
        let group = self.session.graph.folds.remove(index);
        if self.canvas_state.scope == Some(key) {
            self.canvas_state.scope = self.session
                .graph
                .folds
                .iter()
                .filter(|f| group.members.is_subset(&f.members))
                .min_by_key(|f| f.members.len())
                .map(|f| f.key);
        }
        self.selected = None;
        self.canvas_state.selection = group.members;
        self.record_change("Expand group", vec![]);
        self.status = format!("Expanded {}", group.title);
        self.frame_selection();
        Ok(())
    }
    pub(in crate::gpui_editor) fn maintain_folds(&mut self) {
        if let Some(open) = scope_fold(&self.session.graph, self.canvas_state.scope) {
            let members = open.members.clone();
            for fold in &mut self.session.graph.folds {
                if members.is_subset(&fold.members) {
                    fold.members.extend(
                        self.session.graph
                            .nodes
                            .keys()
                            .filter(|id| !self.session.previous.nodes.contains_key(id))
                            .copied(),
                    );
                }
            }
        }
        let mut seen = BTreeSet::new();
        self.session.graph.folds.retain_mut(|fold| {
            fold.members.retain(|id| self.session.graph.nodes.contains_key(id));
            !fold.members.is_empty() && seen.insert(fold.members.clone())
        });
        self.validate_scope();
    }
    pub(in crate::gpui_editor) fn validate_scope(&mut self) {
        if scope_fold(&self.session.graph, self.canvas_state.scope).is_none() {
            self.canvas_state.scope = None;
        }
    }
    pub(in crate::gpui_editor) fn reveal_fold_member(&mut self, id: NodeId) {
        let scope = self.session
            .graph
            .folds
            .iter()
            .filter(|f| f.members.contains(&id))
            .min_by_key(|f| f.members.len())
            .map(|f| f.key);
        if scope != self.canvas_state.scope {
            self.clear_route_point();
            self.canvas_state.scope = scope;
        }
    }
    pub(in crate::gpui_editor) fn folded_fit(&self) -> Option<([f32; 2], f32)> {
        if self.session.graph.folds.is_empty() {
            return None;
        }
        let view = View::new(&self.session.graph, self.canvas_state.scope);
        layout::fit_boxes(
            self.session.graph
                .nodes
                .iter()
                .filter(|(id, _)| view.visible(**id))
                .map(|(_, n)| (n.position, node_size(n)))
                .chain(view.cards.iter().map(|c| (c.pos, c.size))),
            self.bounds,
        )
    }

    pub(super) fn fold_layer<T: ParentElement>(
        &self,
        mut surface: T,
        view: &View,
        pins_view: &super::super::pin_display::PinViews<'_>,
        cx: &mut Context<Self>,
    ) -> T {
        let z = self.zoom;
        for card in &view.cards {
            let key = card.key;
            let tunnel = card.tunnel;
            let selected = !tunnel && self.selected_fold() == Some(key);
            let mut body = div()
                .id((
                    if tunnel {
                        if card.ports[0].is_empty() {
                            "scope-inputs"
                        } else {
                            "scope-outputs"
                        }
                    } else {
                        "collapsed"
                    },
                    key as usize,
                ))
                .absolute()
                .left(px(card.pos[0] * z + self.pan[0]))
                .top(px(card.pos[1] * z + self.pan[1]))
                .w(px(WIDTH * z))
                .h(px(card.size[1] * z))
                .rounded(px(7. * z))
                .overflow_hidden()
                .bg(rgb(0x191d26))
                .text_color(rgb(0xf3f0ff))
                .text_size(px(13. * z))
                .shadow_sm()
                .border_1()
                .border_color(rgb(if selected { style::SELECTED } else { 0x76649b }))
                .child(
                    div()
                        .h(px((TOP - 1.) * z))
                        .flex()
                        .items_center()
                        .px(px(11. * z))
                        .bg(rgb(0x554277))
                        .child(format!("◇  {}", card.title)),
                );
            for (side, pins) in card.ports.iter().enumerate() {
                let output = side == 1;
                let real_output = output != tunnel;
                for (i, pin) in pins.iter().enumerate() {
                    let Some(port) = pins_view.get(*pin, real_output) else { continue };
                    let signal = port.signal;
                    let title = port.compact();
                    let hint = port.tooltip();
                    let pin = *pin;
                    let connected = port.mutable_borrow.is_some() && self.session.graph.links.iter().any(|wire| {
                        if real_output { wire.from == pin } else { wire.to == pin }
                    });
                    let icon = div()
                        .h(px(LINE * z))
                        .items_center()
                        .flex_shrink_0()
                        .when(!tunnel, |d| {
                            d.cursor(CursorStyle::Crosshair)
                                .when(self.canvas_state.hovered_pin == Some((output, pin)), |d| {
                                    d.bg(rgb(style::HIGHLIGHT))
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |e, event: &gpui::MouseDownEvent, w, cx| {
                                        w.focus(&e.focus, cx);
                                        e.canvas_state.drag = None;
                                        if !output
                                            && e.canvas_state.connecting.is_some()
                                            && !event.modifiers.alt
                                            && !event.modifiers.control
                                        {
                                            e.complete_wire(pin, output);
                                        } else {
                                            e.start_wire(
                                                pin,
                                                output,
                                                event.modifiers.alt,
                                                event.modifiers.control,
                                                event.position,
                                            );
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                )
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |e, event: &gpui::MouseUpEvent, w, cx| {
                                        if e.canvas_state.moving_wire.is_some()
                                            || (!output && e.canvas_state.connecting.is_some())
                                            || (output && e.canvas_state.connecting_input.is_some())
                                        {
                                            e.complete_wire(pin, output);
                                        } else if !output
                                            && let Some(to) = e.canvas_state.connecting_input.take()
                                        {
                                            e.open_input_palette(event.position, to, w, cx);
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |e, event: &gpui::MouseDownEvent, _, cx| {
                                        e.begin_right_press(
                                            event.position,
                                            RightTarget::Pin { pin, output },
                                        );
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                )
                        })
                        .w(px(20. * z))
                        .flex()
                        .justify_center()
                        .when_some(port.tone, |icon, tone| icon.text_color(rgb(tone.rgb)))
                        .child(super::pin_mark(if signal == Signal::Flow {
                            "▶"
                        } else if port.tone.is_some_and(|tone| tone.collection) {
                            "▦"
                        } else {
                            "●"
                        }, port.mutable_borrow, port.tone.map_or_else(|| color(signal), |tone| tone.rgb), z, connected));
                    let name = div()
                        .id((if output { "fold-pin-out-label" } else { "fold-pin-in-label" }, i))
                        .min_w_0()
                        .truncate()
                        .child(format!("{title} · #{}", pin.node.0))
                        .tooltip(move |_, cx| cx.new(|_| style::Hint(hint.clone())).into());
                    let row = div()
                        .absolute()
                        .top(px((TOP - 1. + LINE * i as f32) * z))
                        .h(px(LINE * z))
                        .w(px((if tunnel { WIDTH } else { WIDTH / 2. } - 2.) * z))
                        .flex()
                        .items_center()
                        .text_color(rgb(color(signal)));
                    body = body.child(if output {
                        row.right_0().justify_end().child(name).child(icon)
                    } else {
                        row.left_0().child(icon).child(name)
                    });
                }
            }
            if !tunnel && let Some(fold) = scope_fold(&self.session.graph, Some(key)) {
                body = body
                    .cursor(CursorStyle::PointingHand)
                    .child(
                        div()
                            .absolute()
                            .bottom(px(6. * z))
                            .left(px(10. * z))
                            .text_size(px(11. * z))
                            .text_color(rgb(0xc1b6df))
                            .child(format!(
                                "{} nodes   ·   Double-click to open",
                                fold.members.len()
                            )),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |e, event: &gpui::MouseDownEvent, w, cx| {
                            w.focus(&e.focus, cx);
                            if event.click_count == 2 {
                                e.enter_fold(Some(key));
                            } else if let Some(f) = scope_fold(&e.session.graph, Some(key)) {
                                let members = f.members.clone();
                                e.clear_comments();
                                if event.modifiers.control {
                                    e.canvas_state.selection.extend(e.selected);
                                    if members.is_subset(&e.canvas_state.selection) {
                                        e.canvas_state.selection.retain(|id| !members.contains(id));
                                    } else {
                                        e.canvas_state.selection.extend(&members);
                                    }
                                } else {
                                    e.canvas_state.selection = members.clone();
                                }
                                e.selected = None;
                                if members.is_subset(&e.canvas_state.selection) {
                                    e.begin_drag(members.first().copied(), event.position);
                                }
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    );
            }
            surface = surface.child(body);
        }
        surface
    }
}
