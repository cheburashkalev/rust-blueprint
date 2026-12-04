use super::Editor;
#[path = "drag.rs"]
mod drag;
#[path = "node_context.rs"]
mod node_context;
use crate::graph::{Kind, Link, Node, NodeId, Pin, Signal};
pub(super) use drag::{Symbol, symbol_row};
use gpui::{
    Context, CursorStyle, IntoElement, MouseButton, PathBuilder, Pixels, Point, canvas, div, point,
    prelude::*, px, rgb,
};
use std::{cell::Cell, rc::Rc};

const WIDTH: f32 = 220.;
const HEADER: f32 = 36.;
const ROW: f32 = 36.;

#[derive(Default)]
pub(super) struct CanvasState {
    cursor: super::cursor::GestureCursor,
    pub(super) context: Option<NodeMenu>,
    pub(super) selection: std::collections::BTreeSet<NodeId>,
    origin: Rc<Cell<Point<Pixels>>>,
    right_press: Option<RightPress>,
    drag: Option<(Option<NodeId>, Point<Pixels>)>,
    moved: bool,
    connecting: Option<Pin>,
    marquee: Option<Marquee>,
    pointer: Point<Pixels>,
    error: Option<String>,
}

struct RightPress {
    origin: Point<Pixels>,
    pan: [f32; 2],
    target: RightTarget,
    moved: bool,
}

#[derive(Clone, Copy)]
enum RightTarget {
    Canvas,
    Node(NodeId),
    Pin { pin: Pin, output: bool },
}

#[derive(Clone, Copy)]
pub(super) struct NodeMenu {
    id: NodeId,
    position: [f32; 2],
    paste_at: [f32; 2],
    can_paste: bool,
}

struct Marquee {
    start: [f32; 2],
    end: [f32; 2],
    base: std::collections::BTreeSet<NodeId>,
    toggle: bool,
}

fn header_color(node: &Node) -> u32 {
    if node.kind.is_signature_node() {
        return 0x763038;
    }
    match node.kind {
        Kind::JsonOp(_) | Kind::HttpAction(_) => 0x235c66,
        Kind::Operator(_) | Kind::Add => 0x4c3a66,
        Kind::Literal
        | Kind::Integer
        | Kind::Boolean
        | Kind::Text
        | Kind::Unit
        | Kind::RustFunctionResult
        | Kind::RustCall => 0x295449,
        Kind::RustLet | Kind::VariableSet | Kind::RustAssign(..) => 0x67432f,
        _ => 0x294e70,
    }
}

fn grid(bounds: gpui::Bounds<Pixels>, pan: [f32; 2], zoom: f32, window: &mut gpui::Window) {
    let mut pitch = 16. * zoom;
    while pitch < 9. {
        pitch *= 2.;
    }
    for (step, tint) in [(pitch, 0x292a2c), (pitch * 8., 0x36383b)] {
        let mut path = PathBuilder::stroke(px(1.));
        let mut x = pan[0].rem_euclid(step);
        while x < f32::from(bounds.size.width) {
            let start = bounds.origin + point(px(x), px(0.));
            path.move_to(start);
            path.line_to(start + point(px(0.), bounds.size.height));
            x += step;
        }
        let mut y = pan[1].rem_euclid(step);
        while y < f32::from(bounds.size.height) {
            let start = bounds.origin + point(px(0.), px(y));
            path.move_to(start);
            path.line_to(start + point(bounds.size.width, px(0.)));
            y += step;
        }
        if let Ok(lines) = path.build() {
            window.paint_path(lines, rgb(tint));
        }
    }
}

pub(super) fn node_size(node: &Node) -> [f32; 2] {
    let rows = f32::from(
        u16::try_from(node.pin_count(false).max(node.pin_count(true))).unwrap_or(u16::MAX),
    );
    [
        WIDTH,
        HEADER + ROW * rows + if node.value.is_empty() { 2. } else { 32. },
    ]
}

fn pin_offset(node: &Node, slot: usize, output: bool) -> [f32; 2] {
    let row = f32::from(u16::try_from(slot).unwrap_or(u16::MAX));
    [
        node.position[0] + if output { WIDTH - 10. } else { 10. },
        node.position[1] + HEADER + ROW * (row + 0.5),
    ]
}

pub(super) fn color(signal: Signal) -> u32 {
    match signal {
        Signal::Flow => 0xdce4ee,
        Signal::Float | Signal::Int => 0x82c9a0,
        Signal::Text => 0xe7b97d,
        Signal::Bool => 0xdf8ba3,
        Signal::Value | Signal::Rust => 0x91baf1,
        Signal::Router | Signal::Route | Signal::Listener => 0xbba0e7,
        Signal::Json | Signal::JsonInput => 0x75c8cd,
    }
}

impl Editor {
    fn begin_right_press(&mut self, origin: Point<Pixels>, target: RightTarget) {
        self.canvas_state.context = None;
        self.canvas_state.right_press = Some(RightPress {
            origin,
            pan: self.pan,
            target,
            moved: false,
        });
    }
    fn finish_canvas_drag(&mut self) {
        self.canvas_state.drag = None;
        if std::mem::take(&mut self.canvas_state.moved) {
            self.changed();
        }
    }
    pub(super) fn delete_canvas_selection(&mut self) {
        let mut selection = std::mem::take(&mut self.canvas_state.selection);
        selection.extend(self.selected);
        selection.retain(|id| {
            self.graph
                .nodes
                .get(id)
                .is_some_and(|node| !node.kind.is_signature_node())
        });
        self.graph.nodes.retain(|id, _| !selection.contains(id));
        self.graph.links.retain(|link| {
            !selection.contains(&link.from.node) && !selection.contains(&link.to.node)
        });
        self.selected = self.selected.filter(|id| !selection.contains(id));
        self.changed();
    }
    pub(super) fn canvas_center(&self) -> Point<Pixels> {
        self.canvas_state.origin.get() + point(px(self.bounds[0] * 0.5), px(self.bounds[1] * 0.5))
    }
    pub(super) fn canvas_position(&self, position: Point<Pixels>) -> [f32; 2] {
        let local = position - self.canvas_state.origin.get();
        [
            (f32::from(local.x) - self.pan[0]) / self.zoom,
            (f32::from(local.y) - self.pan[1]) / self.zoom,
        ]
    }

    pub(super) fn paste_position(&self, pointer: Point<Pixels>) -> [f32; 2] {
        let local = pointer - self.canvas_state.origin.get();
        let inside = (0. ..self.bounds[0]).contains(&f32::from(local.x))
            && (0. ..self.bounds[1]).contains(&f32::from(local.y));
        self.canvas_position(if inside {
            pointer
        } else {
            self.canvas_center()
        })
    }

    pub(super) fn canvas(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let zoom = self.zoom;
        let pan = self.pan;
        let origin = self.canvas_state.origin.clone();
        let mut wires = Vec::new();
        let mut connected_pins = std::collections::BTreeSet::new();
        for link in &self.graph.links {
            connected_pins.insert((false, link.to));
            connected_pins.insert((true, link.from));
            if let (Some(from), Some(to)) = (
                self.graph.nodes.get(&link.from.node),
                self.graph.nodes.get(&link.to.node),
            ) {
                let signal = from
                    .pin(link.from.slot, true)
                    .map_or(Signal::Value, |(_, signal)| signal);
                wires.push((
                    pin_offset(from, link.from.slot, true),
                    pin_offset(to, link.to.slot, false),
                    color(signal),
                ));
            }
        }
        if let Some(pin) = self.canvas_state.connecting
            && let Some(node) = self.graph.nodes.get(&pin.node)
        {
            wires.push((
                pin_offset(node, pin.slot, true),
                self.canvas_position(self.canvas_state.pointer),
                0x91baf1,
            ));
        }
        let manipulating = self.canvas_state.drag.is_some()
            || self
                .canvas_state
                .right_press
                .as_ref()
                .is_some_and(|press| press.moved)
            || self.canvas_state.marquee.is_some();
        let cursor = self.canvas_state.cursor.clone();
        let wiring = self.canvas_state.connecting.is_some();
        let mut surface = div()
            .id("graph-canvas")
            .relative()
            .flex_1()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0x171717))
            .when(wiring, |d| d.cursor(CursorStyle::Crosshair))
            .on_drop(cx.listener(|this, symbol: &Symbol, window, cx| {
                let position = this.canvas_position(window.mouse_position());
                match symbol
                    .template(window.modifiers().alt)
                    .and_then(|node| this.graph.place(node, position))
                {
                    Ok(id) => {
                        this.selected = Some(id);
                        this.canvas_state.selection.clear();
                        this.changed();
                    }
                    Err(error) => this.report(Err(error)),
                }
                window.focus(&this.focus);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&this.focus);
                    this.canvas_state.context = None;
                    this.panel.outline = None;
                    this.canvas_state.drag = None;
                    if let Some(from) = this.canvas_state.connecting.take() {
                        this.open_palette(event.position, Some(from), window, cx);
                    } else {
                        let mut base = std::collections::BTreeSet::new();
                        if event.modifiers.shift || event.modifiers.control {
                            base.clone_from(&this.canvas_state.selection);
                            base.extend(this.selected);
                        }
                        this.canvas_state.selection.clone_from(&base);
                        this.selected = base.first().copied();
                        let start = this.canvas_position(event.position);
                        this.canvas_state.marquee = Some(Marquee {
                            start,
                            end: start,
                            base,
                            toggle: event.modifiers.control,
                        });
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&this.focus);
                    this.begin_right_press(event.position, RightTarget::Canvas);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&this.focus);
                    this.canvas_state.drag = Some((None, event.position));
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                    if let Some(press) = this.canvas_state.right_press.take()
                        && !press.moved
                        && (press.origin - event.position).magnitude() <= 4.
                    {
                        match press.target {
                            RightTarget::Canvas => {
                                let from = this.canvas_state.connecting.take();
                                this.open_palette(event.position, from, window, cx);
                            }
                            RightTarget::Node(id) => {
                                if this.canvas_state.selection.contains(&id)
                                    || this.selected == Some(id)
                                {
                                    this.canvas_state.selection.extend(this.selected);
                                } else {
                                    this.canvas_state.selection.clear();
                                }
                                this.selected = Some(id);
                                this.canvas_state.connecting = None;
                                let point = event.position - this.canvas_state.origin.get();
                                this.canvas_state.context = Some(NodeMenu {
                                    id,
                                    paste_at: this.canvas_position(event.position),
                                    can_paste: super::clipboard::has_nodes(cx),
                                    position: [
                                        f32::from(point.x)
                                            .clamp(0., (this.bounds[0] - 250.).max(0.)),
                                        f32::from(point.y)
                                            .clamp(0., (this.bounds[1] - 240.).max(0.)),
                                    ],
                                });
                            }
                            RightTarget::Pin { pin, output } => {
                                this.graph.links.retain(|link| {
                                    if output {
                                        link.from != pin
                                    } else {
                                        link.to != pin
                                    }
                                });
                                this.changed();
                            }
                        }
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    if this.canvas_state.right_press.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                this.canvas_state.pointer = event.position;
                let world = this.canvas_position(event.position);
                if event.pressed_button == Some(MouseButton::Left) {
                    if let Some(m) = &mut this.canvas_state.marquee {
                        m.end = world;
                        this.canvas_state.selection.clone_from(&m.base);
                        for (&id, node) in &this.graph.nodes {
                            let size = node_size(node);
                            if (0..2).all(|i| {
                                node.position[i] <= m.start[i].max(world[i])
                                    && node.position[i] + size[i] >= m.start[i].min(world[i])
                            }) {
                                if m.toggle && m.base.contains(&id) {
                                    this.canvas_state.selection.remove(&id);
                                } else {
                                    this.canvas_state.selection.insert(id);
                                }
                            }
                        }
                        this.selected = this.canvas_state.selection.first().copied();
                        cx.notify();
                        return;
                    }
                } else if this.canvas_state.marquee.take().is_some() {
                    cx.notify();
                }
                if let Some(press) = this.canvas_state.right_press.as_mut() {
                    if event.pressed_button == Some(MouseButton::Right) {
                        let delta = event.position - press.origin;
                        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                        press.moved |= dx * dx + dy * dy > 16.;
                        if press.moved {
                            this.pan = [press.pan[0] + dx, press.pan[1] + dy];
                            cx.notify();
                        }
                        return;
                    }
                    this.canvas_state.right_press = None;
                }
                if event.pressed_button.is_none() {
                    this.finish_canvas_drag();
                }
                if let Some((node, previous)) = this.canvas_state.drag {
                    let delta = event.position - previous;
                    let delta = [f32::from(delta.x), f32::from(delta.y)];
                    match node {
                        Some(id) => {
                            for (node_id, node) in &mut this.graph.nodes {
                                if *node_id == id || this.canvas_state.selection.contains(node_id) {
                                    node.position[0] += delta[0] / this.zoom;
                                    node.position[1] += delta[1] / this.zoom;
                                }
                            }
                            this.canvas_state.moved = true;
                        }
                        None => {
                            this.pan[0] += delta[0];
                            this.pan[1] += delta[1];
                        }
                    }
                    this.canvas_state.drag = Some((node, event.position));
                    cx.notify();
                } else if this.canvas_state.connecting.is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                    this.canvas_state.marquee = None;
                    this.finish_canvas_drag();
                    if let Some(from) = this.canvas_state.connecting.take() {
                        this.open_palette(event.position, Some(from), window, cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| {
                    this.finish_canvas_drag();
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.canvas_state.marquee = None;
                    this.canvas_state.connecting = None;
                    this.finish_canvas_drag();
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| {
                    this.finish_canvas_drag();
                    cx.notify();
                }),
            )
            .on_scroll_wheel(cx.listener(|this, event: &gpui::ScrollWheelEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(24.));
                if !event.modifiers.shift {
                    let anchor = this.canvas_position(event.position);
                    let old = this.zoom;
                    this.zoom = (old * (f32::from(delta.y) * 0.002).exp()).clamp(0.1, 2.5);
                    this.pan[0] += anchor[0] * (old - this.zoom);
                    this.pan[1] += anchor[1] * (old - this.zoom);
                } else {
                    this.pan[0] += f32::from(delta.x);
                    this.pan[1] += f32::from(delta.y);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                canvas(
                    move |bounds, _, _| {
                        origin.set(bounds.origin);
                    },
                    move |bounds, _, window, _| {
                        cursor.paint(manipulating.then_some(CursorStyle::Crosshair), window);
                        grid(bounds, pan, zoom, window);
                        let screen = |p: [f32; 2]| {
                            bounds.origin
                                + point(px(p[0] * zoom + pan[0]), px(p[1] * zoom + pan[1]))
                        };
                        for (from, to, tint) in wires {
                            let from = screen(from);
                            let to = screen(to);
                            let bend = px((f32::from(to.x - from.x).abs() * 0.5).max(45. * zoom));
                            let mut path = PathBuilder::stroke(px(2.));
                            path.move_to(from);
                            path.cubic_bezier_to(
                                to,
                                from + point(bend, px(0.)),
                                to - point(bend, px(0.)),
                            );
                            if let Ok(path) = path.build() {
                                window.paint_path(path, rgb(tint));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        for (&id, node) in &self.graph.nodes {
            let mut card = div()
                .id(("node", id.0))
                .absolute()
                .left(px(node.position[0] * zoom + pan[0]))
                .top(px(node.position[1] * zoom + pan[1]))
                .w(px(WIDTH * zoom))
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(
                    if self.selected == Some(id) || self.canvas_state.selection.contains(&id) {
                        0xf0ac42
                    } else {
                        0x56595d
                    },
                ))
                .bg(rgb(0x202123))
                .cursor(if wiring {
                    CursorStyle::Crosshair
                } else {
                    CursorStyle::PointingHand
                })
                .shadow_sm()
                .overflow_hidden()
                .text_color(rgb(0xe2e6eb))
                .text_size(px(12. * zoom))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        window.focus(&this.focus);
                        if event.modifiers.control {
                            this.canvas_state.selection.extend(this.selected);
                            if !this.canvas_state.selection.insert(id) {
                                this.canvas_state.selection.remove(&id);
                            }
                            this.selected = this.canvas_state.selection.last().copied();
                        } else {
                            if !this.canvas_state.selection.contains(&id) {
                                this.canvas_state.selection.clear();
                            }
                            this.selected = Some(id);
                        }
                        if event.click_count == 2 {
                            this.canvas_definition(id, cx);
                        } else if this.selected == Some(id)
                            || this.canvas_state.selection.contains(&id)
                        {
                            this.canvas_state.drag = Some((Some(id), event.position));
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        window.focus(&this.focus);
                        this.begin_right_press(event.position, RightTarget::Node(id));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .h(px(HEADER * zoom))
                        .px(px(10. * zoom))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .bg(rgb(header_color(node)))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(node.display_name().into_owned()),
                );
            let mut pins = div().flex();
            for output in [false, true] {
                let mut column = div().w(px(WIDTH * 0.5 * zoom));
                for slot in 0..node.pin_count(output) {
                    let Some((label, signal)) = node.pin(slot, output) else {
                        continue;
                    };
                    let pin = Pin { node: id, slot };
                    let tint = color(signal);
                    let connected = connected_pins.contains(&(output, pin));
                    let glyph = match (signal == Signal::Flow, connected) {
                        (true, true) => "▶",
                        (true, false) => "▷",
                        (false, true) => "●",
                        (false, false) => "○",
                    };
                    let text = if output {
                        format!("{label}  {glyph}")
                    } else {
                        format!("{glyph}  {label}")
                    };
                    let active = self.canvas_state.connecting == Some(pin) && output;
                    column = column.child(
                        div()
                            .h(px(ROW * zoom))
                            .px(px(5. * zoom))
                            .flex()
                            .items_center()
                            .when(output, |row| row.justify_end())
                            .overflow_hidden()
                            .text_color(rgb(tint))
                            .cursor(CursorStyle::Crosshair)
                            .when(active, |row| row.bg(rgb(0x40566e)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(
                                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                                        window.focus(&this.focus);
                                        this.canvas_state.drag = None;
                                        this.canvas_state.error = None;
                                        this.canvas_state.pointer = event.position;
                                        if output {
                                            this.canvas_state.connecting = Some(pin);
                                        } else if let Some(from) =
                                            this.canvas_state.connecting.take()
                                        {
                                            match this.graph.connect(Link { from, to: pin }) {
                                                Ok(()) => this.changed(),
                                                Err(error) => {
                                                    this.canvas_state.error =
                                                        Some(error.to_string())
                                                }
                                            }
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    },
                                ),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if !output
                                        && let Some(from) = this.canvas_state.connecting.take()
                                    {
                                        match this.graph.connect(Link { from, to: pin }) {
                                            Ok(()) => this.changed(),
                                            Err(error) => {
                                                this.canvas_state.error = Some(error.to_string())
                                            }
                                        }
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                    let world = this.canvas_position(event.position);
                                    let Some(node) = this.graph.nodes.get(&pin.node) else {
                                        return;
                                    };
                                    let center = pin_offset(node, slot, output);
                                    if (world[0] - center[0]).abs() > 13. || !connected {
                                        return;
                                    }
                                    this.begin_right_press(
                                        event.position,
                                        RightTarget::Pin { pin, output },
                                    );
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .when(output, |label| label.items_end())
                                    .child(text)
                                    .child(
                                        div().text_size(px(9. * zoom)).child(format!("{signal:?}")),
                                    ),
                            ),
                    );
                }
                pins = pins.child(column);
            }
            card = card.child(pins);
            if self.node_issues.contains_key(&id) {
                card = card.child(
                    div()
                        .px(px(10. * zoom))
                        .text_color(rgb(0xffb5ad))
                        .text_size(px(10. * zoom))
                        .absolute()
                        .top(px(6. * zoom))
                        .right(px(2. * zoom))
                        .min_w(px(24.))
                        .min_h(px(24.))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus);
                                this.selected = Some(id);
                                this.canvas_state.selection.clear();
                                this.canvas_state.error = this.node_issues.get(&id).cloned();
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .child("!"),
                );
            }
            if !node.value.is_empty() {
                card = card.child(
                    div()
                        .px(px(10. * zoom))
                        .py(px(6. * zoom))
                        .text_color(rgb(0xa6aeb7))
                        .overflow_hidden()
                        .child(node.value.clone()),
                );
            }
            surface = surface.child(card);
        }
        if let Some(m) = &self.canvas_state.marquee
            && m.start != m.end
        {
            surface = surface.child(
                div()
                    .absolute()
                    .left(px(m.start[0].min(m.end[0]) * zoom + pan[0]))
                    .top(px(m.start[1].min(m.end[1]) * zoom + pan[1]))
                    .w(px((m.end[0] - m.start[0]).abs() * zoom))
                    .h(px((m.end[1] - m.start[1]).abs() * zoom))
                    .bg(gpui::rgba(0x629ac328))
                    .border_1()
                    .border_color(rgb(0x80adcd)),
            );
        }
        if let Some(error) = &self.canvas_state.error {
            surface = surface.child(
                div()
                    .absolute()
                    .bottom_2()
                    .left_2()
                    .p_2()
                    .bg(rgb(0x4a2429))
                    .text_color(rgb(0xffd3d3))
                    .child(error.clone()),
            );
        }
        surface.child(self.node_context(cx))
    }
}
