use super::*;
use crate::gpui_editor::scroll::ScrollArea;
fn control(
    id: &'static str,
    title: &'static str,
    ic: Icon,
    on: bool,
    short: bool,
) -> gpui::Stateful<Div> {
    btn(id, if short { "" } else { title }, Some(ic), on)
        .tooltip(move |_, cx| cx.new(|_| Hint(title.into())).into())
}
fn divider() -> Div {
    div().w(px(1.)).h(px(24.)).bg(rgb(EDGE))
}
impl Editor {
    fn source_tools(&mut self, width: f32, cx: &mut Context<Self>) -> Div {
        let compact = width < 1800.;
        let tiny = width < 1100.;
        let field = self.source_panel_state.filter.field("Find in source…", cx);
        let goto = self.source_panel_state.goto;
        let edit = if goto {
            self.source_panel_state.line_input.field("Line number", cx)
        } else {
            field
        };
        let v = self.displayed_source().unwrap();
        let mut bar = row(if compact { 48. } else { 54. })
            .px_3()
            .gap(px(if compact { 5. } else { 10. }))
            .bg(rgb(0x25272c))
            .border_b_1()
            .border_color(rgb(EDGE))
            .child(glyph(Icon::Code, BLUE))
            .child(
                div()
                    .text_size(px(if compact { 16. } else { 18. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(WHITE))
                    .child("Source"),
            );
        if self.problem.showing {
            bar = bar
                .child(
                    btn("source-problems", "Problems", Some(Icon::Back), true).on_click(
                        cx.listener(|e, _, _, cx| {
                            e.problem.showing = false;
                            e.show_tab(super::super::Tab::Problems);
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    div()
                        .max_w(px(340.))
                        .truncate()
                        .child(self.problem.caption.clone()),
                );
        } else if let Some(doc) = &self.session.document {
            let file = doc
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            bar = bar
                .child(divider())
                .child(glyph(Icon::File, BLUE))
                .child(div().truncate().max_w(px(172.)).child(file));
            if let Some(function) = doc.functions.items.get(self.session.function)
                && !tiny
            {
                let options = doc
                    .functions
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.has_body())
                    .map(|(i, f)| (f.name.clone(), i))
                    .collect();
                bar = bar
                    .child(glyph(Icon::Right, SUB))
                    .child(glyph(Icon::Function, BLUE))
                    .child(
                        self.select_option(
                            "source-function",
                            &function.name,
                            options,
                            cx,
                            |e, i, _, cx| {
                                let path = e.source_identity();
                                let result = e.open_source(&path, Some(i));
                                if e.session.function == i {
                                    e.show_tab(super::super::Tab::Source);
                                    e.prepare_source_view();
                                    if let Some(f) = e
                                        .session
                                        .document
                                        .as_ref()
                                        .and_then(|d| d.functions.items.get(i))
                                    {
                                        e.source_reveal(
                                            f.name_offset..f.name_offset + f.name.len(),
                                        );
                                    }
                                }
                                e.report(result);
                                cx.notify();
                            },
                        )
                        .w(px(if compact { 132. } else { 178. }))
                        .flex_shrink_0(),
                    );
            }
        }
        if !tiny {
            bar = bar
                .child(glyph(Icon::Lock, SUB))
                .when(!compact, |d| d.child("Read-only"));
        }
        bar = bar.child(
            div()
                .w(px((width * 0.18).clamp(184., 404.)))
                .flex_shrink_0()
                .on_key_down(cx.listener(|e, ev: &gpui::KeyDownEvent, w, cx| {
                    match ev.keystroke.key.as_str() {
                        "enter" if e.source_panel_state.goto => e.submit_line(w, cx),
                        "enter" => e.step_match(ev.keystroke.modifiers.shift),
                        "escape" => {
                            if e.source_panel_state.goto {
                                e.source_panel_state.goto = false;
                            } else {
                                e.source_panel_state
                                    .filter
                                    .field("Find in source…", cx)
                                    .update(cx, |f, cx| f.set_value("", cx));
                            }
                            w.focus(&e.focus, cx);
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(edit),
        );
        if goto {
            bar = bar
                .child(
                    btn("source-go", "Go", None, true)
                        .on_click(cx.listener(|e, _, w, cx| e.submit_line(w, cx))),
                )
                .child(
                    btn("source-cancel", "", Some(Icon::Close), false).on_click(cx.listener(
                        |e, _, w, cx| {
                            e.source_panel_state.goto = false;
                            w.focus(&e.focus, cx);
                            cx.notify();
                        },
                    )),
                );
        } else if !v.display.query.is_empty() {
            let n = v.display.hits.len();
            bar = bar.child(format!(
                "{}/{}",
                if n == 0 { 0 } else { v.display.hit + 1 },
                n
            ));
            for back in [true, false] {
                bar = bar.child(
                    control(
                        if back { "prev-match" } else { "next-match" },
                        if back { "Previous match" } else { "Next match" },
                        if back { Icon::Up } else { Icon::Down },
                        false,
                        true,
                    )
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.step_match(back);
                        cx.notify();
                    })),
                );
            }
            bar = bar.child(
                btn("clear-source-query", "", Some(Icon::Close), false).on_click(cx.listener(
                    |e, _, _, cx| {
                        e.source_panel_state
                            .filter
                            .field("Find in source…", cx)
                            .update(cx, |f, cx| f.set_value("", cx));
                        cx.notify();
                    },
                )),
            );
        }
        bar = bar
            .child(
                control(
                    "source-select-line",
                    "Go to line",
                    Icon::Target,
                    goto,
                    compact,
                )
                .on_click(cx.listener(|e, _, w, cx| e.focus_source_search(true, w, cx))),
            )
            .child(
                control(
                    "source-wrap",
                    "Wrap lines",
                    Icon::Wrap,
                    self.source_panel_state.wrap,
                    compact,
                )
                .on_click(cx.listener(|e, _, _, cx| {
                    e.source_panel_state.wrap ^= true;
                    cx.notify();
                })),
            )
            .child(
                control("source-copy", "Copy source", Icon::Copy, false, compact).on_click(
                    cx.listener(|e, _, _, cx| {
                        if let Some(v) = e.displayed_source() {
                            cx.write_to_clipboard(ClipboardItem::new_string(v.text.clone()));
                            e.set_status("Source copied".into());
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(div().flex_1());
        if !self.problem.showing {
            bar = bar.child(
                control(
                    "source-follow",
                    "Follow graph",
                    Icon::Link,
                    !self.source_panel_state.paused,
                    tiny,
                )
                .on_click(cx.listener(|e, _, _, cx| {
                    e.source_panel_state.paused ^= true;
                    if let Some(v) = &mut e.source_view {
                        v.display.followed = None;
                    }
                    cx.notify();
                })),
            );
            if let Some(r) = self.selected.and_then(|id| v.span(id)) {
                bar = bar.child(
                    div()
                        .font_family("Consolas")
                        .text_color(rgb(BLUE))
                        .child(v.lines_label(&r)),
                );
            }
            for back in [true, false] {
                bar = bar.child(
                    control(
                        if back { "source-prev" } else { "source-next" },
                        if back { "Previous node" } else { "Next node" },
                        if back { Icon::Up } else { Icon::Down },
                        false,
                        compact || back,
                    )
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.source_step(back);
                        cx.notify();
                    })),
                );
            }
            if width >= 1640. {
                bar = bar.child(
                    control(
                        "source-sections",
                        "Graph sections",
                        Icon::Library,
                        !self.source_panel_state.sections_hidden,
                        true,
                    )
                    .on_click(cx.listener(|e, _, _, cx| {
                        e.source_panel_state.sections_hidden ^= true;
                        cx.notify();
                    })),
                );
            }
            bar = bar.child(
                control(
                    "source-inspector",
                    "Node details",
                    Icon::Graph,
                    if tiny {
                        self.source_panel_state.show_narrow_inspector
                    } else {
                        !self.source_panel_state.hide_inspector
                    },
                    true,
                )
                .on_click(cx.listener(move |e, _, _, cx| {
                    if tiny {
                        e.source_panel_state.show_narrow_inspector ^= true;
                    } else {
                        e.source_panel_state.hide_inspector ^= true;
                    }
                    cx.notify();
                })),
            );
        }
        if !self.floating.contains_key(&Pane::Source) {
            let zone = self.settings.dock.zone(Pane::Source);
            if zone == Zone::Bottom {
                bar = bar.child(
                    control(
                        "source-fit",
                        "Expand or restore panel",
                        Icon::Fit,
                        false,
                        true,
                    )
                    .on_click(cx.listener(|e, _, w, cx| {
                        e.settings.bottom_height = e
                            .source_panel_state
                            .previous_height
                            .take()
                            .unwrap_or_else(|| {
                                e.source_panel_state.previous_height =
                                    Some(e.settings.bottom_height);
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
            bar = bar.child(command(
                cx,
                "source-close",
                "",
                Some(Icon::Close),
                false,
                Command::Show(zone),
            ));
        }
        bar
    }

    fn source_sections(&self, w: f32, cx: &mut Context<Self>) -> Div {
        let view = self.displayed_source().unwrap();
        let sections = view.sections(self.session.graph());
        let active = self
            .selected
            .and_then(|id| view.span(id))
            .map(|r| r.start)
            .or(view.display.cursor)
            .map(|at| view.line_of(at));
        let chosen = active.and_then(|i| sections.iter().rposition(|(_, l, _)| *l <= i));
        let mut list = div().size_full().flex().flex_col().px_2();
        for (index, (title, ln, tint)) in sections.iter().enumerate() {
            let line = *ln;
            let color = rgb(*tint);
            let active = chosen == Some(index);
            list = list.child(
                row(30.)
                    .id(("source-section", index))
                    .cursor_pointer()
                    .rounded(px(5.))
                    .gap_2()
                    .px_2()
                    .when(active, |d| {
                        d.bg(rgb(0x2c425b)).border_l_2().border_color(rgb(BLUE))
                    })
                    .hover(|s| s.bg(rgb(0x344253)))
                    .child(div().size(px(9.)).rounded_full().bg(color).flex_shrink_0())
                    .child(div().truncate().flex_1().child(title.clone()))
                    .child(
                        div()
                            .font_family("Consolas")
                            .text_color(rgb(if active { BLUE } else { SUB }))
                            .child((line + 1).to_string()),
                    )
                    .on_click(cx.listener(move |e, _, _, cx| {
                        let node = e.source_view.as_ref().and_then(|v| {
                            v.spans
                                .entries()
                                .filter(|(r, _)| v.line_of(r.start) == line)
                                .min_by_key(|(r, _)| r.start)
                                .map(|(_, id)| id)
                        });
                        if let Some(id) = node {
                            e.pick_source_node(id);
                        }
                        e.source_line(line);
                        cx.notify();
                    })),
            );
        }
        div()
            .w(px(w))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(0x222429))
            .border_r_1()
            .border_color(rgb(EDGE))
            .child(
                row(39.)
                    .gap_2()
                    .px_3()
                    .border_b_1()
                    .border_color(rgb(EDGE))
                    .child(glyph(Icon::Library, BLUE))
                    .child("Graph sections")
                    .child(sections.len().to_string())
                    .child(div().flex_1())
                    .child("LINE"),
            )
            .child(
                ScrollArea::new("source-frame-list", list)
                    .track(&self.source_panel_state.sections_scroll)
                    .flex_1()
                    .min_h_0()
                    .axis(gpui::Axis::Vertical),
            )
    }

    pub(in crate::gpui_editor) fn source_panel(&mut self, cx: &mut Context<Self>) -> Div {
        self.prepare_source_view();
        self.request_source_colors(cx);
        let size = self.source_panel_state.size.clone();
        let (width, height) = size.get();
        let width = width.max(240.);
        let diagnostic = self.problem.showing;
        let query = self
            .source_panel_state
            .filter
            .field("Find in source…", cx)
            .read(cx)
            .value()
            .to_owned();
        let sections = width >= 1640.
            && !diagnostic
            && !self.source_panel_state.sections_hidden
            && !self.session.graph().frames.is_empty();
        let details = !diagnostic
            && if width < 1100. {
                self.source_panel_state.show_narrow_inspector
            } else {
                !self.source_panel_state.hide_inspector
            };
        let left = if sections {
            (width * 0.13).clamp(256., 328.)
        } else {
            0.
        };
        let right = if !details {
            0.
        } else if width < 1100. {
            width
        } else {
            (width * 0.36).clamp(462., 920.)
        };
        let code_width = (width - left - right).max(180.);
        let font = if width < 1640. { 15. } else { 17. };
        let columns = if self.source_panel_state.wrap {
            ((code_width - if code_width > 900. { 128. } else { 104. }) / (font * 0.56)).max(4.)
                as usize
        } else {
            0
        };
        let follow = !self.source_panel_state.paused;
        let selected = self.selected;
        let Some(view) = self.source_current_mut() else {
            return div().child("Source is unavailable.");
        };
        let changed = view.display.followed != selected;
        let previous_cursor = view.display.cursor;
        view.update_display(columns, &query, selected, follow, diagnostic);
        if !diagnostic && view.display.cursor != previous_cursor {
            self.source_cursor_line = view.display.cursor.map(|at| view.line_of(at));
        }
        if changed {
            self.source_panel_state
                .inspector_scroll
                .set_offset(Default::default());
        }
        let toolbar = self.source_tools(width, cx);
        let view = self.displayed_source().unwrap();
        let mut body = div().flex().flex_1().min_h_0().min_w_0();
        if sections {
            if changed
                && follow
                && let Some(span) = selected.and_then(|id| view.span(id))
            {
                let active = view.line_of(span.start);
                if let Some(idx) = view
                    .sections(self.session.graph())
                    .iter()
                    .rposition(|(_, l, _)| *l <= active)
                {
                    self.source_panel_state.sections_scroll.scroll_to_item(idx);
                }
            }
            body = body.child(self.source_sections(left, cx));
        }
        if right < width {
            let mut code = div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .flex()
                .flex_col()
                .child(self.source_code(code_width, font, cx));
            if height >= 200. {
                let cursor = view.display.cursor.unwrap_or(0).min(view.text.len());
                let line = view.line_of(cursor);
                let col = view
                    .text
                    .get(view.lines[line]..cursor)
                    .map_or(1, |s| s.chars().count() + 1);
                let status = if diagnostic {
                    "Diagnostic"
                } else if !follow {
                    "Follow paused"
                } else {
                    "Linked to graph"
                };
                let mut footer = row(34.)
                    .px_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(rgb(EDGE))
                    .text_color(rgb(SUB))
                    .child(glyph(Icon::Link, BLUE))
                    .child(status);
                if code_width > 760.
                    && let Some(span) = selected.and_then(|id| view.span(id))
                {
                    footer = footer
                        .child(divider())
                        .child(format!("Selection · L{}", view.lines_label(&span)));
                }
                footer = footer
                    .child(div().flex_1())
                    .child(div().font_family("Consolas").child(format!(
                        "Ln {}, Col {}",
                        line + 1,
                        col
                    )))
                    .when(code_width > 490., |d| {
                        d.child(divider())
                            .child("UTF-8")
                            .child(divider())
                            .child(if view.text.contains("\r\n") {
                                "CRLF"
                            } else {
                                "LF"
                            })
                            .child(divider())
                            .child("Rust")
                    });
                code = code.child(footer);
            }
            body = body.child(code);
        }
        if details {
            let map = selected.and_then(|id| view.mapping(self.session.graph(), id));
            let detail = self.source_inspector(map.as_ref(), right, cx);
            body = body.child(
                ScrollArea::new("source-details", detail)
                    .track(&self.source_panel_state.inspector_scroll)
                    .w(px(right))
                    .h_full()
                    .flex_shrink_0()
                    .border_l_1()
                    .border_color(rgb(0x464b55))
                    .bg(rgb(0x222429)),
            );
        }
        div()
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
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
                        if (new.0 - old.0).abs() > 0.5 || (new.1 - old.1).abs() > 0.5 {
                            w.request_animation_frame();
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                ScrollArea::new("source-controls", toolbar)
                    .axis(gpui::Axis::Horizontal)
                    .flex_shrink_0(),
            )
            .child(body)
    }
}
