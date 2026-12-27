use super::{Kind, Node, Signal};
use crate::graph::{Graph, Pin};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn path_wires(graph: &Graph, (out, pin): (bool, Pin)) -> BTreeSet<usize> {
    let is_flow = |p: Pin| {
        graph
            .nodes
            .get(&p.node)
            .and_then(|n| n.pin(p.slot, true))
            .is_some_and(|(_, s)| s == Signal::Flow)
    };
    let mut selected = BTreeSet::new();
    let mut next = Vec::new();
    let mut adjacency = BTreeMap::new();
    for (i, link) in graph.links.iter().enumerate() {
        let (start, end) = if out {
            (link.from, link.to)
        } else {
            (link.to, link.from)
        };
        let flow = is_flow(link.from);
        if start == pin {
            selected.insert(i);
            next.push((end.node, flow));
        } else if start.node != pin.node {
            adjacency
                .entry((start.node, flow))
                .or_insert_with(Vec::new)
                .push((i, end.node));
        }
    }
    while let Some(key) = next.pop() {
        if let Some(edges) = adjacency.remove(&key) {
            for (index, node) in edges {
                selected.insert(index);
                next.push((node, key.1));
            }
        }
    }
    selected
}
pub(super) const WIDTH: f32 = 220.;
pub(super) const HEADER: f32 = 36.;
pub(super) const ROW: f32 = 36.;
pub(super) const BORDER: f32 = 1.;
pub(super) const VALUE_HEIGHT: f32 = 30.;
pub(super) const PIN_BOX: f32 = 20.;
pub(super) const PIN_INSET: f32 = BORDER + PIN_BOX * 0.5;
pub(super) const RADIUS: f32 = 7.;
pub(super) const FONT: f32 = 12.;
pub(super) const CAPTION: f32 = 10.;
pub(super) const DETAIL_ZOOM: f32 = 0.65;
pub(super) const BODY: u32 = 0x202123;
pub(super) const BORDER_COLOR: u32 = 0x56595d;
pub(super) const SELECTED: u32 = 0xf0ac42;
pub(super) const GROUP: u32 = 0xb37d35;
pub(super) const TEXT: u32 = 0xe2e6eb;
pub(super) const MUTED: u32 = 0xb4bec9;
pub(super) const ISSUE: u32 = 0xffb5ad;
pub(super) const HIGHLIGHT: u32 = 0x40566e;
pub(super) const DIM_WIRE: u32 = 0x45484d;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CollectionCard {
    MakeArray,
    MakeVec,
    Get,
}

pub(super) fn collection_card(node: &Node) -> Option<CollectionCard> {
    if !matches!(node.kind, Kind::RustSyntax | Kind::RustFunctionResult)
        || node.function.is_some()
    {
        return None;
    }
    let syntax = node.syntax.as_ref()?;
    match syntax.title.as_str() {
        "Array" if syntax.variadic.is_some() => Some(CollectionCard::MakeArray),
        "Make Vec" if syntax.variadic.is_some() => Some(CollectionCard::MakeVec),
        "Get Element" if syntax.index_mode().is_some() => Some(CollectionCard::Get),
        _ => None,
    }
}

pub(super) fn collection_builder(node: &Node) -> bool {
    matches!(collection_card(node), Some(CollectionCard::MakeArray | CollectionCard::MakeVec))
}

pub(super) const ADD_PIN_HEIGHT: f32 = 28.;
const GET_ROW: f32 = 31.;
pub(super) const INLINE_FIELD_ZOOM: f32 = 0.60;
pub(super) const INLINE_FIELD_GAP: f32 = 5.;
pub(super) const INLINE_FIELD_END: f32 = 7.;
pub(super) const COLLECTION_TINT: u32 = 0xb7d796;

const VARIABLE_GET_ROW: f32 = 29.;

pub(super) fn variable_get_name(node: &Node) -> Option<&str> {
    if node.function.is_some()
        || !node.is_variable_read()
        || node.pin_count(false) != 0
        || node.pin_count(true) != 1
        || node.pin(0, true)?.1 == Signal::Flow
    {
        return None;
    }
    let syntax = node.syntax.as_ref()?;
    let name = syntax.title.strip_prefix("Get \u{b7} ")?.trim();
    (syntax.variadic.is_none() && !name.is_empty() && node.value.trim() == name).then_some(name)
}

pub(super) const VARIABLE_SET_EXEC: f32 = 23.;
pub(super) const VARIABLE_SET_VALUE: f32 = 47.;
const VARIABLE_SET_WIDTH: f32 = 212.;

pub(super) fn variable_set_name(node: &Node) -> Option<&str> {
    use crate::graph::LocalBinding;
    if !matches!(node.kind, Kind::RustLet | Kind::VariableSet)
        || node.function.is_some()
        || !node.struct_type.is_empty()
        || node.pin_count(false) != 2
        || node.pin_count(true) != 1
        || node.pin(0, false)?.1 != Signal::Flow
        || node.pin(0, true)?.1 != Signal::Flow
        || node.pin(1, false)?.1 == Signal::Flow
    {
        return None;
    }
    let name = match node.kind {
        Kind::RustLet => {
            let Some(LocalBinding::Named { name, .. }) = &node.local_binding else { return None };
            name.as_str()
        }
        Kind::VariableSet => {
            let syntax = node.syntax.as_ref()?;
            let name = syntax.title.strip_prefix("Set \u{b7} ")?.trim();
            let [prefix, suffix] = syntax.fragments.as_slice() else { return None };
            if syntax.inputs != ["Value"]
                || syntax.variadic.is_some()
                || !matches!(suffix.trim(), "" | ";")
                || prefix.trim().strip_suffix('=')?.trim() != name
            {
                return None;
            }
            name
        }
        _ => return None,
    };
    (!name.is_empty()).then_some(name)
}

/// The rectangle of a Set socket, relative to the inner border of the card.
pub(super) fn variable_set_socket(
    node: &Node, slot: usize, output: bool,
) -> Option<[f32; 4]> {
    variable_set_name(node)?;
    match (output, slot) {
        (false, 0) => Some([0., 0., PIN_BOX, VARIABLE_SET_EXEC]),
        (true, 0) => Some([VARIABLE_SET_WIDTH - 2. * BORDER - PIN_BOX, 0., PIN_BOX, VARIABLE_SET_EXEC]),
        (false, 1) => Some([0., VARIABLE_SET_EXEC, PIN_BOX, VARIABLE_SET_VALUE]),
        _ => None,
    }
}

pub(super) fn card_radius(node: &Node) -> f32 {
    if variable_get_name(node).is_some() {
        VARIABLE_GET_ROW * 0.5 + BORDER
    } else if variable_set_name(node).is_some() {
        10.
    } else if collection_card(node) == Some(CollectionCard::Get) {
        5.
    } else {
        RADIUS
    }
}

pub(super) fn shows_value_footer(node: &Node) -> bool {
    !node.value.is_empty()
        && !super::break_display::is_break(node)
        && variable_get_name(node).is_none()
        && variable_set_name(node).is_none()
}

pub(super) fn card_width(node: &Node) -> f32 {
    if variable_set_name(node).is_some() { return VARIABLE_SET_WIDTH; }
    if let Some(name) = variable_get_name(node) {
        return (name.chars().take(26).count() as f32 * 7.2 + PIN_BOX + 24.).clamp(122., 216.);
    }
    if collection_card(node) == Some(CollectionCard::Get) {
        return 180.;
    }
    match node.kind {
        Kind::Operator(_) | Kind::Add => 176.,
        _ => WIDTH,
    }
}

pub(super) fn column_width(node: &Node, output: bool) -> f32 {
    if variable_get_name(node).is_some() {
        return if output { PIN_BOX } else { 0. };
    }
    match collection_card(node) {
        Some(CollectionCard::Get) => if output { 34. } else { 91. },
        Some(CollectionCard::MakeArray | CollectionCard::MakeVec) => if output { 86. } else { 132. },
        None => {
            let body = card_width(node) - 2. * BORDER;
            let input = if node.pin_count(true) == 0 {
                body
            } else if matches!(node.kind, Kind::Operator(_) | Kind::Add)
                || (0..node.pin_count(false)).any(|slot| node.input_type(slot).is_some())
            {
                (body * 0.60).round()
            } else {
                body * 0.5
            };
            if output { body - input } else { input }
        }
    }
}

pub(super) fn inline_field_visible(zoom: f32, output: bool, connected: bool, wiring: bool) -> bool {
    !output && !connected && !wiring && zoom >= INLINE_FIELD_ZOOM
}

pub(super) fn inline_label_width(column: f32) -> f32 {
    // Reserve the space for the glyph and the edit target even for very long labels.
    (column - PIN_BOX - INLINE_FIELD_GAP - INLINE_FIELD_END - 56.).clamp(18., 60.)
}

pub(super) fn literal_height(zoom: f32) -> f32 {
    (28. * zoom).max(18.)
}

pub(super) fn literal_font(zoom: f32) -> f32 {
    (14. * zoom).max(12.)
}

pub(super) fn title(node: &Node) -> String {
    if collection_card(node) == Some(CollectionCard::MakeArray) {
        return "Make Array".into();
    }
    match node.kind {
        Kind::RustAction(crate::graph::RustAction::Item) if node.value.trim_start().starts_with("type ") => node.value.split('=').next().unwrap_or("type").trim().to_owned(),
        Kind::Operator(op) => op.label().to_owned(),
        Kind::Add => "+   Add".into(),
        _ => node.display_name().into_owned(),
    }
}

pub(super) fn glyph(signal: Signal, ty: &str, connected: bool) -> &'static str {
    if signal == Signal::Flow {
        return if connected { "▶" } else { "▷" };
    }
    if collection_type(ty) {
        if connected { "▦" } else { "□" }
    } else if connected {
        "●"
    } else {
        "○"
    }
}

pub(super) fn collection_type(ty: &str) -> bool {
    let mut base = ty.trim_start_matches('&').trim_start();
    if base.starts_with('\'')
        && let Some((_, tail)) = base.split_once(' ')
    {
        base = tail.trim_start();
    }
    let base = base.trim_start_matches("mut ").trim_start();
    let name = base
        .split('<')
        .next()
        .unwrap_or_default()
        .trim()
        .rsplit("::")
        .next()
        .unwrap_or_default();
    base.starts_with('[')
        || matches!(
            name,
            "Vec" | "VecDeque" | "HashMap" | "BTreeMap" | "HashSet" | "BTreeSet"
        )
}

pub(super) fn pin_at(node: &Node, point: [f32; 2]) -> Option<(bool, usize)> {
    if variable_set_name(node).is_some() {
        let [x, y] = [point[0] - node.position[0] - BORDER, point[1] - node.position[1] - BORDER];
        return [(false, 0), (false, 1), (true, 0)].into_iter().find(|&(output, slot)| {
            variable_set_socket(node, slot, output).is_some_and(|[left, top, width, height]| {
                (left..left+width).contains(&x) && (top..top+height).contains(&y)
            })
        });
    }
    let x = point[0] - node.position[0];
    let y = point[1] - node.position[1] - header_height(node) - BORDER;
    let width = card_width(node);
    if !(BORDER..width - BORDER).contains(&x) || y < 0. {
        return None;
    }
    let output = if x < BORDER + column_width(node, false) {
        false
    } else if x >= width - BORDER - column_width(node, true) {
        true
    } else {
        return None;
    };
    let y = y - output_gap(node, output);
    if y < 0. {
        return None;
    }
    let slot = (y / row_height(node)).floor() as usize;
    (slot < node.pin_count(output)).then_some((output, slot))
}

pub(in crate::gpui_editor) struct Hint(pub(in crate::gpui_editor) String);

impl gpui::Render for Hint {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{div, prelude::*, px, rgb};
        div()
            .px_2()
            .py_1()
            .max_w(px(620.))
            .rounded_sm()
            .bg(rgb(BODY))
            .text_color(rgb(TEXT))
            .text_size(px(FONT))
            .child(self.0.clone())
    }
}

/// Visual class of a card's effective pins; never derived from its title or
/// from a data type. In particular this reflects Each/On Exec mode changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CardFlow {
    DataOnly,
    Exec,
}

pub(super) fn card_flow(node: &Node) -> CardFlow {
    if [false, true].into_iter().any(|output| {
        (0..node.pin_count(output))
            .any(|slot| matches!(node.pin(slot, output), Some((_, Signal::Flow))))
    }) {
        CardFlow::Exec
    } else {
        CardFlow::DataOnly
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FaceColors {
    pub top: u32,
    pub body: u32,
}

pub(super) fn face_colors(node: &Node) -> FaceColors {
    let (top, body) = match card_flow(node) {
        CardFlow::DataOnly => (0x68734b_u32, 0x171918),
        CardFlow::Exec => (0x4a6878_u32, 0x181b20),
    };
    // Keep a restrained hint of the old semantic colors (operator, event,
    // control, collection) within the two stock palettes; data pins are
    // painted independently from their resolved Rust type.
    let accent = header_accent(node);
    let channel = |shift: u32| (((top >> shift) & 255) * 5 + ((accent >> shift) & 255)) / 6;
    FaceColors { top: (channel(16) << 16) | (channel(8) << 8) | channel(0), body }
}

fn header_accent(node: &Node) -> u32 {
    if collection_builder(node) {
        return 0x354e37;
    }
    if node.kind.is_signature_node() {
        return 0x763038;
    }
    match node.kind {
        Kind::HttpRoute(_) => 0x78344e,
        Kind::JsonOp(_) | Kind::HttpAction(_) => 0x235c66,
        Kind::Sequence(_)
        | Kind::Select
        | Kind::Branch
        | Kind::RustIf
        | Kind::RustElseIf
        | Kind::RustMatch(_) => 0x414755,
        Kind::RustSyntax
            if node
                .syntax
                .as_ref()
                .is_some_and(|s| s.title.starts_with("Get Field")) =>
        {
            0x295449
        }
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

pub(in crate::gpui_editor) fn node_size(node: &Node) -> [f32; 2] {
    if variable_set_name(node).is_some() {
        return [VARIABLE_SET_WIDTH, VARIABLE_SET_EXEC + VARIABLE_SET_VALUE + 2. * BORDER];
    }
    let rows = f32::from(
        u16::try_from(node.pin_count(false).max(node.pin_count(true))).unwrap_or(u16::MAX),
    );
    [
        card_width(node),
        header_height(node)
            + row_height(node) * rows
            + if collection_builder(node) { ADD_PIN_HEIGHT } else { 0. }
            + 2. * BORDER
            + if !shows_value_footer(node) {
                0.
            } else {
                VALUE_HEIGHT
            },
    ]
}

pub(in crate::gpui_editor) fn pin_offset(node: &Node, slot: usize, output: bool) -> [f32; 2] {
    [
        node.position[0]
            + if output {
                card_width(node) - PIN_INSET
            } else {
                PIN_INSET
            },
        node.position[1] + pin_y(node, slot, output),
    ]
}

pub(super) fn header_height(node: &Node) -> f32 {
    if variable_get_name(node).is_some() || variable_set_name(node).is_some() || collection_card(node) == Some(CollectionCard::Get) { 0. } else { HEADER }
}

pub(super) fn row_height(node: &Node) -> f32 {
    if variable_get_name(node).is_some() {
        VARIABLE_GET_ROW
    } else if collection_card(node) == Some(CollectionCard::Get) {
        GET_ROW
    } else {
        ROW
    }
}

pub(super) fn output_gap(node: &Node, output: bool) -> f32 {
    if output && collection_card(node) == Some(CollectionCard::Get) { GET_ROW * 0.5 } else { 0. }
}

pub(in crate::gpui_editor) fn pin_y(node: &Node, slot: usize, output: bool) -> f32 {
    if let Some([_, top, _, height]) = variable_set_socket(node, slot, output) {
        return BORDER + top + height * 0.5;
    }
    let row = f32::from(u16::try_from(slot).unwrap_or(u16::MAX));
    BORDER + header_height(node) + output_gap(node, output) + row_height(node) * (row + 0.5)
}

pub(in crate::gpui_editor) fn color(signal: Signal) -> u32 {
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
