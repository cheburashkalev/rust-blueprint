use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, StrokeKind, vec2};

use super::Card;
use crate::graph::{Graph, Kind, NodeId, Signal};

pub(super) fn grid(painter: &egui::Painter, rect: Rect, origin: Pos2, zoom: f32) {
    painter.rect_filled(rect, 0, Color32::from_rgb(22, 25, 30));
    for (step, ink) in [
        (16.0, Color32::from_rgb(29, 33, 39)),
        (128.0, Color32::from_rgb(40, 45, 52)),
    ] {
        let step = step * zoom;
        if step < 6.0 {
            continue;
        }
        let mut x = rect.left() + (origin.x - rect.left()).rem_euclid(step);
        while x < rect.right() {
            painter.vline(x, rect.y_range(), Stroke::new(1.0_f32, ink));
            x += step;
        }
        let mut y = rect.top() + (origin.y - rect.top()).rem_euclid(step);
        while y < rect.bottom() {
            painter.hline(rect.x_range(), y, Stroke::new(1.0_f32, ink));
            y += step;
        }
    }
}

pub(super) fn bounds(graph: &Graph, origin: Pos2, zoom: f32) -> Rect {
    graph.nodes.values().fold(Rect::NOTHING, |rect, node| {
        rect.union(Card::new(origin, node, zoom).rect)
    })
}

pub(super) fn sections(
    painter: &egui::Painter,
    graph: &Graph,
    origin: Pos2,
    zoom: f32,
    title: &str,
) {
    if graph.nodes.len() < 2 {
        return;
    }
    frame(painter, bounds(graph, origin, zoom), title, zoom, false);
    if zoom < 0.22 {
        return;
    }
    let mut flow = BTreeMap::<NodeId, Vec<NodeId>>::new();
    let mut values = BTreeMap::<NodeId, Vec<NodeId>>::new();
    for edge in &graph.links {
        let Some((_, signal)) = graph
            .nodes
            .get(&edge.from.node)
            .and_then(|node| node.pin(edge.from.slot, true))
        else {
            continue;
        };
        if signal == Signal::Flow {
            flow.entry(edge.from.node).or_default().push(edge.to.node);
        } else {
            values.entry(edge.to.node).or_default().push(edge.from.node);
        }
    }
    let mut placed: Vec<Rect> = Vec::new();
    for edge in &graph.links {
        let Some(node) = graph.nodes.get(&edge.from.node) else {
            continue;
        };
        let slot = edge.from.slot;
        let label = match node.kind {
            Kind::Branch | Kind::RustIf | Kind::RustElseIf if slot < 2 => {
                if slot == 0 {
                    "True branch"
                } else {
                    "False branch"
                }
            }
            Kind::RustLoop | Kind::Loop(_, _) if slot == 0 => "Loop body",
            Kind::RustLetElse if slot == 1 => "Else branch",
            Kind::RustMatch(_) if slot > 0 => {
                node.pin(slot, true).map_or("Match arm", |(label, _)| label)
            }
            _ => continue,
        };
        let mut work = vec![edge.to.node];
        let mut visited = BTreeSet::new();
        let mut area = Rect::NOTHING;
        while let Some(id) = work.pop() {
            if !visited.insert(id) {
                continue;
            }
            if let Some(child) = graph.nodes.get(&id) {
                area = area.union(Card::new(origin, child, zoom).rect);
            }
            work.extend(flow.get(&id).into_iter().flatten().copied());
            work.extend(values.get(&id).into_iter().flatten().copied());
        }
        let control = Card::new(origin, node, zoom).rect;
        if !visited.is_empty()
            && !area.expand(12.0 * zoom).intersects(control)
            && placed.iter().all(|existing| !existing.intersects(area))
        {
            frame(painter, area, label, zoom, true);
            placed.push(area);
        }
    }
}

fn frame(painter: &egui::Painter, area: Rect, title: &str, zoom: f32, nested: bool) {
    let margin = if nested { 10.0 } else { 24.0 } * zoom;
    let mut area = area.expand(margin);
    let band = (22.0 * zoom).max(14.0);
    area.min.y -= band;
    if !painter.clip_rect().intersects(area) {
        return;
    }
    let fill = if nested { 15 } else { 4 };
    painter.rect_filled(area, 2, Color32::from_white_alpha(fill));
    painter.rect_stroke(
        area,
        2,
        Stroke::new(1.0_f32, Color32::from_gray(if nested { 75 } else { 62 })),
        StrokeKind::Inside,
    );
    let header = Rect::from_min_size(area.min, vec2(area.width(), band));
    painter.rect_filled(header, 2, Color32::from_gray(if nested { 65 } else { 52 }));
    painter.with_clip_rect(header).text(
        header.left_center() + vec2(7.0, 0.0),
        Align2::LEFT_CENTER,
        title.lines().next().unwrap_or(title),
        FontId::proportional((12.0 * zoom).clamp(9.0, 16.0)),
        Color32::from_gray(224),
    );
}
