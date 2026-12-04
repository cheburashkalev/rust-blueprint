use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, Color32, PointerButton, Pos2, Rect, Stroke, Vec2, vec2};
use egui::epaint::CubicBezierShape;

use crate::{
    graph::{Graph, Kind, Link, NodeId, Pin},
    project::Severity,
    rust_nodes::standard::StandardLibrary,
};

mod backdrop;
mod card;
mod history;
mod hover;
mod layout;
mod value_choices;
use card::{Card, pin_color};
pub use value_choices::{ValueChoices, path_member};

pub type NodeProblems = BTreeMap<NodeId, Vec<(Severity, String)>>;

#[derive(Default)]
pub struct PinHints<'a> {
    pub library: Option<&'a StandardLibrary>,
    pub types: Option<&'a BTreeMap<NodeId, String>>,
}

impl PinHints<'_> {
    fn inferred(&self, id: NodeId) -> Option<&str> {
        self.types?.get(&id).map(String::as_str)
    }
}

const MIN_ZOOM: f32 = 0.03;
const MAX_ZOOM: f32 = 2.0;

pub fn severity_color(severity: Severity) -> Color32 {
    match severity {
        Severity::Error => Color32::from_rgb(255, 131, 132),
        Severity::Warning => Color32::from_rgb(244, 197, 106),
    }
}

#[derive(Clone, Copy)]
enum Hit {
    Input(Pin),
    Output(Pin),
    Body(NodeId),
    Background,
}

pub struct NodeMenuRequest {
    pub node: Option<NodeId>,
    pub from: Option<Pin>,
    pub screen: Pos2,
    pub position: [f32; 2],
}

pub struct Canvas {
    history: history::History,
    pub definition_request: Option<NodeId>,
    value_popup: Option<NodeId>,
    inspect_only: bool,
    pub selected: Option<NodeId>,
    additional: BTreeSet<NodeId>,
    reveal_selection: bool,
    pub linking: Option<Pin>,
    pub menu_request: Option<NodeMenuRequest>,
    pub zoom: f32,
    requested_zoom: Option<f32>,
    pan: Vec2,
    dragged: Option<NodeId>,
    fit: bool,
    focus_entry: bool,
    focus: Option<NodeId>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct CanvasView {
    pan: [f32; 2],
    zoom: f32,
    selection: Vec<NodeId>,
    focus_entry: bool,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            history: Default::default(),
            definition_request: None,
            value_popup: None,
            inspect_only: false,
            selected: None,
            additional: Default::default(),
            reveal_selection: false,
            linking: None,
            menu_request: None,
            zoom: 1.0,
            requested_zoom: None,
            pan: Vec2::ZERO,
            dragged: None,
            fit: false,
            focus_entry: false,
            focus: None,
        }
    }
}

impl Canvas {
    pub fn saved_view(&self) -> CanvasView {
        CanvasView {
            pan: self.pan.into(),
            zoom: self.zoom,
            selection: self.selection().collect(),
            focus_entry: self.focus_entry,
        }
    }

    pub fn from_saved(view: CanvasView, graph: &Graph) -> Self {
        let mut selection = view
            .selection
            .into_iter()
            .filter(|id| graph.nodes.contains_key(id));
        Self {
            selected: selection.next(),
            additional: selection.collect(),
            zoom: view.zoom.clamp(MIN_ZOOM, MAX_ZOOM),
            pan: view.pan.into(),
            focus_entry: view.focus_entry,
            ..Self::default()
        }
    }

    pub fn selection(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.selected
            .into_iter()
            .chain(self.additional.iter().copied())
    }

    pub fn select_only(&mut self, id: Option<NodeId>) {
        self.selected = id;
        self.additional.clear();
    }

    pub fn select_from_source(&mut self, mut nodes: BTreeSet<NodeId>) {
        self.selected = nodes.pop_first();
        self.additional = nodes;
        self.reveal_selection = self.selected.is_some();
    }

    fn is_selected(&self, id: NodeId) -> bool {
        self.selected == Some(id) || self.additional.contains(&id)
    }

    fn toggle(&mut self, id: NodeId) {
        if self.selected == Some(id) {
            self.selected = self.additional.pop_last();
        } else if !self.additional.remove(&id)
            && let Some(previous) = self.selected.replace(id)
        {
            self.additional.insert(previous);
        }
    }
    pub fn arrange_imported(graph: &mut Graph) -> Self {
        layout::arrange(graph);
        Self {
            focus_entry: true,
            ..Self::default()
        }
    }

    pub fn arrange(&mut self, graph: &mut Graph) {
        layout::arrange(graph);
        self.fit_graph();
    }

    pub fn fit_graph(&mut self) {
        self.fit = true;
    }

    pub fn inspect_imported(graph: &mut Graph) -> Self {
        Self {
            inspect_only: true,
            ..Self::arrange_imported(graph)
        }
    }

    pub fn zoom_button(&mut self, ui: &mut egui::Ui, increase: bool) {
        let (label, hint, step) = if increase {
            ("+", "Zoom in by 5 percentage points", 5.0)
        } else {
            ("−", "Zoom out by 5 percentage points", -5.0)
        };
        let percent = (self.zoom * 100.0).round();
        let next = ((percent + step) / 100.0).clamp(MIN_ZOOM, MAX_ZOOM);
        if ui
            .add_enabled(
                next != self.zoom,
                egui::Button::new(label).min_size(vec2(24.0, 0.0)),
            )
            .on_hover_text(hint)
            .clicked()
        {
            self.requested_zoom = Some(next);
        }
    }

    fn zoom_at(&mut self, next: f32, anchor: Vec2) {
        if next != self.zoom {
            self.pan = anchor - (anchor - self.pan) * (next / self.zoom);
            self.zoom = next;
        }
    }

    pub fn focus_node(&mut self, node: NodeId) {
        self.select_only(Some(node));
        self.linking = None;
        self.menu_request = None;
        self.focus = Some(node);
    }

    pub fn spawn_point(&self, index: usize) -> [f32; 2] {
        let stagger = f32::from(u8::try_from(index % 8).unwrap_or_default()) * 22.0;
        let point = (vec2(170.0 + stagger, 80.0 + stagger) - self.pan) / self.zoom;
        [point.x, point.y]
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        graph: &mut Graph,
        hints: PinHints<'_>,
        title: &str,
        problems: &NodeProblems,
        choices: &BTreeMap<NodeId, &ValueChoices>,
    ) -> (egui::Response, anyhow::Result<()>) {
        let (response, painter) =
            ui.allocate_painter(ui.available_size(), egui::Sense::click_and_drag());
        let rect = response.rect;
        if std::mem::take(&mut self.focus_entry)
            && let Some(start) = graph.nodes.values().find(|node| node.kind == Kind::Start)
        {
            self.zoom = 0.84;
            self.pan = vec2(45.0, rect.height() * 0.38) - Vec2::from(start.position) * self.zoom;
        }
        if std::mem::take(&mut self.fit) && !graph.nodes.is_empty() {
            let bounds = backdrop::bounds(graph, Pos2::ZERO, 1.0).expand(34.0);
            let available = (rect.size() - vec2(24.0, 24.0)).max(vec2(1.0, 1.0));
            self.zoom = (available.x / bounds.width())
                .min(available.y / bounds.height())
                .clamp(MIN_ZOOM, 1.0);
            self.pan = rect.size() * 0.5 - bounds.center().to_vec2() * self.zoom;
        }
        if let Some(node) = self.focus.take().and_then(|id| graph.nodes.get(&id)) {
            self.zoom = 1.0;
            let target = Card::new(Pos2::ZERO, node, self.zoom).rect.center();
            self.pan = rect.size() * 0.5 - target.to_vec2();
        }
        if let Some(next) = self.requested_zoom.take() {
            self.zoom_at(next, rect.size() * 0.5);
            ui.ctx().request_repaint();
        }
        if std::mem::take(&mut self.reveal_selection) {
            let origin = rect.min + self.pan;
            let area = self
                .selection()
                .filter_map(|id| graph.nodes.get(&id))
                .fold(Rect::NOTHING, |bounds, node| {
                    bounds.union(Card::new(origin, node, self.zoom).rect)
                });
            if area.is_positive() && !rect.contains_rect(area) {
                let available = (rect.size() - vec2(16.0, 16.0)).max(Vec2::splat(1.0));
                let scale = (available.x / area.width())
                    .min(available.y / area.height())
                    .min(1.0);
                self.zoom_at((self.zoom * scale).max(MIN_ZOOM), area.center() - rect.min);
                self.pan += rect.center() - area.center();
            }
        }
        let mut result = Ok(());
        let mut opened_value = false;
        if let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
            if response.hovered() {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                let next = (self.zoom * (scroll * 0.002).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
                self.zoom_at(next, pointer - rect.min);
            }
            let origin = rect.min + self.pan;
            let hit = self.hit(graph, origin, pointer);
            let delta = ui.input(|i| i.pointer.delta());
            if response.dragged_by(PointerButton::Middle)
                || response.dragged_by(PointerButton::Secondary)
            {
                self.pan += delta;
            }
            if !self.inspect_only && response.drag_started_by(PointerButton::Primary) {
                let start = ui.input(|i| i.pointer.press_origin()).unwrap_or(pointer);
                match self.hit(graph, origin, start) {
                    Hit::Body(id) => {
                        if !self.is_selected(id) {
                            self.select_only(Some(id));
                        }
                        self.dragged = Some(id);
                    }
                    Hit::Output(pin) => self.linking = Some(pin),
                    Hit::Input(_) | Hit::Background => {}
                }
            }
            if response.dragged_by(PointerButton::Primary) && self.dragged.is_some() {
                for id in self.selection() {
                    if let Some(node) = graph.nodes.get_mut(&id) {
                        node.position[0] += delta.x / self.zoom;
                        node.position[1] += delta.y / self.zoom;
                    }
                }
            }
            if response.drag_stopped_by(PointerButton::Primary) {
                self.dragged = None;
            }
            if response.clicked_by(PointerButton::Primary) {
                match hit {
                    Hit::Output(pin) if !self.inspect_only => self.linking = Some(pin),
                    Hit::Body(id) => {
                        if ui.input(|i| i.modifiers.command || i.modifiers.shift) {
                            self.toggle(id);
                        } else {
                            if response.double_clicked_by(PointerButton::Primary)
                                && self.selected == Some(id)
                                && (graph.nodes[&id].call_name().is_some()
                                    || !graph.nodes[&id].http_handler.is_empty())
                            {
                                self.definition_request = Some(id);
                            }
                            self.select_only(Some(id));
                            if !self.inspect_only
                                && choices
                                    .get(&id)
                                    .and_then(|c| c.selected(&graph.nodes[&id]))
                                    .is_some()
                                && Card::new(origin, &graph.nodes[&id], self.zoom)
                                    .selector()
                                    .contains(pointer)
                            {
                                self.value_popup = Some(id);
                                opened_value = true;
                            }
                        }
                        self.linking = None;
                    }
                    Hit::Background => {
                        if let Some(from) = self.linking.take() {
                            self.request_menu(Some(from), pointer, origin);
                        } else {
                            self.select_only(None);
                        }
                    }
                    Hit::Input(_) | Hit::Output(_) => {}
                }
            }
            let released_wire =
                response.drag_stopped_by(PointerButton::Primary) && rect.contains(pointer);
            if (response.clicked_by(PointerButton::Primary) || released_wire)
                && let Hit::Input(to) = hit
                && let Some(from) = self.linking.take()
            {
                result = graph.connect_with_hint(Link { from, to }, hints.inferred(from.node));
            }
            if !self.inspect_only && response.secondary_clicked() {
                match hit {
                    Hit::Input(pin) => graph.links.retain(|link| link.to != pin),
                    Hit::Background => {
                        self.linking = None;
                        self.request_menu(None, pointer, origin);
                    }
                    Hit::Body(id) if !graph.nodes[&id].kind.is_signature_node() => {
                        self.select_only(Some(id));
                        self.linking = None;
                        self.menu_request = Some(NodeMenuRequest {
                            node: Some(id),
                            from: None,
                            screen: pointer,
                            position: [0.0, 0.0],
                        });
                    }
                    Hit::Body(_) | Hit::Output(_) => {}
                }
            }
        }
        self.paint(&painter, graph, rect, title, problems, choices);
        if let Some(from) = self.linking
            && let Some(pointer) = response.hover_pos()
            && let Hit::Input(to) = self.hit(graph, rect.min + self.pan, pointer)
        {
            let target = Card::new(rect.min + self.pan, &graph.nodes[&to.node], self.zoom)
                .pin(to.slot, false);
            let valid = graph.can_connect(Link { from, to }, hints.inferred(from.node));
            let color = if let Err(reason) = valid {
                response
                    .clone()
                    .on_hover_text_at_pointer(reason.to_string());
                ui.visuals().error_fg_color
            } else {
                ui.visuals().selection.stroke.color
            };
            painter.circle_stroke(
                target,
                (7.0 * self.zoom).max(5.0),
                Stroke::new(2.0_f32, color),
            );
        }
        if let Some(id) = self.value_popup {
            let mut open = true;
            if let Some(group) = choices.get(&id)
                && let Some(node) = graph.nodes.get_mut(&id)
                && group.selected(node).is_some()
            {
                let anchor = Card::new(rect.min + self.pan, node, self.zoom)
                    .selector()
                    .left_bottom();
                let picked = egui::Popup::new(
                    ui.id().with(("choose-value", id)),
                    ui.ctx().clone(),
                    anchor,
                    ui.layer_id(),
                )
                .open_bool(&mut open)
                .close_behavior(if opened_value {
                    egui::PopupCloseBehavior::IgnoreClicks
                } else {
                    egui::PopupCloseBehavior::CloseOnClickOutside
                })
                .show(|ui| group.menu(ui, node))
                .is_some_and(|r| r.inner);
                if picked {
                    open = false;
                }
            } else {
                open = false;
            }
            if !open {
                self.value_popup = None;
            }
        }
        if self.linking.is_none()
            && let Some(pointer) = response.hover_pos()
        {
            let hit = self.hit(graph, rect.min + self.pan, pointer);
            if !matches!(hit, Hit::Background) {
                response.clone().on_hover_ui_at_pointer(|ui| {
                    ui.set_max_width(440.0);
                    if let Hit::Body(id) = hit
                        && let Some(messages) = problems.get(&id)
                    {
                        for (severity, message) in messages {
                            ui.colored_label(severity_color(*severity), severity.label());
                            ui.label(message);
                        }
                        ui.separator();
                    }
                    hover::show(ui, graph, hit, &hints);
                });
            }
        }
        (response, result)
    }

    pub fn drop_point(&self, rect: Rect, pointer: Pos2) -> [f32; 2] {
        let point = (pointer - (rect.min + self.pan)) / self.zoom;
        [point.x, point.y]
    }

    fn request_menu(&mut self, from: Option<Pin>, pointer: Pos2, origin: Pos2) {
        let point = (pointer - origin) / self.zoom;
        self.menu_request = Some(NodeMenuRequest {
            node: None,
            from,
            screen: pointer,
            position: [point.x, point.y],
        });
    }

    fn hit(&self, graph: &Graph, origin: Pos2, point: Pos2) -> Hit {
        for (&id, node) in self.nodes(graph).rev() {
            let layout = Card::new(origin, node, self.zoom);
            for output in [false, true] {
                for slot in 0..node.pin_count(output) {
                    if layout.pin(slot, output).distance(point) <= 10.0 * self.zoom {
                        let pin = Pin { node: id, slot };
                        return if output {
                            Hit::Output(pin)
                        } else {
                            Hit::Input(pin)
                        };
                    }
                }
            }
            if layout.rect.contains(point) {
                return Hit::Body(id);
            }
        }
        Hit::Background
    }

    fn nodes<'a>(
        &self,
        graph: &'a Graph,
    ) -> impl DoubleEndedIterator<Item = (&'a NodeId, &'a crate::graph::Node)> {
        let selected = self.selected;
        graph
            .nodes
            .iter()
            .filter(move |(id, _)| Some(**id) != selected)
            .chain(selected.and_then(|id| graph.nodes.get_key_value(&id)))
    }

    fn paint(
        &self,
        painter: &egui::Painter,
        graph: &Graph,
        rect: Rect,
        title: &str,
        problems: &NodeProblems,
        choices: &BTreeMap<NodeId, &ValueChoices>,
    ) {
        let origin = rect.min + self.pan;
        backdrop::grid(painter, rect, origin, self.zoom);
        backdrop::sections(painter, graph, origin, self.zoom, title);
        let output = |pin: Pin| {
            let node = graph.nodes.get(&pin.node)?;
            let signal = node.pin(pin.slot, true)?.1;
            Some((
                Card::new(origin, node, self.zoom).pin(pin.slot, true),
                pin_color(signal),
            ))
        };
        let mut connected = std::collections::HashSet::with_capacity(graph.links.len() * 2);
        for edge in &graph.links {
            connected.insert((edge.from, true));
            connected.insert((edge.to, false));
            if let Some((start, color)) = output(edge.from)
                && let Some(node) = graph.nodes.get(&edge.to.node)
            {
                wire(
                    painter,
                    [
                        start,
                        Card::new(origin, node, self.zoom).pin(edge.to.slot, false),
                    ],
                    color,
                );
            }
        }
        if let Some((start, color)) = self.linking.and_then(output)
            && let Some(point) = painter.ctx().pointer_hover_pos()
        {
            wire(painter, [start, point], color);
        }
        for (&id, node) in self.nodes(graph) {
            let card = Card::new(origin, node, self.zoom);
            if rect.intersects(card.rect.expand(12.0)) {
                let severity = problems
                    .get(&id)
                    .and_then(|messages| messages.first())
                    .map(|(severity, _)| *severity);
                card.paint(
                    painter,
                    node,
                    self.is_selected(id),
                    severity,
                    choices
                        .get(&id)
                        .copied()
                        .filter(|group| group.selected(node).is_some()),
                    |slot, output| connected.contains(&(Pin { node: id, slot }, output)),
                );
            }
        }
    }
}

fn wire(painter: &egui::Painter, [start, end]: [Pos2; 2], color: Color32) {
    painter.add(CubicBezierShape::from_points_stroke(
        wire_points(start, end),
        false,
        Color32::TRANSPARENT,
        Stroke::new(1.8_f32, color),
    ));
}

fn wire_points(start: Pos2, end: Pos2) -> [Pos2; 4] {
    let bend = vec2(((end.x - start.x).abs() * 0.46).clamp(17.0, 135.0), 0.0);
    [start, start + bend, end - bend, end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result};

    #[test]
    fn zoom_buttons_step_from_displayed_percentage_and_preserve_center() -> Result<()> {
        let ctx = egui::Context::default();
        let mut graph = Graph::demo();
        let mut canvas = Canvas {
            zoom: 1.213,
            pan: vec2(47.0, -19.0),
            ..Default::default()
        };
        let mut draw = |canvas: &mut Canvas, events| {
            let mut rect = Rect::NOTHING;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640.0, 480.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            canvas.zoom_button(ui, false);
                            canvas.zoom_button(ui, true);
                        });
                        rect = canvas
                            .show(
                                ui,
                                &mut graph,
                                Default::default(),
                                "Graph",
                                &NodeProblems::new(),
                                &Default::default(),
                            )
                            .0
                            .rect;
                    });
                },
            );
            (output, rect)
        };
        let (mut output, rect) = draw(&mut canvas, vec![]);
        let center = canvas.drop_point(rect, rect.center());
        for (label, expected) in [("+", 1.26), ("−", 1.21)] {
            let pos = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .context("Missing zoom button")?;
            let mut events = vec![egui::Event::PointerMoved(pos)];
            events.extend([true, false].map(|pressed| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }));
            (output, _) = draw(&mut canvas, events);
            assert_eq!(canvas.zoom, expected);
            let after = canvas.drop_point(rect, rect.center());
            assert!((Vec2::from(after) - Vec2::from(center)).length() < 0.001);
        }
        Ok(())
    }
}
