use crate::gpui_editor::graphite as theme;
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
#[path = "break_display.rs"]
pub(in crate::gpui_editor) mod break_display;
use style::{CollectionCard, HEADER, ROW};
pub(super) use style::{Hint, color, node_size, pin_offset, pin_y, variable_set_name};

pub(super) fn canvas_literal_size(zoom: f32) -> (f32, f32, f32) {
    (style::literal_height(zoom), style::literal_font(zoom), (7. * zoom).max(4.))
}
#[path = "drag.rs"]
mod drag;
#[path = "node_context.rs"]
mod node_context;
#[path = "wire_edit.rs"]
mod wire_edit;
#[path = "wire_curve.rs"]
mod wire_curve;
#[path = "wire_insert.rs"]
mod wire_insert;
#[path = "wire_routes.rs"]
mod wire_routes;
#[cfg(all(test, windows))]
#[path = "canvas_layer_tests.rs"]
mod layer_tests;
#[cfg(all(test, windows))]
#[path = "wire_focus_tests.rs"]
mod wire_focus_tests;
#[cfg(all(test, windows))]
#[path = "debug_overlay_tests.rs"]
mod debug_overlay_tests;
#[cfg(all(test, windows))]
#[path = "set_accent_tests.rs"]
mod set_accent_tests;
#[cfg(test)]
#[path = "overview_tests.rs"]
mod overview_tests;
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

fn exec_pin_mark(tint: u32, zoom: f32, connected: bool) -> gpui::AnyElement {
    // The arrow still points with the execution direction on both sides.
    const EXEC: &[(f32, f32)] = &[(0.16, 0.10), (0.88, 0.50), (0.16, 0.90)];
    div()
        .relative()
        .size(px(13. * zoom))
        .flex_shrink_0()
        .child(vector_symbol(EXEC, tint, connected, px((1.35 * zoom).max(0.7))))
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

fn variable_tint(neutral: u32, tint: u32, eighths: u32) -> u32 {
    let channel = |shift: u32| {
        let neutral = (neutral >> shift) & 0xff;
        let accent = (tint >> shift) & 0xff;
        (neutral * (8 - eighths) + accent * eighths) / 8
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

fn variable_set_header(tone: Option<super::pin_palette::Tone>) -> gpui::Background {
    let Some(tone) = tone else {
        return gpui::solid_background(rgb(theme::HOVER));
    };
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(rgb(variable_tint(theme::HOVER, tone.rgb, 2)), 0.),
        gpui::linear_color_stop(rgb(variable_tint(style::BODY, tone.rgb, 1)), 1.),
    )
}

fn variable_background(tint: u32) -> gpui::Background {
    // Only a quiet upper-edge cue; the graph's type color still belongs to its ports.
    let top = variable_tint(0x414245, tint, 1);
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(rgb(top), 0.),
        gpui::linear_color_stop(rgb(style::BODY), 0.20),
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
        .child(debug_symbol(EYE, theme::WARNING, true))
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
    overview_press: Option<OverviewPress>,
    drag: Option<CanvasDrag>,
    connecting: Option<Pin>,
    connecting_input: Option<Pin>,
    moving_wire: Option<Link>,
    navigation: bookmarks::Navigation,
    comments: comments::Comments,
    point_drag: Option<wire_routes::PointDrag>,
    selected_point: Option<wire_routes::RoutePoint>,
    point_menu: Option<wire_routes::PointMenu>,
    wire_menu: Option<wire_edit::WireMenu>,
    insertion: Option<wire_insert::Insertion>,
    marquee: Option<Marquee>,
    pointer: Point<Pixels>,
    pub(super) hovered_pin: Option<(bool, Pin)>,
    hovered_wire: Option<Link>,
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
    Point(wire_routes::RoutePoint),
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

#[cfg(test)]
#[path = "card_skin_tests.rs"]
mod card_skin_tests;

#[cfg(all(test, windows))]
#[path = "canvas_interaction_tests.rs"]
mod interaction_tests;

#[derive(Default)]
struct WireGeometry {
    wires: Vec<WireSegment>,
    connected_pins: std::collections::BTreeSet<(bool, Pin)>,
}

struct WireSegment {
    curve: wire_curve::Curve,
    stroke: WireStroke,
    origin: Option<(Link, usize)>,
    flow: FlowSegment,
    emphasized: bool,
}

/// One actual link (not one of its painted segments). No view state is persisted.
#[derive(Clone, Copy, Default)]
struct WireFocus(Option<Link>);

impl WireFocus {
    const DIM: f32 = 0.38;

    fn opacity(self, keep: bool) -> f32 {
        if self.0.is_some() && !keep { Self::DIM } else { 1. }
    }
    fn link(self, link: Option<Link>) -> bool {
        self.0.is_some() && self.0 == link
    }
    fn node(self, node: NodeId) -> f32 {
        self.opacity(self.0.is_some_and(|link| link.from.node == node || link.to.node == node))
    }
    fn endpoint(self, pin: Pin, output: bool) -> bool {
        self.0.is_some_and(|link| if output { link.from == pin } else { link.to == pin })
    }
}

/// GPUI opacity fades each primitive and can make a card face translucent.
/// Preserve wire occlusion with a paint-only backing at the same rounded bounds.
fn dimmed_card_backing(position: [f32; 2], size: [f32; 2], radius: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let mut face = gpui::fill(bounds, rgb(theme::BG));
            face.corner_radii = px(radius).into();
            window.paint_quad(face);
        },
    ).absolute().left(px(position[0])).top(px(position[1]))
        .w(px(size[0])).h(px(size[1]))
}

#[derive(Clone, Copy)]
struct WireStroke {
    tint: u32,
    exec: bool,
}

impl WireStroke {
    fn width(self, flow: FlowSegment, emphasized: bool) -> f32 {
        let base = if flow != FlowSegment::Idle { 3.5 } else if self.exec { 3. } else { 2. };
        base + if emphasized { 1. } else { 0. }
    }
}

impl WireSegment {
    fn preview(curve: wire_curve::Curve, stroke: WireStroke) -> Self {
        Self { curve, stroke, origin: None, flow: FlowSegment::Idle, emphasized: false }
    }
}

fn wire_stroke(
    graph: &crate::graph::Graph,
    inferred: &crate::graph::InferredPins,
    pin: Pin,
    output: bool,
    type_tint: Option<u32>,
) -> Option<WireStroke> {
    let node = graph.nodes.get(&pin.node)?;
    let (_, signal) = node.pin(pin.slot, output)?;
    let signal = inferred.signal(pin, output).unwrap_or(signal);
    let exec = signal == Signal::Flow;
    let tint = if exec {
        0xffffff
    } else {
        type_tint.unwrap_or_else(|| {
            let collection = (output && style::collection_builder(node))
                || inferred.label(pin, output)
                    .or_else(|| node.pin_declared_type(pin.slot, output))
                    .is_some_and(style::collection_type);
            if collection { style::COLLECTION_TINT } else { color(signal) }
        })
    };
    Some(WireStroke { tint, exec })
}

fn drag_curve(fixed: [f32; 2], pointer: [f32; 2], from_output: bool) -> wire_curve::Curve {
    if from_output {
        wire_curve::Curve::between(fixed, pointer)
    } else {
        wire_curve::Curve::between(pointer, fixed)
    }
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
    curve: wire_curve::Curve,
    mut next: f32,
    mut draw: impl FnMut([f32; 2]),
) -> f32 {
    const SPACING: f32 = 48.;
    curve.visit_lines(0.25, |previous, pos| {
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
    });
    next
}

#[test]
fn flow_dots_follow_route_distance_and_reverse_direction() {
    let mut dots = Vec::new();
    use wire_curve::Curve;
    let next = flow_dots(Curve::between([0., 0.], [36., 0.]), 12., |p| dots.push(p));
    flow_dots(Curve::between([36., 0.], [120., 0.]), next, |p| dots.push(p));
    assert_eq!(dots, [[12., 0.], [60., 0.], [108., 0.]]);
    dots.clear();
    flow_dots(Curve([[120., 0.], [80., 0.], [40., 0.], [0., 0.]]), 12., |p| dots.push(p));
    assert_eq!(dots, [[108., 0.], [60., 0.], [12., 0.]]);
}

fn painted_node_size(node: &Node, display: Option<&break_display::Display>) -> [f32; 2] {
    let [width, mut height] = node_size(node);
    // Keep Exec and legacy anchors; only shrink the painted Break surface.
    if display.is_some_and(|exit| !exit.has_value()) && node.pin_count(false) > 1 {
        height -= style::row_height(node);
    }
    [width, height]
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
    let view = [0., 0., 200., 120.];
    assert!(wire_curve::Curve::between([-100., 60.], [300., 60.]).intersects(view, 2.));
    assert!(!wire_curve::Curve::between([-300., -300.], [-200., -200.]).intersects(view, 2.));
}

#[test]
fn blueprint_wire_projection_and_hit_share_segments_and_preserve_palette() -> anyhow::Result<()> {
    use crate::graph::{EntryInput, Graph};

    let mut graph = Graph::empty();
    let start = NodeId(0);
    graph.nodes.get_mut(&start).ok_or_else(|| anyhow::anyhow!("Start missing"))?.position = [630., -270.];
    graph.set_entry_inputs(vec![EntryInput { name: "count".into(), rust_type: "i64".into() }]);
    let end = graph.add(Kind::Print, [-450., 550.])?;
    let exec = Link { from: Pin { node: start, slot: 0 }, to: Pin { node: end, slot: 0 } };
    let data = Link { from: Pin { node: start, slot: 1 }, to: Pin { node: end, slot: 1 } };
    graph.connect(exec)?;
    graph.connect(data)?;
    let waypoints = [[575., 580.], [195., 940.]];
    graph.set_route(data, waypoints.to_vec())?;
    let before = serde_json::to_vec(&graph)?;
    let inferred = graph.inferred_pins()?;
    let view = folds::View::new(&graph, None);
    let projected = projected_wires(&graph, None, Some(data), &view, None, None, 0, &inferred, |_| {
        Some(super::pin_palette::INTEGER)
    });
    let one = &projected.wires[0];
    assert_eq!(one.origin, Some((exec, 0)));
    assert_eq!((one.stroke.tint, one.stroke.width(one.flow, one.emphasized)), (0xffffff, 3.));
    for (i, wire) in projected.wires[1..].iter().enumerate() {
        assert_eq!(wire.origin, Some((data, i)));
        assert_eq!((wire.stroke.tint, wire.stroke.width(wire.flow, wire.emphasized)), (super::pin_palette::INTEGER, 3.));
        if let Some(&anchor) = waypoints.get(i) {
            assert_eq!(wire.curve.0[3], anchor);
        }
        let [a, b, c, d] = wire.curve.0;
        let middle = [0, 1].map(|axis| (a[axis] + 3. * b[axis] + 3. * c[axis] + d[axis]) / 8.);
        for zoom in [0.35, 0.65, 1., 1.6] {
            assert_eq!(wire_insert::pick_wire(&graph, &view, None, middle, zoom, false), Some((data, i)));
            assert!(wire_insert::pick_wire(&graph, &view, Some(start), middle, zoom, false).is_none());
        }
    }
    assert_eq!(serde_json::to_vec(&graph)?, before);
    Ok(())
}

#[test]
fn blueprint_wire_drag_in_both_directions_matches_committed_geometry() {
    let [output, input] = [[320., 30.], [80., 460.]];
    let target = wire_curve::Curve::between(output, input);
    assert_eq!(drag_curve(output, input, true), target);
    assert_eq!(drag_curve(input, output, false), target);
    let stroke = WireStroke { tint: super::pin_palette::INTEGER, exec: false };
    assert_eq!(WireSegment::preview(target, stroke).stroke.width(FlowSegment::Idle, false), 2.);
}

#[cfg(test)]
fn wire_geometry(graph: &crate::graph::Graph, hover: Option<(bool, Pin)>) -> WireGeometry {
    let inferred = graph.inferred_pins().unwrap_or_default();
    projected_wires(
        graph,
        hover,
        None,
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

#[expect(clippy::too_many_arguments, reason = "Keep the view builder inputs explicit at the call site")]
fn projected_wires(
    graph: &crate::graph::Graph,
    hover: Option<(bool, Pin)>,
    hovered_wire: Option<Link>,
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
            // Preserve the existing fallback for legacy wires without a live pin.
            let stroke = wire_stroke(graph, inferred, link.from, true, type_tint(link.from))
                .unwrap_or(WireStroke { tint: color(Signal::Value), exec: false });
            let Some((start, end)) = view.endpoints(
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
            let traced = trace_highlights.is_some_and(|pairs| pairs.contains(&(link.from, link.to)));
            let current_trace = current_trace_highlights
                .is_some_and(|pairs| pairs.contains(&(link.from, link.to)));
            let emphasized = hovered_wire == Some(*link) || highlighted.contains(&index);
            let tint = if current_trace {
                trace_pulse_color
            } else if trace_highlights.is_some_and(|pairs| !pairs.is_empty()) && !traced
                || !highlighted.is_empty() && !emphasized
            {
                style::DIM_WIRE
            } else if traced {
                0x52d6a6
            } else {
                stroke.tint
            };
            for (segment, curve) in wire_curve::segments(start, points, end).enumerate() {
                wires.push(WireSegment {
                    curve,
                    stroke: WireStroke { tint, ..stroke },
                    origin: Some((*link, segment)),
                    flow: if !current_trace {
                        FlowSegment::Idle
                    } else if segment == 0 {
                        FlowSegment::Start
                    } else {
                        FlowSegment::Continuation
                    },
                    emphasized,
                });
            }
        }
    }
    WireGeometry { wires, connected_pins }
}

// The world-space minor lattice stays fixed. Zoom only skips some drawn lines.
const GRID_MINOR_STEP: f32 = 16.;

fn drawn_grid_pitch(zoom: f32) -> f32 {
    let mut pitch = GRID_MINOR_STEP * zoom;
    while pitch < 9. {
        pitch *= 2.;
    }
    pitch
}

fn grid(bounds: gpui::Bounds<Pixels>, pan: [f32; 2], zoom: f32, opacity: f32, window: &mut gpui::Window) {
    let pitch = drawn_grid_pitch(zoom);
    for (step, tint) in [(pitch, 0x222225), (pitch * 8., theme::BORDER)] {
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
            window.paint_path(lines, rgb(tint).opacity(opacity));
        }
    }
}

const OVERVIEW_W: f32 = 252.;
const OVERVIEW_H: f32 = 126.;
const OVERVIEW_RIGHT: f32 = 16.;
const OVERVIEW_BOTTOM: f32 = 62.;
const OVERVIEW_PAD: f32 = 12.;
const OVERVIEW_TITLE: f32 = 32.;

#[derive(Clone, Copy)]
struct OverviewProjection {
    world: [f32; 2],
    offset: [f32; 2],
    scale: f32,
}

impl OverviewProjection {
    fn new(nodes: &[(NodeId, [f32; 2], [f32; 2])], inner: [f32; 2]) -> Option<Self> {
        let mut iter = nodes.iter();
        let &(_, mut lo, first_size) = iter.next()?;
        let mut hi = [lo[0] + first_size[0], lo[1] + first_size[1]];
        for &(_, pos, size) in iter {
            for axis in 0..2 {
                lo[axis] = lo[axis].min(pos[axis]);
                hi[axis] = hi[axis].max(pos[axis] + size[axis]);
            }
        }
        let span = [hi[0] - lo[0], hi[1] - lo[1]];
        let scale = ((inner[0] - 12.) / span[0].max(1.))
            .min((inner[1] - 12.) / span[1].max(1.))
            .min(0.65);
        Some(Self {
            world: lo,
            offset: [(inner[0] - span[0] * scale) * 0.5, (inner[1] - span[1] * scale) * 0.5],
            scale,
        })
    }

    fn map(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.offset[0] + (x - self.world[0]) * self.scale,
            self.offset[1] + (y - self.world[1]) * self.scale,
        ]
    }

    fn unmap(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.world[0] + (x - self.offset[0]) / self.scale,
            self.world[1] + (y - self.offset[1]) / self.scale,
        ]
    }
}

#[test]
fn overview_maps_negative_graph_coordinates_and_keeps_aspect() {
    let nodes = [
        (NodeId(0), [-200., 20.], [60., 20.]),
        (NodeId(1), [160., 200.], [40., 30.]),
    ];
    let p = OverviewProjection::new(&nodes, [220., 82.]).unwrap();
    for target in [[-200., 20.], [160., 200.], [0., 0.]] {
        let world = p.unmap(p.map(target));
        assert!((world[0] - target[0]).abs() < 0.001);
        assert!((world[1] - target[1]).abs() < 0.001);
    }
    assert_eq!(OverviewProjection::new(&[], [220., 82.]).map(|p| p.scale), None);
}

#[derive(Clone, Copy)]
struct OverviewPress {
    projection: OverviewProjection,
    map: gpui::Bounds<Pixels>,
    origin: Point<Pixels>,
    down: Point<Pixels>,
    viewport: [f32; 2],
    zoom: f32,
    pan: [f32; 2],
    grab_offset: Option<[f32; 2]>,
    moved: bool,
}

fn overview_pointer(map: gpui::Bounds<Pixels>, pointer: Point<Pixels>) -> [f32; 2] {
    let point = pointer - map.origin;
    [
        f32::from(point.x.clamp(px(0.), map.size.width)),
        f32::from(point.y.clamp(px(0.), map.size.height)),
    ]
}

impl OverviewPress {
    fn target(&mut self, pointer: Point<Pixels>, released: bool) -> Option<[f32; 2]> {
        self.moved |= (pointer - self.down).magnitude() > 4.;
        if !self.moved && !released {
            return None;
        }
        let [x, y] = overview_pointer(self.map, pointer);
        let [dx, dy] = if self.moved { self.grab_offset.unwrap_or_default() } else { [0.; 2] };
        Some(self.projection.unmap([x + dx, y + dy]))
    }
}

// GPUI already owns the native mouse capture on Windows. Listen before canvas
// and dock widgets so leaving the Overview never turns this into their drag.
fn listen_to_overview(window: &mut gpui::Window, editor: &gpui::WeakEntity<Editor>) {
    let moving = editor.clone();
    window.on_mouse_event(move |ev: &gpui::MouseMoveEvent, phase, w, app| {
        if phase.capture()
            && moving.update(app, |e, cx| {
                if e.canvas_state.overview_press.is_none() {
                    return false;
                }
                if ev.pressed_button == Some(MouseButton::Left) && e.focus.is_focused(w) {
                    e.move_overview(ev.position, false);
                } else {
                    e.finish_overview(false);
                }
                cx.notify();
                true
            }).unwrap_or(false)
        {
            app.stop_propagation();
        }
    });
    let release = editor.clone();
    window.on_mouse_event(move |ev: &gpui::MouseUpEvent, phase, w, app| {
        if phase.capture()
            && release.update(app, |e, cx| {
                if e.canvas_state.overview_press.is_none() {
                    return false;
                }
                if ev.button == MouseButton::Left {
                    if e.focus.is_focused(w) {
                        e.move_overview(ev.position, true);
                    }
                    e.finish_overview(false);
                    cx.notify();
                }
                true
            }).unwrap_or(false)
        {
            app.stop_propagation();
        }
    });
    let other_button = editor.clone();
    window.on_mouse_event(move |ev: &gpui::MouseDownEvent, phase, _, app| {
        if phase.capture() && other_button.read_with(app, |e, _| e.canvas_state.overview_press.is_some()).unwrap_or(false) {
            if ev.button == MouseButton::Left {
                // A new primary down after a lost capture is a new gesture.
                let _ = other_button.update(app, |e, cx| {
                    e.finish_overview(false);
                    cx.notify();
                });
            } else {
                app.stop_propagation();
            }
        }
    });
    let scroll = editor.clone();
    window.on_mouse_event(move |_: &gpui::ScrollEvent, phase, _, app| {
        if phase.capture() && scroll.read_with(app, |e, _| e.canvas_state.overview_press.is_some()).unwrap_or(false) {
            app.stop_propagation();
        }
    });
}

impl Editor {
    fn move_overview(&mut self, pointer: Point<Pixels>, released: bool) {
        let viewport = self.canvas_state.extent.get();
        let Some(press) = self.canvas_state.overview_press.as_mut() else { return };
        if press.viewport != viewport || press.origin != self.canvas_state.origin.get() || press.zoom != self.zoom {
            // A layout or zoom change invalidates the pointer-to-map transform.
            self.canvas_state.overview_press = None;
            return;
        }
        if let Some(world) = press.target(pointer, released) {
            self.pan = [
                viewport[0] * 0.5 - world[0] * self.zoom,
                viewport[1] * 0.5 - world[1] * self.zoom,
            ];
        }
    }

    pub(super) fn finish_overview(&mut self, restore_camera: bool) -> bool {
        let Some(press) = self.canvas_state.overview_press.take() else { return false };
        if restore_camera && self.zoom == press.zoom {
            self.pan = press.pan;
        }
        true
    }

    fn clear_overview_hover(&mut self) -> bool {
        let had_pin = self.canvas_state.hovered_pin.take().is_some();
        let had_wire = self.canvas_state.hovered_wire.take().is_some();
        if had_pin {
            self.update_debug_hover_watch(None);
        }
        had_pin || had_wire
    }

    fn overview(&self, view: &folds::View, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let viewport = self.canvas_state.extent.get();
        if viewport[0] < 640. || viewport[1] < 420. {
            return None;
        }
        let inner = [
            OVERVIEW_W - 2. * OVERVIEW_PAD,
            OVERVIEW_H - OVERVIEW_TITLE - OVERVIEW_PAD,
        ];
        let nodes: Vec<_> = self.session.graph().nodes.iter()
            .filter(|(id, _)| view.visible(**id))
            .map(|(&id, node)| (id, node.position, node_size(node)))
            .collect();
        let projection = OverviewProjection::new(&nodes, inner)?;
        let pan = self.pan;
        let zoom = self.zoom;
        let selected = self.selected;
        let visible_begin = projection.map([-pan[0] / zoom, -pan[1] / zoom]);
        let visible_end = projection.map([(viewport[0] - pan[0]) / zoom, (viewport[1] - pan[1]) / zoom]);
        let lo = [visible_begin[0].max(0.), visible_begin[1].max(0.)];
        let hi = [visible_end[0].min(inner[0]), visible_end[1].min(inner[1])];
        let map_bounds = Rc::new(Cell::new(gpui::Bounds::default()));
        let capture_bounds = map_bounds.clone();
        let map_scene = canvas(
            move |bounds, _, _| capture_bounds.set(bounds),
            move |bounds, _, window, _| {
                #[cfg(all(test, windows))]
                overview_tests::record(bounds, lo, hi, projection);
                let rectangle = |[x, y]: [f32; 2], [w, h]: [f32; 2]| gpui::Bounds::new(
                    bounds.origin + point(px(x), px(y)),
                    gpui::size(px(w), px(h)),
                );
                if hi[0] > lo[0] && hi[1] > lo[1] {
                    window.paint_quad(gpui::fill(
                        rectangle(lo, [hi[0] - lo[0], hi[1] - lo[1]]),
                        rgb(super::graphite::ACCENT_BG),
                    ));
                }
                for &(id, pos, size) in &nodes {
                    window.paint_quad(gpui::fill(
                        rectangle(
                            projection.map(pos),
                            [(size[0] * projection.scale).max(2.), (size[1] * projection.scale).max(2.)],
                        ),
                        rgb(if selected == Some(id) { super::graphite::ACCENT } else { 0x666971 }),
                    ));
                }
                if hi[0] > lo[0] && hi[1] > lo[1] {
                    window.paint_quad(gpui::outline(
                        rectangle(lo, [hi[0] - lo[0], hi[1] - lo[1]]),
                        rgb(0x6688b2),
                        gpui::BorderStyle::Solid,
                    ));
                }
            },
        ).size_full();
        Some(div().absolute().id("graph-overview")
            .right(px(OVERVIEW_RIGHT)).bottom(px(OVERVIEW_BOTTOM))
            .w(px(OVERVIEW_W)).h(px(OVERVIEW_H))
            .rounded_md().bg(rgb(super::graphite::DOCK)).border_1()
            .border_color(rgb(super::graphite::BORDER))
            .child(div().h(px(OVERVIEW_TITLE)).pl(px(OVERVIEW_PAD))
                .flex().items_center().text_size(px(12.))
                .text_color(rgb(super::graphite::QUIET)).child("Overview"))
            .child(div().id("graph-overview-map")
                .absolute().left(px(OVERVIEW_PAD)).top(px(OVERVIEW_TITLE))
                .w(px(inner[0])).h(px(inner[1])).rounded_sm().overflow_hidden()
                .bg(rgb(super::graphite::FIELD)).occlude()
                .cursor(if self.canvas_state.overview_press.is_some() { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
                .when(self.canvas_state.overview_press.is_none(), |d| d.tooltip(|_, cx| cx.new(|_| Hint("Click to center · Drag to pan".into())).into()))
                .on_mouse_move(cx.listener(|this, _, _, cx| {
                    if this.clear_overview_hover() {
                        cx.notify();
                    }
                    cx.stop_propagation();
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &gpui::MouseDownEvent, w, cx| {
                    let viewport = this.canvas_state.extent.get();
                    let zoom = this.zoom;
                    let map = map_bounds.get();
                    let [x, y] = overview_pointer(map, event.position);
                    let center = projection.map([
                        (viewport[0] * 0.5 - this.pan[0]) / zoom,
                        (viewport[1] * 0.5 - this.pan[1]) / zoom,
                    ]);
                    let inside = (lo[0]..=hi[0]).contains(&x) && (lo[1]..=hi[1]).contains(&y);
                    this.canvas_state.overview_press = Some(OverviewPress {
                        projection, map, origin: this.canvas_state.origin.get(), down: event.position,
                        viewport, zoom, pan: this.pan, moved: false,
                        grab_offset: inside.then_some([center[0] - x, center[1] - y]),
                    });
                    this.clear_overview_hover();
                    w.focus(&this.focus, cx);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(map_scene)))
    }

    pub(super) fn arrange_canvas(&mut self, mode: super::layout::ArrangeMode) {
        if !self.session.has_canvas() {
            return;
        }
        if self.selected_fold().is_some() {
            self.status = "Open the group to arrange its nodes".into();
            return;
        }
        let view = folds::View::new(self.session.graph(), self.canvas_state.scope);
        let visible = self.session.graph()
            .nodes
            .keys()
            .copied()
            .filter(|&id| view.visible(id))
            .collect();
        let (selection, mode) = if let Some(frame) = self.selected_frame() {
            let (members, _) = comments::enclosed(self.session.graph(), frame);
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
        let mut arranged = self.session.graph().clone();
        if super::layout::arrange_scoped(
            &mut arranged,
            &visible,
            &selection,
            mode,
            view.arrange_obstacles(),
        ) {
            self.session.apply_layout(arranged);
            self.record_change("Arrange nodes", Vec::new());
        }
    }

    fn begin_right_press(&mut self, origin: Point<Pixels>, target: RightTarget) {
        self.canvas_state.hovered_wire = None;
        if matches!(target, RightTarget::Point(_)) {
            self.canvas_state.point_menu = None;
        } else {
            self.clear_route_point();
        }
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
            && self.canvas_state.point_menu.is_none()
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
        self.canvas_state.hovered_wire = None;
        self.canvas_state.insertion = None;
        let mut positions = std::collections::BTreeMap::new();
        if let Some(id) = anchor {
            for &key in self
                .canvas_state
                .selection
                .iter()
                .chain(std::iter::once(&id))
            {
                if let Some(node) = self.session.graph().nodes.get(&key) {
                    positions.insert(key, node.position);
                }
            }
        }
        let folded_frames = if positions.len() > 1 && !self.session.graph().folds.is_empty() {
            (0..self.session.graph().frames.len())
                .filter(|&i| {
                    let (ids, _) = enclosed(self.session.graph(), i);
                    !ids.is_empty()
                        && self.session.graph().folds.iter().any(|f| {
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
        self.session.preview_node_positions(&drag.positions, shift);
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
        self.finish_overview(true);
        self.canvas_state.literal = None;
        self.canvas_state.symbol_drop = None;
        self.canvas_state.navigation.open = false;
        self.finish_comment(true);
        self.canvas_state.comments.edit = None;
        self.finish_point(true);
        self.clear_route_point();
        self.canvas_state.insertion = None;
        if let Some(drag) = self.canvas_state.drag.take() {
            self.pan = drag.pan;
            self.session.preview_node_positions(&drag.positions, [0., 0.]);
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
            self.session.position_node(plan.id,drag.positions[&plan.id]);
            if let [pair] = plan.choices.as_slice() {
                self.insert_choice(*pair);
            }
            return;
        }
        if let Some(anchor) = drag.anchor {
            self.session.carry_group_layout(anchor, &drag.positions, &drag.folded_frames);
        }
        self.changed();
    }
    pub(super) fn delete_canvas_selection(&mut self) {
        if self.delete_route_point_selection() {
            return;
        }
        if let Some(index) = self.selected_frame() {
            self.session.remove_comment(index);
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

    fn hover_focus_candidate(&self) -> Option<Link> {
        let state = &self.canvas_state;
        if state.hovered_pin.is_some()
            || state.overview_press.is_some()
            || state.drag.is_some()
            || state.right_press.is_some()
            || state.point_drag.is_some()
            || state.comments.drag.is_some()
            || state.comments.edit.is_some()
            || state.marquee.is_some()
            || state.connecting.is_some()
            || state.connecting_input.is_some()
            || state.moving_wire.is_some()
            || state.context.is_some()
            || state.point_menu.is_some()
            || state.wire_menu.is_some()
            || state.literal.is_some()
            || self.panel.menu.is_some()
            || self.form.is_some()
        {
            return None;
        }
        state.hovered_wire
    }

    pub(super) fn canvas(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let zoom = self.zoom;
        let pan = self.pan;
        let origin = self.canvas_state.origin.clone();
        let extent = self.canvas_state.extent.clone();
        let viewport = extent.get();
        let owner = self.selected_local();
        let related = self.related_nodes();
        let view = folds::View::new(self.session.graph(), self.canvas_state.scope);
        let trace_highlights = super::trace_view::wire_highlights(self);
        let source_site = self.source_badge();
        let reference = source_site.clone().or_else(|| self.reference_badge());
        let diagnostic = reference.clone().or_else(|| self.problem_badge());
        let trace_badge = self.trace_badge();
        let trace_active = self.trace_animating() && !cx.reduce_motion();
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
        let candidate = self.hover_focus_candidate();
        let WireGeometry {
            mut wires,
            connected_pins,
        } = projected_wires(
            self.session.graph(),
            self.canvas_state.hovered_pin,
            candidate,
            &view,
            Some(&trace_highlights.executed),
            Some(&trace_highlights.current),
            trace_pulse_color,
            &inferred,
            |pin| pin_views.get(pin, true)?.tone.map(|tone| tone.rgb),
        );
        // A removed link or a scope change must not leave the entire graph dim.
        let focus = WireFocus(candidate.filter(|link| wires.iter().any(|wire| {
            wire.origin.is_some_and(|(origin, _)| origin == *link)
        })));
        if let Some(plan) = &self.canvas_state.insertion
            && self.canvas_state.drag.is_some()
            && let Some(node) = self.session.graph().nodes.get(&plan.id)
            && let Some(from) = self.session.graph().nodes.get(&plan.wire.from.node)
            && let Some(to) = self.session.graph().nodes.get(&plan.wire.to.node)
        {
            let points = self.session.graph().route_points(plan.wire);
            let left = points
                .get(plan.segment.wrapping_sub(1))
                .copied()
                .unwrap_or_else(|| pin_offset(from, plan.wire.from.slot, true));
            let right = points
                .get(plan.segment)
                .copied()
                .unwrap_or_else(|| pin_offset(to, plan.wire.to.slot, false));
            let source = (plan.wire, plan.segment);
            let mut stroke = wires.iter().find(|wire| wire.origin == Some(source))
                .map_or(WireStroke { tint: style::SELECTED, exec: false }, |wire| wire.stroke);
            stroke.tint = style::SELECTED;
            wires.retain(|wire| wire.origin != Some(source));
            let mut inputs = std::collections::BTreeSet::new();
            let mut outputs = std::collections::BTreeSet::new();
            for &(i, o) in &plan.choices {
                if inputs.insert(i) {
                    wires.push(WireSegment::preview(
                        wire_curve::Curve::between(left, pin_offset(node, i, false)),
                        stroke,
                    ));
                }
                if outputs.insert(o) {
                    wires.push(WireSegment::preview(
                        wire_curve::Curve::between(pin_offset(node, o, true), right),
                        stroke,
                    ));
                }
            }
        }
        let drag_pin = self.canvas_state.connecting.map(|pin| (true, pin))
            .or_else(|| self.canvas_state.connecting_input.map(|pin| (false, pin)));
        let feedback = drag_pin.and(self.canvas_state.hovered_pin)
            .map(|(output, pin)| self.wire_preview(pin, output));
        let endpoint = |output, pin: Pin| {
            view.port_point(output, pin).or_else(|| {
                let node = self.session.graph().nodes.get(&pin.node)?;
                Some(pin_offset(node, pin.slot, output))
            })
        };
        if let Some((output, pin)) = drag_pin
            && let Some(fixed) = endpoint(output, pin)
        {
            let snap = self.canvas_state.hovered_pin
                .filter(|_| feedback.as_ref().is_some_and(|result| result.as_ref().is_ok_and(|preview| preview.direct)));
            let pointer = snap.and_then(|(out, pin)| endpoint(out, pin))
                .unwrap_or_else(|| self.canvas_position(self.canvas_state.pointer));
            // Dragging backwards from an input still draws output → input, and
            // snapping uses the real source color so release doesn't jump.
            let (source_out, source) = snap.filter(|(out, _)| *out).unwrap_or((output, pin));
            if let Some(stroke) = wire_stroke(
                self.session.graph(),
                &inferred,
                source,
                source_out,
                pin_views.get(source, source_out).and_then(|pin| pin.tone).map(|tone| tone.rgb),
            ) {
                wires.push(WireSegment::preview(drag_curve(fixed, pointer, output), stroke));
            }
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
        let overview_owner = cx.weak_entity();
        let gesture_style = self.canvas_state.comments.drag.as_ref()
            .and_then(comments::Move::cursor)
            .or_else(|| manipulating.then_some(CursorStyle::Crosshair));
        let wiring = self.canvas_state.connecting.is_some()
            || self.canvas_state.connecting_input.is_some()
            || self.canvas_state.moving_wire.is_some();
        let mut surface = div()
            .id("graph-canvas")
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !*inside {
                    let had_pin = this.canvas_state.hovered_pin.take().is_some();
                    let had_wire = this.canvas_state.hovered_wire.take().is_some();
                    if had_pin {
                        this.update_debug_hover_watch(None);
                    }
                    if had_pin || had_wire {
                        cx.notify();
                    }
                }
            }))
            .relative()
            .flex_1()
            .size_full()
            .overflow_hidden()
            .bg(rgb(super::graphite::BG))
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
                    this.canvas_state.hovered_wire = None;
                    this.clear_route_point();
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
                            RightTarget::Point(point) => this.open_point_menu(point, event.position),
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
                let can_hover = event.pressed_button.is_none()
                    || this.canvas_state.connecting.is_some()
                    || this.canvas_state.connecting_input.is_some();
                let hit_view = can_hover.then(|| folds::View::new(this.session.graph(), this.canvas_state.scope));
                let hovered = if let Some(view) = &hit_view {
                    this.session.graph()
                        .nodes
                        .iter()
                        .rev()
                        .filter(|(id, _)| view.visible(**id))
                        .find_map(|(&id, node)| {
                            style::pin_at(node, world)
                                .filter(|&(output, slot)| {
                                    if break_display::is_break(node) && (output || slot > 0) {
                                        if output {
                                            return false;
                                        }
                                        let pin = Pin { node: id, slot };
                                        let wired = this.session.graph().links.iter().any(|link| link.to == pin);
                                        if !this.session.graph().break_targets(id).is_some_and(|targets| {
                                            break_display::Display::new(node, &targets, wired).shows_pin(output, slot)
                                        }) {
                                            return false;
                                        }
                                    }
                                    if output || world[0] - node.position[0] <= style::BORDER + style::PIN_BOX {
                                        return true;
                                    }
                                    let pin = Pin { node: id, slot };
                                    let wiring = this.canvas_state.connecting.is_some()
                                        || this.canvas_state.connecting_input.is_some()
                                        || this.canvas_state.moving_wire.is_some();
                                    let connected = this.session.graph().links.iter().any(|link| link.to == pin);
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
                let hovered_wire = if hovered.is_none() && event.pressed_button.is_none()
                    && this.canvas_state.connecting.is_none()
                    && this.canvas_state.connecting_input.is_none()
                    && this.canvas_state.moving_wire.is_none()
                    && let Some(view) = &hit_view
                {
                    this.hovered_wire_at(world, view)
                } else {
                    None
                };
                if hovered_wire != this.canvas_state.hovered_wire {
                    this.canvas_state.hovered_wire = hovered_wire;
                    cx.notify();
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    if let Some(m) = &mut this.canvas_state.marquee {
                        m.end = world;
                        this.canvas_state.selection.clone_from(&m.base);
                        let view = folds::View::new(this.session.graph(), this.canvas_state.scope);
                        for key in view.marquee(m.start, world) {
                            if let Some(f) = this.session.graph().folds.iter().find(|f| f.key == key) {
                                for id in &f.members {
                                    if m.toggle && m.base.contains(id) {
                                        this.canvas_state.selection.remove(id);
                                    } else {
                                        this.canvas_state.selection.insert(*id);
                                    }
                                }
                            }
                        }
                        for (&id, node) in &this.session.graph().nodes {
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
                this.canvas_state.hovered_wire = None;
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
                        cursor.paint(gesture_style, window);
                        grid(bounds, pan, zoom, focus.opacity(false), window);
                        listen_to_overview(window, &overview_owner);
                        #[cfg(all(test, windows))]
                        wire_focus_tests::record(wire_focus_tests::Paint::Grid(focus.opacity(false)));
                        #[cfg(all(test, windows))]
                        layer_tests::record(layer_tests::Paint::Grid);
                    },
                )
                .absolute()
                .size_full(),
            );
        // Keep both the comment fill and its border behind the graph links.
        // A paint-only Canvas adds no hitbox; comment and reroute gestures stay
        // in their existing order, and cards/pins still paint over the links.
        surface = self.comment_layer(surface, focus.opacity(false), cx);
        surface = surface.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let viewport = [
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.origin.x + bounds.size.width),
                            f32::from(bounds.origin.y + bounds.size.height),
                        ];
                        let origin = [
                            f32::from(bounds.origin.x) + pan[0],
                            f32::from(bounds.origin.y) + pan[1],
                        ];
                        let screen = |[x, y]: [f32; 2]| [x * zoom + origin[0], y * zoom + origin[1]];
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
                        let mut animated_wire_visible = false;
                        // At crossings the focused link paints last, but
                        // every curve remains below all the cards and sockets.
                        let keep = |wire: &&WireSegment| focus.link(wire.origin.map(|(link, _)| link));
                        for wire in wires.iter().filter(|wire| !keep(wire)).chain(wires.iter().filter(keep)) {
                            let opacity = focus.opacity(focus.link(wire.origin.map(|(link, _)| link)));
                            let curve = wire.curve.map(screen);
                            let width = wire.stroke.width(wire.flow, wire.emphasized);
                            let visible = curve.intersects(viewport, width * 0.5 + 1.);
                            if wire.flow == FlowSegment::Start {
                                next = phase;
                            }
                            if visible {
                                let [from, a, b, to] = curve.0.map(|[x, y]| point(px(x), px(y)));
                                let mut path = PathBuilder::stroke(px(width));
                                path.move_to(from);
                                path.cubic_bezier_to(to, a, b);
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, rgb(wire.stroke.tint).opacity(opacity));
                                    #[cfg(all(test, windows))]
                                    wire_focus_tests::record(wire_focus_tests::Paint::Wire(wire.origin, opacity, wire.stroke.tint));
                                    #[cfg(all(test, windows))]
                                    layer_tests::record(layer_tests::Paint::Wire(wire.stroke.exec));
                                    #[cfg(all(test, windows))]
                                    debug_overlay_tests::record(wire);
                                }
                            }
                            if wire.flow != FlowSegment::Idle {
                                animated_wire_visible |= visible;
                                next = flow_dots(
                                    curve,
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
                                            rgb(0xffffff).opacity(opacity),
                                        );
                                        dot.corner_radii = px(3.5).into();
                                        window.paint_quad(dot);
                                        #[cfg(all(test, windows))]
                                        debug_overlay_tests::record_dot([x, y]);
                                    },
                                );
                            }
                        }
                        if trace_active && animated_wire_visible && window.is_visible() {
                            window.request_animation_frame();
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        surface = self.route_handles(surface, focus, cx);
        surface = self.fold_layer(surface, &view, &pin_views, focus, cx);
        // An overlapping data node must not cover the paused node's ports.
        let stopped = debug_stopped_node.and_then(|id| self.session.graph().nodes.get_key_value(&id));
        let mut pin_preview = None;
        let break_targets = self.session.graph().break_target_index();
        for (&id, node) in self.session.graph()
            .nodes
            .iter()
            .filter(|(id, _)| Some(**id) != debug_stopped_node)
            .chain(stopped)
        {
            if !view.visible(id) {
                continue;
            }
            let break_display = break_targets.get(&id).map(|targets| {
                break_display::Display::new(
                    node,
                    targets,
                    connected_pins.contains(&(false, Pin { node: id, slot: 1 })),
                )
            });
            let [width, height] = painted_node_size(node, break_display.as_ref());
            if !node_intersects_viewport(node.position, [width, height], pan, zoom, viewport) {
                continue;
            }
            let title = break_display.as_ref().map_or_else(|| style::title(node), |exit| exit.title.clone());
            let issue = break_display.as_ref().and_then(|exit| exit.diagnostic.clone())
                .or_else(|| self.session.node_issues.get(&id).cloned());
            let form = style::collection_card(node);
            let get = form == Some(CollectionCard::Get);
            let variable_get = style::variable_get_name(node);
            let variable_set = style::variable_set_name(node);
            let shared_face = !get && variable_get.is_none() && variable_set.is_none();
            let card_radius = style::card_radius(node);
            let opacity = focus.node(id);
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
                        this.clear_route_point();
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
                .when(shared_face, |card| {
                    // Paint the highlight and the face on one rounded layer.
                    // Rounded parent overflow alone clips children to a rectangle.
                    let face_height = height - style::BORDER * 2.;
                    card.child(
                        div()
                            .absolute()
                            .left(px(style::BORDER * zoom))
                            .top(px(style::BORDER * zoom))
                            .w(px((width - style::BORDER * 2.) * zoom))
                            .h(px(face_height * zoom))
                            .rounded(inner_radius)
                            .bg(rgb(style::face_colors(node).body)),
                    )
                })
                .when(shared_face, |card| card.child(
                    div()
                        .id("card-title")
                        .tooltip(move |_, cx| cx.new(|_| style::Hint(title_hint.clone())).into())
                        .h(px(HEADER * zoom))
                        .rounded_tl(inner_radius)
                        .rounded_tr(inner_radius)
                        .bg(rgb(style::face_colors(node).top))
                        .px(px(10. * zoom))
                        .when(issue.is_some(), |d| d.pr(px(30. * zoom)))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .text_size(px((style::FONT * zoom).max(9.).min(HEADER * zoom * 0.75)))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .when(style::shows_function_marker(node), |d| {
                            d.child(div().mr_1().flex_shrink_0()
                                .text_color(rgb(theme::BODY)).child("\u{0192}"))
                        })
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
                                    .bg(rgb(theme::ACCENT_BG))
                                    .text_color(rgb(
                                        if mode == crate::graph::CallEvaluation::OnExec {
                                            theme::ACCENT_TEXT
                                        } else {
                                            theme::WARNING
                                        },
                                    ))
                                    .text_size(px((10. * zoom).max(9.)))
                                    .child(mode.badge()),
                            )
                        }),
                ));
            let mut pins = div().flex().justify_between()
                .when(!shared_face, |pins| pins.bg(rgb(style::BODY)));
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
                    .bg(variable_background(tint))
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
                let hint = view.as_ref()
                    .map_or_else(|| name.to_owned(), |view| variable_tooltip(name, view));
                // The Value pin already resolved the real Rust type. Never color an
                // unknown SET from the coarse Signal or from its Exec ports.
                let header = variable_set_header(view.and_then(|view| view.tone));
                let label = div().id("variable-set-label").absolute().left_0().right_0().top_0()
                    .h(px(style::VARIABLE_SET_EXEC * zoom))
                    .rounded_tl(inner_radius)
                    .rounded_tr(inner_radius)
                    .bg(header)
                    .text_color(rgb(0xffffff))
                    .flex().items_center().justify_center()
                    .font_weight(gpui::FontWeight::BOLD)
                    .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                    .child("SET");
                #[cfg(all(test, windows))]
                let label = label.child(set_accent_tests::observe(id, header));
                let face_height = style::VARIABLE_SET_EXEC + style::VARIABLE_SET_VALUE;
                pins = pins.relative()
                    .h(px(face_height * zoom))
                    .rounded(inner_radius)
                    .overflow_hidden()
                    .bg(rgb(style::BODY))
                    .child(label);
            }
            for output in [false, true] {
                let column_width = style::column_width(node, output);
                let mut column = div().w(px(column_width * zoom))
                    .pt(px(style::output_gap(node, output) * zoom));
                for slot in 0..node.pin_count(output) {
                    if break_display.as_ref().is_some_and(|exit| !exit.shows_pin(output, slot)) {
                        continue;
                    }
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
                    let can_show_value = break_display.as_ref().is_none_or(|exit| exit.supports_value)
                        && style::inline_field_visible(zoom, output, connected, wiring);
                    let literal = can_show_value.then(|| self.literal_kind_with_type(pin, inferred.label(pin, false))).flatten();
                    let saved_read_only = (can_show_value && literal.is_none()).then(|| node.default_at(slot)).flatten();
                    let inline_field = literal.is_some() || saved_read_only.is_some();
                    let pin_hint = hint.clone();
                    let icon_tint = if view.tone.is_none() && self.problem.pin == Some((output, pin)) {
                        0xffdfd4
                    } else {
                        tint
                    };
                    let mark = if signal == Signal::Flow {
                        exec_pin_mark(
                            if self.problem.pin == Some((output, pin)) { 0xffdfd4 } else { 0xffffff },
                            zoom,
                            connected,
                        )
                    } else {
                        pin_mark(glyph, view.mutable_borrow, icon_tint, zoom, connected)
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
                        .child(mark)
                        .when(watched, |icon| icon.child(watch_marker(zoom)));
                    let active = (self.canvas_state.connecting == Some(pin) && output)
                        || (self.canvas_state.connecting_input == Some(pin) && !output);
                    let highlight = active || self.canvas_state.hovered_pin == Some((output, pin));
                    let integer_tone = view.tone.is_some_and(|tone| tone.rgb == super::pin_palette::INTEGER);
                    let type_tint = view.tone.map(|tone| {
                        if self.problem.pin == Some((output, pin)) {
                            0xffdfd4
                        } else {
                            tone.label_rgb(highlight || focused_watch)
                        }
                    });
                    let (display, caption, main_label_tint) = if slot == 1 && !output
                        && break_display.as_ref().is_some_and(|exit| !exit.supports_value)
                    {
                        ("Saved value".to_owned(), None, Some(style::ISSUE))
                    } else if builder {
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
                            .when(highlight, |row| row.bg(rgb(if integer_tone {
                                super::pin_palette::INTEGER_HIGHLIGHT
                            } else {
                                style::HIGHLIGHT
                            })))
                            .when(focused_watch, |row| row.bg(rgb(if integer_tone {
                                super::pin_palette::INTEGER_WATCH
                            } else {
                                theme::WARNING_BG
                            })).rounded_sm())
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
                                    let Some(node) = this.session.graph().nodes.get(&pin.node) else {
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
                        .bg(rgb(theme::RUN_BG))
                        .text_color(rgb(style::COLLECTION_TINT))
                        .text_size(px(17. * zoom))
                        .font_weight(gpui::FontWeight::BOLD)
                        .tooltip(|_, cx| cx.new(|_| Hint("Get Element · zero-based Rust indexing. Out of bounds panics.".into())).into())
                        .child("GET"),
                );
            }
            if builder {
                let tint = pin_views.add_pin_tint(id).unwrap_or(theme::QUIET);
                let add = div()
                    .id("add-collection-pin")
                    .px(px(5. * zoom))
                    .py(px(2. * zoom))
                    .rounded_sm()
                    .hover(|d| d.bg(rgb(theme::HOVER)))
                    .text_color(rgb(tint))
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
                    .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                #[cfg(all(test, windows))]
                let add = add.child(super::pin_display::add_pin_tint_tests::observe(id, false, tint));
                card = card.child(
                    div()
                        .h(px(style::ADD_PIN_HEIGHT * zoom))
                        .px(px(7. * zoom))
                        .when(!shared_face, |footer| footer.bg(rgb(style::BODY)))
                        .flex()
                        .justify_start()
                        .items_center()
                        .child(add),
                );
            }
            if let Some(issue) = issue {
                let message = issue.clone();
                let clicked_message = issue.clone();
                let tint = if issue.starts_with("Warning:") { theme::WARNING } else { style::ISSUE };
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
                                this.canvas_state.error = Some(clicked_message.clone());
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
                        .when(!shared_face, |footer| footer.bg(rgb(style::BODY)))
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
            #[cfg(all(test, windows))]
            let card = card.child(layer_tests::mark(layer_tests::Paint::Card(id)));
            #[cfg(all(test, windows))]
            let card = card.child(wire_focus_tests::mark(wire_focus_tests::Paint::Node(id, opacity)));
            if opacity < 1. {
                surface = surface.child(dimmed_card_backing(
                    [node.position[0] * zoom + pan[0], node.position[1] * zoom + pan[1]],
                    [width * zoom, height * zoom],
                    card_radius * zoom,
                ));
            }
            surface = surface.child(card.opacity(opacity));
            if let Some((_, label, tint)) = diagnostic.as_ref().filter(|(target, _, _)| *target == id)
                && !debug_stopped
            {
                let x = node.position[0] * zoom + pan[0];
                let y = node.position[1] * zoom + pan[1];
                surface = surface.child(
                    div().absolute().left(px(x - 2.)).top(px(y - 2.))
                        .w(px(width * zoom + 4.)).h(px(height * zoom + 4.))
                        .rounded(px(card_radius * zoom + 2.)).border_2()
                        .border_color(rgb(*tint)).opacity(opacity),
                ).child(
                    div().absolute().left(px(x)).top(px(y - 40.))
                        .h(px(30.)).max_w(px(250.)).px_2().flex().items_center().gap_2()
                        .rounded(px(5.)).border_1().border_color(rgb(*tint))
                        .bg(rgb(if reference.is_some() { 0x233b54 } else { 0x30282a })).text_color(rgb(*tint))
                        .font_family("Consolas").text_size(px(14.)).opacity(opacity)
                        .child(super::graphite::glyph(if source_site.is_some() {super::graphite::Icon::Code} else if reference.is_some() {super::graphite::Icon::Link} else {super::graphite::Icon::Alert},*tint))
                        .child(div().truncate().child(label.clone())),
                );
            } else if let Some((_, label)) = trace_badge.as_ref().filter(|(target, _)| *target == id)
                && !debug_stopped
            {
                let x = node.position[0] * zoom + pan[0];
                let y = node.position[1] * zoom + pan[1];
                surface = surface.child(
                    div().absolute().left(px(x - 2.)).top(px(y - 2.))
                        .w(px(width * zoom + 4.)).h(px(height * zoom + 4.))
                        .rounded(px(card_radius * zoom + 2.)).border_2()
                        .border_color(rgb(super::trace_view::MINT)).opacity(opacity),
                ).child(
                    div().absolute().left(px(x + width * zoom + 10.))
                        .top(px(y + height * zoom * 0.5 - 14.))
                        .h(px(28.)).max_w(px(215.)).px_2().flex().items_center()
                        .rounded(px(5.)).border_1().border_color(rgb(0x4b9787))
                        .bg(rgb(0x17312c)).text_color(rgb(super::trace_view::MINT))
                        .font_family("Consolas").text_size(px(13.)).opacity(opacity)
                        .child(div().truncate().child(label.clone())),
                );
            }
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
                        .border_color(rgb(0xe74d56)).opacity(opacity),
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
                        .opacity(opacity)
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
            if let Some(note) = self.session.graph().notes.get(&id) {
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
                        .opacity(opacity)
                        .truncate()
                        .rounded_md()
                        .px_2()
                        .bg(rgb(theme::ACCENT_BG))
                        .text_size(px((13. * zoom).clamp(11., 16.)))
                        .text_color(rgb(theme::ACCENT_TEXT))
                        .child(note.clone()),
                );
            }
        }
        if let Some(id) = debug_stopped_node.filter(|id| view.visible(*id))
            && let Some(node) = self.session.graph().nodes.get(&id)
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
                    .h(px(30.)).opacity(focus.node(id))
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
                    .border_color(rgb(theme::ACCENT)),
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
                    .border_color(rgb(theme::EDGE))
                    .bg(rgb(style::BODY))
                    .text_color(rgb(style::TEXT))
                    .text_size(px(style::FONT))
                    .child(div().px_2().py_1().child(title))
                    .when(inspector.is_none(), |card| {
                        card.child(
                            div()
                                .px_2()
                                .py_1()
                                .bg(rgb(theme::FIELD))
                                .text_color(rgb(theme::WARNING))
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
        if let Some(feedback) = feedback {
            let (tint, message) = match feedback {
                Ok(preview) => (theme::RUN_BG, preview.label.to_owned()),
                Err(error) => (theme::ERROR_BG, error.to_string()),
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
                    .bg(rgb(theme::ERROR_BG))
                    .text_color(rgb(theme::ERROR_TEXT))
                    .child(error.clone()),
            );
        }
        if !wiring
            && self.canvas_state.drag.is_none()
            && self.canvas_state.point_drag.is_none()
            && self.canvas_state.marquee.is_none()
            && let Some(overview) = self.overview(&view, cx)
        {
            surface = surface.child(overview);
        }
        surface
            .child(self.node_context(cx))
            .child(self.wire_menu(cx))
            .child(self.point_menu(cx))
            .child(self.insertion_menu(cx))
            .child(self.bookmark_panel(cx))
            .child(self.annotation_form(cx))
            .child(self.literal_popup(cx))
            .child(self.symbol_drop_menu(cx))
    }
}
