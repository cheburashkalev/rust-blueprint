use super::*;
fn color(a: Access) -> u32 {
    match a {
        Access::Read => BLUE,
        Access::Mutation => VIOLET,
        Access::Call => MINT,
        Access::Use => INK,
    }
}
fn symbol(a: Access) -> Icon {
    match a {
        Access::Read => Icon::Read,
        Access::Mutation => Icon::Edit,
        Access::Call => Icon::Function,
        Access::Use => Icon::Link,
    }
}
fn small_label(s: impl Into<String>) -> Div {
    div().text_color(rgb(SUB)).truncate().child(s.into())
}
fn snippet(r: &GraphReference, detail: bool) -> Div {
    let Some(site) = &r.site else {
        return mono("—");
    };
    let range = site.highlight.clone();
    let marks = (!range.is_empty() && site.expression.get(range.clone()).is_some()).then(|| {
        (
            range,
            gpui::HighlightStyle {
                color: Some(rgb(if detail { 0xc1dfff } else { BLUE }).into()),
                background_color: detail.then(|| rgb(0x294765).into()),
                ..Default::default()
            },
        )
    });
    div()
        .font_family("Consolas")
        .truncate()
        .child(gpui::StyledText::new(site.expression.clone()).with_highlights(marks))
}
fn count(n: usize) -> Div {
    div()
        .px_2()
        .rounded(px(5.))
        .text_color(rgb(BLUE))
        .bg(rgb(0x30455e))
        .child(n.to_string())
}
fn sep() -> Div {
    div().h(px(24.)).w(px(1.)).bg(rgb(0x434650))
}
fn mono(s: impl Into<String>) -> Div {
    div().font_family("Consolas").truncate().child(s.into())
}

impl Editor {
    pub(in crate::gpui_editor) fn references_panel(&mut self, cx: &mut Context<Self>) -> Div {
        let size = self.references.size.clone();
        let (width, height) = size.get();
        let wide = width >= SPLIT;
        let short = height < 300.;
        let compact = width < 1800.;
        let state = &mut self.references;
        let search = state
            .filter
            .field("Filter by node, expression or file…", cx);
        let query = search.read(cx).value().trim().to_lowercase();
        if state.search != query {
            state.search = query;
            state.reset();
        }
        let order = state.order();
        let visible = state.positions(&order);
        let position = visible.iter().position(|(i, _)| Some(*i) == state.selected);
        let selected = position.map(|p| visible[p].0);
        let files: BTreeSet<_> = state.results.iter().map(|r| r.file.clone()).collect();
        let functions: BTreeSet<_> = state
            .results
            .iter()
            .map(|r| r.function_name.clone())
            .collect();
        let mut toolbar = row(if short { 42. } else { 54. })
            .px_3()
            .gap(px(if compact { 5. } else { 11. }))
            .bg(rgb(0x25272c))
            .border_b_1()
            .border_color(rgb(EDGE))
            .child(glyph(Icon::Link, BLUE))
            .child(
                div()
                    .text_size(px(if compact { 15. } else { 18. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(WHITE))
                    .child("References"),
            )
            .child(count(state.results.len()));
        if let Some(o) = &state.origin {
            toolbar = toolbar.child(sep()).child(
                mono(o.query.clone())
                    .max_w(px(180.))
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(16.)),
            );
            if !compact
                && matches!(o.target, ContextTarget::Local(_))
                && let Some(ty) = state.results.iter().find(|r| !r.rust_type.is_empty())
            {
                toolbar = toolbar.child(
                    mono(ty.rust_type.clone())
                        .text_color(rgb(MINT))
                        .max_w(px(160.)),
                );
            }
            toolbar = toolbar.child(sep());
        }
        for (i, (access, title)) in [
            (None, "All"),
            (Some(Access::Read), "Reads"),
            (Some(Access::Mutation), "Mutations"),
            (Some(Access::Call), "Calls"),
            (Some(Access::Use), "Uses"),
        ]
        .into_iter()
        .enumerate()
        {
            let n = state
                .results
                .iter()
                .filter(|r| Some(r.access) == access && state.matches(r))
                .count();
            if let Some(a) = access
                && !state.results.iter().any(|r| r.access == a)
            {
                continue;
            }
            toolbar = toolbar.child(
                row(30.)
                    .id(("ref-access", i))
                    .px_2()
                    .gap_1()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(state.access == access, |d| {
                        d.bg(rgb(0x30455d)).text_color(rgb(0xc5e2ff))
                    })
                    .hover(|s| s.bg(rgb(0x374457)))
                    .when_some(access, |d, a| d.child(glyph(symbol(a), color(a))))
                    .child(title)
                    .when_some(access, |d, a| {
                        d.child(mono(n.to_string()).text_color(rgb(color(a))))
                    })
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.references.access = access;
                        e.references.reset();
                        cx.notify();
                    })),
            );
        }
        let file = state.file.clone().unwrap_or("All files".into());
        let function = state.function.clone().unwrap_or("All functions".into());
        let options = |label: &str, set: BTreeSet<String>| {
            std::iter::once((label.to_string(), None))
                .chain(set.into_iter().map(|v| (v.clone(), Some(v))))
                .collect::<Vec<_>>()
        };
        toolbar = toolbar
            .child(sep())
            .child(
                div()
                    .w(px((width * 0.15).clamp(180., 377.)))
                    .flex_shrink_0()
                    .child(search),
            )
            .child(
                self.select_option(
                    "ref-file",
                    &file,
                    options("All files", files),
                    cx,
                    |e, f, _, cx| {
                        e.references.file = f;
                        e.references.reset();
                        cx.notify();
                    },
                )
                .w(px(if compact { 113. } else { 172. }))
                .flex_shrink_0(),
            )
            .child(
                self.select_option(
                    "ref-function",
                    &function,
                    options("All functions", functions),
                    cx,
                    |e, f, _, cx| {
                        e.references.function = f;
                        e.references.reset();
                        cx.notify();
                    },
                )
                .w(px(if compact { 133. } else { 188. }))
                .flex_shrink_0(),
            )
            .child(div().flex_1());
        let s = &self.references;
        if s.origin.is_some() {
            toolbar = toolbar
                .child(
                    btn(
                        "ref-definition",
                        if compact { "" } else { "Go to definition" },
                        Some(Icon::Branch),
                        true,
                    )
                    .tooltip(|_, cx| cx.new(|_| Hint("Go to definition".into())).into())
                    .on_click(cx.listener(|e, _, _, cx| {
                        let result = e.reference_origin(false, cx);
                        e.report(result);
                        cx.notify();
                    })),
                )
                .child(sep());
            if !visible.is_empty() {
                toolbar = toolbar.child(mono(format!(
                    "{} / {}",
                    position.map_or("–".to_string(), |i| (i + 1).to_string()),
                    visible.len()
                )));
                for back in [true, false] {
                    toolbar = toolbar.child(
                        btn(
                            if back { "ref-prev" } else { "ref-next" },
                            if back || compact {
                                ""
                            } else {
                                "Next reference"
                            },
                            Some(if back { Icon::Up } else { Icon::Down }),
                            false,
                        )
                        .tooltip(move |_, cx| {
                            cx.new(|_| {
                                Hint(
                                    if back {
                                        "Previous reference"
                                    } else {
                                        "Next reference"
                                    }
                                    .into(),
                                )
                            })
                            .into()
                        })
                        .on_click(cx.listener(move |e, _, _, cx| {
                            let r = e.step_reference(back);
                            e.report(r);
                            cx.notify();
                        })),
                    );
                }
            }
            if !self.session.analyzer.busy() {
                toolbar = toolbar.child(
                    btn(
                        "ref-refresh",
                        if compact { "" } else { "Refresh" },
                        Some(Icon::Refresh),
                        false,
                    )
                    .tooltip(|_, cx| cx.new(|_| Hint("Refresh references".into())).into())
                    .on_click(cx.listener(|e, _, _, cx| {
                        let r = e.reference_origin(true, cx);
                        e.report(r);
                        cx.notify();
                    })),
                );
            }
        }
        if !self.floating.contains_key(&Pane::References) {
            let zone = self.settings.dock.zone(Pane::References);
            if zone == Zone::Bottom {
                toolbar = toolbar.child(
                    btn("ref-expand", "", Some(Icon::Fit), false)
                        .tooltip(|_, cx| cx.new(|_| Hint("Expand or restore panel".into())).into())
                        .on_click(cx.listener(|e, _, w, cx| {
                            e.settings.bottom_height =
                                e.references.previous_height.take().unwrap_or_else(|| {
                                    e.references.previous_height = Some(e.settings.bottom_height);
                                    theme::drawer_height(
                                        w.viewport_size().height.into(),
                                        true,
                                        f32::MAX,
                                    )
                                });
                            cx.notify();
                        })),
                );
            }
            toolbar = toolbar.child(command(
                cx,
                "ref-close",
                "",
                Some(Icon::Close),
                false,
                Command::Show(zone),
            ));
        }
        let root = div()
            .relative()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(SHEET))
            .text_color(rgb(INK))
            .text_size(px(14.))
            .child(
                gpui::canvas(
                    move |b, w, _| {
                        let new = (f32::from(b.size.width), f32::from(b.size.height));
                        let old = size.replace(new);
                        if (old.0 - new.0).abs() > 0.5 || (old.1 - new.1).abs() > 0.5 {
                            w.request_animation_frame();
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                ScrollArea::new("ref-controls", toolbar)
                    .axis(gpui::Axis::Horizontal)
                    .flex_shrink_0(),
            );
        let iw = if wide {
            (width * 0.375).clamp(484., 1060.)
        } else {
            width.max(380.)
        };
        let table = self.reference_table(&order, if wide { width - iw } else { width }, height, cx);
        let details = self.reference_details(selected, iw, cx);
        if wide {
            root.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(table.flex_1().min_w_0())
                    .child(
                        ScrollArea::new("ref-details", details.h_full())
                            .track(&s.detail)
                            .axis(gpui::Axis::Vertical)
                            .w(px(iw))
                            .h_full()
                            .border_l_1()
                            .border_color(rgb(0x474b54))
                            .bg(rgb(0x222429)),
                    ),
            )
        } else {
            let stack = div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    table
                        .h(px((height - 54.).clamp(160., 390.)))
                        .flex_shrink_0(),
                )
                .when(selected.is_some(), |d| d.child(details.flex_shrink_0()));
            root.child(
                ScrollArea::new("ref-stack", stack)
                    .track(&s.stack)
                    .min_h_0()
                    .flex_1(),
            )
        }
    }
    fn reference_table(
        &self,
        order: &[usize],
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let s = &self.references;
        let dense = width < 1240. || height < 330.;
        let w = width.max(920.) - 40.;
        let columns = [
            (
                Column::Location,
                "LOCATION",
                if dense { 139. } else { w * 0.121 },
            ),
            (
                Column::Access,
                "ACCESS",
                if dense { 110. } else { w * 0.109 },
            ),
            (
                Column::Node,
                "GRAPH NODE",
                if dense { 161. } else { w * 0.161 },
            ),
            (
                Column::Consumer,
                "CONNECTED TO",
                if dense { 169. } else { w * 0.165 },
            ),
            (
                Column::Section,
                "GRAPH SECTION",
                if dense { 148. } else { w * 0.186 },
            ),
            (Column::Expression, "EXPRESSION", 0.),
        ];
        let mut header = row(if dense { 29. } else { 34. })
            .pl(px(22.))
            .bg(rgb(0x1c1e22))
            .text_color(rgb(SUB))
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(if dense { 11. } else { 12. }));
        for (c, title, cw) in columns {
            let active = c == s.sort;
            header = header.child(
                row(26.)
                    .id(format!("ref-sort-{title}"))
                    .cursor_pointer()
                    .gap_1()
                    .when(cw > 0., |d| d.w(px(cw)))
                    .when(cw == 0., |d| d.flex_1())
                    .when(active, |d| d.text_color(rgb(BLUE)))
                    .hover(|s| s.text_color(rgb(WHITE)))
                    .child(title)
                    .child(if !active {
                        "↕"
                    } else if s.descending {
                        "↓"
                    } else {
                        "↑"
                    })
                    .on_click(cx.listener(move |e, _, _, cx| {
                        let p = &mut e.references;
                        p.descending = p.sort == c && !p.descending;
                        p.sort = c;
                        p.scroll.set_offset(Default::default());
                        cx.notify();
                    })),
            );
        }
        let mut list = div().size_full().flex().flex_col();
        if order.is_empty() {
            let msg = if s.origin.is_none() {
                "Choose Find references from a symbol menu."
            } else if !s.results.is_empty() {
                "No references match these filters."
            } else if self.session.analyzer.busy() {
                "Searching graph nodes…"
            } else if self.session.analyzer.phase == checks::Phase::Failed {
                "Reference search failed. Refresh to try again."
            } else {
                "No graph node references found."
            };
            list = list.child(div().p_4().text_color(rgb(SUB)).child(msg));
        }
        let mut end = 0;
        for (pos, &index) in order.iter().enumerate() {
            let r = &s.results[index];
            if !s.flat && pos == end {
                let file = r.file.clone();
                end = pos
                    + order[pos..]
                        .iter()
                        .take_while(|&&i| s.results[i].file == file)
                        .count();
                let single = order[pos..end]
                    .iter()
                    .all(|&i| s.results[i].function == r.function);
                list = list.child(
                    row(if dense { 29. } else { 33. })
                        .id(("ref-file-group", pos))
                        .gap_2()
                        .px_4()
                        .cursor_pointer()
                        .bg(rgb(0x292c32))
                        .hover(|d| d.bg(rgb(0x323744)))
                        .child(glyph(
                            if s.visible(index) {
                                Icon::Down
                            } else {
                                Icon::Right
                            },
                            SUB,
                        ))
                        .child(glyph(Icon::File, BLUE))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(file.clone()),
                        )
                        .when(single, |d| {
                            d.child(glyph(Icon::Right, SUB))
                                .child(glyph(Icon::Function, BLUE))
                                .child(mono(r.function_name.clone()))
                        })
                        .child(count(end - pos))
                        .on_click(cx.listener(move |e, _, _, cx| {
                            if !e.references.collapsed.remove(&file) {
                                e.references.collapsed.insert(file.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            if !s.visible(index) {
                continue;
            }
            let active = s.selected == Some(index);
            let (dest, pin) = consumer(r);
            let hint = format!(
                "{} · {} · {} #{}\n{}\n{}",
                r.file,
                r.function_name,
                r.label,
                r.node.0,
                r.section,
                expression(r)
            );
            let consumers = r.connections.len();
            let line = row(if dense { 32. } else { 39. })
                .id(("ref-row", index))
                .relative()
                .cursor_pointer()
                .pl(px(22.))
                .pr_2()
                .text_size(px(if dense { 13. } else { 15. }))
                .border_b_1()
                .border_color(rgb(0x32353d))
                .when(active, |d| {
                    d.bg(rgb(0x2a4058)).text_color(rgb(WHITE)).child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .h_full()
                            .w(px(3.))
                            .bg(rgb(BLUE)),
                    )
                })
                .hover(|d| d.bg(rgb(0x304254)))
                .child(
                    cell(columns[0].2, location(r))
                        .font_family("Consolas")
                        .text_color(rgb(if active { 0xb2d8ff } else { 0xc6cddb })),
                )
                .child(
                    row(24.)
                        .w(px(columns[1].2))
                        .gap_1()
                        .text_color(rgb(color(r.access)))
                        .child(glyph(symbol(r.access), color(r.access)))
                        .child(r.access.label()),
                )
                .child(
                    row(24.)
                        .w(px(columns[2].2))
                        .pr_2()
                        .gap_2()
                        .child(mono(r.label.clone()))
                        .child(
                            mono(format!("#{}", r.node.0))
                                .flex_shrink_0()
                                .text_color(rgb(if active { BLUE } else { SUB })),
                        )
                        .child(div().flex_1())
                        .when(!dense && !dest.is_empty(), |d| d.child("→")),
                )
                .child(
                    row(24.)
                        .w(px(columns[3].2))
                        .pr_2()
                        .gap_1()
                        .child(div().truncate().child(if dest.is_empty() {
                            "—".into()
                        } else {
                            dest.to_owned()
                        }))
                        .when(!pin.is_empty(), |d| {
                            d.child(div().text_color(rgb(MINT)).child("•"))
                                .child(mono(pin).text_color(rgb(SUB)))
                        })
                        .when(consumers > 1, |d| {
                            d.child(small_label(format!("+{}", consumers - 1)))
                        }),
                )
                .child(cell(
                    columns[4].2,
                    if r.section.is_empty() {
                        &r.function_name
                    } else {
                        &r.section
                    },
                ))
                .child(snippet(r, false).flex_1().text_color(rgb(if active {
                    0xc5e2ff
                } else {
                    INK
                })))
                .when(active, |d| d.child(glyph(Icon::Target, BLUE)))
                .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                .on_click(cx.listener(move |e, _, w, cx| {
                    e.dispatch(Command::GraphReference(index), w, cx)
                }));
            list = list.child(line);
        }
        let files = order
            .iter()
            .map(|&i| &s.results[i].file)
            .collect::<BTreeSet<_>>()
            .len();
        let functions = order
            .iter()
            .map(|&i| (&s.results[i].file, s.results[i].function))
            .collect::<BTreeSet<_>>()
            .len();
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        let footer = row(if dense { 32. } else { 37. })
            .border_t_1()
            .border_color(rgb(EDGE))
            .px_3()
            .gap_3()
            .child(format!(
                "{} in {}",
                plural(order.len(), "reference"),
                plural(files, "file")
            ))
            .child(sep())
            .child(small_label(plural(functions, "function")))
            .child(div().flex_1())
            .child(
                btn("ref-group", "Group by file", Some(Icon::Library), !s.flat).on_click(
                    cx.listener(|e, _, _, cx| {
                        e.references.flat = !e.references.flat;
                        e.references.reset();
                        cx.notify();
                    }),
                ),
            );
        let table = div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .child(header)
            .child(
                ScrollArea::new("ref-list", list)
                    .track(&s.scroll)
                    .axis(gpui::Axis::Vertical)
                    .flex_1()
                    .min_h_0(),
            )
            .when(height > 175., |d| d.child(footer));
        if width < 920. {
            div().min_h_0().child(
                ScrollArea::new("ref-columns", table.w(px(920.)))
                    .axis(gpui::Axis::Horizontal)
                    .size_full(),
            )
        } else {
            table
        }
    }

    fn reference_details(&self, index: Option<usize>, width: f32, cx: &mut Context<Self>) -> Div {
        let compact = width < 760.;
        let inset = if compact { 12. } else { 24. };
        let mut body = div()
            .w(px(width))
            .px(px(inset))
            .pt(px(14.))
            .pb_3()
            .flex()
            .flex_col()
            .gap(px(11.))
            .bg(rgb(0x222429));
        let Some(i) = index else {
            return body
                .child(
                    row(32.).gap_2().child(glyph(Icon::Link, BLUE)).child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child("Reference details"),
                    ),
                )
                .child(small_label(
                    "Select a reference to inspect its connections and source.",
                ));
        };
        let r = &self.references.results[i];
        let a = r.access;
        let mut head = row(32.)
            .gap_2()
            .child(glyph(Icon::Link, BLUE))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(if compact { 15. } else { 18. }))
                    .text_color(rgb(WHITE))
                    .child(r.label.clone()),
            )
            .child(
                mono(format!("#{}", r.node.0))
                    .flex_shrink_0()
                    .text_color(rgb(BLUE)),
            )
            .when(!compact, |d| {
                d.child(sep())
                    .child(glyph(symbol(a), color(a)))
                    .child(div().text_color(rgb(color(a))).child(a.label()))
            })
            .child(div().flex_1());
        if r.site.is_some() {
            head = head.child(
                btn(
                    "ref-source",
                    if compact { "" } else { "Open source" },
                    Some(Icon::File),
                    false,
                )
                .tooltip(|_, cx| cx.new(|_| Hint("Open source".into())).into())
                .on_click(cx.listener(move |e, _, _, cx| {
                    let r = e.reference_source(i);
                    e.report(r);
                    cx.notify();
                })),
            );
        }
        head = head.child(
            row(32.)
                .id("ref-focus")
                .gap_1()
                .px_3()
                .cursor_pointer()
                .rounded(px(5.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(0x132538))
                .bg(rgb(0x98c8ff))
                .hover(|s| s.bg(rgb(0xbad9ff)))
                .child(glyph(Icon::Target, 0x132538))
                .child("Focus node")
                .on_click(
                    cx.listener(move |e, _, w, cx| e.dispatch(Command::GraphReference(i), w, cx)),
                ),
        );
        let meta = row(20.)
            .gap_2()
            .child(glyph(Icon::File, SUB))
            .child(
                mono(r.site.as_ref().map_or_else(
                    || r.file.clone(),
                    |s| format!("{}:{}:{}", r.file, s.line, s.column),
                ))
                .text_color(rgb(0xb6ccea)),
            )
            .child(glyph(Icon::Right, SUB))
            .child(glyph(Icon::Function, BLUE))
            .child(mono(r.function_name.clone()))
            .when(!r.section.is_empty(), |d| {
                d.child(glyph(Icon::Right, SUB))
                    .child(small_label(r.section.clone()))
            });
        body = body.child(head).child(meta);
        if r.connections.len() > 1 {
            let options: Vec<_> = r
                .connections
                .iter()
                .enumerate()
                .map(|(j, c)| (format!("{} #{} · {}", c.label, c.target.0, c.pin), j))
                .collect();
            let title = options[self.references.connection].0.clone();
            body = body.child(self.select_option(
                "ref-consumer",
                &title,
                options,
                cx,
                |e, j, _, cx| {
                    e.references.connection = j;
                    cx.notify();
                },
            ));
        }
        if let Some(c) = r.connections.get(self.references.connection) {
            body = body.child(preview::diagram(c, width - 2. * inset - 10.));
        } else {
            body = body.child(preview::standalone(r));
        }
        if let Some(s) = &r.site {
            let text = s.expression.clone();
            body = body.child(
                row(46.)
                    .px_3()
                    .gap_3()
                    .rounded(px(6.))
                    .bg(rgb(0x1b1d21))
                    .border_1()
                    .border_color(rgb(0x3c414a))
                    .child(mono(s.line.to_string()).text_color(rgb(SUB)))
                    .child(sep())
                    .child(
                        snippet(r, true)
                            .flex_1()
                            .text_size(px(if compact { 14. } else { 16. })),
                    )
                    .child(small_label("Rust"))
                    .id("ref-source-line")
                    .tooltip(move |_, cx| cx.new(|_| Hint(text.clone())).into()),
            );
        }
        body
    }
}
