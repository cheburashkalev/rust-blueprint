use super::*;

pub(super) struct Insertion {
    pub id: NodeId,
    pub wire: Link,
    pub segment: usize,
    pub at: [f32; 2],
    pub choices: Vec<(usize, usize)>,
}

pub(super) fn bend(a: f32, b: f32) -> f32 {
    ((b - a).abs() * 0.5).max(45.)
}

fn distance_sq(p: [f32; 2], a: [f32; 2], b: [f32; 2], radius: f32) -> f32 {
    let offset = bend(a[0], b[0]);
    if p[1] < a[1].min(b[1]) - radius
        || p[1] > a[1].max(b[1]) + radius
        || p[0] < a[0].min(b[0] - offset) - radius
        || p[0] > b[0].max(a[0] + offset) + radius
    {
        return f32::INFINITY;
    }
    let mut previous = a;
    let mut best = f32::INFINITY;
    for i in 1..=32 {
        let t = i as f32 / 32.;
        let u = 1. - t;
        let s = t * t * (3. - 2. * t);
        let q = [
            a[0] + (b[0] - a[0]) * s + 3. * u * t * (u - t) * offset,
            a[1] + (b[1] - a[1]) * s,
        ];
        let dx = q[0] - previous[0];
        let dy = q[1] - previous[1];
        let x = p[0] - previous[0];
        let y = p[1] - previous[1];
        let f = ((x * dx + y * dy) / (dx * dx + dy * dy).max(f32::EPSILON)).clamp(0., 1.);
        best = best.min((x - f * dx).powi(2) + (y - f * dy).powi(2));
        previous = q;
    }
    best
}

impl Editor {
    pub(super) fn wire_hit(&self, skip: Option<NodeId>, p: [f32; 2]) -> Option<(Link, usize)> {
        let view = folds::View::new(&self.session.graph, self.canvas_state.scope);
        let radius = 10. / self.zoom;
        let (wire, segment, _) = self.session
            .graph
            .links
            .iter()
            .filter_map(|&wire| {
                if !view.direct(wire) || Some(wire.from.node) == skip || Some(wire.to.node) == skip
                {
                    return None;
                }
                let mut a =
                    pin_offset(self.session.graph.nodes.get(&wire.from.node)?, wire.from.slot, true);
                let b = pin_offset(self.session.graph.nodes.get(&wire.to.node)?, wire.to.slot, false);
                self.session.graph
                    .route_points(wire)
                    .iter()
                    .copied()
                    .chain([b])
                    .enumerate()
                    .filter_map(|(segment, end)| {
                        let d = distance_sq(p, a, end, radius);
                        a = end;
                        (d <= radius * radius).then_some((wire, segment, d))
                    })
                    .min_by(|a, b| a.2.total_cmp(&b.2))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))?;
        Some((wire, segment))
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
