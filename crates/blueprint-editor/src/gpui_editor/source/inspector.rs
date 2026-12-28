use super::*;
use crate::graph::{Graph, Signal};
use gpui::{PathBuilder, point};
fn mono(text: impl Into<String>, tint: u32) -> Div {
    div()
        .font_family("Consolas")
        .text_color(rgb(tint))
        .truncate()
        .child(text.into())
}
fn port(connected: bool) -> Div {
    div()
        .size(px(9.))
        .rounded_full()
        .flex_shrink_0()
        .bg(rgb(if connected { MINT } else { 0x24262b }))
        .border_1()
        .border_color(rgb(MINT))
}
fn node(title: String, id: NodeId, w: f32, selected: bool, compact: bool) -> Div {
    div()
        .w(px(w))
        .h(px(94.))
        .overflow_hidden()
        .rounded(px(7.))
        .bg(rgb(0x26292f))
        .border_1()
        .border_color(rgb(if selected { BLUE } else { 0x4a505b }))
        .child(
            row(26.)
                .px_2()
                .gap_1()
                .bg(rgb(if selected { 0x305842 } else { 0x394953 }))
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .when(!compact, |d| {
                    d.child(mono(format!("#{}", id.0), 0xc7d8e5).text_size(px(12.)))
                }),
        )
}
fn diagram(map: &Mapping, g: &Graph, w: f32) -> Div {
    let compact = w < 660.;
    let h = if compact { 126. } else { 151. };
    let mid = (w * 0.34).min(264.);
    let side = (w * 0.216).min(178.);
    let margin = ((w - mid - 2. * side) * 0.19).max(8.);
    let center = (w - mid) / 2.;
    let other = w - margin - side;
    let top = (h - 94.) / 2.;
    let left = map.pins.iter().find(|p| !p.output && p.peer.is_some());
    let right = map.pins.iter().find(|p| p.output && p.peer.is_some());
    let incoming = left.is_some();
    let outgoing = right.is_some();
    let mut view = div()
        .relative()
        .w(px(w))
        .h(px(h))
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(0x41454f))
        .bg(rgb(0x191d23))
        .text_size(px(if compact { 13. } else { 14. }))
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let pt = |x, y| bounds.origin + point(px(x), px(y));
                    let mut grid = PathBuilder::stroke(px(0.8));
                    for i in (10..w as usize).step_by(20) {
                        grid.move_to(pt(i as f32, 0.));
                        grid.line_to(pt(i as f32, h));
                    }
                    for i in (10..h as usize).step_by(20) {
                        grid.move_to(pt(0., i as f32));
                        grid.line_to(pt(w, i as f32));
                    }
                    if let Ok(path) = grid.build() {
                        window.paint_path(path, rgb(0x252a31));
                    }
                    for (visible, a, b) in [
                        (incoming, margin + side, center),
                        (outgoing, center + mid, other),
                    ] {
                        if !visible {
                            continue;
                        }
                        let mut wire = PathBuilder::stroke(px(2.5));
                        wire.move_to(pt(a, top + 42.));
                        wire.line_to(pt(b, top + 42.));
                        if let Ok(path) = wire.build() {
                            window.paint_path(path, rgb(MINT));
                        }
                    }
                },
            )
            .absolute()
            .size_full(),
        );
    let mut main = node(map.title.clone(), map.id, mid, true, compact)
        .absolute()
        .top(px(top))
        .left(px(center));
    let first = left.or_else(|| map.pins.iter().find(|p| !p.output));
    main = main.child(
        row(31.)
            .px_2()
            .gap_1()
            .when_some(first, |d, p| d.child(mono(p.name.clone(), INK)))
            .child(div().flex_1())
            .child(mono(map.ty.clone(), MINT)),
    );
    if let Some(input) = map
        .pins
        .iter()
        .find(|r| !r.output && !first.is_some_and(|p| std::ptr::eq(*r, p)))
    {
        main = main.child(
            row(31.)
                .px_2()
                .gap_1()
                .child(mono(input.name.clone(), INK))
                .child(
                    mono(
                        input.value.clone(),
                        if input.peer.is_some() { MINT } else { AMBER },
                    )
                    .px_1()
                    .bg(rgb(0x191c20))
                    .rounded(px(4.))
                    .flex_1(),
                ),
        );
    } else if let Some(value) = first
        .filter(|r| r.peer.is_none())
        .map(|r| r.value.as_str())
        .or_else(|| g.nodes.get(&map.id).map(|n| n.value.as_str()))
    {
        main = main.child(row(31.).px_2().child(mono(value, AMBER)));
    }
    view = view.child(main);
    if let Some(p) = left
        && let Some(id) = p.peer
        && let Some(n) = g.nodes.get(&id)
    {
        let title = n.display_name().into_owned();
        let ty = p
            .peer_slot
            .and_then(|slot| n.pin_declared_type(slot, true))
            .unwrap_or_default();
        view = view.child(
            node(
                if compact && title.starts_with("Get · ") {
                    "Get".into()
                } else {
                    title
                },
                id,
                side,
                false,
                compact,
            )
            .absolute()
            .left(px(margin))
            .top(px(top))
            .h(px(68.))
            .child(row(31.).px_2().justify_end().child(mono(
                if compact || ty.is_empty() {
                    &p.value
                } else {
                    ty
                },
                MINT,
            ))),
        );
        for x in [margin + side, center] {
            view = view.child(port(true).absolute().top(px(top + 38.)).left(px(x - 4.5)));
        }
    }
    if let Some(p) = right
        && let Some(id) = p.peer
        && let Some(n) = g.nodes.get(&id)
    {
        let mut consumer = node(n.display_name().into_owned(), id, side, false, compact)
            .absolute()
            .left(px(other))
            .top(px(top));
        let pin_name = p
            .peer_slot
            .and_then(|slot| n.pin(slot, false))
            .map(|(name, _)| name)
            .unwrap_or("");
        consumer = consumer.child(
            row(31.)
                .px_2()
                .gap_1()
                .child(mono(pin_name, INK))
                .child(div().flex_1())
                .child(mono(p.value.clone(), MINT)),
        );
        if let Some((name, val)) = (0..n.pin_count(false)).find_map(|slot| {
            let (name, kind) = n.pin(slot, false)?;
            if kind == Signal::Flow || Some(slot) == p.peer_slot {
                return None;
            }
            let value = g
                .links
                .iter()
                .find(|l| l.to.node == id && l.to.slot == slot)
                .and_then(|l| g.nodes.get(&l.from.node))
                .map(|n| {
                    if n.value.is_empty() {
                        n.name()
                    } else {
                        &n.value
                    }
                })
                .or_else(|| n.default_at(slot))?;
            Some((name, value))
        }) {
            consumer = consumer.child(
                row(31.)
                    .px_2()
                    .gap_1()
                    .child(mono(name, SUB))
                    .child(div().flex_1())
                    .child(mono(val, INK)),
            );
        }
        view = view.child(consumer);
        for x in [center + mid, other] {
            view = view.child(port(true).absolute().top(px(top + 38.)).left(px(x - 4.5)));
        }
    }
    view
}

impl Editor {
    pub(super) fn source_inspector(
        &self,
        map: Option<&Mapping>,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let compact = width < 730.;
        let inset = if compact { 12. } else { 23. };
        let w = (width - 2. * inset - 10.).max(380.);
        let mut body = div()
            .size_full()
            .min_w(px(w + inset * 2.))
            .px(px(inset))
            .pt_3()
            .pb_2()
            .flex()
            .flex_col()
            .gap(px(10.));
        let Some(m) = map else {
            return body
                .child(
                    row(30.)
                        .gap_2()
                        .child(glyph(Icon::Graph, BLUE))
                        .child("Node details"),
                )
                .child(
                    div().text_color(rgb(SUB)).child(
                        "Select a node on the graph or click a mapped expression in Source.",
                    ),
                );
        };
        let id = m.id;
        let header = row(33.)
            .gap_2()
            .child(glyph(
                if m.call { Icon::Function } else { Icon::Graph },
                MINT,
            ))
            .child(
                mono(m.title.clone(), WHITE)
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(if compact { 16. } else { 18. })),
            )
            .child(mono(format!("#{}", id.0), BLUE).flex_shrink_0())
            .when(!compact, |d| d.child(mono(m.ty.clone(), MINT)))
            .child(div().flex_1())
            .when(m.call, |d| {
                d.child(
                    btn(
                        "source-definition",
                        if compact { "" } else { "Go to definition" },
                        Some(Icon::Function),
                        false,
                    )
                    .tooltip(|_, cx| cx.new(|_| Hint("Go to definition".into())).into())
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.canvas_definition(id, cx);
                        cx.notify();
                    })),
                )
            })
            .child(
                row(32.)
                    .id("source-focus")
                    .gap_1()
                    .px_2()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .bg(rgb(0x98c8ff))
                    .text_color(rgb(0x132538))
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|s| s.bg(rgb(0xbad9ff)))
                    .child(glyph(Icon::Target, 0x132538))
                    .child("Focus node")
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.pick_source_node(id);
                        e.source_panel_state.show_narrow_inspector = false;
                        cx.notify();
                    })),
            );
        body = body
            .child(header)
            .child(diagram(m, self.session.graph(), w));
        if m.span.is_none() {
            body = body.child(
                div()
                    .text_color(rgb(SUB))
                    .child("No mapped source range for this node."),
            );
        }
        if m.pins.is_empty() {
            return body.child(div().text_color(rgb(SUB)).child("No data pins."));
        }
        let state = &self.source_panel_state;
        let widths = [w * 0.224, w * 0.30, w * 0.322, w * 0.154];
        let mut table = div().w(px(w)).flex().flex_col().flex_shrink_0();
        let mut head = row(28.)
            .border_b_1()
            .border_color(rgb(EDGE))
            .text_color(rgb(SUB))
            .text_size(px(if compact { 11. } else { 12. }))
            .font_weight(FontWeight::SEMIBOLD);
        for (i, (col, title)) in [
            (PinSort::Name, "PIN"),
            (PinSort::Value, "VALUE / TYPE"),
            (PinSort::Connection, "CONNECTION"),
            (PinSort::Line, "LINE"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = state.sort == col;
            head = head.child(
                row(26.)
                    .id(("source-pin-sort", i))
                    .w(px(widths[i]))
                    .gap_1()
                    .cursor_pointer()
                    .hover(|d| d.text_color(rgb(WHITE)))
                    .when(active, |d| d.text_color(rgb(BLUE)))
                    .child(title)
                    .child(if !active {
                        "↕"
                    } else if state.descending {
                        "↓"
                    } else {
                        "↑"
                    })
                    .on_click(cx.listener(move |e, _, _, cx| {
                        let st = &mut e.source_panel_state;
                        st.descending = st.sort == col && !st.descending;
                        st.sort = col;
                        cx.notify();
                    })),
            );
        }
        table = table.child(head);
        for (i, p) in m.sorted(state.sort, state.descending).iter().enumerate() {
            let hint = format!("{} · {} · {}", p.name, p.value, p.connection);
            let target = p.range.clone();
            let peer = p.peer;
            let active = target.is_some()
                && self
                    .source_view
                    .as_ref()
                    .is_some_and(|v| v.display.mark == target);
            let item = row(if compact { 32. } else { 38. })
                .id(("source-pin", i))
                .border_b_1()
                .border_color(rgb(EDGE))
                .when(active, |d| d.bg(rgb(0x2a4058)))
                .hover(|s| s.bg(rgb(0x303947)))
                .child(
                    row(24.)
                        .w(px(widths[0]))
                        .gap_1()
                        .pr_1()
                        .when(p.output, |d| d.child(glyph(Icon::Run, MINT)))
                        .when(!p.output, |d| d.child(port(peer.is_some())))
                        .child(mono(p.name.clone(), WHITE)),
                )
                .child(
                    cell(widths[1], p.value.clone())
                        .font_family("Consolas")
                        .text_color(rgb(if peer.is_some() { MINT } else { AMBER })),
                )
                .child(cell(widths[2], p.connection.clone()))
                .child(mono(p.line.map_or("—".into(), |l| (l + 1).to_string()), BLUE).flex_1())
                .when(peer.is_some() || target.is_some(), |d| {
                    d.cursor_pointer()
                        .child(glyph(Icon::Right, SUB))
                        .on_click(cx.listener(move |e, _, _, cx| {
                            if let Some(r) = target.clone() {
                                e.source_reveal(r);
                            } else if let Some(id) = peer {
                                e.pick_source_node(id);
                            }
                            e.source_panel_state.show_narrow_inspector = false;
                            cx.notify();
                        }))
                })
                .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into());
            table = table.child(item);
        }
        body.child(table)
    }
}
