use super::{
    Editor,
    canvas::Hint,
    dock::{Pane, Zone},
    graphite::{Icon, glyph},
    result_ui::*,
    shell::Command,
    sidebar::Filter,
};
use crate::gpui_editor::graphite as theme;
use gpui::{ClipboardItem, Div, FontWeight, ScrollStrategy, UniformListScrollHandle, Window};
use std::{cell::Cell, rc::Rc};
mod code;
mod inspector;
mod mapping;
mod panel;
mod syntax;
#[cfg(test)]
mod tests;
use mapping::{Mapping, PinSort};
const MINT: u32 = 0x77dfbf;
const AMBER: u32 = 0xffd08b;
#[derive(Default)]
pub(super) struct Panel {
    size: Rc<Cell<(f32, f32)>>,
    filter: Filter,
    line_input: Filter,
    goto: bool,
    wrap: bool,
    paused: bool,
    sections_hidden: bool,
    hide_inspector: bool,
    show_narrow_inspector: bool,
    sort: PinSort,
    descending: bool,
    previous_height: Option<f32>,
    sections_scroll: gpui::ScrollHandle,
    inspector_scroll: gpui::ScrollHandle,
}
#[derive(Clone, Debug)]
struct VisualLine {
    line: usize,
    bytes: Range<usize>,
}
#[derive(Default)]
struct Display {
    rows: Vec<VisualLine>,
    columns: usize,
    query: String,
    hits: Vec<Range<usize>>,
    hit: usize,
    followed: Option<NodeId>,
    reveal: Option<usize>,
    mark: Option<Range<usize>>,
    cursor: Option<usize>,
}

use crate::NodeSpans;
use crate::graph::NodeId;
use gpui::{
    Context, HighlightStyle, MouseButton, StyledText, div, prelude::*, px, rgb, uniform_list,
};
use std::{collections::BTreeSet, ops::Range};

pub(super) struct SourceView {
    pub(super) text: String,
    pub(super) lines: Vec<usize>,
    pub(super) usage: std::cell::OnceCell<super::local_usage::Index>,
    pub(super) highlight: Option<Range<usize>>,
    scroll: UniformListScrollHandle,
    display: Display,
    widest_line: Option<usize>,
    pub(super) spans: NodeSpans,
    syntax: syntax::Syntax,
    valid_source: bool,
}

impl SourceView {
    pub(super) fn new(text: String, spans: NodeSpans) -> Self {
        let lines = crate::project::SourceLocation::line_starts(&text);
        let syntax = syntax::Syntax::new(&text);
        Self {
            highlight: None,
            scroll: UniformListScrollHandle::new(),
            display: Default::default(),
            usage: Default::default(),
            widest_line: None,
            text,
            lines,
            syntax,
            valid_source: true,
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
        view.display.cursor = Some(range.start);
        view.highlight = Some(range);
        view.display.reveal = view.lines.get(line).copied();
        view
    }

    pub(super) fn navigate(&mut self, range: Range<usize>) {
        let start = range.start.min(self.text.len());
        let end = range.end.min(self.text.len()).max(start);
        self.highlight = Some(start..end);
        self.display.reveal = Some(start);
        self.display.cursor = Some(start);
    }

    fn line_of(&self, offset: usize) -> usize {
        self.lines
            .partition_point(|&x| x <= offset)
            .saturating_sub(1)
    }

    pub(super) fn console_snippet(text: &str, column: usize) -> StyledText {
        let mut v = Self::new(text.to_owned(), Default::default());
        let start = text
            .char_indices()
            .nth(column.saturating_sub(1))
            .map_or(text.len(), |(i, _)| i);
        if let Some(t) = v.syntax.layers(start, text.len())[1].first() {
            v.display.mark = Some(t.bytes.clone());
        }
        v.styled(
            &VisualLine {
                line: 0,
                bytes: text.len() - text.trim_start().len()..text.len(),
            },
            &BTreeSet::new(),
            false,
        )
    }

    fn styled(
        &self,
        row: &VisualLine,
        selected: &BTreeSet<NodeId>,
        diagnostic: bool,
    ) -> StyledText {
        let Range { start, end } = row.bytes.clone();
        let line = &self.text[start..end];
        let selection: Vec<_> = self
            .spans
            .entries()
            .filter(|(r, id)| selected.contains(id) && r.start < end && r.end > start)
            .collect();
        let mut layers = self.syntax.layers(start, end);
        let pair = self.syntax.pair(self.display.cursor);
        let mut cuts = vec![start, end];
        for r in layers
            .iter()
            .flat_map(|layer| layer.iter().map(|token| &token.bytes))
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
        let hits = &self.display.hits;
        let hits = &hits
            [hits.partition_point(|r| r.end <= start)..hits.partition_point(|r| r.start < end)];
        for r in hits
            .iter()
            .chain(self.display.mark.iter())
            .filter(|r| r.start < end && r.end > start)
        {
            cuts.extend([r.start.max(start), r.end.min(end)]);
        }
        cuts.sort_unstable();
        cuts.dedup();
        let marks = cuts
            .windows(2)
            .filter_map(|bounds| {
                let at = bounds[0];
                let mut symbol = None;
                for layer in &mut layers {
                    while layer.first().is_some_and(|s| s.bytes.end <= at) {
                        *layer = &layer[1..];
                    }
                    if let Some(s) = layer.first().filter(|s| s.bytes.contains(&at)) {
                        symbol = Some(s);
                        break;
                    }
                }
                let range_selected = self.highlight.as_ref().is_some_and(|r| r.contains(&at));
                let error = diagnostic && range_selected;
                let bracket = pair.is_some_and(|(a, b)| a == at || b == at);
                let fill = if bracket {
                    Some(syntax::PAIR)
                } else if self
                    .display
                    .hits
                    .get(self.display.hit)
                    .is_some_and(|r| r.contains(&at))
                {
                    Some(syntax::CURRENT_HIT)
                } else if hits.iter().any(|r| r.contains(&at)) {
                    Some(syntax::HIT)
                } else if self.display.mark.as_ref().is_some_and(|r| r.contains(&at)) {
                    Some(syntax::MARK)
                } else if error {
                    Some(syntax::ERROR)
                } else if range_selected || selection.iter().any(|(r, _)| r.contains(&at)) {
                    Some(syntax::NODE)
                } else {
                    None
                };
                let color = if bracket {
                    Some(0xafffe7)
                } else {
                    symbol.map(|s| syntax::ink(s.role, fill.is_some()))
                };
                let underline = if error {
                    Some(gpui::UnderlineStyle {
                        color: Some(rgb(0xff8e93).into()),
                        thickness: px(1.),
                        wavy: true,
                    })
                } else if symbol.is_some_and(|s| s.mutable) {
                    Some(gpui::UnderlineStyle {
                        color: Some(rgb(0x9aabc1).into()),
                        thickness: px(1.),
                        wavy: false,
                    })
                } else {
                    None
                };
                (color.is_some() || fill.is_some() || underline.is_some()).then_some((
                    at - start..bounds[1] - start,
                    HighlightStyle {
                        color: color.map(|c| rgb(c).into()),
                        background_color: fill.map(|c| rgb(c).into()),
                        underline,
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
        let Some(view) = &mut self.source_view else {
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
        view.display.cursor = Some(at);
        view.display.followed = self.selected;
        view.display.mark = None;
        view.highlight = None;
        if start && self.selected.is_some() && !self.source_panel_state.paused {
            self.clear_comments();
            self.frame_selection();
        }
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
                self.session
                    .execution_preferences
                    .breakpoints
                    .reconcile(&source_identity, &text);
            }
            self.source_cursor_line = None;
            let mut view = SourceView::new(text, spans);
            view.valid_source = is_source;
            self.source_view = Some(view);
        }
    }

    pub(super) fn source_identity(&self) -> std::path::PathBuf {
        self.session
            .document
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
}
impl Editor {
    pub(super) fn prepare_source_drawer(&mut self) {
        if self.source_panel_state.size.get().1 == 0. && self.settings.bottom_height < 350. {
            self.settings.bottom_height = 430.;
        }
    }

    pub(super) fn source_open(&self) -> bool {
        let z = self.settings.dock.zone(Pane::Source);
        let shown = match z {
            Zone::Left => self.settings.left,
            Zone::Right => self.settings.right,
            Zone::Bottom => self.settings.bottom,
        };
        self.floating.contains_key(&Pane::Source)
            || (shown && self.active_panes[z.index()] == Pane::Source)
    }
    pub(super) fn source_badge(&self) -> Option<(NodeId, String, u32)> {
        if !self.source_open() || self.problem.showing || self.source_panel_state.paused {
            return None;
        }
        let v = self.source_view.as_ref()?;
        let id = self.selected?;
        let r = v.span(id)?;
        let name = self
            .session
            .document
            .as_ref()
            .and_then(|d| d.path.file_name())?
            .to_string_lossy();
        Some((id, format!("{}:{}", name, v.lines_label(&r)), BLUE))
    }
    fn source_current_mut(&mut self) -> Option<&mut SourceView> {
        if self.problem.showing {
            self.problem.view.as_mut()
        } else {
            self.source_view.as_mut()
        }
    }
    fn pick_source_node(&mut self, id: NodeId) {
        if self.problem.showing || !self.session.graph().nodes.contains_key(&id) {
            return;
        }
        self.clear_comments();
        self.selected = Some(id);
        self.canvas_state.selection.clear();
        self.canvas_state.selection.insert(id);
        self.frame_selection();
        if let Some(v) = self.source_view.as_mut()
            && let Some(r) = v.span(id)
        {
            v.display.followed = Some(id);
            v.highlight = None;
            v.display.mark = None;
            v.display.cursor = Some(r.start);
            v.display.reveal = Some(r.start);
            self.source_cursor_line = Some(v.line_of(r.start));
        }
    }
    fn source_step(&mut self, back: bool) {
        let Some(v) = &self.source_view else { return };
        let mut spans: Vec<_> = v
            .spans
            .entries()
            .map(|(r, id)| (r.start, r.len(), id))
            .collect();
        spans.sort_unstable();
        spans.dedup();
        let Some(n) = std::num::NonZeroUsize::new(spans.len()) else {
            return;
        };
        let pos = self
            .selected
            .and_then(|id| v.span(id).map(|r| (r.start, r.len(), id)))
            .and_then(|key| spans.iter().position(|x| *x == key));
        let idx = match (pos, back) {
            (Some(i), true) => (i + n.get() - 1) % n.get(),
            (Some(i), false) => (i + 1) % n.get(),
            (None, true) => n.get() - 1,
            _ => 0,
        };
        let (offset, _, id) = spans[idx];
        if let Some(v) = self.source_view.as_mut() {
            v.display.cursor = Some(offset);
        }
        self.pick_source_node(id);
    }
    fn source_reveal(&mut self, r: Range<usize>) {
        let diag = self.problem.showing;
        if let Some(v) = self.source_current_mut() {
            v.display.reveal = Some(r.start);
            v.display.cursor = Some(r.start);
            v.display.mark = Some(r.clone());
            if !diag {
                v.highlight = None;
                self.source_cursor_line = Some(v.line_of(r.start));
            }
        }
    }
    fn source_line(&mut self, i: usize) {
        let Some(v) = self.displayed_source() else {
            return;
        };
        let Some(&a) = v.lines.get(i) else {
            self.set_status(format!("Enter a line from 1 to {}", v.lines.len()));
            return;
        };
        let b = v.lines.get(i + 1).copied().unwrap_or(v.text.len());
        self.source_reveal(a..b);
    }
    fn step_match(&mut self, back: bool) {
        let diag = self.problem.showing;
        if let Some(v) = self.source_current_mut() {
            let d = &mut v.display;
            let n = d.hits.len();
            if n == 0 {
                return;
            }
            d.hit = (d.hit + if back { n - 1 } else { 1 }) % n;
            let at = d.hits[d.hit].start;
            d.cursor = Some(at);
            d.reveal = Some(at);
            d.mark = None;
            if !diag {
                self.source_cursor_line = Some(v.line_of(at));
            }
        }
    }
    pub(super) fn focus_source_search(
        &mut self,
        goto: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.source_panel_state.goto = goto;
        let s = &mut self.source_panel_state;
        let field = if goto {
            s.line_input.field("Line number", cx)
        } else {
            s.filter.field("Find in source…", cx)
        };
        field.update(cx, |f, cx| f.focus_and_select_all(w, cx));
        cx.notify();
    }
    fn submit_line(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let value = self
            .source_panel_state
            .line_input
            .field("Line number", cx)
            .read(cx)
            .value()
            .trim()
            .parse::<usize>()
            .ok();
        let count = self.displayed_source().map_or(0, |v| v.lines.len());
        if let Some(line) = value.filter(|&n| n > 0 && n <= count) {
            self.source_line(line - 1);
            self.source_panel_state.goto = false;
            w.focus(&self.focus, cx);
        } else {
            self.set_status(format!("Enter a line from 1 to {count}"));
        }
        cx.notify();
    }
}
impl SourceView {
    fn lines_label(&self, r: &Range<usize>) -> String {
        let first = self.line_of(r.start) + 1;
        let last = self.line_of(r.end.saturating_sub(1).max(r.start)) + 1;
        if first == last {
            first.to_string()
        } else {
            format!("{first}–{last}")
        }
    }
}
