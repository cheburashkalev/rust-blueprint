use super::*;

impl SourceView {
    fn reflow(&mut self, columns: usize) {
        if self.display.columns == columns && !self.display.rows.is_empty() {
            return;
        }
        let d = &mut self.display;
        let previous = d
            .rows
            .get(self.scroll.0.borrow().base_handle.top_item())
            .map(|r| r.bytes.start);
        d.columns = columns;
        d.rows.clear();
        let mut max_width = 0;
        for (line, &start) in self.lines.iter().enumerate() {
            let end = self.lines.get(line + 1).copied().unwrap_or(self.text.len());
            let s = self.text[start..end].trim_end_matches(['\r', '\n']);
            let mut a = start;
            let mut width = 0;
            for (at, ch) in s.char_indices() {
                let len = if ch == '\t' {
                    4
                } else if ch as u32 >= 0x2e80 {
                    2
                } else {
                    1
                };
                if columns > 0 && width + len > columns && width > 0 {
                    d.rows.push(VisualLine {
                        line,
                        bytes: a..start + at,
                    });
                    a = start + at;
                    width = 0;
                }
                width += len;
            }
            if width >= max_width {
                self.widest_line = Some(d.rows.len());
                max_width = width;
            }
            d.rows.push(VisualLine {
                line,
                bytes: a..start + s.len(),
            });
        }
        if d.reveal.is_none() {
            d.reveal = d.cursor.or(previous);
        }
        self.scroll = UniformListScrollHandle::new();
    }

    pub(super) fn update_display(
        &mut self,
        columns: usize,
        query: &str,
        selected: Option<NodeId>,
        follow: bool,
        diagnostic: bool,
    ) {
        let explicit_target = self.display.reveal.is_some();
        self.reflow(columns);
        if !diagnostic && self.display.followed != selected {
            self.display.followed = selected;
            self.display.mark = None;
            if !explicit_target && follow {
                self.highlight = None;
                if let Some(range) = selected.and_then(|id| self.span(id)) {
                    self.display.reveal = Some(range.start);
                    self.display.cursor = Some(range.start);
                }
            }
        }
        if query != self.display.query {
            let d = &mut self.display;
            d.query = query.into();
            d.hit = 0;
            d.hits = if query.is_empty() {
                vec![]
            } else {
                self.text
                    .match_indices(query)
                    .map(|(i, s)| i..i + s.len())
                    .collect()
            };
            if !explicit_target && let Some(first) = d.hits.first() {
                d.reveal = Some(first.start);
                d.cursor = d.reveal;
                d.mark = None;
            }
        }
        if let Some(at) = self.display.reveal.take() {
            let pos = self
                .display
                .rows
                .partition_point(|r| r.bytes.start <= at)
                .saturating_sub(1);
            self.scroll.scroll_to_item(pos, ScrollStrategy::Center);
        }
    }
}

impl Editor {
    pub(super) fn source_code(&self, width: f32, font: f32, cx: &mut Context<Self>) -> Div {
        let source_identity = self.source_identity();
        let allow_breakpoints = !self.problem.showing
            && self
                .session
                .job
                .as_ref()
                .is_none_or(|job| job.is_debug_session());
        let view = self.displayed_source().unwrap();
        let count = view.display.rows.len();
        let gutter = if width > 900. { 82. } else { 60. };
        let wrap = self.source_panel_state.wrap;
        let height = if font > 15. { 26. } else { 24. };
        let code_path = source_identity.clone();
        let metrics = LineMetrics {
            width,
            height,
            font,
            gutter,
            allow_breakpoints,
        };
        let list = uniform_list(
            "source-lines",
            count,
            cx.processor(move |editor, range: Range<usize>, _, cx| {
                let mut selected = editor.canvas_state.selection.clone();
                selected.extend(editor.selected);
                let Some(view) = editor.displayed_source() else {
                    return Vec::new();
                };
                range
                    .filter_map(|j| editor.source_row(j, view, &selected, &code_path, metrics, cx))
                    .collect()
            }),
        )
        .size_full()
        .font_family("Consolas")
        .text_size(px(font))
        .text_color(rgb(syntax::TEXT))
        .when(!wrap, |d| {
            d.with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
                .with_width_from_item(view.widest_line)
        });
        div().flex_1().min_h_0().bg(rgb(0x1b1d22)).child(
            crate::gpui_editor::scroll::ScrollArea::list(
                format!(
                    "source-{}-{}",
                    source_identity.display(),
                    self.session.function
                ),
                list,
                Some(view.scroll.clone()),
            )
            .size_full(),
        )
    }

    fn source_row(
        &self,
        j: usize,
        view: &SourceView,
        selected: &BTreeSet<NodeId>,
        code_path: &std::path::Path,
        metrics: LineMetrics,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let LineMetrics {
            width,
            height,
            font,
            gutter,
            allow_breakpoints,
        } = metrics;
        let row = view.display.rows.get(j)?;
        let i = row.line;
        let start = row.bytes.start;
        let first = view.lines[i] == start;
        let text = view.styled(row, selected, self.problem.showing);
        let layout = text.layout().clone();
        let current = view
            .spans
            .entries()
            .any(|(r, n)| selected.contains(&n) && r.start < row.bytes.end && r.end > start);
        let drag = layout.clone();
        let mut content = div()
            .relative()
            .h_full()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(text);
        if first {
            let indent = syntax::indent_starts(&view.text[row.bytes.clone()]);
            if !indent.is_empty() {
                let guide_layout = layout.clone();
                content = content.child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            use gpui::{PathBuilder, point};
                            let mut guides = PathBuilder::stroke(px(1.));
                            for index in indent {
                                if let Some(p) = guide_layout.position_for_index(index) {
                                    let x = p.x + px(0.5);
                                    guides.move_to(point(x, bounds.top()));
                                    guides.line_to(point(x, bounds.bottom()));
                                }
                            }
                            if let Ok(path) = guides.build() {
                                window.paint_path(
                                    path,
                                    rgb(if current { 0x527293 } else { 0x39404b }),
                                );
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                );
            }
        }
        let label = view
            .spans
            .entries()
            .filter(|(r, _)| row.bytes.contains(&r.start))
            .min_by_key(|(r, id)| (!selected.contains(id), r.len()))
            .and_then(|(_, id)| {
                self.session
                    .graph()
                    .nodes
                    .get(&id)
                    .map(|n| (id, n.display_name().into_owned()))
            });
        let breakpoint_path = code_path.to_owned();
        let breakpoint = (first && !self.problem.showing)
            .then(|| {
                self.session
                    .execution_preferences
                    .breakpoints
                    .at(code_path, i)
            })
            .flatten();
        let show_link = !self.problem.showing
            && width > 470.
            && (view.text[row.bytes.clone()].chars().count() as f32 * font * 0.56
                + gutter
                + if width > 850. { 235. } else { 86. })
                < width;
        let marker = || {
            div()
                .id(("source-breakpoint", i))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .w(px(15.))
                .h(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .when(allow_breakpoints, |marker| marker.cursor_pointer())
                .text_size(px(11.))
                .text_color(rgb(theme::EDGE))
                .hover(|style| style.text_color(rgb(theme::ERROR)))
                .when(breakpoint.is_none() && allow_breakpoints, |marker| {
                    marker.child("·")
                })
                .when_some(breakpoint, |marker, bp| {
                    let icon =
                        crate::gpui_editor::canvas::breakpoint_marker(bp, 15., false, false, cx);
                    let hint = bp
                        .warning()
                        .unwrap_or(if allow_breakpoints {
                            "Remove Breakpoint · Right-click for options"
                        } else if bp.enabled {
                            "Enabled breakpoint"
                        } else {
                            "Disabled breakpoint"
                        })
                        .to_owned();
                    let marker = marker.when(self.breakpoint_menu.is_none(), |marker| {
                        marker.tooltip(move |_, cx| {
                            cx.new(|_| crate::gpui_editor::canvas::Hint(hint.clone()))
                                .into()
                        })
                    });
                    if allow_breakpoints {
                        marker.child(self.breakpoint_context_target(
                            icon,
                            bp,
                            crate::gpui_editor::trace_view::BreakpointSurface::Source,
                            cx,
                        ))
                    } else {
                        marker.child(icon)
                    }
                })
                .on_click(cx.listener(move |editor, _, _, cx| {
                    if allow_breakpoints
                        && let Err(error) = editor.toggle_source_breakpoint(&breakpoint_path, i)
                    {
                        editor.set_status(format!("Breakpoint · {error:#}"));
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
        };
        let number = div()
            .flex_1()
            .text_right()
            .text_size(px(font - 2.))
            .text_color(rgb(if current { BLUE } else { SUB }));
        let line_gutter = div()
            .w(px(gutter))
            .h_full()
            .flex()
            .items_center()
            .gap_1()
            .pr_2()
            .pl_1()
            .flex_shrink_0()
            .bg(rgb(if current { 0x253a51 } else { 0x1e2025 }))
            .border_r(px(if current { 3. } else { 1. }))
            .border_color(rgb(if current { BLUE } else { 0x30333b }));
        let line_gutter = if first {
            line_gutter
                .child(marker())
                .child(number.child((i + 1).to_string()))
        } else {
            line_gutter.child(number.child("↪"))
        };
        let cursor = self.source_cursor_line == Some(i)
            || view
                .display
                .cursor
                .is_some_and(|at| row.bytes.contains(&at));
        let mut line = div()
            .id(("source-line", j))
            .min_w(px((width - 11.).max(1.)))
            .h(px(height))
            .flex()
            .items_center()
            .gap_2()
            .whitespace_nowrap()
            .when(current, |d| d.bg(rgb(0x213147)))
            .when(!current && cursor, |d| d.bg(rgb(0x252b35)))
            .child(line_gutter)
            .child(content);
        if show_link && let Some((id, name)) = label {
            let active = selected.contains(&id);
            line = line.child(div().flex_1()).child(
                div()
                    .id(("source-chip", j))
                    .px_2()
                    .mr_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_1()
                    .max_w(px(218.))
                    .text_size(px(13.))
                    .text_color(rgb(if active { BLUE } else { SUB }))
                    .when(active, |d| d.bg(rgb(0x304e6f)))
                    .hover(|d| d.bg(rgb(0x364e68)))
                    .child(glyph(Icon::Graph, if active { BLUE } else { SUB }))
                    .when(width > 850., |d| d.child(div().truncate().child(name)))
                    .child(format!("#{}", id.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.pick_source_node(id);
                        cx.notify();
                    })),
            );
        }
        Some(
            line.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |e, ev: &gpui::MouseDownEvent, _, cx| {
                    let at = start
                        + layout
                            .index_for_position(ev.position)
                            .unwrap_or_else(|ix| ix);
                    e.select_source(at, true);
                    if allow_breakpoints {
                        e.source_cursor_line = Some(i);
                    }
                    cx.notify()
                }),
            )
            .on_mouse_move(cx.listener(move |e, ev: &gpui::MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) && e.source_anchor.is_some() {
                    if allow_breakpoints {
                        e.source_cursor_line = Some(i);
                    }
                    e.select_source(
                        start + drag.index_for_position(ev.position).unwrap_or_else(|ix| ix),
                        false,
                    );
                    cx.notify()
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|e, _, _, _| e.source_anchor = None),
            ),
        )
    }
}
#[derive(Clone, Copy)]
struct LineMetrics {
    width: f32,
    height: f32,
    font: f32,
    gutter: f32,
    allow_breakpoints: bool,
}
