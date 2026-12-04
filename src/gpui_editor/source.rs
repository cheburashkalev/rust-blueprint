use super::Editor;
use crate::compiler::NodeSpans;
use crate::graph::NodeId;
use gpui::{
    Context, HighlightStyle, IntoElement, MouseButton, StyledText, div, prelude::*, px, rgb,
    uniform_list,
};
use std::{collections::BTreeSet, ops::Range};

pub(super) struct SourceView {
    text: String,
    lines: Vec<usize>,
    widest_line: Option<usize>,
    spans: NodeSpans,
    tokens: Vec<(Range<usize>, u32)>,
}

impl SourceView {
    fn new(text: String, spans: NodeSpans) -> Self {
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
            widest_line,
            text,
            lines,
            tokens,
            spans,
        }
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
                let background_color = selection
                    .iter()
                    .any(|(r, _)| r.contains(&at))
                    .then(|| rgb(0x355767).into());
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
    fn select_source(&mut self, at: usize, start: bool) {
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
    pub(super) fn source_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let view_id = self
            .document
            .as_ref()
            .map(|d| d.path.display().to_string())
            .unwrap_or_default();
        if self.source_view.is_none() {
            let (text, spans) = if let Some(doc) = &self.document {
                (
                    self.live_source().unwrap_or_else(|e| format!("{e:#}")),
                    doc.source_spans(self.function, &self.graph)
                        .unwrap_or_default(),
                )
            } else {
                self.plugins
                    .compile_mapped(&self.graph)
                    .map(|result| (result.code, result.nodes))
                    .unwrap_or_else(|e| (format!("{e:#}"), NodeSpans::default()))
            };
            self.source_view = Some(SourceView::new(text, spans));
        }
        let count = self.source_view.as_ref().map_or(0, |v| v.lines.len());
        let id = gpui::SharedString::from(format!("source-{view_id}-{}", self.function));
        let list = uniform_list(
            "source-lines",
            count,
            cx.processor(|editor, range: Range<usize>, _, cx| {
                let mut selected = editor.canvas_state.selection.clone();
                selected.extend(editor.selected);
                let Some(view) = &editor.source_view else {
                    return Vec::new();
                };
                range
                    .filter(|&i| i < view.lines.len())
                    .map(|i| {
                        let text = view.styled(i, &selected);
                        let start = view.lines[i];
                        let layout = text.layout().clone();
                        let drag = layout.clone();
                        div()
                            .id(("source-line", i))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .w(px(46.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .text_color(rgb(0x73808d))
                                    .child((i + 1).to_string()),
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
                                    cx.notify()
                                }),
                            )
                            .on_mouse_move(cx.listener(
                                move |e, ev: &gpui::MouseMoveEvent, _, cx| {
                                    if ev.pressed_button == Some(MouseButton::Left) {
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
        .with_width_from_item(self.source_view.as_ref().and_then(|v| v.widest_line))
        .font_family("Consolas")
        .text_size(px(12.));
        super::scroll::ScrollArea::list(id, list, None).size_full()
    }
}
