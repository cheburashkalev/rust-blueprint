//! A read-only projection of the two actual graphs, never an inferred source diff.
use super::*;
use crate::gpui_editor::{
    canvas::{Hint, variable_set_name},
    graphite::{Icon, glyph},
};
use crate::graph::{LocalBinding, Signal};
use gpui::{Div, FontWeight, PathBuilder, div, point, rgb};

#[derive(Debug, PartialEq)]
struct Card {
    title: String,
    name: String,
    value: String,
    previous: Option<String>,
    next: Option<String>,
    input: bool,
    output: bool,
    connected: bool,
    signal: Option<Signal>,
}

fn title(node: &crate::graph::Node) -> String {
    if let Some(name) = variable_set_name(node) {
        format!("SET {name}")
    } else {
        node.display_name().into_owned()
    }
}

impl Card {
    fn read(g: &Graph, id: NodeId) -> Option<Self> {
        let n = g.nodes.get(&id)?;
        let neighbor = |incoming: bool| {
            let mut connections = g.links.iter().filter_map(|l| {
                let (near, far) = if incoming {
                    (l.to, l.from)
                } else {
                    (l.from, l.to)
                };
                if near.node != id || n.pin(near.slot, !incoming)?.1 != Signal::Flow {
                    return None;
                }
                Some(title(g.nodes.get(&far.node)?))
            });
            let first = connections.next()?;
            let others = connections.count();
            Some(if others == 0 {
                first
            } else {
                format!("{first} +{others}")
            })
        };
        let mut signal = None;
        let mut values = Vec::new();
        let mut connected = false;
        for slot in 0..n.pin_count(false) {
            let Some((pin, ty)) = n.pin(slot, false) else {
                continue;
            };
            if ty == Signal::Flow {
                continue;
            }
            signal.get_or_insert(ty);
            let value = if let Some(link) = g.links.iter().find(|l| l.to == Pin { node: id, slot })
            {
                connected = true;
                let source = g.nodes.get(&link.from.node)?;
                if source.value.is_empty() {
                    title(source)
                } else {
                    source.value.clone()
                }
            } else {
                n.default_at(slot).unwrap_or(pin).to_owned()
            };
            values.push(value);
        }
        let mut name = variable_set_name(n).unwrap_or_default().to_owned();
        if let Some(LocalBinding::Named {
            mutable,
            by_ref,
            rust_type,
            ..
        }) = &n.local_binding
        {
            if *mutable {
                name = format!("mut {name}");
            }
            if *by_ref {
                name = format!("ref {name}");
            }
            if !rust_type.is_empty() {
                name.push_str(&format!(": {rust_type}"));
            }
        }
        let flow = |out| {
            (0..n.pin_count(out)).any(|s| n.pin(s, out).is_some_and(|(_, ty)| ty == Signal::Flow))
        };
        Some(Self {
            title: if variable_set_name(n).is_some() {
                "SET".into()
            } else {
                title(n)
            },
            name,
            value: if values.is_empty() {
                n.value.clone()
            } else {
                values.join(" · ")
            },
            input: flow(false),
            output: flow(true),
            signal,
            connected,
            previous: neighbor(true),
            next: neighbor(false),
        })
    }
}

#[derive(Debug)]
pub(super) struct Comparison {
    before: Card,
    after: Card,
    pub id: NodeId,
}
impl Comparison {
    pub(super) fn new(g: &Graph, id: NodeId, edited: &Graph, updated: NodeId) -> Option<Self> {
        let before = Card::read(g, id)?;
        let after = Card::read(edited, updated)?;
        // A projection with no visible difference would hide the compiler's fix.
        if before.name == after.name
            && before.title == after.title
            && before.value == after.value
            && before.previous == after.previous
            && before.next == after.next
        {
            return None;
        }
        Some(Self { before, after, id })
    }
    #[cfg(all(test, windows))]
    pub(super) fn assert_rename(
        &self,
        from: &str,
        to: &str,
        value: &str,
        previous: &str,
        next: &str,
    ) {
        assert_eq!(self.before.name, from);
        assert_eq!(self.after.name, to);
        for card in [&self.before, &self.after] {
            assert_eq!(card.title, "SET");
            assert_eq!(card.value, value);
            assert_eq!(card.previous.as_deref(), Some(previous));
            assert_eq!(card.next.as_deref(), Some(next));
            assert!(card.input && card.output && card.connected);
        }
    }
    pub(super) fn summary(&self) -> String {
        if self.before.title == "SET"
            && self.after.title == "SET"
            && self.before.name != self.after.name
            && self.before.value == self.after.value
            && self.before.previous == self.after.previous
            && self.before.next == self.after.next
            && self.before.connected == self.after.connected
        {
            format!("SET  ·  {}  →  {}", self.before.name, self.after.name)
        } else {
            format!("Graph preview  ·  #{}", self.id.0)
        }
    }
    pub(super) fn render(&self, width: f32, warning: bool) -> Div {
        let before = if warning { 0xffca75 } else { 0xff929d };
        let side = (width - 2.) / 2.;
        graph_background()
            .child(mini(&self.before, side, before, false, None))
            .child(
                mini(&self.after, side, 0x75dfbe, true, None)
                    .border_l_1()
                    .border_color(rgb(0x41454f)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(side - 13.))
                    .top(px(59.))
                    .size(px(26.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(0x566274))
                    .bg(rgb(0x303944))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(16.))
                    .child("→"),
            )
    }
}

fn neighbour(text: &str, incoming: bool, width: f32) -> Div {
    let (head, detail) = text
        .strip_prefix("SET ")
        .map_or((text, if incoming { "Then" } else { "Exec" }), |n| {
            ("SET", n)
        });
    div()
        .w(px(width))
        .h(px(48.))
        .flex_shrink_0()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(0x544953))
        .overflow_hidden()
        .bg(rgb(0x24262a))
        .text_size(px(12.))
        .child(
            div()
                .h(px(22.))
                .text_center()
                .line_height(px(22.))
                .truncate()
                .bg(rgb(if head == "Start" { 0x623b40 } else { 0x48313c }))
                .child(head.to_owned()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .h(px(24.))
                .px_1()
                .text_color(rgb(0xabb6c4))
                .when(!incoming, |d| d.child(glyph(Icon::Run, 0xd9e0ec)))
                .child(div().flex_1().truncate().child(detail.to_owned()))
                .when(incoming, |d| d.child(glyph(Icon::Run, 0xd9e0ec))),
        )
}
fn wire(incoming: bool) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |b, (), w, _| {
            let mut path = PathBuilder::stroke(px(2.));
            for i in 0..=12 {
                let t = i as f32 / 12.;
                let k = t * t * (3. - 2. * t);
                let y = if incoming {
                    34. - 22. * k
                } else {
                    12. + 42. * k
                };
                let pos = b.origin + point(b.size.width * t, px(y));
                if i == 0 {
                    path.move_to(pos)
                } else {
                    path.line_to(pos)
                }
            }
            if let Ok(path) = path.build() {
                w.paint_path(path, rgb(0xabb6c4));
            }
        },
    )
    .h(px(82.))
    .flex_1()
}
fn graph_background() -> Div {
    div()
        .relative()
        .flex()
        .w_full()
        .h(gpui::px(148.))
        .flex_shrink_0()
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(0x41454f))
        .bg(rgb(0x1a1d22))
        .overflow_hidden()
        .child(
            gpui::canvas(
                |_, _, _| (),
                |b, (), w, _| {
                    let mut grid = PathBuilder::stroke(px(1.));
                    for i in (10..f32::from(b.size.width) as usize).step_by(20) {
                        grid.move_to(b.origin + point(px(i as f32), px(0.)));
                        grid.line_to(b.origin + point(px(i as f32), b.size.height));
                    }
                    for i in (10..f32::from(b.size.height) as usize).step_by(20) {
                        grid.move_to(b.origin + point(px(0.), px(i as f32)));
                        grid.line_to(b.origin + point(b.size.width, px(i as f32)));
                    }
                    if let Ok(grid) = grid.build() {
                        w.paint_path(grid, rgb(0x23262d));
                    }
                },
            )
            .absolute()
            .size_full(),
        )
}

pub(in crate::gpui_editor) fn console_graph(
    g: &Graph,
    id: NodeId,
    width: f32,
    tint: u32,
) -> Option<Div> {
    let card = Card::read(g, id)?;
    Some(graph_background().child(mini(&card, width - 2., tint, false, Some(id))))
}

fn mini(c: &Card, side: f32, tint: u32, after: bool, selected: Option<NodeId>) -> Div {
    let adjacent = side >= 300.;
    let small = if selected.is_some() {
        (side * 0.22).min(184.)
    } else {
        (side * 0.17).clamp(50., 78.)
    };
    let main = if adjacent {
        (side * 0.46).min(212.)
    } else {
        (side - 34.).min(212.)
    };
    let hint = format!("{} {}  ·  {}", c.title, c.name, c.value);
    let pin = match c.signal {
        Some(Signal::Bool) => 0xe94a69,
        Some(Signal::Int | Signal::Float) => 0x71dcbe,
        _ => 0x8bbdff,
    };
    let center = div()
        .id(("fix-node", after as usize))
        .flex_shrink_0()
        .w(px(main))
        .h(px(83.))
        .overflow_hidden()
        .rounded(px(6.))
        .bg(rgb(0x28292e))
        .border_1()
        .border_color(rgb(tint))
        .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
        .child(
            div()
                .flex()
                .items_center()
                .h(px(23.))
                .bg(rgb(if c.title == "SET" { 0x503340 } else { 0x34485e }))
                .when(c.input, |d| d.child(glyph(Icon::Run, 0xf3f5fc)))
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_center()
                        .font_weight(FontWeight::BOLD)
                        .child(c.title.clone()),
                )
                .when(c.output, |d| d.child(glyph(Icon::Run, 0xf3f5fc))),
        )
        .child(
            div()
                .flex()
                .items_center()
                .px_1()
                .gap_1()
                .h(px(56.))
                .child(
                    div()
                        .w(px(12.))
                        .text_color(rgb(pin))
                        .child(if c.signal.is_none() {
                            ""
                        } else if c.connected {
                            "●"
                        } else {
                            "○"
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family("Consolas")
                        .text_size(px(14.))
                        .when(!c.name.is_empty(), |d| {
                            d.child(
                                div()
                                    .truncate()
                                    .text_color(rgb(tint))
                                    .font_weight(FontWeight::BOLD)
                                    .child(c.name.clone()),
                            )
                        })
                        .child(
                            div()
                                .truncate()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(rgb(0x4a5059))
                                .bg(rgb(0x191b1f))
                                .px_1()
                                .line_height(px(24.))
                                .child(c.value.clone()),
                        ),
                )
                .child(glyph(if after { Icon::Check } else { Icon::Alert }, tint)),
        );
    let edge = |incoming: bool, name: &Option<String>| {
        let mut d = div().flex().items_start().flex_1().h_full().min_w_0();
        if let Some(name) = name {
            if incoming {
                d = d.child(neighbour(name, true, small));
            }
            d = d.child(wire(incoming));
            if !incoming {
                d = d.child(neighbour(name, false, small).mt(px(20.)));
            }
        }
        d
    };
    div()
        .w(px(side))
        .relative()
        .h_full()
        .flex_shrink_0()
        .pt_2()
        .px(px(if adjacent {
            (side * 0.05).max(16.)
        } else {
            10.
        }))
        .child(
            div()
                .flex()
                .gap_1()
                .items_center()
                .text_color(rgb(tint))
                .font_weight(FontWeight::SEMIBOLD)
                .child(glyph(if after { Icon::Check } else { Icon::Alert }, tint))
                .child(selected.map_or_else(
                    || {
                        if after {
                            "After".to_string()
                        } else {
                            "Before".to_string()
                        }
                    },
                    |id| format!("{} #{}", c.title, id.0),
                )),
        )
        .child(
            div()
                .mt(px(18.))
                .h(px(84.))
                .flex()
                .justify_center()
                .when(adjacent, |d| d.child(edge(true, &c.previous)))
                .child(center)
                .when(adjacent, |d| d.child(edge(false, &c.next))),
        )
}
