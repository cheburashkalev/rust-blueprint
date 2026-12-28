//! The list, keyboard navigation and inspector share the same filtered order.
use super::*;
use crate::gpui_editor::{
    canvas::{Hint, variable_set_name},
    dock::{Pane, Zone},
    graphite::{self as theme, Icon, glyph},
    scroll::ScrollArea,
    shell::Command,
    sidebar::Filter,
};
use crate::project::Severity;
use gpui::{Div, FontWeight, ScrollHandle, div, rgb};
use std::{cell::Cell, cmp::Ordering, collections::BTreeSet, rc::Rc};

const AMBER: u32 = 0xffca75;
const RED: u32 = 0xff929d;
use crate::gpui_editor::result_ui::*;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Column {
    Severity,
    Message,
    Code,
    #[default]
    Location,
    Node,
    Source,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Target {
    Cargo(usize),
    Local(NodeId),
    Preflight(usize),
    Test(usize),
    Summary,
}

#[derive(Default)]
pub(in crate::gpui_editor) struct Panel {
    size: Rc<Cell<(f32, f32)>>,
    search: Filter,
    query: String,
    severity: Option<Severity>,
    file: Option<String>,
    origin: Option<&'static str>,
    flat: bool,
    collapsed: BTreeSet<String>,
    sort: Column,
    descending: bool,
    scroll: ScrollHandle,
    previous_height: Option<f32>,
    detail: ScrollHandle,
    stack: ScrollHandle,
}
struct Issue {
    target: Target,
    severity: Severity,
    message: String,
    code: String,
    file: String,
    position: Option<(usize, usize)>,
    node: Option<NodeId>,
    label: String,
    origin: &'static str,
}
impl Issue {
    fn color(&self) -> u32 {
        if self.severity == Severity::Error {
            RED
        } else {
            AMBER
        }
    }
    fn location(&self) -> String {
        let file = self.file.rsplit(['/', '\\']).next().unwrap_or_default();
        match self.position {
            Some((l, 0)) => format!("{file}:{l}"),
            Some((l, c)) => format!("{file}:{l}:{c}"),
            _ => file.to_owned(),
        }
    }
    fn compare(&self, other: &Self, col: Column) -> Ordering {
        match col {
            Column::Severity => self.severity.cmp(&other.severity),
            Column::Message => self.message.cmp(&other.message),
            Column::Code => self.code.cmp(&other.code),
            Column::Location => self
                .file
                .cmp(&other.file)
                .then(self.position.cmp(&other.position)),
            Column::Node => self
                .label
                .cmp(&other.label)
                .then(self.node.cmp(&other.node)),
            Column::Source => self.origin.cmp(other.origin),
        }
    }
}
impl Panel {
    fn reset(&mut self) {
        self.scroll.set_offset(Default::default());
        self.collapsed.clear();
    }
    fn matches(&self, r: &Issue) -> bool {
        self.file.as_ref().is_none_or(|f| f == &r.file)
            && self.origin.is_none_or(|o| o == r.origin)
            && (self.query.is_empty()
                || [
                    &*r.file,
                    &r.code,
                    &r.message,
                    &r.label,
                    r.origin,
                    &r.location(),
                ]
                .iter()
                .any(|s| s.to_lowercase().contains(&self.query)))
    }
    fn filtered(&self, all: Vec<Issue>) -> Vec<Issue> {
        let mut rows: Vec<_> = all
            .into_iter()
            .filter(|r| self.matches(r) && self.severity.is_none_or(|s| r.severity == s))
            .collect();
        rows.sort_by(|a, b| {
            let group = if self.flat || self.sort == Column::Location {
                Ordering::Equal
            } else {
                a.file.cmp(&b.file)
            };
            group.then_with(|| {
                let order = a.compare(b, self.sort);
                if self.descending {
                    order.reverse()
                } else {
                    order
                }
            })
        });
        rows
    }
    fn visible(&self, row: &Issue) -> bool {
        self.flat || !self.collapsed.contains(&row.file)
    }
    fn reveal(&self, rows: &[Issue], i: usize) {
        let mut pos = 0;
        for j in 0..=i {
            if !self.flat && (j == 0 || rows[j - 1].file != rows[j].file) {
                pos += 1;
            }
            if j < i && self.visible(&rows[j]) {
                pos += 1;
            }
        }
        self.scroll.scroll_to_item(pos);
    }
}

impl Editor {
    fn diagnostic_rows(&self) -> Vec<Issue> {
        let session = &self.session;
        let doc = session.document.as_ref();
        let root = session.project.as_ref().map(|p| p.workspace_root.as_path());
        let file = |path: Option<&Path>| {
            path.map_or_else(
                || "Workspace".into(),
                |p| {
                    root.and_then(|root| p.strip_prefix(root).ok())
                        .unwrap_or(p)
                        .display()
                        .to_string()
                },
            )
        };
        let active = doc.map(|d| d.path.as_path());
        let node_name = |id: NodeId| {
            session
                .graph()
                .nodes
                .get(&id)
                .map(|n| {
                    variable_set_name(n)
                        .map_or_else(|| n.display_name().into_owned(), |s| format!("SET {s}"))
                })
                .unwrap_or_default()
        };
        let mut rows = Vec::new();
        for (i, p) in session.problems.iter().enumerate() {
            let loc = p.location.as_ref();
            let node = session
                .diagnostic_nodes
                .get(i)
                .copied()
                .flatten()
                .or_else(|| {
                    (self.problem.index == Some(i))
                        .then_some(self.problem.node)
                        .flatten()
                });
            rows.push(Issue {
                target: Target::Cargo(i),
                severity: p.severity,
                message: p.message.clone(),
                code: p.code.clone().unwrap_or_default(),
                file: file(loc.map(|l| l.path.as_path())),
                position: loc.map(|l| (l.line, l.column)),
                node,
                label: node.map(node_name).unwrap_or_default(),
                origin: "rustc",
            });
        }
        for (i, (path, fun, id, m)) in session.preflight.iter().enumerate() {
            let here = Some(path.as_path()) == active && *fun == session.function;
            rows.push(Issue {
                target: Target::Preflight(i),
                severity: Severity::Error,
                message: m.clone(),
                code: String::new(),
                file: file(Some(path)),
                position: None,
                node: Some(*id),
                label: if here {
                    node_name(*id)
                } else {
                    format!("#{}", id.0)
                },
                origin: "Graph",
            });
        }
        let mut local = if session.preflight.is_empty() {
            session.graph().http_issues(&session.handlers)
        } else {
            Vec::new()
        };
        for (id, info) in session.graph().break_target_index() {
            if let Some(error) = info.diagnostic {
                local.push((
                    id,
                    if info.reachable {
                        error
                    } else {
                        format!("Warning: {error}")
                    },
                ));
            }
        }
        for (id, m) in local {
            let severity = if m.starts_with("Warning: ") {
                Severity::Warning
            } else {
                Severity::Error
            };
            rows.push(Issue {
                target: Target::Local(id),
                severity,
                message: m,
                code: String::new(),
                file: file(active),
                position: None,
                node: Some(id),
                label: node_name(id),
                origin: "Graph",
            });
        }
        if let Some(msg) = &session.checks.local_error
            && !rows.iter().any(|r| r.message == *msg)
        {
            rows.push(Issue {
                target: Target::Summary,
                severity: Severity::Error,
                message: msg.clone(),
                code: String::new(),
                file: file(active),
                position: None,
                node: None,
                label: String::new(),
                origin: "Graph",
            });
        }
        for (i, t) in session.test_failures.iter().enumerate() {
            rows.push(Issue {
                target: Target::Test(i),
                severity: Severity::Error,
                message: format!("Test failed · {}", t.name),
                code: String::new(),
                file: file(t.source.as_deref()),
                position: t.line.map(|l| (l, 0)),
                node: None,
                label: t.tested_function.clone().unwrap_or_default(),
                origin: "Tests",
            });
        }
        rows
    }
    fn active_diagnostic(&self, row: &Issue) -> bool {
        match row.target {
            Target::Cargo(i) => self.problem.index == Some(i),
            target => self.problem.auxiliary == Some(target),
        }
    }
    fn open_diagnostic(&mut self, target: Target) -> Result<()> {
        match target {
            Target::Cargo(i) => self.open_problem(i)?,
            Target::Local(id) => self.select_local_issue(id),
            Target::Preflight(i) => {
                let (path, index, id, _) = self
                    .session
                    .preflight
                    .get(i)
                    .cloned()
                    .context("Run Check again")?;
                self.open_source(&path, Some(index))?;
                if self
                    .session
                    .document
                    .as_ref()
                    .is_some_and(|d| d.path == path)
                    && self.session.function == index
                {
                    self.select_local_issue(id);
                }
            }
            Target::Test(i) => {
                self.problem = Focus::default();
                if self
                    .session
                    .test_failures
                    .get(i)
                    .is_some_and(|f| f.source.is_some())
                {
                    self.open_test_failure(i, false)?;
                }
            }
            Target::Summary => {
                self.problem = Focus::default();
                self.show_tab(Tab::Problems);
            }
        }
        if !matches!(target, Target::Cargo(_)) {
            self.problem.auxiliary = Some(target);
        }
        self.problem_panel.detail.set_offset(Default::default());
        if self.problem_panel.size.get().0 < 1150. {
            self.problem_panel.stack.scroll_to_top_of_item(1);
        }
        Ok(())
    }
    pub(in crate::gpui_editor) fn reveal_console_problem(&mut self,index:usize) {
        self.problem_panel=Default::default();
        let rows=self.problem_panel.filtered(self.diagnostic_rows());
        if let Some(i)=rows.iter().position(|r|r.target==Target::Cargo(index)){
            self.problem_panel.reveal(&rows,i);
        }
    }

    pub(in crate::gpui_editor) fn next_problem(&mut self) -> Result<()> {
        self.step_problem(false)
    }
    fn step_problem(&mut self, back: bool) -> Result<()> {
        let panel = &self.problem_panel;
        let rows = panel.filtered(self.diagnostic_rows());
        let visible: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| panel.visible(r))
            .collect();
        ensure!(!visible.is_empty(), "No visible diagnostics");
        let n = visible.len();
        let index = match visible.iter().position(|(_, r)| self.active_diagnostic(r)) {
            Some(i) if back => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
            None if back => n - 1,
            None => 0,
        };
        let (i, row) = visible[index];
        panel.reveal(&rows, i);
        self.open_diagnostic(row.target)
    }
}

impl Editor {
    pub(in crate::gpui_editor) fn problems_panel(&mut self, cx: &mut Context<Self>) -> Div {
        let size = self.problem_panel.size.clone();
        let (width, height) = size.get();
        let search = self
            .problem_panel
            .search
            .field("Search message, code or file…", cx);
        let query = search.read(cx).value().trim().to_lowercase();
        let all = self.diagnostic_rows();
        let files: BTreeSet<_> = all.iter().map(|r| r.file.clone()).collect();
        let origins: BTreeSet<_> = all.iter().map(|r| r.origin).collect();
        let state = &mut self.problem_panel;
        if query != state.query {
            state.query = query;
            state.reset();
        }
        if self.session.job.is_none() {
            if state.file.as_ref().is_some_and(|f| !files.contains(f)) {
                state.file = None;
            }
            if state.origin.is_some_and(|o| !origins.contains(o)) {
                state.origin = None;
            }
        }
        let counts = [None, Some(Severity::Error), Some(Severity::Warning)].map(|s| {
            all.iter()
                .filter(|r| s.is_none_or(|s| r.severity == s) && state.matches(r))
                .count()
        });
        let total = all.len();
        let rows = state.filtered(all);
        let compact = width < 1550.;
        let short = height < 290.;
        let mut toolbar = row(if short { 41. } else { 54. })
            .px_3()
            .gap(px(if compact { 5. } else { 10. }))
            .bg(rgb(0x25272c))
            .border_b_1()
            .border_color(rgb(EDGE))
            .child(glyph(Icon::Alert, AMBER))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(if compact { 15. } else { 18. }))
                    .child("Problems"),
            )
            .child(
                div()
                    .px_2()
                    .rounded(px(5.))
                    .bg(rgb(0x4b3b28))
                    .text_color(rgb(AMBER))
                    .child(total.to_string()),
            );
        for (i, (severity, title, color)) in [
            (None, "All", WHITE),
            (Some(Severity::Error), "Errors", RED),
            (Some(Severity::Warning), "Warnings", AMBER),
        ]
        .into_iter()
        .enumerate()
        {
            let active = state.severity == severity;
            toolbar = toolbar.child(
                row(30.)
                    .id(("problems-level", i))
                    .cursor_pointer()
                    .px_2()
                    .gap_2()
                    .rounded(px(5.))
                    .when(active, |d| d.bg(rgb(0x30445c)))
                    .hover(|s| s.bg(rgb(0x374457)))
                    .child(title)
                    .when(i != 0, |d| {
                        d.child(div().text_color(rgb(color)).child(counts[i].to_string()))
                    })
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.problem_panel.severity = severity;
                        e.problem_panel.reset();
                        cx.notify();
                    })),
            );
        }
        let file = state.file.as_deref().unwrap_or("All files").to_owned();
        let origin = state.origin.unwrap_or("All sources");
        let mut file_options = vec![("All files".into(), None)];
        file_options.extend(files.into_iter().map(|f| (f.clone(), Some(f))));
        let mut source_options = vec![("All sources".into(), None)];
        source_options.extend(origins.into_iter().map(|s| (s.to_owned(), Some(s))));
        toolbar = toolbar
            .child(
                div()
                    .w(px((width * 0.16).clamp(184., 390.)))
                    .flex_shrink_0()
                    .child(search),
            )
            .child(
                self.select_option("problems-file", &file, file_options, cx, |e, f, _, cx| {
                    e.problem_panel.file = f;
                    e.problem_panel.reset();
                    cx.notify();
                })
                .w(px(if compact { 112. } else { 184. }))
                .flex_shrink_0(),
            )
            .child(
                self.select_option(
                    "problems-origin",
                    origin,
                    source_options,
                    cx,
                    |e, o, _, cx| {
                        e.problem_panel.origin = o;
                        e.problem_panel.reset();
                        cx.notify();
                    },
                )
                .w(px(if compact { 119. } else { 170. }))
                .flex_shrink_0(),
            )
            .child(div().flex_1());
        if width > 1980. {
            if self.session.document.is_some() {
                toolbar =
                    toolbar.child(div().max_w(px(230.)).truncate().text_color(rgb(SUB)).child(
                        format!("rust-analyzer · {}", self.session.analyzer.status()),
                    ));
            }
            toolbar = toolbar.child(self.check_summary().mr_2());
        }
        let mut pos = None;
        let mut count = 0;
        for r in rows.iter().filter(|r| self.problem_panel.visible(r)) {
            count += 1;
            if self.active_diagnostic(r) {
                pos = Some(count);
            }
        }
        if count > 0 {
            toolbar = toolbar
                .child(div().font_family("Consolas").child(format!(
                    "{} / {count}",
                    pos.map_or("–".into(), |i| i.to_string())
                )))
                .child(
                    btn("problems-prev", "", Some(Icon::Up), false)
                        .tooltip(|_, cx| cx.new(|_| Hint("Previous problem".into())).into())
                        .on_click(cx.listener(|e, _, _, cx| {
                            let r = e.step_problem(true);
                            e.report(r);
                            cx.notify();
                        })),
                )
                .child(
                    command(
                        cx,
                        "next-problem",
                        if compact { "" } else { "Next problem" },
                        Some(Icon::Down),
                        false,
                        Command::NextProblem,
                    )
                    .when(!compact, |d| {
                        d.child(
                            div()
                                .ml_1()
                                .px_1()
                                .bg(rgb(0x25272c))
                                .text_color(rgb(SUB))
                                .rounded(px(4.))
                                .child(shortcuts::NEXT_DIAGNOSTIC),
                        )
                    })
                    .tooltip(|_, cx| cx.new(|_| Hint("Next problem · Ctrl+F8".into())).into()),
                );
        }
        if self.session.project.is_some() && self.session.job.is_none() {
            toolbar = toolbar.child(command(
                cx,
                "check-again",
                "Recheck",
                Some(Icon::Undo),
                true,
                Command::Recheck,
            ));
        }
        if !self.floating.contains_key(&Pane::Problems) {
            let zone = self.settings.dock.zone(Pane::Problems);
            if zone == Zone::Bottom {
                toolbar = toolbar.child(
                    btn("problems-size", "", Some(Icon::Fit), false)
                        .tooltip(|_, cx| cx.new(|_| Hint("Expand or restore panel".into())).into())
                        .on_click(cx.listener(|e, _, w, cx| {
                            let saved = e.problem_panel.previous_height.take();
                            e.settings.bottom_height = saved.unwrap_or_else(|| {
                                e.problem_panel.previous_height = Some(e.settings.bottom_height);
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
                "problems-close",
                "",
                Some(Icon::Close),
                false,
                Command::Show(zone),
            ));
        }
        let mut root = div()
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
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                ScrollArea::new("problems-controls", toolbar)
                    .axis(gpui::Axis::Horizontal)
                    .flex_shrink_0(),
            );
        let selected = rows
            .iter()
            .find(|r| self.active_diagnostic(r) && self.problem_panel.visible(r));
        let wide = width >= 1150.;
        let inspector_width = if wide {
            (width * 0.397).clamp(510., 1050.)
        } else {
            width.max(390.)
        };
        let table_width = if wide { width - inspector_width } else { width };
        let table = self.issue_table(&rows, table_width, height, total, cx);
        let detail = self.issue_inspector(selected, inspector_width, cx);
        if wide {
            root = root.child(
                div().flex().flex_1().min_h_0().child(table.flex_1()).child(
                    ScrollArea::new("diagnostic-detail", detail.h_full())
                        .track(&self.problem_panel.detail)
                        .axis(gpui::Axis::Vertical)
                        .w(px(inspector_width))
                        .h_full()
                        .bg(rgb(0x222429))
                        .border_l_1()
                        .border_color(rgb(0x43464e)),
                ),
            );
        } else {
            let stack = div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    table
                        .h(px((height - 48.).clamp(148., 360.)))
                        .flex_shrink_0(),
                )
                .when(selected.is_some(), |d| d.child(detail.flex_shrink_0()));
            root = root.child(
                ScrollArea::new("diagnostics-stacked", stack)
                    .track(&self.problem_panel.stack)
                    .min_h_0()
                    .flex_1(),
            );
        }
        root
    }

    fn issue_table(
        &self,
        rows: &[Issue],
        width: f32,
        height: f32,
        total: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let dense = width < 1030. || height < 304.;
        let state = &self.problem_panel;
        let w = (width - 42.).max(600.);
        let columns = [
            (
                Column::Severity,
                "SEVERITY",
                if dense { 96. } else { w * 0.11 },
            ),
            (Column::Message, "MESSAGE", 0.),
            (Column::Code, "CODE", if dense { 120. } else { w * 0.17 }),
            (
                Column::Location,
                "LOCATION",
                if dense { 124. } else { w * 0.15 },
            ),
            (
                Column::Node,
                "GRAPH NODE",
                if dense { 110. } else { w * 0.17 },
            ),
            (Column::Source, "SOURCE", if dense { 82. } else { w * 0.10 }),
        ];
        let mut header = row(if dense { 29. } else { 38. })
            .pl(px(23.))
            .bg(rgb(0x1c1e22))
            .text_size(px(if dense { 11. } else { 12. }))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(SUB));
        for (col, title, cw) in columns {
            let active = col == state.sort;
            header = header.child(
                row(27.)
                    .id(format!("diagnostic-sort-{title}"))
                    .cursor_pointer()
                    .when(cw == 0., |d| d.flex_1())
                    .when(cw > 0., |d| d.w(px(cw)))
                    .gap_1()
                    .when(active, |d| d.text_color(rgb(BLUE)))
                    .hover(|s| s.text_color(rgb(WHITE)))
                    .child(title)
                    .child(if !active {
                        "↕"
                    } else if state.descending {
                        "↓"
                    } else {
                        "↑"
                    })
                    .on_click(cx.listener(move |e, _, _, cx| {
                        let state = &mut e.problem_panel;
                        state.descending = state.sort == col && !state.descending;
                        state.sort = col;
                        state.scroll.set_offset(Default::default());
                        cx.notify();
                    })),
            );
        }
        let mut list = div().size_full().flex().flex_col();
        if rows.is_empty() {
            let text = if total != 0 {
                "No problems match these filters."
            } else {
                match self.session.checks.cargo {
                    checks::Phase::Stale | checks::Phase::Modified
                        if self.session.project.is_some() =>
                    {
                        "Run Check to update workspace diagnostics."
                    }
                    checks::Phase::Checking => "Checking workspace…",
                    checks::Phase::Failed => "Check failed. See Console for details.",
                    _ => "No problems reported.",
                }
            };
            list = list.child(div().px_4().py_3().text_color(rgb(SUB)).child(text));
        }
        let mut end = 0;
        let mut groups = 0;
        for (i, r) in rows.iter().enumerate() {
            if !state.flat && i == end {
                groups += 1;
                end = i + rows[i..]
                    .iter()
                    .take_while(|other| other.file == r.file)
                    .count();
                let name = r.file.clone();
                list = list.child(
                    row(if dense { 27. } else { 38. })
                        .id(("problem-group", i))
                        .px_4()
                        .gap_2()
                        .cursor_pointer()
                        .bg(rgb(0x26292f))
                        .hover(|s| s.bg(rgb(0x303540)))
                        .child(glyph(
                            if state.visible(r) {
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
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .px_2()
                                .rounded(px(4.))
                                .bg(rgb(0x393e48))
                                .child((end - i).to_string()),
                        )
                        .on_click(cx.listener(move |e, _, _, cx| {
                            let hidden = &mut e.problem_panel.collapsed;
                            if !hidden.remove(&name) {
                                hidden.insert(name.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            if !state.visible(r) {
                continue;
            }
            let active = self.active_diagnostic(r);
            let target = r.target;
            let hint = format!("{}  {}  {}", r.message, r.file, r.code);
            let line = row(if dense { 35. } else { 52. })
                .id(("diagnostic-row", i))
                .cursor_pointer()
                .text_size(px(if dense { 13. } else { 15. }))
                .pl(px(20.))
                .border_l(px(3.))
                .border_b_1()
                .border_color(rgb(if active { r.color() } else { 0x30343b }))
                .when(active, |d| d.bg(rgb(0x2b394a)))
                .hover(|s| s.bg(rgb(0x314155)))
                .child(
                    row(24.)
                        .w(px(columns[0].2))
                        .gap_1()
                        .text_color(rgb(r.color()))
                        .child(glyph(Icon::Alert, r.color()))
                        .child(r.severity.label()),
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .pr_2()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if active { WHITE } else { INK }))
                        .child(r.message.clone()),
                )
                .child(
                    cell(columns[2].2, r.code.clone())
                        .font_family("Consolas")
                        .text_color(rgb(SUB)),
                )
                .child(
                    cell(columns[3].2, r.location())
                        .font_family("Consolas")
                        .text_color(rgb(BLUE)),
                )
                .child(cell(columns[4].2, r.label.clone()).font_family("Consolas"))
                .child(cell(columns[5].2, r.origin))
                .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                .on_click(cx.listener(move |e, _, _, cx| {
                    let res = e.open_diagnostic(target);
                    e.report(res);
                    cx.notify();
                }));
            list = list.child(line);
        }
        let mut body = div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(
                ScrollArea::new("diagnostic-list", list)
                    .track(&state.scroll)
                    .axis(gpui::Axis::Vertical)
                    .flex_1()
                    .min_h_0(),
            );
        if height >= 175. || width < 650. {
            let text = if state.flat {
                format!("{} of {total} problems", rows.len())
            } else {
                format!(
                    "{} problems in {groups} file{}",
                    rows.len(),
                    if groups == 1 { "" } else { "s" }
                )
            };
            body = body.child(
                row(if dense { 32. } else { 44. })
                    .px_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(rgb(EDGE))
                    .child(div().text_color(rgb(SUB)).child(text))
                    .child(div().flex_1())
                    .child(
                        btn(
                            "problems-group",
                            if state.flat {
                                "Group by file"
                            } else {
                                "Grouped by file"
                            },
                            Some(Icon::Library),
                            !state.flat,
                        )
                        .on_click(cx.listener(|e, _, _, cx| {
                            e.problem_panel.flat = !e.problem_panel.flat;
                            e.problem_panel.reset();
                            cx.notify();
                        })),
                    ),
            );
        }
        if width < 744. {
            div().min_h_0().child(
                ScrollArea::new("problem-columns", body.w(px(744.)))
                    .axis(gpui::Axis::Horizontal)
                    .size_full(),
            )
        } else {
            body
        }
    }

    fn issue_inspector(&self, selected: Option<&Issue>, width: f32, cx: &mut Context<Self>) -> Div {
        let compact = width < 740.;
        let inset = if compact { 12. } else { 24. };
        let mut body = div()
            .w(px(width))
            .px(px(inset))
            .pt(px(12.))
            .pb_3()
            .flex()
            .flex_col()
            .gap(px(10.))
            .bg(rgb(0x222429));
        let Some(issue) = selected else {
            return body
                .child(
                    row(32.).gap_2().child(glyph(Icon::Graph, BLUE)).child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Diagnostic details"),
                    ),
                )
                .child(
                    div()
                        .text_color(rgb(SUB))
                        .child("Select a problem to inspect the node and available fixes."),
                );
        };
        let color = issue.color();
        let title = issue.message.clone();
        let compiler = matches!(issue.target, Target::Cargo(_));
        let mut head = row(32.).gap_2().child(glyph(Icon::Alert, color)).child(
            div()
                .flex_1()
                .truncate()
                .text_color(rgb(WHITE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(if compact { 15. } else { 18. }))
                .child(title.clone()),
        );
        if issue.node.is_some() {
            let target = issue.target;
            head = head.child(
                btn(
                    "problem-focus",
                    if compact { "" } else { "Focus node" },
                    Some(Icon::Target),
                    true,
                )
                .tooltip(|_, cx| cx.new(|_| Hint("Focus node".into())).into())
                .on_click(cx.listener(move |e, _, _, cx| {
                    let result = e.open_diagnostic(target);
                    e.report(result);
                    cx.notify();
                })),
            );
        }
        if compiler && self.problem.view.is_some() {
            head = head.child(
                command(
                    cx,
                    "problem-source",
                    if compact { "" } else { "Open source" },
                    Some(Icon::File),
                    false,
                    Command::ProblemSource,
                )
                .tooltip(|_, cx| cx.new(|_| Hint("Open source".into())).into()),
            );
        }
        let mut meta = row(20.)
            .gap_2()
            .text_color(rgb(SUB))
            .child(glyph(Icon::File, SUB))
            .child(
                div()
                    .truncate()
                    .font_family("Consolas")
                    .child(issue.location()),
            );
        if let Some(id) = issue.node {
            let function = self
                .session
                .document
                .as_ref()
                .and_then(|d| d.functions.items.get(self.session.function))
                .map(|f| f.name.clone())
                .unwrap_or_default();
            meta = meta
                .child(glyph(Icon::Function, BLUE))
                .child(div().truncate().child(function))
                .child(glyph(Icon::Right, SUB))
                .child(div().truncate().child(issue.label.clone()))
                .child(div().text_color(rgb(BLUE)).child(format!("#{}", id.0)));
        }
        body = body.child(head).child(meta);
        if let Target::Test(i) = issue.target {
            let failure = &self.session.test_failures[i];
            return body
                .child(command(
                    cx,
                    "rerun-failed-test",
                    "Rerun this test",
                    Some(Icon::Run),
                    true,
                    Command::RerunFailedTest(i),
                ))
                .when(failure.tested_function.is_some(), |d| {
                    d.child(command(
                        cx,
                        "tested-function",
                        "Open tested function",
                        None,
                        false,
                        Command::TestFailure(i, true),
                    ))
                });
        }
        let Target::Cargo(i) = issue.target else {
            return body.child(title);
        };
        let focus = &self.problem;
        let p = &self.session.problems[i];
        if let Some(fix) = &focus.preview {
            if let Some(change) = &focus.comparison {
                body = body
                    .child(change.render(width - 2. * inset, issue.severity == Severity::Warning));
            } else {
                body = body
                    .child(
                        div()
                            .text_color(rgb(SUB))
                            .child("Source preview · No matching node change"),
                    )
                    .child(
                        div()
                            .font_family("Consolas")
                            .rounded(px(6.))
                            .overflow_hidden()
                            .child(
                                div()
                                    .bg(rgb(0x30262c))
                                    .text_color(rgb(RED))
                                    .p_2()
                                    .child(format!("− {}", fix.before)),
                            )
                            .child(
                                div()
                                    .bg(rgb(0x1e3331))
                                    .text_color(rgb(0x81e8c1))
                                    .p_2()
                                    .child(format!("+ {}", fix.after)),
                            ),
                    );
            }
            let summary = focus
                .comparison
                .as_ref()
                .map(|c| c.summary())
                .unwrap_or_else(|| fix.message.clone());
            let mut actions = row(34.).gap_2().child(glyph(Icon::Graph, BLUE)).child(
                div()
                    .flex_1()
                    .truncate()
                    .text_color(rgb(INK))
                    .child(summary),
            );
            if fix.applicable && self.session.job.is_none() && !self.session.graph_needs_save() {
                actions = actions.child(
                    row(30.)
                        .id("apply-fix")
                        .gap_1()
                        .px_2()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .child(glyph(Icon::Check, 0x132538))
                        .child("Apply and recheck")
                        .on_click(
                            cx.listener(|e, _, w, cx| e.dispatch(Command::ApplySuggestion, w, cx)),
                        )
                        .bg(rgb(0x98c8ff))
                        .text_color(rgb(0x132538))
                        .font_weight(FontWeight::SEMIBOLD)
                        .hover(|s| s.bg(rgb(0xbad9ff))),
                );
            }
            body = body.child(actions);
            if !fix.applicable {
                body = body.child(
                    div()
                        .text_color(rgb(AMBER))
                        .child("Review manually · compiler could not verify this edit."),
                );
            }
            if focus.comparison.is_some() {
                body = body.child(fix.message.clone());
            }
        } else if !focus.excerpt.is_empty() {
            body = body.child(
                div()
                    .p_2()
                    .bg(rgb(0x191b1f))
                    .font_family("Consolas")
                    .child(focus.excerpt.clone()),
            );
        }
        if !focus.caption.is_empty() {
            body = body.child(div().text_color(rgb(BLUE)).child(focus.caption.clone()));
        }
        body = body.child(title);
        for line in p.explanation.lines() {
            if line != p.message
                && !focus
                    .preview
                    .as_ref()
                    .is_some_and(|fix| line.strip_prefix("help · ") == Some(&fix.message))
            {
                body = body.child(div().text_color(rgb(SUB)).child(line.to_owned()));
            }
        }
        body
    }
}

impl Editor {
    pub(in crate::gpui_editor) fn problem_badge(&self) -> Option<(NodeId, String, u32)> {
        let zone = self.settings.dock.zone(Pane::Problems);
        let shown = match zone {
            Zone::Left => self.settings.left,
            Zone::Right => self.settings.right,
            Zone::Bottom => self.settings.bottom,
        };
        if !self.floating.contains_key(&Pane::Problems)
            && (!shown || self.active_panes[zone.index()] != Pane::Problems)
        {
            return None;
        }
        let id = self.problem.node?;
        let p = self.session.problems.get(self.problem.index?)?;
        if self.selected != Some(id) || self.problem.showing {
            return None;
        }
        Some((
            id,
            p.code
                .clone()
                .unwrap_or_else(|| p.severity.label().to_owned()),
            if p.severity == Severity::Error {
                RED
            } else {
                AMBER
            },
        ))
    }
}

#[cfg(test)]
#[path = "panel_tests.rs"]
mod tests;
