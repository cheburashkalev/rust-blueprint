use crate::gpui_editor::graphite as theme;
use super::Editor;
use crate::NodeSpans;
use crate::graph::NodeId;
use gpui::{
    Context, HighlightStyle, IntoElement, MouseButton, StyledText, div, prelude::*, px, rgb,
    uniform_list,
};
use std::{collections::BTreeSet, ops::Range};

pub(super) struct SourceView {
    pub(super) text: String,
    pub(super) lines: Vec<usize>,
    pub(super) usage: std::cell::OnceCell<super::local_usage::Index>,
    pub(super) highlight: Option<Range<usize>>,
    scroll: Option<gpui::UniformListScrollHandle>,
    widest_line: Option<usize>,
    pub(super) spans: NodeSpans,
    tokens: Vec<(Range<usize>, u32)>,
}

impl SourceView {
    pub(super) fn new(text: String, spans: NodeSpans) -> Self {
        use rustc_lexer::{LiteralKind, TokenKind};
        let lines = crate::project::SourceLocation::line_starts(&text);
        let mut offset = 0;
        let tokens = rustc_lexer::tokenize(&text)
            .filter_map(|token| {
                let range = offset..offset + token.len;
                offset = range.end;
                let color = match token.kind {
                    TokenKind::LineComment | TokenKind::BlockComment { .. } => 0x889591,
                    TokenKind::Literal {
                        kind: LiteralKind::Int { .. } | LiteralKind::Float { .. },
                        ..
                    } => 0xe3b286,
                    TokenKind::Literal { .. } => 0x99c794,
                    TokenKind::Ident
                        if matches!(
                            &text[range.clone()],
                            "fn" | "let"
                                | "mut"
                                | "async"
                                | "await"
                                | "pub"
                                | "mod"
                                | "use"
                                | "struct"
                                | "enum"
                                | "impl"
                                | "return"
                                | "match"
                                | "if"
                                | "else"
                                | "loop"
                                | "for"
                                | "while"
                                | "self"
                                | "Self"
                                | "as"
                                | "move"
                                | "type"
                                | "const"
                                | "static"
                                | "trait"
                                | "unsafe"
                                | "where"
                                | "dyn"
                                | "ref"
                                | "in"
                                | "extern"
                                | "crate"
                                | "super"
                                | "continue"
                                | "break"
                        ) =>
                    {
                        0xc5a4ee
                    }
                    _ => return None,
                };
                Some((range, color))
            })
            .collect();
        let widest_line = text
            .lines()
            .enumerate()
            .max_by_key(|(_, line)| line.chars().count())
            .map(|(index, _)| index);
        Self {
            highlight: None,
            scroll: None,
            usage: Default::default(),
            widest_line,
            text,
            lines,
            tokens,
            spans,
        }
    }

    pub(super) fn diagnostic(
        text: String,
        spans: NodeSpans,
        range: Range<usize>,
        line: usize,
    ) -> Self {
        let mut view = Self::new(text, spans);
        view.highlight = Some(range);
        let scroll = gpui::UniformListScrollHandle::new();
        scroll.scroll_to_item(line, gpui::ScrollStrategy::Center);
        view.scroll = Some(scroll);
        view
    }

    pub(super) fn navigate(&mut self, range: Range<usize>) {
        let start = range.start.min(self.text.len());
        let end = range.end.min(self.text.len()).max(start);
        let line = self
            .lines
            .partition_point(|line_start| *line_start <= start)
            .saturating_sub(1);
        self.highlight = Some(start..end);
        let scroll = gpui::UniformListScrollHandle::new();
        scroll.scroll_to_item(line, gpui::ScrollStrategy::Center);
        self.scroll = Some(scroll);
    }

    fn styled(&self, line: usize, selected: &BTreeSet<NodeId>) -> StyledText {
        let start = self.lines[line];
        let end = self.lines.get(line + 1).copied().unwrap_or(self.text.len());
        let line = self.text[start..end].trim_end_matches(['\r', '\n']);
        let end = start + line.len();
        let selection: Vec<_> = self
            .spans
            .entries()
            .filter(|(r, id)| selected.contains(id) && r.start < end && r.end > start)
            .collect();
        let first = self.tokens.partition_point(|(r, _)| r.end <= start);
        let tokens = &self.tokens[first..];
        let tokens = &tokens[..tokens.partition_point(|(r, _)| r.start < end)];
        let mut cuts = vec![start, end];
        for r in tokens
            .iter()
            .map(|(r, _)| r)
            .chain(selection.iter().map(|(r, _)| *r))
        {
            cuts.push(r.start.max(start));
            cuts.push(r.end.min(end));
        }
        if let Some(r) = &self.highlight
            && r.start < end
            && r.end > start
        {
            cuts.extend([r.start.max(start), r.end.min(end)]);
        }
        cuts.sort_unstable();
        cuts.dedup();
        let marks = cuts
            .windows(2)
            .filter_map(|bounds| {
                let at = bounds[0];
                let color = tokens
                    .iter()
                    .find(|(r, _)| r.contains(&at))
                    .map(|(_, c)| rgb(*c).into());
                let background_color = if self.highlight.as_ref().is_some_and(|r| r.contains(&at)) {
                    Some(rgb(0x96383b).into())
                } else {
                    selection
                        .iter()
                        .any(|(r, _)| r.contains(&at))
                        .then(|| rgb(0x355767).into())
                };
                (color.is_some() || background_color.is_some()).then_some((
                    at - start..bounds[1] - start,
                    HighlightStyle {
                        color,
                        background_color,
                        ..Default::default()
                    },
                ))
            })
            .collect::<Vec<_>>();
        StyledText::new(line.to_owned()).with_highlights(marks)
    }
}

impl Editor {
    fn displayed_source(&self) -> Option<&SourceView> {
        if self.problem.showing {
            self.problem.view.as_ref()
        } else {
            self.source_view.as_ref()
        }
    }
    fn select_source(&mut self, at: usize, start: bool) {
        if self.problem.showing {
            return;
        }
        let Some(view) = &self.source_view else {
            return;
        };
        if start {
            self.source_anchor = Some(at);
        }
        let Some(anchor) = self.source_anchor else {
            return;
        };
        let selection = view.spans.nodes_in(anchor.min(at)..anchor.max(at));
        self.selected = selection.first().copied();
        self.canvas_state.selection = selection;
    }
    pub(super) fn prepare_source_view(&mut self) {
        if self.source_view.is_none() {
            let (text, spans, is_source) = if let Some(doc) = &self.session.document {
                let source = self.session.live_source();
                (
                    source
                        .as_ref()
                        .cloned()
                        .unwrap_or_else(|e| format!("{e:#}")),
                    doc.source_spans(self.session.function, self.session.graph())
                        .unwrap_or_default(),
                    source.is_ok(),
                )
            } else {
                match self.session.plugins.compile_mapped(self.session.graph()) {
                    Ok(result) => (result.code, result.nodes, true),
                    Err(error) => (format!("{error:#}"), NodeSpans::default(), false),
                }
            };
            let source_identity = self.source_identity();
            if is_source {
                self.session.execution_preferences.breakpoints.reconcile(&source_identity, &text);
            }
            self.source_cursor_line = None;
            self.source_view = Some(SourceView::new(text, spans));
        }
    }

    pub(super) fn source_identity(&self) -> std::path::PathBuf {
        self.session.document
            .as_ref()
            .map(|document| document.identity.clone())
            .or_else(|| self.session.standalone.clone())
            .unwrap_or_else(|| std::path::PathBuf::from("blueprint-graph://main"))
    }

    pub(super) fn navigate_trace_source(&mut self, range: Range<usize>, node: Option<NodeId>) {
        self.source_view = None;
        self.prepare_source_view();
        if let Some(view) = &mut self.source_view {
            view.navigate(range);
            self.source_cursor_line = view.highlight.as_ref().map(|range| {
                view.lines
                    .partition_point(|start| *start <= range.start)
                    .saturating_sub(1)
            });
        }
        self.selected = node.filter(|id| self.session.graph().nodes.contains_key(id));
        self.canvas_state.selection.clear();
        if let Some(node) = self.selected {
            self.canvas_state.selection.insert(node);
        }
        self.show_tab(super::Tab::Source);
    }
    pub(super) fn source_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let view_id = self.session
            .document
            .as_ref()
            .map(|d| d.path.display().to_string())
            .unwrap_or_default();
        let source_identity = self.source_identity();
        let allow_breakpoints =
            !self.problem.showing && self.session.job.as_ref().is_none_or(|job| job.is_debug_session());
        self.prepare_source_view();
        let count = self.displayed_source().map_or(0, |v| v.lines.len());
        let id = gpui::SharedString::from(format!("source-{view_id}-{}", self.session.function));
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
                    .filter(|&i| i < view.lines.len())
                    .map(|i| {
                        let text = view.styled(i, &selected);
                        let start = view.lines[i];
                        let layout = text.layout().clone();
                        let drag = layout.clone();
                        let breakpoint = (!editor.problem.showing)
                            .then(|| editor.session.execution_preferences.breakpoints.at(&source_identity, i))
                            .flatten();
                        let breakpoint_path = source_identity.clone();
                        div()
                            .id(("source-line", i))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .whitespace_nowrap()
                            .when(
                                allow_breakpoints && editor.source_cursor_line == Some(i),
                                |line| line.bg(rgb(theme::ACCENT_BG)),
                            )
                            .child(
                                div()
                                    .w(px(54.))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .flex_shrink_0()
                                    .child(
                                        div()
                                            .id(("source-breakpoint", i))
                                            .w(px(15.))
                                            .h(px(20.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .flex_shrink_0()
                                            .when(allow_breakpoints, |marker| {
                                                marker.cursor_pointer()
                                            })
                                            .text_size(px(11.))
                                            .text_color(rgb(theme::EDGE))
                                            .hover(|style| style.text_color(rgb(theme::ERROR)))
                                            .when(breakpoint.is_none() && allow_breakpoints, |marker| marker.child("·"))
                                            .when_some(breakpoint, |marker, bp| {
                                                let icon = super::canvas::breakpoint_marker(
                                                    bp, 15., false, false, cx,
                                                );
                                                let hint = bp.warning().unwrap_or(if allow_breakpoints {
                                                    "Remove Breakpoint · Right-click for options"
                                                } else if bp.enabled {
                                                    "Enabled breakpoint"
                                                } else {
                                                    "Disabled breakpoint"
                                                }).to_owned();
                                                let marker = marker.when(editor.breakpoint_menu.is_none(), |marker| {
                                                    marker.tooltip(move |_, cx| cx.new(|_| super::canvas::Hint(hint.clone())).into())
                                                });
                                                if allow_breakpoints {
                                                    marker.child(editor.breakpoint_context_target(
                                                        icon, bp, super::trace_view::BreakpointSurface::Source, cx,
                                                    ))
                                                } else {
                                                    marker.child(icon)
                                                }
                                            })
                                            .on_click(cx.listener(move |editor, _, _, cx| {
                                                if allow_breakpoints
                                                    && let Err(error) = editor
                                                        .toggle_source_breakpoint(
                                                            &breakpoint_path,
                                                            i,
                                                        )
                                                {
                                                    editor.set_status(format!(
                                                        "Breakpoint · {error:#}"
                                                    ));
                                                }
                                                cx.stop_propagation();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_right()
                                            .text_color(rgb(theme::MUTED))
                                            .child((i + 1).to_string()),
                                    ),
                            )
                            .child(text)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |e, ev: &gpui::MouseDownEvent, _, cx| {
                                    e.select_source(
                                        start
                                            + layout
                                                .index_for_position(ev.position)
                                                .unwrap_or_else(|ix| ix),
                                        true,
                                    );
                                    if allow_breakpoints {
                                        e.source_cursor_line = Some(i);
                                    }
                                    cx.notify()
                                }),
                            )
                            .on_mouse_move(cx.listener(
                                move |e, ev: &gpui::MouseMoveEvent, _, cx| {
                                    if ev.pressed_button == Some(MouseButton::Left) {
                                        if allow_breakpoints {
                                            e.source_cursor_line = Some(i);
                                        }
                                        e.select_source(
                                            start
                                                + drag
                                                    .index_for_position(ev.position)
                                                    .unwrap_or_else(|ix| ix),
                                            false,
                                        );
                                        cx.notify()
                                    }
                                },
                            ))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|e, _, _, _| e.source_anchor = None),
                            )
                    })
                    .collect()
            }),
        )
        .size_full()
        .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(self.displayed_source().and_then(|v| v.widest_line))
        .font_family("Consolas")
        .text_size(px(12.));
        let scroll = self.displayed_source().and_then(|v| v.scroll.clone());
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(self.problem.showing, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(25.))
                        .flex_shrink_0()
                        .child(
                            div()
                                .id("diagnostic-back")
                                .cursor_pointer()
                                .text_color(rgb(theme::ACCENT))
                                .child("‹ Problems")
                                .on_click(cx.listener(|e, _, _, cx| {
                                    e.problem.showing = false;
                                    e.show_tab(super::Tab::Problems);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .child(self.problem.caption.clone()),
                        ),
                )
            })
            .child(
                super::scroll::ScrollArea::list(id, list, scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full(),
            )
    }
}
