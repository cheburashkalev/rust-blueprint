//! Console keeps the complete runner output separate from filtering and folding.
use super::{
    Editor, Tab,
    canvas::Hint,
    dock::{Pane, Zone},
    graphite::{self as theme, Icon, glyph},
    result_ui::*,
    scroll::ScrollArea,
    shell::{self, Command},
    sidebar::Filter,
};
use crate::project::{Problem, Severity};
use gpui::{
    ClipboardItem, Context, Div, Focusable, FontWeight, HighlightStyle, MouseButton,
    ScrollStrategy, StyledText, UniformListScrollHandle, Window, div, prelude::*, px, rgb,
    uniform_list,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};
mod diagnostic;
mod log;
#[cfg(test)]
mod tests;
mod toolbar;
use log::{Kind, Log, Options, Stream};
const GREEN: u32 = 0x75dfbe;
const AMBER: u32 = 0xffca75;
const RED: u32 = 0xff929d;
const FIELD: &str = "Find in console…";

struct Report {
    end: usize,
    index: usize,
    problem: Problem,
}
#[derive(Default, Clone, Copy)]
enum Mode {
    #[default]
    Run,
    Check,
    Trace,
    Debug,
}

#[derive(Default)]
pub(super) struct Panel {
    size: Rc<Cell<(f32, f32)>>,
    log: Log,
    reports: BTreeMap<usize, Report>,
    pending: Option<(usize, Problem)>,
    selected: Option<usize>,
    stream: Stream,
    search: Filter,
    scroll: UniformListScrollHandle,
    start: usize,
    mode: Mode,
    outcome: Option<(usize, String)>,
    wrap: bool,
    paused: bool,
    full: bool,
    expanded: bool,
    previous_height: Option<f32>,
    input_active: bool,
    reveal: bool,
}
impl Panel {
    pub fn reset(&mut self) {
        *self = Self {
            size: self.size.clone(),
            wrap: self.wrap,
            previous_height: self.previous_height,
            ..Default::default()
        };
    }
    pub fn start(&mut self, check: bool, trace: bool, debug: bool) {
        self.reset();
        self.mode = if check {
            Mode::Check
        } else if debug {
            Mode::Debug
        } else if trace {
            Mode::Trace
        } else {
            Mode::Run
        };
    }
    pub fn diagnostic(&mut self, issues: &[Problem]) {
        self.pending = issues.last().map(|p| (issues.len() - 1, p.clone()));
    }
    pub fn output(&mut self, at: usize, text: &str) {
        // Cargo emits the checked diagnostic immediately before its rendered text.
        if let Some((index, problem)) = self.pending.take()
            && !text.is_empty()
            && text.contains(&problem.message)
        {
            self.reports.insert(
                at,
                Report {
                    end: at + text.len(),
                    index,
                    problem,
                },
            );
        }
    }
    pub fn finish(&mut self, end: usize, outcome: &str, current: bool) {
        self.outcome = Some((end, outcome.to_owned()));
        self.input_active = false;
        if !current {
            self.selected = None;
            self.reports.clear();
            self.log = Default::default();
        }
    }
    fn latest(&mut self) {
        if !self.log.rows.is_empty() {
            self.scroll
                .scroll_to_item(self.log.rows.len() - 1, ScrollStrategy::Bottom);
        }
    }
    fn jump(&mut self, back: bool) {
        let n = self.log.hits.len();
        if n == 0 {
            return;
        }
        self.log.hit = (self.log.hit + if back { n - 1 } else { 1 }) % n;
        self.reveal = true;
    }
    fn clear(&mut self, len: usize) {
        // Only hide the visible transcript. Test failure discovery and the raw
        // transcript parser still depend on earlier output, as does live input.
        self.start = len;
        self.selected = None;
        self.expanded = false;
        self.reveal = false;
        self.log = Log::default();
    }
}

impl Editor {
    // A focused terminal must see printable keys before graph shortcuts (F, C,
    // etc.) consume them. Only escape/relevant terminal bytes are intercepted;
    // Ctrl+F still focuses the separate search field.
    pub(super) fn bind_console_keys(cx: &mut Context<Self>) -> gpui::Subscription {
        let editor = cx.weak_entity();
        cx.intercept_keystrokes(move |event, w, app| {
            let Some(editor) = editor.upgrade() else {
                return;
            };
            let active = {
                let e = editor.read(app);
                e.console_open()
                    && e.console_focus.is_focused(w)
                    && e.session.job.as_ref().is_some_and(|j| j.accepts_input())
            };
            if !active {
                return;
            }
            if event.keystroke.key == "escape"
                && event.keystroke.modifiers == gpui::Modifiers::default()
            {
                if editor.update(app, |e, cx| e.cancel_console_input(w, cx)) {
                    app.stop_propagation();
                }
            } else if let Some(bytes) = shell::console_input(&event.keystroke)
                && editor
                    .read(app)
                    .session
                    .job
                    .as_ref()
                    .is_some_and(|j| j.send_input(bytes))
            {
                app.stop_propagation();
            }
        })
    }

    pub(super) fn console_open(&self) -> bool {
        let zone = self.settings.dock.zone(Pane::Console);
        let visible = match zone {
            Zone::Bottom => self.settings.bottom,
            Zone::Left => self.settings.left,
            Zone::Right => self.settings.right,
        };
        self.floating.contains_key(&Pane::Console)
            || (visible && self.active_panes[zone.index()] == Pane::Console)
    }
    pub(super) fn prepare_console_drawer(&mut self) {
        if self.console_panel.size.get().1 == 0. && self.settings.bottom_height < 330. {
            self.settings.bottom_height = 396.;
        }
    }
    pub(super) fn sync_console_input_focus(&mut self, w: &Window) {
        self.console_panel.input_active = self.console_open()
            && self.session.job.as_ref().is_some_and(|j| j.accepts_input())
            && self.console_focus.is_focused(w);
    }
    pub(super) fn cancel_console_input(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.console_open() {
            return false;
        }
        if self.console_focus.is_focused(w) {
            self.console_panel.input_active = false;
        } else if self
            .console_panel
            .search
            .field(FIELD, cx)
            .read(cx)
            .focus_handle(cx)
            .is_focused(w)
        {
            self.console_tail(cx);
        } else {
            return false;
        }
        w.focus(&self.focus, cx);
        cx.notify();
        true
    }
    pub(super) fn focus_console_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.console_panel.input_active = false;
        self.console_panel
            .search
            .field(FIELD, cx)
            .update(cx, |f, cx| f.focus_and_select_all(w, cx));
        cx.notify();
    }
    fn console_tail(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.console_panel;
        state.paused = false;
        state
            .search
            .field(FIELD, cx)
            .update(cx, |f, cx| f.set_value("", cx));
        state.latest();
        cx.notify();
    }
    pub(super) fn render_console(&mut self, cx: &mut Context<Self>) -> Div {
        let size = self.console_panel.size.clone();
        let (width, height) = size.get();
        let width = width.max(240.);
        let active = self.session.job.is_some();
        let interactive = self.session.job.as_ref().is_some_and(|j| j.accepts_input());
        let state = &mut self.console_panel;
        let query = state.search.field(FIELD, cx).read(cx).value().to_owned();
        let searching = !query.is_empty();
        let changed = query != state.log.options.query;
        let stream = state.stream;
        let selected = state.selected.filter(|id| {
            state.reports.get(id).is_some_and(|r| {
                stream == Stream::All
                    || stream == Stream::Build
                    || matches!(
                        (stream, r.problem.severity),
                        (Stream::Errors, Severity::Error) | (Stream::Warnings, Severity::Warning)
                    )
            })
        });
        let right = if selected.is_some() && width >= 1500. {
            (width * 0.364).clamp(634., 932.)
        } else {
            0.
        };
        let left = width - right;
        let narrow = left < 840.;
        let compact = width < 1500.;
        let font = if narrow { 14. } else { 16. };
        let line_h = if stream == Stream::Program || stream == Stream::Raw {
            23.
        } else {
            34.
        };
        let cols = if state.wrap {
            ((left - if narrow { 115. } else { 205. }) / (font * 0.56)).max(6.) as usize
        } else {
            0
        };
        let opts = Options {
            stream,
            query,
            columns: cols,
            inline: selected.filter(|_| right == 0.),
            full_command: state.full,
            fold: !active && !state.expanded && !searching && stream == Stream::All,
            start: state.start,
        };
        let mut end = self.console.len();
        if stream != Stream::Raw
            && let Some((n, s)) = &state.outcome
            && *n == end
            && self.console.ends_with(&format!("\n{s}\n"))
        {
            end = end.saturating_sub(s.len() + 2).max(state.start);
        }
        let updated = state.log.sync(&self.console[..end], &state.reports, opts);
        let count = state.log.rows.len();
        if (changed || state.reveal)
            && let Some((i, _)) = state.log.hits.get(state.log.hit)
        {
            state.scroll.scroll_to_item(*i, ScrollStrategy::Center);
        } else if updated && !state.paused && !searching {
            state.latest();
        }
        state.reveal = false;
        let scroll = state.scroll.clone();
        let widest = state.log.widest;
        let toolbar = self.console_toolbar(compact, active, cx);
        let mut log = div()
            .id("run-console")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(0x1b1d22));
        if count == 0 {
            let msg = if active {
                "Waiting for output…"
            } else if end == self.console_panel.start {
                "Run or check the project to see output."
            } else {
                "No output in this filter."
            };
            log = log.child(div().flex_1().p_4().text_color(rgb(SUB)).child(msg));
        } else {
            let list = uniform_list(
                "console-lines",
                count,
                cx.processor(move |e, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|i| e.console_line(i, left, font, line_h, cx))
                        .collect()
                }),
            )
            .size_full()
            .font_family("Consolas")
            .text_size(px(font))
            .when(!self.console_panel.wrap, |d| {
                d.with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
                    .with_width_from_item(widest)
            });
            log = log.child(
                ScrollArea::list("console-transcript", list, Some(scroll))
                    .min_h_0()
                    .flex_1(),
            );
        }
        if interactive {
            log = log
                .key_context("ConsoleInput")
                .track_focus(&self.console_focus)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|e, _, w, cx| {
                        w.focus(&e.console_focus, cx);
                        e.console_panel.input_active = true;
                        cx.notify();
                    }),
                );
        }
        if height >= 156.
            && let Some(bar) = self.console_status(interactive, searching, left, cx)
        {
            log = log.child(bar);
        }
        let mut body = div().flex().flex_1().min_h_0().min_w_0().child(log);
        if right > 0.
            && let Some(id) = selected
        {
            body = body.child(
                ScrollArea::new("console-inspector", self.console_detail(id, right, cx))
                    .w(px(right))
                    .flex_shrink_0()
                    .h_full()
                    .border_l_1()
                    .border_color(rgb(0x494f5a))
                    .bg(rgb(0x222429)),
            );
        }
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .text_color(rgb(INK))
            .text_size(px(14.))
            .bg(rgb(SHEET))
            .child(
                gpui::canvas(
                    move |b, w, _| {
                        let new = (f32::from(b.size.width), f32::from(b.size.height));
                        if size.replace(new) != new {
                            w.request_animation_frame();
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                ScrollArea::new("console-tools", toolbar)
                    .axis(gpui::Axis::Horizontal)
                    .flex_shrink_0(),
            )
            .child(body)
    }
}
