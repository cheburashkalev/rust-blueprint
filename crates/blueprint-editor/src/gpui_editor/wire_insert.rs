use super::*;

pub(super) struct Insertion {
    pub id: NodeId,
    pub wire: Link,
    pub segment: usize,
    pub at: [f32; 2],
    pub choices: Vec<(usize, usize)>,
}

const HIT_PX: f32 = 10.;

pub(super) fn pick_wire(
    graph: &crate::graph::Graph,
    view: &folds::View,
    skip: Option<NodeId>,
    p: [f32; 2],
    zoom: f32,
    include_projections: bool,
) -> Option<(Link, usize)> {
    if !zoom.is_finite() || zoom <= 0. {
        return None;
    }
    let radius = HIT_PX / zoom;
    let (wire, segment, _) = graph.links.iter().filter_map(|&wire| {
        let direct = view.direct(wire);
        if (!direct && !include_projections) || Some(wire.from.node) == skip || Some(wire.to.node) == skip {
            return None;
        }
        let start = pin_offset(graph.nodes.get(&wire.from.node)?, wire.from.slot, true);
        let end = pin_offset(graph.nodes.get(&wire.to.node)?, wire.to.slot, false);
        let (start, end) = view.endpoints(wire, start, end)?;
        let route = if direct { graph.route_points(wire) } else { &[] };
        wire_curve::segments(start, route, end)
            .enumerate()
            .filter_map(|(index, curve)| {
                let distance = curve.distance_sq(p, radius);
                (distance <= radius * radius).then_some((wire, index, distance))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))
    }).min_by(|a, b| a.2.total_cmp(&b.2))?;
    Some((wire, segment))
}

impl Editor {
    pub(super) fn wire_hit(&self, skip: Option<NodeId>, p: [f32; 2]) -> Option<(Link, usize)> {
        let graph = &self.session.graph;
        let view = folds::View::new(graph, self.canvas_state.scope);
        pick_wire(graph, &view, skip, p, self.zoom, false)
    }

    pub(super) fn hovered_wire_at(&self, p: [f32; 2], view: &folds::View) -> Option<Link> {
        let graph = &self.session.graph;
        let covers = |(pos, size): ([f32; 2], [f32; 2])| {
            (0..2).all(|axis| (pos[axis]..=pos[axis] + size[axis]).contains(&p[axis]))
        };
        // Wires paint behind cards; don't highlight a hidden part of a wire.
        if view.covers_card(p) || graph.nodes.iter().any(|(&id, node)| {
            if !view.visible(id) || !covers((node.position, node_size(node))) {
                return false;
            }
            if !break_display::is_break(node) {
                return true;
            }
            let exit = graph.break_targets(id).map(|targets| {
                let wired = graph.links.iter().any(|link| link.to == (Pin { node: id, slot: 1 }));
                break_display::Display::new(node, &targets, wired)
            });
            covers((node.position, painted_node_size(node, exit.as_ref())))
        }) {
            return None;
        }
        pick_wire(graph, view, None, p, self.zoom, true).map(|(link, _)| link)
    }

    pub(super) fn insertion_at(&self, id: NodeId, p: [f32; 2]) -> Option<Insertion> {
        let (wire, segment) = self.wire_hit(Some(id), p)?;
        let choices = self.session.graph.insertion_options(wire, id);
        let at = self.session.graph.nodes.get(&id)?.position;
        (!choices.is_empty()).then_some(Insertion {
            id,
            wire,
            segment,
            at,
            choices,
        })
    }

    pub(super) fn insert_choice(&mut self, slots: (usize, usize)) {
        let Some(plan) = self.canvas_state.insertion.take() else {
            return;
        };
        match self.session
            .graph
            .insert_into_wire_at(plan.wire, plan.id, slots, plan.segment)
        {
            Ok(()) => {
                if let Some(node) = self.session.graph.nodes.get_mut(&plan.id) {
                    node.position = plan.at;
                }
                self.record_change("Insert node into wire", Vec::new());
            }
            Err(error) => self.canvas_state.error = Some(error.to_string()),
        }
    }

    pub(super) fn insertion_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(plan) = &self.canvas_state.insertion else {
            return div();
        };
        let Some(node) = self.session.graph.nodes.get(&plan.id) else {
            return div();
        };
        let dragging = self.canvas_state.drag.is_some();
        let label = |(i, o): (usize, usize)| {
            let name = |slot, out| node.pin(slot, out).map_or("?", |(name, _)| name);
            format!("{} [{}] → {} [{}]", name(i, false), i, name(o, true), o)
        };
        if dragging {
            let message = match plan.choices.as_slice() {
                [pair] => format!("Insert · {}", label(*pair)),
                pairs => format!("Choose one of {} port pairs on release", pairs.len()),
            };
            return div()
                .absolute()
                .bottom_2()
                .left_2()
                .p_2()
                .bg(rgb(0x204235))
                .child(message);
        }
        let mut list = div().flex().flex_col().bg(rgb(0x262c34)).p_1().child(
            div()
                .p_1()
                .child(format!("Insert {} · Esc to cancel", node.display_name())),
        );
        for (index, &pair) in plan.choices.iter().enumerate() {
            list = list.child(
                div()
                    .id(("insert-ports", index))
                    .cursor_pointer()
                    .p_1()
                    .hover(|d| d.bg(rgb(style::HIGHLIGHT)))
                    .truncate()
                    .child(label(pair))
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.insert_choice(pair);
                        cx.notify();
                    })),
            );
        }
        let height = (plan.choices.len() as f32 * 32. + 44.).min(self.bounds[1]);
        let width = 310_f32.min(self.bounds[0]);
        div()
            .absolute()
            .occlude()
            .w(px(width))
            .max_h(px(height))
            .left(px(
                (plan.at[0] * self.zoom + self.pan[0]).clamp(0., (self.bounds[0] - width).max(0.))
            ))
            .top(px(
                (plan.at[1] * self.zoom + self.pan[1]).clamp(0., (self.bounds[1] - height).max(0.))
            ))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                super::super::scroll::ScrollArea::new("insert-choices", list.max_h(px(height)))
                    .axis(gpui::Axis::Vertical),
            )
    }
}
