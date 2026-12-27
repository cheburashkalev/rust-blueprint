use super::Editor;
#[path = "alignment.rs"]
mod alignment;
#[path = "bookmarks.rs"]
mod bookmarks;
#[path = "comments.rs"]
mod comments;
#[path = "folds.rs"]
mod folds;
#[path = "pin_literals.rs"]
pub(in crate::gpui_editor) mod pin_literals;
#[path = "promote.rs"]
mod promote;
pub(super) use comments::enclosed;
#[cfg(test)]
#[path = "node_sheet.rs"]
mod sheet;
#[path = "node_style.rs"]
mod style;
use style::{CollectionCard, HEADER, ROW, header_color};
pub(super) use style::{Hint, color, node_size, pin_offset, pin_y};

pub(super) fn canvas_literal_size(zoom: f32) -> (f32, f32, f32) {
    (style::literal_height(zoom), style::literal_font(zoom), (7. * zoom).max(4.))
}
#[path = "drag.rs"]
mod drag;
#[path = "node_context.rs"]
mod node_context;
#[path = "wire_edit.rs"]
mod wire_edit;
#[path = "wire_insert.rs"]
mod wire_insert;
#[path = "wire_routes.rs"]
mod wire_routes;
use crate::graph::{Kind, Link, Node, NodeId, Pin, Signal};
pub(super) use drag::{Symbol, symbol_row};
use gpui::{
    Context, CursorStyle, IntoElement, MouseButton, PathBuilder, Pixels, Point, canvas, div, point,
    prelude::*, px, rgb,
};
use std::{cell::Cell, rc::Rc};

fn debug_symbol(shape: &'static [(f32, f32)], color: u32, filled: bool) -> impl IntoElement {
    vector_symbol(shape, color, filled, px(2.))
}

fn vector_symbol(
    shape: &'static [(f32, f32)], color: u32, filled: bool, stroke: Pixels,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let at = |(x, y)| bounds.origin + point(bounds.size.width * x, bounds.size.height * y);
            let mut path = if filled {
                PathBuilder::fill()
            } else {
                PathBuilder::stroke(stroke)
            };
            path.move_to(at(shape[0]));
            for &p in &shape[1..] {
                path.line_to(at(p));
            }
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .absolute()
    .size_full()
}

fn pin_mark(
    glyph: &'static str,
    borrow: Option<super::pin_display::MutableBorrow>,
    tint: u32,
    zoom: f32,
    connected: bool,
) -> gpui::AnyElement {
    let Some(borrow) = borrow else { return glyph.into_any_element() };
    const DIAMOND: &[(f32, f32)] = &[(0.5, 0.08), (0.92, 0.5), (0.5, 0.92), (0.08, 0.5)];
    let size = px(13. * zoom);
    let units = |fraction: f32| size * fraction;
    div()
        .relative()
        .size(size)
        .flex_shrink_0()
        .child(vector_symbol(DIAMOND, tint, connected, px((1.4 * zoom).max(0.7))))
        .when(borrow.collection, |icon| {
            let dot = rgb(if connected { style::BODY } else { tint });
            icon.children([0.33, 0.52].into_iter().flat_map(|y| {
                [0.33, 0.52].into_iter().map(move |x| {
                    div().absolute().left(units(x)).top(units(y)).size(units(0.15)).bg(dot)
                })
            }))
        })
        .into_any_element()
}

fn pin_tints(
    signal: Signal,
    aggregate: bool,
    tone: Option<super::pin_palette::Tone>,
) -> (u32, u32) {
    let fallback = if aggregate { style::COLLECTION_TINT } else { color(signal) };
    (fallback, tone.map_or(fallback, |tone| tone.rgb))
}

fn variable_tooltip(name: &str, view: &super::pin_display::PinView<'_>) -> String {
    let ty = view.data_type().unwrap_or("Type undetermined");
    format!("{name}: {ty}")
}

const VARIABLE_FACE: u32 = 0x191c20;

fn variable_background(tint: u32, sheen_extent: f32) -> gpui::Background {
    // A soft type-colored top sheen, fading into the dark card.
    let channel = |shift: u32| {
        let neutral = (0x51565e_u32 >> shift) & 0xff;
        let accent = (tint >> shift) & 0xff;
        (neutral * 3 + accent * 2) / 5
    };
    let top = (channel(16) << 16) | (channel(8) << 8) | channel(0);
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(rgb(top), 0.),
        gpui::linear_color_stop(rgb(VARIABLE_FACE), 0.67 * sheen_extent),
    )
}

fn watch_marker(zoom: f32) -> impl IntoElement {
    const EYE: &[(f32, f32)] = &[
        (0., 0.5),
        (0.22, 0.14),
        (0.5, 0.),
        (0.78, 0.14),
        (1., 0.5),
        (0.78, 0.86),
        (0.5, 1.),
        (0.22, 0.86),
    ];
    div()
        .absolute()
        .bottom(px(2. * zoom))
        .left(px((style::PIN_BOX - 12.) * zoom * 0.5))
        .w(px(12. * zoom))
        .h(px(8. * zoom))
        .child(debug_symbol(EYE, 0xffd166, true))
        .child(
            div()
                .absolute()
                .top(px(2. * zoom))
                .left(px(4. * zoom))
                .size(px(4. * zoom))
                .rounded_full()
                .bg(rgb(0x28241e)),
        )
}

pub(super) fn breakpoint_marker(
    bp: &super::breakpoints::Breakpoint,
    diameter: f32,
    interactive: bool,
    show_hint: bool,
    cx: &mut Context<Editor>,
) -> gpui::Stateful<gpui::Div> {
    const STOP: &[(f32, f32)] = &[
        (0.32, 0.08),
        (0.68, 0.08),
        (0.92, 0.32),
        (0.92, 0.68),
        (0.68, 0.92),
        (0.32, 0.92),
        (0.08, 0.68),
        (0.08, 0.32),
    ];
    let id = bp.id;
    let enabled = bp.enabled;
    let warning = bp.warning();
    let action = if enabled {
        "Disable Breakpoint"
    } else {
        "Enable Breakpoint"
    };
    let hint = warning.unwrap_or(action).to_owned();
    let color = if warning.is_some() {
        0xffc342
    } else {
        0xf04248
    };
    div()
        .id(format!("breakpoint-marker-{id}"))
        .relative()
        .flex_shrink_0()
        .w(px(diameter))
        .h(px(diameter))
        .flex()
        .items_center()
        .justify_center()
        .when(show_hint, |marker| {
            marker.tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
        })
        .child(debug_symbol(STOP, color, enabled || warning.is_some()))
        .when(warning.is_some(), |marker| {
            marker
                .text_size(px(diameter * 0.72))
                .text_color(rgb(0x271f10))
                .font_weight(gpui::FontWeight::BOLD)
                .child("!")
        })
        .when(interactive, |marker| {
            marker
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |editor, _, _, cx| {
                    editor.set_breakpoint_enabled(id, !enabled);
                    cx.stop_propagation();
                    cx.notify();
                }))
        })
}

#[derive(Default)]
pub(super) struct CanvasState {
    scope: Option<u64>,
    literal: Option<pin_literals::Edit>,
    symbol_drop: Option<drag::DropChoice>,
    cursor: super::cursor::GestureCursor,
    pub(super) context: Option<NodeMenu>,
    pub(super) selection: std::collections::BTreeSet<NodeId>,
    origin: Rc<Cell<Point<Pixels>>>,
    extent: Rc<Cell<[f32; 2]>>,
    right_press: Option<RightPress>,
    drag: Option<CanvasDrag>,
    connecting: Option<Pin>,
    connecting_input: Option<Pin>,
    moving_wire: Option<Link>,
    navigation: bookmarks::Navigation,
    comments: comments::Comments,
    point_drag: Option<(Link, usize, [f32; 2])>,
    wire_menu: Option<wire_edit::WireMenu>,
    insertion: Option<wire_insert::Insertion>,
    marquee: Option<Marquee>,
    pointer: Point<Pixels>,
    pub(super) hovered_pin: Option<(bool, Pin)>,
    pub(super) focused_watch: Option<u64>,
    error: Option<String>,
}

struct CanvasDrag {
    origin: Point<Pixels>,
    pan: [f32; 2],
    anchor: Option<NodeId>,
    positions: std::collections::BTreeMap<NodeId, [f32; 2]>,
    folded_frames: Vec<usize>,
    moved: bool,
    free: bool,
    scrolling: Option<gpui::Task<()>>,
}

fn edge_speed(pointer: f32, extent: f32) -> f32 {
    if extent < 80. {
        return 0.;
    }
    ((36. - pointer).clamp(0., 36.) - (pointer + 36. - extent).clamp(0., 36.)) / 3.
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
    anchor: NodeId,
    position: [f32; 2],
    paste_at: [f32; 2],
    can_paste: bool,
}

struct Marquee {
    previous: (Option<NodeId>, std::collections::BTreeSet<NodeId>),
    start: [f32; 2],
    end: [f32; 2],
    base: std::collections::BTreeSet<NodeId>,
    toggle: bool,
}

#[cfg(test)]
#[path = "canvas_timings.rs"]
mod timings;

#[cfg(all(test, windows))]
#[path = "canvas_interaction_tests.rs"]
mod interaction_tests;

#[derive(Default)]
struct WireGeometry {
    wires: Vec<([f32; 2], [f32; 2], u32, FlowSegment)>,
    connected_pins: std::collections::BTreeSet<(bool, Pin)>,
}

#[derive(Clone, Copy, PartialEq)]
enum FlowSegment {
    Idle,
    Start,
    Continuation,
}

// Carry the remaining pixel distance through route points so that pulses
// travel at the same speed on straight and curved parts of one connection.
fn flow_dots(
    from: [f32; 2],
    to: [f32; 2],
    bend: f32,
    mut next: f32,
    mut draw: impl FnMut([f32; 2]),
) -> f32 {
    const SPACING: f32 = 48.;
    let mut previous = from;
    for index in 1..=32 {
        let t = index as f32 / 32.;
        let u = 1. - t;
        let s = t * t * (3. - 2. * t);
        let pos = [
            from[0] + (to[0] - from[0]) * s + 3. * u * t * (u - t) * bend,
            from[1] + (to[1] - from[1]) * s,
        ];
        let dx = pos[0] - previous[0];
        let dy = pos[1] - previous[1];
        let length = dx.hypot(dy);
        if length > 0. {
            let count = ((length - next) / SPACING).ceil().max(0.) as usize;
            for i in 0..count.min(128) {
                let fraction = (next + i as f32 * SPACING) / length;
                draw([previous[0] + dx * fraction, previous[1] + dy * fraction]);
            }
            next = (next - length).rem_euclid(SPACING);
        }
        previous = pos;
    }
    next
}

#[test]
fn flow_dots_follow_route_distance_and_reverse_direction() {
    let mut dots = Vec::new();
    let next = flow_dots([0., 0.], [36., 0.], 12., 12., |p| dots.push(p));
    flow_dots([36., 0.], [120., 0.], 28., next, |p| dots.push(p));
    assert_eq!(dots, [[12., 0.], [60., 0.], [108., 0.]]);
    dots.clear();
    flow_dots([120., 0.], [0., 0.], 0., 12., |p| dots.push(p));
    assert_eq!(dots, [[108., 0.], [60., 0.], [12., 0.]]);
}

fn node_intersects_viewport(
    position: [f32; 2],
    size: [f32; 2],
    pan: [f32; 2],
    zoom: f32,
    viewport: [f32; 2],
) -> bool {
    if viewport[0] <= 0. || viewport[1] <= 0. || zoom <= 0. {
        return true;
    }
    let margin = 160.;
    let left = position[0] * zoom + pan[0];
    let top = position[1] * zoom + pan[1];
    let right = left + size[0] * zoom;
    let bottom = top + size[1] * zoom;
    right >= -margin
        && bottom >= -margin
        && left <= viewport[0] + margin
        && top <= viewport[1] + margin
}

fn wire_intersects_viewport(from: [f32; 2], to: [f32; 2], bend: f32, viewport: [f32; 4]) -> bool {
    let controls = [from, [from[0] + bend, from[1]], [to[0] - bend, to[1]], to];
    let left = controls
        .iter()
        .map(|point| point[0])
        .fold(f32::INFINITY, f32::min);
    let right = controls
        .iter()
        .map(|point| point[0])
        .fold(f32::NEG_INFINITY, f32::max);
    let top = controls
        .iter()
        .map(|point| point[1])
        .fold(f32::INFINITY, f32::min);
    let bottom = controls
        .iter()
        .map(|point| point[1])
        .fold(f32::NEG_INFINITY, f32::max);
    right >= viewport[0] - 2.
        && bottom >= viewport[1] - 2.
        && left <= viewport[2] + 2.
        && top <= viewport[3] + 2.
}

#[cfg(test)]
#[test]
fn canvas_culling_keeps_visible_nodes_and_crossing_wires() {
    assert!(node_intersects_viewport(
        [70., 30.],
        [80., 60.],
        [0., 0.],
        1.,
        [200., 120.]
    ));
    assert!(node_intersects_viewport(
        [-80., 10.],
        [100., 40.],
        [0., 0.],
        1.,
        [200., 120.]
    ));
    assert!(!node_intersects_viewport(
        [900., 700.],
        [100., 50.],
        [0., 0.],
        1.,
        [200., 120.]
    ));
    assert!(node_intersects_viewport(
        [900., 700.],
        [100., 50.],
        [0., 0.],
        1.,
        [0., 0.]
    ));
    assert!(wire_intersects_viewport(
        [-100., 60.],
        [300., 60.],
        80.,
        [0., 0., 200., 120.]
    ));
    assert!(!wire_intersects_viewport(
        [-300., -300.],
        [-200., -200.],
        20.,
        [0., 0., 200., 120.]
    ));
}

#[cfg(test)]
fn wire_geometry(graph: &crate::graph::Graph, hover: Option<(bool, Pin)>) -> WireGeometry {
    let inferred = graph.inferred_pins().unwrap_or_default();
    projected_wires(
        graph,
        hover,
        &folds::View::new(graph, None),
        None,
        None,
        0x52d6a6,
        &inferred,
        |pin| {
            let node = graph.nodes.get(&pin.node)?;
            super::pin_display::PinView::new(node, pin.slot, true, inferred.label(pin, true))?
                .tone.map(|tone| tone.rgb)
        },
    )
}

fn projected_wires(
    graph: &crate::graph::Graph,
    hover: Option<(bool, Pin)>,
    view: &folds::View,
    trace_highlights: Option<&std::collections::BTreeSet<(Pin, Pin)>>,
    current_trace_highlights: Option<&std::collections::BTreeSet<(Pin, Pin)>>,
    trace_pulse_color: u32,
    inferred: &crate::graph::InferredPins,
    type_tint: impl Fn(Pin) -> Option<u32>,
) -> WireGeometry {
    let highlighted = hover
        .map(|pin| style::path_wires(graph, pin))
        .unwrap_or_default();
    let mut wires = Vec::new();
    let mut connected_pins = std::collections::BTreeSet::new();
    for (index, link) in graph.links.iter().enumerate() {
        connected_pins.insert((false, link.to));
        connected_pins.insert((true, link.from));
        if let (Some(from), Some(to)) = (
            graph.nodes.get(&link.from.node),
            graph.nodes.get(&link.to.node),
        ) {
            let signal = from
                .pin(link.from.slot, true)
                .map_or(Signal::Value, |(_, signal)| signal);
            let signal = inferred.signal(link.from, true).unwrap_or(signal);
            let aggregate = signal != Signal::Flow
                && (style::collection_builder(from) || inferred.label(link.from, true)
                    .or_else(|| from.pin_declared_type(link.from.slot, true))
                    .is_some_and(style::collection_type));
            let tint = if signal != Signal::Flow {
                type_tint(link.from)
            } else { None }.unwrap_or_else(|| {
                if aggregate { style::COLLECTION_TINT } else { color(signal) }
            });
            let Some((mut a, end)) = view.endpoints(
                *link,
                pin_offset(from, link.from.slot, true),
                pin_offset(to, link.to.slot, false),
            ) else {
                continue;
            };
            let points = if view.direct(*link) {
                graph.route_points(*link)
            } else {
                &[]
            };
            for (segment, b) in points.iter().copied().chain([end]).enumerate() {
                let traced =
                    trace_highlights.is_some_and(|pairs| pairs.contains(&(link.from, link.to)));
                let current_trace = current_trace_highlights
                    .is_some_and(|pairs| pairs.contains(&(link.from, link.to)));
                wires.push((
                    a,
                    b,
                    if current_trace {
                        trace_pulse_color
                    } else if trace_highlights.is_some_and(|pairs| !pairs.is_empty()) && !traced {
                        style::DIM_WIRE
                    } else if !highlighted.is_empty() && !highlighted.contains(&index) {
                        style::DIM_WIRE
                    } else if traced {
                        0x52d6a6
                    } else {
                        tint
                    },
                    if !current_trace {
                        FlowSegment::Idle
                    } else if segment == 0 {
                        FlowSegment::Start
                    } else {
                        FlowSegment::Continuation
                    },
                ));
                a = b;
            }
        }
    }
    WireGeometry { wires, connected_pins }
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

impl Editor {
    pub(super) fn arrange_canvas(&mut self, mode: super::layout::ArrangeMode) {
        if !self.session.has_canvas() {
            return;
        }
        if self.selected_fold().is_some() {
            self.status = "Open the group to arrange its nodes".into();
            return;
        }
        let view = folds::View::new(&self.session.graph, self.canvas_state.scope);
        let visible = self.session
            .graph
            .nodes
            .keys()
            .copied()
            .filter(|&id| view.visible(id))
            .collect();
        let (selection, mode) = if let Some(frame) = self.selected_frame() {
            let (members, _) = comments::enclosed(&self.session.graph, frame);
            if members.len() < 2 {
                return;
            }
            (members, super::layout::ArrangeMode::Selected)
        } else {
            (
                self.canvas_state.selection.iter().copied().chain(self.selected).collect(),
                mode,
            )
        };
        if super::layout::arrange_scoped(
            &mut self.session.graph,
            &visible,
            &selection,
            mode,
            view.arrange_obstacles(),
        ) {
            self.record_change("Arrange nodes", Vec::new());
        }
    }

    fn begin_right_press(&mut self, origin: Point<Pixels>, target: RightTarget) {
        self.canvas_state.symbol_drop = None;
        self.canvas_state.insertion = None;
        self.canvas_state.context = None;
        self.canvas_state.wire_menu = None;
        if self.canvas_state.moving_wire.is_some() {
            self.clear_wire();
        }
        self.canvas_state.right_press = Some(RightPress {
            origin,
            pan: self.pan,
            target,
            moved: false,
        });
    }
    pub(super) fn canvas_shortcuts_enabled(&self, window: &gpui::Window) -> bool {
        self.focus.is_focused(window)
            && self.canvas_state.literal.is_none()
            && self.canvas_state.symbol_drop.is_none()
            && self.session.has_canvas()
            && !self.welcome_active()
            && !self.find.visible()
            && self.panel.menu.is_none()
            && self.form.is_none()
            && self.canvas_state.context.is_none()
            && self.canvas_state.wire_menu.is_none()
            && self.canvas_state.insertion.is_none()
            && !self.view_menu
            && !self.recent_open
            && self.canvas_state.comments.drag.is_none()
            && self.canvas_state.comments.edit.is_none()
            && self.canvas_state.point_drag.is_none()
            && self.canvas_state.drag.is_none()
            && self.canvas_state.marquee.is_none()
            && self.canvas_state.connecting.is_none()
            && self.canvas_state.connecting_input.is_none()
            && self.canvas_state.right_press.is_none()
    }

    fn begin_drag(&mut self, anchor: Option<NodeId>, origin: Point<Pixels>) {
        self.canvas_state.insertion = None;
        let mut positions = std::collections::BTreeMap::new();
        if let Some(id) = anchor {
            for &key in self
                .canvas_state
                .selection
                .iter()
                .chain(std::iter::once(&id))
            {
                if let Some(node) = self.session.graph.nodes.get(&key) {
                    positions.insert(key, node.position);
                }
            }
        }
        let folded_frames = if positions.len() > 1 && !self.session.graph.folds.is_empty() {
            (0..self.session.graph.frames.len())
                .filter(|&i| {
                    let (ids, _) = enclosed(&self.session.graph, i);
                    !ids.is_empty()
                        && self.session.graph.folds.iter().any(|f| {
                            ids.is_subset(&f.members)
                                && f.members.iter().all(|id| positions.contains_key(id))
                        })
                })
                .collect()
        } else {
            Vec::new()
        };
        self.canvas_state.drag = Some(CanvasDrag {
            folded_frames,
            origin,
            pan: self.pan,
            anchor,
            positions,
            moved: false,
            free: false,
            scrolling: None,
        });
    }

    fn update_drag(&mut self, pointer: Point<Pixels>, free: bool) {
        let Some(drag) = &mut self.canvas_state.drag else {
            return;
        };
        let offset = pointer - drag.origin;
        let delta = [f32::from(offset.x), f32::from(offset.y)];
        if !drag.moved && delta[0] * delta[0] + delta[1] * delta[1] <= 16. {
            return;
        }
        drag.moved = true;
        drag.free = free;
        let Some(id) = drag.anchor else {
            self.pan = [drag.pan[0] + delta[0], drag.pan[1] + delta[1]];
            return;
        };
        let Some(anchor) = drag.positions.get(&id) else {
            return;
        };
        let mut shift = [0.; 2];
        for axis in 0..2 {
            shift[axis] = (delta[axis] + drag.pan[axis] - self.pan[axis]) / self.zoom;
            if !free {
                shift[axis] = ((anchor[axis] + shift[axis]) / 16.).round() * 16. - anchor[axis];
            }
        }
        for (id, start) in &drag.positions {
            if let Some(node) = self.session.graph.nodes.get_mut(id) {
                node.position = [start[0] + shift[0], start[1] + shift[1]];
            }
        }
        let single = drag.positions.len() == 1;
        self.canvas_state.insertion = if single && !free {
            self.insertion_at(id, self.canvas_position(pointer))
        } else {
            None
        };
    }

    fn edge_delta(&self) -> [f32; 2] {
        let local = self.canvas_state.pointer - self.canvas_state.origin.get();
        [
            edge_speed(f32::from(local.x), self.bounds[0]),
            edge_speed(f32::from(local.y), self.bounds[1]),
        ]
    }

    fn track_edge(&mut self, cx: &mut Context<Self>) {
        let at_edge = self.edge_delta() != [0.; 2];
        let Some(drag) = self.canvas_state.drag.as_mut() else {
            return;
        };
        if !at_edge {
            drag.scrolling = None;
            return;
        }
        if drag.anchor.is_none() || !drag.moved || drag.scrolling.is_some() {
            return;
        }
        // Dropping the gesture cancels its timer, including on Esc or a graph switch.
        drag.scrolling = Some(cx.spawn(async move |editor, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                if !editor
                    .update(cx, |e, cx| {
                        let Some(free) = e.canvas_state.drag.as_ref().map(|d| d.free) else {
                            return false;
                        };
                        let delta = e.edge_delta();
                        if delta != [0.; 2] {
                            e.pan[0] += delta[0];
                            e.pan[1] += delta[1];
                            e.update_drag(e.canvas_state.pointer, free);
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }));
    }

    pub(super) fn cancel_canvas_gesture(&mut self) {
        self.canvas_state.literal = None;
        self.canvas_state.symbol_drop = None;
        self.canvas_state.navigation.open = false;
        self.finish_comment(true);
        self.canvas_state.comments.edit = None;
        self.finish_point(true);
        self.canvas_state.insertion = None;
        if let Some(drag) = self.canvas_state.drag.take() {
            self.pan = drag.pan;
            for (id, start) in drag.positions {
                if let Some(node) = self.session.graph.nodes.get_mut(&id) {
                    node.position = start;
                }
            }
        }
        if let Some(press) = self.canvas_state.right_press.take() {
            self.pan = press.pan;
        }
        if let Some(m) = self.canvas_state.marquee.take() {
            (self.selected, self.canvas_state.selection) = m.previous;
        }
        self.clear_wire();
        self.canvas_state.error = None;
    }

    fn finish_canvas_drag(&mut self) {
        self.finish_comment(false);
        self.finish_point(false);
        let Some(drag) = self.canvas_state.drag.take() else {
            return;
        };
        if !drag.moved || drag.anchor.is_none() {
            return;
        }
        if let Some(plan) = &self.canvas_state.insertion {
            // Keep the underlying graph unchanged while the user chooses a pair.
            if let Some(node) = self.session.graph.nodes.get_mut(&plan.id) {
                node.position = drag.positions[&plan.id];
            }
            if let [pair] = plan.choices.as_slice() {
                self.insert_choice(*pair);
            }
            return;
        }
        if let Some(anchor) = drag.anchor
            && let Some(start) = drag.positions.get(&anchor)
            && let Some(end) = self.session.graph.nodes.get(&anchor).map(|n| n.position)
        {
            for i in drag.folded_frames {
                if let Some(frame) = self.session.graph.frames.get_mut(i) {
                    for axis in 0..2 {
                        frame.position[axis] += end[axis] - start[axis];
                    }
                }
            }
            for route in &mut self.session.graph.routes {
                if drag.positions.contains_key(&route.link.from.node)
                    && drag.positions.contains_key(&route.link.to.node)
                {
                    for point in &mut route.points {
                        for i in 0..2 {
                            point[i] += end[i] - start[i];
                        }
                    }
                }
            }
        }
        self.changed();
    }
    pub(super) fn delete_canvas_selection(&mut self) {
        if let Some(index) = self.selected_frame() {
            self.session.graph.frames.remove(index);
            self.clear_comments();
            self.record_change("Delete comment", vec![]);
            return;
        }
        let mut selection = std::mem::take(&mut self.canvas_state.selection);
        selection.extend(self.selected);
        self.session.remove_nodes(&mut selection);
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
        let extent = self.canvas_state.extent.clone();
        let viewport = extent.get();
        let owner = self.selected_local();
        let related = self.related_nodes();
        let view = folds::View::new(&self.session.graph, self.canvas_state.scope);
        let trace_highlights = super::trace_view::wire_highlights(self);
        let trace_active = self.trace_animating();
        let trace_pulse_color = if trace_active {
            let phase = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                % 900;
            let phase = phase as f32 / 900. * std::f32::consts::TAU;
            let pulse = (0.5 + 0.5 * phase.sin()).clamp(0., 1.);
            let blend = |from: u8, to: u8| {
                (f32::from(from) + (f32::from(to) - f32::from(from)) * pulse) as u8
            };
            (u32::from(blend(0x52, 0xc1)) << 16)
                | (u32::from(blend(0xd6, 0xff)) << 8)
                | u32::from(blend(0xa6, 0xe8))
        } else {
            0xc1ffe8
        };
        let debug_stopped_node = self
            .paused_location()
            .and_then(|snapshot| snapshot.executed_node.as_ref())
            .and_then(|(function_id, node)| {
                self.session.trace_map
                    .as_ref()
                    .filter(|_| !self.session.trace_map_stale)
                    .and_then(|map| super::trace_view::active_trace_function(self, map))
                    .filter(|function| function.id == *function_id)
                    .map(|_| *node)
            });
        let inferred = self.graph_pin_types();
        let pin_views = super::pin_display::PinViews::new(self, &inferred);
        let WireGeometry {
            mut wires,
            connected_pins,
        } = projected_wires(
            &self.session.graph,
            self.canvas_state.hovered_pin,
            &view,
            Some(&trace_highlights.executed),
            Some(&trace_highlights.current),
            trace_pulse_color,
            &inferred,
            |pin| pin_views.get(pin, true)?.tone.map(|tone| tone.rgb),
        );
        if let Some(plan) = &self.canvas_state.insertion
            && self.canvas_state.drag.is_some()
            && let Some(node) = self.session.graph.nodes.get(&plan.id)
            && let Some(from) = self.session.graph.nodes.get(&plan.wire.from.node)
            && let Some(to) = self.session.graph.nodes.get(&plan.wire.to.node)
        {
            let points = self.session.graph.route_points(plan.wire);
            let left = points
                .get(plan.segment.wrapping_sub(1))
                .copied()
                .unwrap_or_else(|| pin_offset(from, plan.wire.from.slot, true));
            let right = points
                .get(plan.segment)
                .copied()
                .unwrap_or_else(|| pin_offset(to, plan.wire.to.slot, false));
            wires.retain(|(a, b, _, _)| *a != left || *b != right);
            let mut inputs = std::collections::BTreeSet::new();
            let mut outputs = std::collections::BTreeSet::new();
            for &(i, o) in &plan.choices {
                if inputs.insert(i) {
                    wires.push((
                        left,
                        pin_offset(node, i, false),
                        style::SELECTED,
                        FlowSegment::Idle,
                    ));
                }
                if outputs.insert(o) {
                    wires.push((
                        pin_offset(node, o, true),
                        right,
                        style::SELECTED,
                        FlowSegment::Idle,
                    ));
                }
            }
        }
        if let Some(pin) = self.canvas_state.connecting
            && let Some(node) = self.session.graph.nodes.get(&pin.node)
        {
            wires.push((
                view.port_point(true, pin)
                    .unwrap_or_else(|| pin_offset(node, pin.slot, true)),
                self.canvas_position(self.canvas_state.pointer),
                0x91baf1,
                FlowSegment::Idle,
            ));
        }
        if let Some(pin) = self.canvas_state.connecting_input
            && let Some(node) = self.session.graph.nodes.get(&pin.node)
        {
            wires.push((
                self.canvas_position(self.canvas_state.pointer),
                view.port_point(false, pin)
                    .unwrap_or_else(|| pin_offset(node, pin.slot, false)),
                0x91baf1,
                FlowSegment::Idle,
            ));
        }
        let manipulating = self.canvas_state.comments.drag.is_some()
            || self.canvas_state.point_drag.is_some()
            || self.canvas_state.drag.is_some()
            || self
                .canvas_state
                .right_press
                .as_ref()
                .is_some_and(|press| press.moved)
            || self.canvas_state.marquee.is_some();
        let cursor = self.canvas_state.cursor.clone();
        let wiring = self.canvas_state.connecting.is_some()
            || self.canvas_state.connecting_input.is_some()
            || self.canvas_state.moving_wire.is_some();
        let mut surface = div()
            .id("graph-canvas")
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !*inside && this.canvas_state.hovered_pin.take().is_some() {
                    this.update_debug_hover_watch(None);
                    cx.notify();
                }
            }))
            .relative()
            .flex_1()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0x171717))
            .when(wiring, |d| d.cursor(CursorStyle::Crosshair))
            .on_drop(cx.listener(|this, symbol: &Symbol, window, cx| {
                let position = this.canvas_position(window.mouse_position());
                let mods = window.modifiers();
                this.drop_symbol(symbol, position, mods.control, mods.alt);
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.canvas_state.focused_watch = None;
                    this.canvas_state.context = None;
                    this.canvas_state.wire_menu = None;
                    this.canvas_state.symbol_drop = None;
                    this.canvas_state.insertion = None;
                    this.clear_comments();
                    this.canvas_state.navigation.open = false;
                    this.panel.outline = None;
                    this.canvas_state.drag = None;
                    if let Some(from) = this.canvas_state.connecting.take() {
                        this.open_palette(event.position, Some(from), window, cx);
                    } else if event.click_count == 2
                        && this.add_point(this.canvas_position(event.position))
                    {
                        this.canvas_state.marquee = None;
                    } else {
                        let previous = (this.selected, this.canvas_state.selection.clone());
                        let mut base = std::collections::BTreeSet::new();
                        if event.modifiers.shift || event.modifiers.control {
                            base.clone_from(&this.canvas_state.selection);
                            base.extend(this.selected);
                        }
                        this.canvas_state.selection.clone_from(&base);
                        this.selected = base.first().copied();
                        let start = this.canvas_position(event.position);
                        this.canvas_state.marquee = Some(Marquee {
                            previous,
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
                    window.focus(&this.focus, cx);
                    this.begin_right_press(event.position, RightTarget::Canvas);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.begin_drag(None, event.position);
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
                                if let Some(from) = this.canvas_state.connecting.take() {
                                    this.open_palette(event.position, Some(from), window, cx);
                                } else if let Some(to) = this.canvas_state.connecting_input.take() {
                                    this.open_input_palette(event.position, to, window, cx);
                                } else {
                                    this.open_palette(event.position, None, window, cx);
                                }
                            }
                            RightTarget::Node(id) => {
                                let mut anchor = id;
                                if this.canvas_state.selection.contains(&id)
                                    || this.selected == Some(id)
                                {
                                    anchor = this.selected.unwrap_or(id);
                                    this.canvas_state.selection.extend(this.selected);
                                } else {
                                    this.canvas_state.selection.clear();
                                }
                                this.selected = Some(id);
                                this.canvas_state.connecting = None;
                                this.canvas_state.connecting_input = None;
                                let point = event.position - this.canvas_state.origin.get();
                                this.canvas_state.context = Some(NodeMenu {
                                    id,
                                    anchor,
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
                                this.open_pin_menu(pin, output, event.position);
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
                if this.canvas_state.comments.drag.is_some() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.move_comment(world);
                    } else {
                        this.finish_comment(false);
                    }
                    cx.notify();
                    return;
                }
                if this.canvas_state.point_drag.is_some() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.move_point(world);
                    } else {
                        this.finish_canvas_drag();
                    }
                    cx.notify();
                    return;
                }
                let hovered = if event.pressed_button.is_none()
                    || this.canvas_state.connecting.is_some()
                    || this.canvas_state.connecting_input.is_some()
                {
                    let view = folds::View::new(&this.session.graph, this.canvas_state.scope);
                    this.session.graph
                        .nodes
                        .iter()
                        .rev()
                        .filter(|(id, _)| view.visible(**id))
                        .find_map(|(&id, node)| {
                            style::pin_at(node, world)
                                .filter(|&(output, slot)| {
                                    if output || world[0] - node.position[0] <= style::BORDER + style::PIN_BOX {
                                        return true;
                                    }
                                    let pin = Pin { node: id, slot };
                                    let wiring = this.canvas_state.connecting.is_some()
                                        || this.canvas_state.connecting_input.is_some()
                                        || this.canvas_state.moving_wire.is_some();
                                    let connected = this.session.graph.links.iter().any(|link| link.to == pin);
                                    !style::inline_field_visible(this.zoom, output, connected, wiring)
                                        || this.literal_kind(pin).is_none()
                                })
                                .map(|(output, slot)| (output, Pin { node: id, slot }))
                        })
                        .or_else(|| view.port_at(world))
                } else {
                    None
                };
                if hovered != this.canvas_state.hovered_pin {
                    this.canvas_state.hovered_pin = hovered;
                    this.update_debug_hover_watch(hovered);
                    cx.notify();
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    if let Some(m) = &mut this.canvas_state.marquee {
                        m.end = world;
                        this.canvas_state.selection.clone_from(&m.base);
                        let view = folds::View::new(&this.session.graph, this.canvas_state.scope);
                        for key in view.marquee(m.start, world) {
                            if let Some(f) = this.session.graph.folds.iter().find(|f| f.key == key) {
                                for id in &f.members {
                                    if m.toggle && m.base.contains(id) {
                                        this.canvas_state.selection.remove(id);
                                    } else {
                                        this.canvas_state.selection.insert(*id);
                                    }
                                }
                            }
                        }
                        for (&id, node) in &this.session.graph.nodes {
                            if !view.visible(id) {
                                continue;
                            }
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
                        this.selected = this
                            .canvas_state
                            .selection
                            .iter()
                            .find(|id| view.visible(**id))
                            .copied();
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
                if this.canvas_state.drag.is_some() {
                    this.update_drag(event.position, event.modifiers.alt);
                    this.track_edge(cx);
                    cx.notify();
                } else if this.canvas_state.connecting.is_some()
                    || this.canvas_state.connecting_input.is_some()
                {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                    this.canvas_state.marquee = None;
                    this.finish_canvas_drag();
                    if this.canvas_state.moving_wire.is_some() {
                        this.clear_wire();
                    } else if let Some(from) = this.canvas_state.connecting.take() {
                        this.open_palette(event.position, Some(from), window, cx);
                    } else if let Some(to) = this.canvas_state.connecting_input.take() {
                        this.open_input_palette(event.position, to, window, cx);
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
                    // An occluding pin menu also triggers mouse_up_out on the canvas.
                    // Only cancel a live drag here, otherwise the menu loses its click.
                    if this.canvas_state.connecting.is_some()
                        || this.canvas_state.connecting_input.is_some()
                        || this.canvas_state.moving_wire.is_some()
                    {
                        this.clear_wire();
                    }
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
            .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, window, cx| {
                if this.canvas_state.comments.drag.is_some()
                    || this.canvas_state.point_drag.is_some()
                    || this.canvas_state.drag.is_some()
                {
                    cx.stop_propagation();
                    return;
                }
                let delta = event.delta.pixel_delta(px(24.));
                if this.has_inline_literal(cx) {
                    this.finish_literal(cx);
                    window.focus(&this.focus, cx);
                }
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
                        extent.set([f32::from(bounds.size.width), f32::from(bounds.size.height)]);
                    },
                    move |bounds, _, window, _| {
                        cursor.paint(manipulating.then_some(CursorStyle::Crosshair), window);
                        grid(bounds, pan, zoom, window);
                        let viewport = [
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.origin.x + bounds.size.width),
                            f32::from(bounds.origin.y + bounds.size.height),
                        ];
                        let screen = |p: [f32; 2]| {
                            bounds.origin
                                + point(px(p[0] * zoom + pan[0]), px(p[1] * zoom + pan[1]))
                        };
                        let phase = if trace_active {
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_millis()
                                .rem_euclid(480) as f32
                                / 10.
                        } else {
                            12.
                        };
                        let mut next = phase;
                        for (from, to, tint, flow) in wires {
                            let from = screen(from);
                            let to = screen(to);
                            let bend = wire_insert::bend(f32::from(from.x), f32::from(to.x)) * zoom;
                            let visible = wire_intersects_viewport(
                                [f32::from(from.x), f32::from(from.y)],
                                [f32::from(to.x), f32::from(to.y)],
                                bend,
                                viewport,
                            );
                            if flow == FlowSegment::Start {
                                next = phase;
                            }
                            if !visible && flow == FlowSegment::Idle {
                                continue;
                            }
                            let bend = px(bend);
                            let mut path = PathBuilder::stroke(px(if flow == FlowSegment::Idle {
                                2.
                            } else {
                                3.5
                            }));
                            path.move_to(from);
                            path.cubic_bezier_to(
                                to,
                                from + point(bend, px(0.)),
                                to - point(bend, px(0.)),
                            );
                            if visible && let Ok(path) = path.build() {
                                window.paint_path(path, rgb(tint));
                            }
                            if flow != FlowSegment::Idle {
                                next = flow_dots(
                                    [from.x.into(), from.y.into()],
                                    [to.x.into(), to.y.into()],
                                    bend.into(),
                                    next,
                                    |[x, y]| {
                                        if x < viewport[0]
                                            || y < viewport[1]
                                            || x > viewport[2]
                                            || y > viewport[3]
                                        {
                                            return;
                                        }
                                        let mut dot = gpui::fill(
                                            gpui::Bounds::new(
                                                point(px(x - 3.5), px(y - 3.5)),
                                                gpui::size(px(7.), px(7.)),
                                            ),
                                            rgb(0xffffff),
                                        );
                                        dot.corner_radii = px(3.5).into();
                                        window.paint_quad(dot);
                                    },
                                );
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        surface = self.comment_layer(surface, cx);
        surface = self.route_handles(surface, cx);
        surface = self.fold_layer(surface, &view, &pin_views, cx);
        // An overlapping data node must not cover the paused node's ports.
        let stopped = debug_stopped_node.and_then(|id| self.session.graph.nodes.get_key_value(&id));
        let mut pin_preview = None;
        for (&id, node) in self.session
            .graph
            .nodes
            .iter()
            .filter(|(id, _)| Some(**id) != debug_stopped_node)
            .chain(stopped)
        {
            if !view.visible(id) {
                continue;
            }
            let [width, height] = node_size(node);
            if !node_intersects_viewport(node.position, [width, height], pan, zoom, viewport) {
                continue;
            }
            let title = style::title(node);
            let form = style::collection_card(node);
            let get = form == Some(CollectionCard::Get);
            let variable_get = style::variable_get_name(node);
            let variable_set = style::variable_set_name(node);
            let card_radius = style::card_radius(node);
            let inner_radius = px((card_radius - style::BORDER) * zoom);
            let builder = style::collection_builder(node);
            let row_h = style::row_height(node);
            let title_hint = node
                .function
                .as_ref()
                .map_or_else(|| title.clone(), |f| f.path.clone());
            let evaluation = node.call_evaluation();
            let title_hint = match evaluation {
                Some(mode) => format!("{title_hint} · {}", mode.explanation()),
                None => title_hint,
            };
            let graph_breakpoint = self.graph_breakpoint(id);
            let debug_stopped = debug_stopped_node == Some(id);
            let detailed = zoom >= style::DETAIL_ZOOM;
            let mut card = div()
                .id(("node", id.0))
                .absolute()
                .left(px(node.position[0] * zoom + pan[0]))
                .top(px(node.position[1] * zoom + pan[1]))
                .w(px(width * zoom))
                .h(px(height * zoom))
                .rounded(px(card_radius * zoom))
                .p(px(style::BORDER * zoom))
                .bg(rgb(if debug_stopped {
                    0xe74d56
                } else if self.selected == Some(id) {
                    style::SELECTED
                } else if self.canvas_state.selection.contains(&id) {
                    style::GROUP
                } else if owner == Some(id) || related.is_some_and(|uses| uses.contains(&id)) {
                    0x55c7b1
                } else {
                    style::BORDER_COLOR
                }))
                .cursor(if wiring {
                    CursorStyle::Crosshair
                } else {
                    CursorStyle::PointingHand
                })
                .shadow_sm()
                .overflow_hidden()
                .text_color(rgb(style::TEXT))
                .text_size(px(style::FONT * zoom))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.canvas_state.wire_menu = None;
                        this.canvas_state.symbol_drop = None;
                        this.clear_comments();
                        if event.modifiers.control {
                            this.canvas_state.selection.extend(this.selected);
                            if this.canvas_state.selection.insert(id) {
                                this.selected = Some(id);
                            } else {
                                this.canvas_state.selection.remove(&id);
                                this.selected = this.canvas_state.selection.last().copied();
                            }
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
                            this.begin_drag(Some(id), event.position);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.begin_right_press(event.position, RightTarget::Node(id));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .when(!get && variable_get.is_none() && variable_set.is_none(), |card| card.child(
                    div()
                        .id("card-title")
                        .tooltip(move |_, cx| cx.new(|_| style::Hint(title_hint.clone())).into())
                        .h(px(HEADER * zoom))
                        .px(px(10. * zoom))
                        .when(self.session.node_issues.contains_key(&id), |d| d.pr(px(30. * zoom)))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .bg(rgb(header_color(node)))
                        .text_size(px((style::FONT * zoom).max(9.).min(HEADER * zoom * 0.75)))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .when(builder, |d| {
                            let tint = pin_views.get(Pin { node: id, slot: 0 }, true)
                                .and_then(|p| p.tone)
                                .map_or(style::COLLECTION_TINT, |tone| tone.rgb);
                            d.child(div().mr_1().text_color(rgb(tint)).child("▦"))
                        })
                        .child(div().flex_1().min_w_0().truncate().child(title))
                        .when_some(evaluation.filter(|_| detailed), |header, mode| {
                            header.child(
                                div()
                                    .ml_1()
                                    .px_1()
                                    .flex_shrink_0()
                                    .rounded_sm()
                                    .bg(rgb(0x19232d))
                                    .text_color(rgb(
                                        if mode == crate::graph::CallEvaluation::OnExec {
                                            0xbad9f3
                                        } else {
                                            0xffce83
                                        },
                                    ))
                                    .text_size(px((10. * zoom).max(9.)))
                                    .child(mode.badge()),
                            )
                        }),
                ));
            let mut pins = div().flex().justify_between().bg(rgb(style::BODY));
            if let Some(name) = variable_get
                && let Some(view) = pin_views.get(Pin { node: id, slot: 0 }, true)
            {
                let aggregate = view.tone.is_some_and(|tone| tone.collection)
                    || style::collection_type(view.type_text());
                let signal = inferred.signal(Pin { node: id, slot: 0 }, true).unwrap_or(view.signal);
                let (_, tint) = pin_tints(signal, aggregate, view.tone);
                let hint = variable_tooltip(name, &view);
                let left = if self.session.node_issues.contains_key(&id) { 27. } else { 10. };
                pins = pins
                    .rounded(px(row_h * 0.5 * zoom))
                    .overflow_hidden()
                    .bg(variable_background(tint, 1.))
                    .child(
                        div()
                            .id("variable-get-name")
                            .flex_1()
                            .min_w_0()
                            .pl(px(left * zoom))
                            .pr(px(1. * zoom))
                            .h(px(row_h * zoom))
                            .flex()
                            .items_center()
                            .justify_end()
                            .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                            .child(div().truncate().min_w_0().child(name.to_owned())),
                    );
            }
            if let Some(name) = variable_set {
                let input = Pin { node: id, slot: 1 };
                let view = pin_views.get(input, false);
                let hint = view.as_ref().map_or_else(|| name.to_owned(), |view| variable_tooltip(name, view));
                let tint = view.as_ref().map_or(style::MUTED, |view| {
                    let aggregate = view.tone.is_some_and(|tone| tone.collection)
                        || style::collection_type(view.type_text());
                    let signal = inferred.signal(input, false).unwrap_or(view.signal);
                    pin_tints(signal, aggregate, view.tone).1
                });
                let face_height = style::VARIABLE_SET_EXEC + style::VARIABLE_SET_VALUE;
                // Paint the sheen on the rounded face itself; child overflow masks are rectangular.
                pins = pins.relative()
                    .h(px(face_height * zoom))
                    .rounded(inner_radius)
                    .overflow_hidden()
                    .bg(variable_background(tint, style::VARIABLE_SET_EXEC / face_height))
                    .child(
                        div().id("variable-set-label").absolute().left_0().right_0().top_0()
                            .h(px(style::VARIABLE_SET_EXEC * zoom))
                            .flex().items_center().justify_center()
                            .font_weight(gpui::FontWeight::BOLD)
                            .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                            .child("SET"),
                    );
            }
            for output in [false, true] {
                let column_width = style::column_width(node, output);
                let mut column = div().w(px(column_width * zoom))
                    .pt(px(style::output_gap(node, output) * zoom));
                for slot in 0..node.pin_count(output) {
                    let pin = Pin { node: id, slot };
                    let Some(view) = pin_views.get(pin, output) else {
                        continue;
                    };
                    let signal = inferred.signal(pin, output).unwrap_or(view.signal);
                    let socket = style::variable_set_socket(node, slot, output);
                    let set_value = variable_set.is_some() && !output && slot == 1;
                    let pin_h = socket.map_or(row_h, |[_, _, _, h]| h);
                    let watch = self.graph_watch_for_pin(pin, output);
                    let watched = watch.is_some();
                    let focused_watch = self.selected == Some(id)
                        && watch
                            .is_some_and(|watch| self.canvas_state.focused_watch == Some(watch.id));
                    let aggregate = (builder && output) || (get && !output && slot == 0)
                        || view.tone.is_some_and(|tone| tone.collection)
                        || style::collection_type(view.type_text());
                    let (previous_tint, tint) = pin_tints(signal, aggregate, view.tone);
                    let connected = connected_pins.contains(&(output, pin));
                    let variable_name = if set_value { variable_set } else { variable_get };
                    let hint = variable_name.map_or_else(|| view.tooltip(), |name| variable_tooltip(name, &view));
                    let glyph = if aggregate {
                        if connected { "▦" } else { "▥" }
                    } else {
                        style::glyph(signal, view.type_text(), connected)
                    };
                    // Render from the current snapshot, including late DAP replies.
                    let live_hint = !wiring
                        && self.canvas_state.wire_menu.is_none()
                        && self.canvas_state.hovered_pin == Some((output, pin))
                        && (watched
                            || self.debug_hover_watch.is_some()
                            || self.viewing_recorded_stop());
                    let preview = live_hint
                        .then(|| self.graph_pin_debug_value(pin, output))
                        .flatten();
                    let live_hint = preview.is_some();
                    if let Some(value) = preview {
                        pin_preview = Some((
                            pin_offset(node, slot, output),
                            hint.clone(),
                            value,
                            pin,
                            output,
                        ));
                    }
                    let can_show_value = style::inline_field_visible(zoom, output, connected, wiring);
                    let literal = can_show_value.then(|| self.literal_kind_with_type(pin, inferred.label(pin, false))).flatten();
                    let saved_read_only = (can_show_value && literal.is_none()).then(|| node.default_at(slot)).flatten();
                    let inline_field = literal.is_some() || saved_read_only.is_some();
                    let pin_hint = hint.clone();
                    let icon_tint = if view.tone.is_none() && self.problem.pin == Some((output, pin)) {
                        0xffdfd4
                    } else {
                        tint
                    };
                    let icon = div()
                        .id("pin-glyph")
                        .when(inline_field && self.canvas_state.wire_menu.is_none() && !live_hint, |d| {
                            d.tooltip(move |_, cx| cx.new(|_| style::Hint(pin_hint.clone())).into())
                        })
                        .w(px(style::PIN_BOX * zoom))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .items_center()
                        .relative()
                        .h(px(pin_h * zoom))
                        .when(view.tone.is_some(), |icon| icon.text_color(rgb(tint)))
                        .child(pin_mark(glyph, view.mutable_borrow, icon_tint, zoom, connected))
                        .when(watched, |icon| icon.child(watch_marker(zoom)));
                    let active = (self.canvas_state.connecting == Some(pin) && output)
                        || (self.canvas_state.connecting_input == Some(pin) && !output);
                    let highlight = active || self.canvas_state.hovered_pin == Some((output, pin));
                    let type_tint = view.tone.map(|tone| {
                        if self.problem.pin == Some((output, pin)) {
                            0xffdfd4
                        } else {
                            tone.label_rgb(highlight || focused_watch)
                        }
                    });
                    let (display, caption, main_label_tint) = if builder {
                        let name = if !output {
                            format!("[{slot}]")
                        } else if form == Some(CollectionCard::MakeArray) {
                            "Array".into()
                        } else {
                            "Vec".into()
                        };
                        (name, view.data_type().map(str::to_owned), None)
                    } else if set_value {
                        (variable_set.unwrap_or_default().to_owned(), None, None)
                    } else if get || variable_get.is_some() || variable_set.is_some() {
                        (String::new(), None, None)
                    } else {
                        let (label, tint) = view.main_canvas_label(literal.is_some(), type_tint);
                        (label.to_owned(), view.caption().map(str::to_owned), tint)
                    };
                    let text = div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .when(inline_field && !set_value, |d| d.items_center()
                            .gap(px(style::INLINE_FIELD_GAP * zoom)).pr(px(style::INLINE_FIELD_END * zoom)))
                        .when(!inline_field || set_value, |d| d.flex_col())
                        .when(set_value, |d| d.justify_center().gap(px(1. * zoom))
                            .pl(px(7. * zoom))
                            .pr(px(if self.session.node_issues.contains_key(&id) { 30. * zoom } else { 8. * zoom })))
                        .when(output, |d| d.items_end())
                        .when((detailed || signal == Signal::Flow || inline_field || set_value) && !display.is_empty(), |d| {
                            let label_hint = hint.clone();
                            d.child(div().id("pin-label").max_w_full().truncate()
                                .when(inline_field && !set_value, |label| {
                                    label.max_w(px(style::inline_label_width(column_width) * zoom))
                                        .tooltip(move |_, cx| cx.new(|_| Hint(label_hint.clone())).into())
                                })
                                .when(set_value, |label| {
                                    let label_hint = hint.clone();
                                    label.line_height(px(13. * zoom))
                                        .tooltip(move |_, cx| cx.new(|_| Hint(label_hint.clone())).into())
                                })
                                .when_some(main_label_tint, |d, tint| d.text_color(rgb(tint)))
                                .child(display))
                        })
                        .when_some(
                            caption.filter(|_| detailed && literal.is_none()),
                            |d, caption| {
                                d.child(
                                    div()
                                        .max_w_full()
                                        .truncate()
                                        .text_size(px(style::CAPTION * zoom))
                                        .text_color(rgb(type_tint.filter(|_| builder).unwrap_or(style::MUTED)))
                                        .child(caption),
                                )
                            },
                        )
                        .when_some(literal, |d, kind| {
                            if set_value {
                                let (height, _, _) = canvas_literal_size(zoom);
                                d.child(div().flex().w_full().h(px(height)).flex_shrink_0()
                                    .child(self.literal_field(pin, kind, cx)))
                            } else {
                                d.child(self.literal_field(pin, kind, cx))
                            }
                        })
                        .when_some(saved_read_only.map(str::to_owned), |d, raw| d.child(
                            div().id(("saved-pin-value", slot)).min_w_0().truncate()
                                .text_color(rgb(style::MUTED))
                                .tooltip(move |_, cx| {
                                    let caption = format!("Saved value (read-only): {raw}");
                                    cx.new(|_| Hint(caption)).into()
                                })
                                .child("Read only")
                        ));
                    let target = div().id((if output { "pin-out" } else { "pin-in" }, slot))
                            .when(!inline_field && self.canvas_state.wire_menu.is_none() && !live_hint, |d| {
                                d.tooltip(move |_, cx| cx.new(|_| style::Hint(hint.clone())).into())
                            })
                            .h(px(pin_h * zoom))
                            .flex()
                            .items_center()
                            .when(output, |row| row.justify_end())
                            .overflow_hidden()
                            .text_color(rgb(previous_tint))
                            .cursor(CursorStyle::Crosshair)
                            .when(highlight, |row| row.bg(rgb(style::HIGHLIGHT)))
                            .when(focused_watch, |row| row.bg(rgb(0x594520)).rounded_sm())
                            .when(self.problem.pin == Some((output, pin)), |row| {
                                row.bg(rgb(0x75383e)).text_color(rgb(0xffdfd4))
                            })
                            // Keep hover/issue fills inside the same corner curve as the face.
                            .when(socket.is_some(), |row| row.rounded(inner_radius))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(
                                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                                        window.focus(&this.focus, cx);
                                        this.canvas_state.drag = None;
                                        if this.canvas_state.connecting.is_some()
                                            && !output
                                            && !event.modifiers.alt
                                            && !event.modifiers.control
                                        {
                                            this.complete_wire(pin, false);
                                        } else {
                                            this.start_wire(
                                                pin,
                                                output,
                                                event.modifiers.alt,
                                                event.modifiers.control,
                                                event.position,
                                            );
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    },
                                ),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, event: &gpui::MouseUpEvent, window, cx| {
                                    if this.canvas_state.moving_wire.is_some()
                                        || (!output && this.canvas_state.connecting.is_some())
                                        || (output && this.canvas_state.connecting_input.is_some())
                                    {
                                        this.complete_wire(pin, output);
                                    } else if !output
                                        && let Some(to) = this.canvas_state.connecting_input.take()
                                    {
                                        this.open_input_palette(event.position, to, window, cx);
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                    let world = this.canvas_position(event.position);
                                    let Some(node) = this.session.graph.nodes.get(&pin.node) else {
                                        return;
                                    };
                                    let center = pin_offset(node, slot, output);
                                    if (world[0] - center[0]).abs() > 13.
                                        || (!connected && signal == Signal::Flow)
                                    {
                                        return;
                                    }
                                    this.begin_right_press(
                                        event.position,
                                        RightTarget::Pin { pin, output },
                                    );
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            );
                    if let Some([x, y, width, _]) = socket {
                        let glyph = target.w(px(width * zoom)).flex_shrink_0().child(icon);
                        if set_value {
                            // Only the dedicated pin is a wiring target; the name
                            // is part of the draggable body and the field edits.
                            pins = pins.child(div().absolute().left(px(x * zoom)).top(px(y * zoom))
                                .w_full().h(px(pin_h * zoom)).flex().items_center()
                                .child(glyph).child(text));
                        } else {
                            pins = pins.child(glyph.absolute().left(px(x * zoom)).top(px(y * zoom)));
                        }
                    } else {
                        column = column.child(target.children(if output {
                            [text.into_any_element(), icon.into_any_element()]
                        } else {
                            [icon.into_any_element(), text.into_any_element()]
                        }));
                    }
                }
                if variable_set.is_none() {
                    pins = pins.child(column);
                }
            }
            card = card.child(pins);
            if get {
                card = card.child(
                    div()
                        .id("compact-get-title")
                        .absolute()
                        .left(px(95. * zoom))
                        .top(px(14. * zoom))
                        .w(px(49. * zoom))
                        .h(px(36. * zoom))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .bg(rgb(0x2a392e))
                        .text_color(rgb(style::COLLECTION_TINT))
                        .text_size(px(17. * zoom))
                        .font_weight(gpui::FontWeight::BOLD)
                        .tooltip(|_, cx| cx.new(|_| Hint("Get Element · zero-based Rust indexing. Out of bounds panics.".into())).into())
                        .child("GET"),
                );
            }
            if builder {
                card = card.child(
                    div()
                        .h(px(style::ADD_PIN_HEIGHT * zoom))
                        .px(px(7. * zoom))
                        .bg(rgb(style::BODY))
                        .flex()
                        .justify_end()
                        .items_center()
                        .child(
                            div()
                                .id("add-collection-pin")
                                .px(px(5. * zoom))
                                .py(px(2. * zoom))
                                .rounded_sm()
                                .bg(rgb(0x2e3930))
                                .hover(|d| d.bg(rgb(0x405746)))
                                .text_color(rgb(0xe2efdc))
                                .text_size(px(11. * zoom))
                                .cursor_pointer()
                                .child("Add pin  ⊕")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.finish_literal(cx);
                                        window.focus(&this.focus, cx);
                                        this.selected = Some(id);
                                        this.canvas_state.selection.clear();
                                        if let Err(e) = this.edit_node_arguments(id, crate::graph::ArgumentEdit::Add) {
                                            this.set_status(e.to_string());
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                )
                                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                        ),
                );
            }
            if let Some(issue) = self.session.node_issues.get(&id) {
                let message = issue.clone();
                let tint = if issue.starts_with("Warning:") { 0xf4c775 } else { style::ISSUE };
                let badge = (20. * zoom).max(14.).min(HEADER * zoom * 0.85);
                card = card.child(
                    div()
                        .id("node-error")
                        .tooltip(move |_, cx| cx.new(|_| style::Hint(message.clone())).into())
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(badge * 0.5))
                        .bg(rgb(tint))
                        .text_color(rgb(style::BODY))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_size(px(badge * 0.7))
                        .absolute()
                        .top(px(if get { 2. * zoom } else if variable_set.is_some() {
                            (style::VARIABLE_SET_EXEC + style::VARIABLE_SET_VALUE * 0.5 + style::BORDER) * zoom - badge * 0.5
                        } else {
                            ((if variable_get.is_some() { row_h } else { HEADER } + 2. * style::BORDER) * zoom - badge) * 0.5
                        }))
                        .when(variable_get.is_some(), |d| d.left(px(5. * zoom)))
                        .when(variable_get.is_none(), |d| d.right(px(6. * zoom)))
                        .w(px(badge))
                        .h(px(badge))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus, cx);
                                this.selected = Some(id);
                                this.canvas_state.selection.clear();
                                this.canvas_state.error = this.session.node_issues.get(&id).cloned();
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .child("!"),
                );
            }
            if style::shows_value_footer(node) {
                card = card.child(
                    div()
                        .h(px(style::VALUE_HEIGHT * zoom))
                        .bg(rgb(style::BODY))
                        .px(px(10. * zoom))
                        .flex()
                        .items_center()
                        .text_color(rgb(style::MUTED))
                        .overflow_hidden()
                        .when(detailed, |d| {
                            let value = if matches!(node.kind, Kind::RustMatch(_))
                                && connected_pins.contains(&(false, Pin { node: id, slot: 1 }))
                            {
                                format!("{} arms · wired input", node.match_arms.len())
                            } else if node.kind == Kind::Text {
                                node.value.replace('\n', " ↵ ")
                            } else {
                                node.value.clone()
                            };
                            d.child(div().flex_1().truncate().child(value))
                        }),
                );
            }
            surface = surface.child(card);
            if debug_stopped {
                surface = surface.child(
                    div()
                        .absolute()
                        .left(px(node.position[0] * zoom + pan[0] - 2.))
                        .top(px(node.position[1] * zoom + pan[1] - 2.))
                        .w(px(width * zoom + 4.))
                        .h(px(height * zoom + 4.))
                        .rounded(px(card_radius * zoom + 2.))
                        .border_2()
                        .border_color(rgb(0xe74d56)),
                );
            }
            if let Some(bp) = graph_breakpoint {
                let diameter = (22. * zoom).clamp(13., 28.);
                let interactive = self.session.job.as_ref().is_none_or(|job| job.is_debug_session());
                surface = surface.child(
                    div()
                        .absolute()
                        .left(px(node.position[0] * zoom + pan[0] - diameter * 0.5))
                        .top(px(node.position[1] * zoom + pan[1] - diameter * 0.5))
                        .child(self.breakpoint_context_target(
                            breakpoint_marker(
                                bp,
                                diameter,
                                interactive,
                                self.breakpoint_menu.is_none(),
                                cx,
                            ),
                            bp,
                            super::trace_view::BreakpointSurface::Graph,
                            cx,
                        )),
                );
            }
            if let Some(note) = self.session.graph.notes.get(&id) {
                surface = surface.child(
                    div()
                        .absolute()
                        .left(px(node.position[0] * zoom + pan[0]))
                        .top(px(node.position[1] * zoom + pan[1]
                            - (29. * zoom).max(24.)
                            - if debug_stopped {
                                32.
                            } else if graph_breakpoint.is_some() {
                                12.
                            } else {
                                0.
                            }))
                        .max_w(px((width * zoom).max(115.)))
                        .truncate()
                        .rounded_md()
                        .px_2()
                        .bg(rgb(0x344456))
                        .text_size(px((13. * zoom).clamp(11., 16.)))
                        .text_color(rgb(0xe1edf9))
                        .child(note.clone()),
                );
            }
        }
        if let Some(id) = debug_stopped_node.filter(|id| view.visible(*id))
            && let Some(node) = self.session.graph.nodes.get(&id)
        {
            const ARROW: &[(f32, f32)] = &[
                (0.32, 0.),
                (0.68, 0.),
                (0.68, 0.5),
                (1., 0.5),
                (0.5, 1.),
                (0., 0.5),
                (0.32, 0.5),
            ];
            let center = (node.position[0] + node_size(node)[0] * 0.5) * zoom + pan[0];
            let top = node.position[1] * zoom + pan[1];
            surface = surface.child(
                div()
                    .absolute()
                    .left(px(center - 13.))
                    .top(px(top - 31.))
                    .w(px(26.))
                    .h(px(30.))
                    .child(debug_symbol(ARROW, 0xff4149, true))
                    .child(debug_symbol(ARROW, 0x581b20, false)),
            );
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
        if let Some((anchor, title, value, pin, output)) = pin_preview {
            let x = anchor[0] * zoom + pan[0];
            let y = anchor[1] * zoom + pan[1];
            let width = (viewport[0] - 12.).clamp(1., 440.);
            let inspector = self.pin_inspector(pin, output, cx);
            let gap = ROW * zoom * 0.5 + if inspector.is_some() { -1. } else { 4. };
            let left = if output && inspector.is_some() {
                x - width + 12.
            } else {
                x - 12.
            };
            surface = surface.child(
                div()
                    .absolute()
                    .left(px(left.clamp(0., (viewport[0] - width).max(0.))))
                    .when(y < viewport[1] * 0.6, |d| d.top(px(y + gap)))
                    .when(y >= viewport[1] * 0.6, |d| {
                        d.bottom(px(viewport[1] - y + gap))
                    })
                    .max_w(px(width))
                    .max_h(px(viewport[1] * 0.35))
                    .rounded_sm()
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(0x505358))
                    .bg(rgb(style::BODY))
                    .text_color(rgb(style::TEXT))
                    .text_size(px(style::FONT))
                    .child(div().px_2().py_1().child(title))
                    .when(inspector.is_none(), |card| {
                        card.child(
                            div()
                                .px_2()
                                .py_1()
                                .bg(rgb(0x151619))
                                .text_color(rgb(0xffd166))
                                .child(value),
                        )
                    })
                    .when_some(inspector, |card, tree| {
                        card.w(px(width))
                            .on_mouse_move(|_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .child(
                                super::scroll::ScrollArea::new(
                                    "pin-inspector",
                                    tree.px_2()
                                        .py_1()
                                        .max_h(px((viewport[1] * 0.35 - 32.).max(24.))),
                                )
                                .axis(gpui::Axis::Vertical),
                            )
                    }),
            );
        }
        if wiring && let Some((output, pin)) = self.canvas_state.hovered_pin {
            let (tint, message) = match self.wire_preview(pin, output) {
                Ok(label) => (0x204235, label.to_owned()),
                Err(error) => (0x4a2429, error.to_string()),
            };
            surface = surface.child(
                div()
                    .absolute()
                    .bottom_2()
                    .left_2()
                    .p_2()
                    .bg(rgb(tint))
                    .text_color(rgb(style::TEXT))
                    .child(message),
            );
        } else if let Some(error) = &self.canvas_state.error {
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
        surface
            .child(self.node_context(cx))
            .child(self.wire_menu(cx))
            .child(self.insertion_menu(cx))
            .child(self.bookmark_panel(cx))
            .child(self.annotation_form(cx))
            .child(self.literal_popup(cx))
            .child(self.symbol_drop_menu(cx))
    }
}
