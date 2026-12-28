use super::*;
use crate::gpui_editor::{
    canvas::variable_set_name, problems::preview::console_graph, source::SourceView,
};
use crate::graph::NodeId;

#[derive(Clone, Copy)]
enum Destination {
    Graph,
    Source,
    Problems,
}

impl Editor {
    fn console_issue(&self, id: usize) -> Option<(usize, &Problem)> {
        let report = self.console_panel.reports.get(&id)?;
        self.session
            .problems
            .get(report.index)
            .filter(|p| **p == report.problem)
            .map(|p| (report.index, p))
    }
    fn console_node(&self, id: usize) -> Option<NodeId> {
        let (index, _) = self.console_issue(id)?;
        self.session.diagnostic_nodes.get(index).copied().flatten()
    }
    fn console_location(&self, id: usize) -> String {
        let Some(loc) = self
            .console_panel
            .reports
            .get(&id)
            .and_then(|r| r.problem.location.as_ref())
        else {
            return String::new();
        };
        let path = self
            .session
            .project
            .as_ref()
            .and_then(|p| loc.path.strip_prefix(&p.workspace_root).ok())
            .unwrap_or(&loc.path);
        format!("{}:{}:{}", path.display(), loc.line, loc.column)
    }
    fn console_go(&mut self, id: usize, dest: Destination) {
        let Some((i, _)) = self.console_issue(id) else {
            self.set_status("Diagnostic expired. Run Check again.".into());
            return;
        };
        let result = self.open_problem(i);
        if result.is_ok() {
            match dest {
                Destination::Graph => {
                    self.problem.showing = false;
                    self.show_tab(Tab::Console);
                }
                Destination::Source if self.problem.view.is_some() => {
                    self.problem.showing = true;
                    self.show_tab(Tab::Source);
                }
                _ => {
                    self.problem.showing = false;
                    self.reveal_console_problem(i);
                    self.show_tab(Tab::Problems);
                }
            }
        }
        self.report(result);
    }
    fn nav_button(
        &self,
        id: usize,
        target: Destination,
        short: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let (action, text, icon) = match target {
            Destination::Graph => ("console-node", "Focus node", Icon::Target),
            Destination::Source => ("console-source", "Open source", Icon::Code),
            Destination::Problems => ("console-issue", "View in Problems", Icon::External),
        };
        let primary = matches!(target, Destination::Problems);
        flat_btn(action, if short { "" } else { text }, Some(icon), !primary)
            .when(primary, |d| {
                d.bg(rgb(0x99caff))
                    .text_color(rgb(0x16263a))
                    .hover(|d| d.bg(rgb(0xb9dcff)))
            })
            .when(!primary, |d| d.hover(|d| d.bg(rgb(0x3c4c62))))
            .tooltip(move |_, cx| cx.new(|_| Hint(text.into())).into())
            .on_click(cx.listener(move |e, _, _, cx| {
                e.console_go(id, target);
                cx.stop_propagation();
                cx.notify();
            }))
    }

    fn snippet(&self, id: usize) -> Div {
        let mut d = row(32.)
            .gap_3()
            .px_2()
            .min_w_0()
            .flex_1()
            .font_family("Consolas")
            .text_size(px(15.))
            .overflow_hidden();
        let problem = &self.console_panel.reports[&id].problem;
        if let Some(loc) = &problem.location
            && let Some(line) = &loc.checked_line
        {
            let code = SourceView::console_snippet(line, loc.column);
            d = d
                .child(div().text_color(rgb(SUB)).child(loc.line.to_string()))
                .child(div().w(px(1.)).h(px(19.)).bg(rgb(EDGE)))
                .child(code);
        } else {
            d = d.child(div().truncate().child(problem.message.clone()));
        }
        d
    }
    fn help(&self, id: usize) -> Div {
        let p = &self.console_panel.reports[&id].problem;
        let mut d = row(30.)
            .gap_2()
            .min_w_0()
            .flex_1()
            .font_family("Segoe UI")
            .text_size(px(14.))
            .child(glyph(Icon::Alert, AMBER));
        if let Some(fix) = p.suggestions.first() {
            d = d.child(div().truncate().child(fix.message.clone()));
            if !fix.replacement.is_empty() {
                d = d.child(
                    div()
                        .max_w(px(240.))
                        .truncate()
                        .font_family("Consolas")
                        .text_color(rgb(GREEN))
                        .child(fix.replacement.clone()),
                );
            }
        } else {
            d = d.child(
                div().truncate().child(
                    p.explanation
                        .lines()
                        .next()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&p.message)
                        .to_owned(),
                ),
            );
        }
        d
    }
    pub(super) fn console_detail(&self, id: usize, width: f32, cx: &mut Context<Self>) -> Div {
        let problem = &self.console_panel.reports[&id].problem;
        let tint = if problem.severity == Severity::Error {
            RED
        } else {
            AMBER
        };
        let node = self.console_node(id);
        let mut head = row(34.).gap_2().child(glyph(Icon::Alert, tint)).child(
            div()
                .flex_1()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(17.))
                .text_color(rgb(WHITE))
                .child(problem.message.clone()),
        );
        if node.is_some() {
            head = head.child(self.nav_button(id, Destination::Graph, false, cx));
        }
        if problem.location.is_some() {
            head = head.child(self.nav_button(id, Destination::Source, width < 740., cx));
        }
        head = head.child(
            btn("console-hide-detail", "", Some(Icon::Close), false).on_click(cx.listener(
                |e, _, _, cx| {
                    e.console_panel.selected = None;
                    cx.notify();
                },
            )),
        );
        let mut body = div()
            .w_full()
            .flex()
            .flex_col()
            .px_4()
            .py_3()
            .gap_3()
            .child(head);
        if let Some(graph) =
            node.and_then(|n| console_graph(self.session.graph(), n, width - 44., tint))
        {
            body = body.child(graph);
        } else {
            let raw = &self.console[id..self.console_panel.reports[&id].end];
            body = body.child(
                div()
                    .font_family("Consolas")
                    .p_2()
                    .text_color(rgb(SUB))
                    .child(raw.trim().to_string()),
            );
        }
        body.child(
            row(40.)
                .px_2()
                .bg(rgb(0x1a1c21))
                .rounded(px(5.))
                .child(self.snippet(id))
                .child(
                    div()
                        .max_w(px(width * 0.4))
                        .truncate()
                        .font_family("Consolas")
                        .text_color(rgb(BLUE))
                        .child(self.console_location(id)),
                ),
        )
        .child(row(36.).gap_2().child(self.help(id)).child(self.nav_button(
            id,
            Destination::Problems,
            false,
            cx,
        )))
    }

    pub(super) fn console_line(
        &self,
        i: usize,
        width: f32,
        font: f32,
        h: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let state = &self.console_panel;
        let log = &state.log;
        let r = log.rows.get(i)?;
        let width = (width - 12.).max(160.);
        let mut d = row(h)
            .id(("console-line", i))
            .min_w(px(width))
            .px_3()
            .gap_2()
            .whitespace_nowrap();
        if let Kind::Snippet(id) | Kind::Help(id) = r.kind {
            d = d
                .w(px(width))
                .bg(rgb(0x222b37))
                .border_l_2()
                .border_color(rgb(AMBER))
                .pl(px(if width > 850. { 155. } else { 14. }))
                .font_family("Segoe UI")
                .text_size(px(14.));
            if r.kind == Kind::Snippet(id) {
                d = d.child(self.snippet(id));
                if self.console_node(id).is_some() {
                    d = d.child(self.nav_button(id, Destination::Graph, width < 550., cx));
                }
                d = d.child(self.nav_button(id, Destination::Source, true, cx));
            } else {
                d = d.child(self.help(id)).child(self.nav_button(
                    id,
                    Destination::Problems,
                    width < 550.,
                    cx,
                ));
            }
            return Some(d);
        }
        let (tag, icon, tint) = match r.kind {
            Kind::Command => ("cargo", Icon::Console, BLUE),
            Kind::Directory => ("cwd", Icon::Folder, SUB),
            Kind::Running => ("Running", Icon::Run, GREEN),
            Kind::Build => ("Finished", Icon::Check, GREEN),
            Kind::Output | Kind::Fold(_) => ("stdout", Icon::Console, BLUE),
            Kind::Error(_) => ("error", Icon::Alert, RED),
            Kind::Warning(_) => ("warning", Icon::Alert, AMBER),
            _ => ("", Icon::File, SUB),
        };
        let program = state.stream == Stream::Program || state.stream == Stream::Raw;
        let fold = matches!(r.kind, Kind::Fold(_));
        let toggle = matches!(r.kind, Kind::Command) || fold;
        let selected = r.kind.issue().is_some() && r.kind.issue() == state.selected;
        if selected {
            d = d.bg(rgb(0x293b50)).border_l_2().border_color(rgb(tint));
        }
        let gutter = if program && r.kind != Kind::Running {
            76.
        } else if width < 840. {
            66.
        } else {
            147.
        };
        let mut prefix = row(h)
            .w(px(gutter))
            .gap_2()
            .text_color(rgb(tint))
            .text_size(px(15.))
            .font_weight(FontWeight::BOLD);
        if !r.continuation {
            if program && r.kind != Kind::Running {
                let n = if r.number == 0 { i + 1 } else { r.number };
                prefix = prefix
                    .justify_end()
                    .pr_3()
                    .border_r_1()
                    .border_color(rgb(EDGE))
                    .text_color(rgb(SUB))
                    .text_size(px(13.))
                    .child(n.to_string());
            } else if !tag.is_empty() {
                prefix = prefix
                    .child(div().w(px(18.)).when(toggle, |d| {
                        d.child(glyph(
                            if state.full && !fold {
                                Icon::Down
                            } else {
                                Icon::Right
                            },
                            tint,
                        ))
                    }))
                    .child(glyph(icon, tint))
                    .when(width >= 840., |d| d.child(tag));
            }
        }
        let mut styles = Vec::new();
        let hits = &log.hits;
        let first = hits.partition_point(|(row, _)| *row < i);
        for (j, (_, range)) in hits[first..]
            .iter()
            .take_while(|(row, _)| *row == i)
            .enumerate()
        {
            styles.push((
                range.clone(),
                HighlightStyle {
                    background_color: Some(
                        rgb(if j + first == log.hit {
                            0x815619
                        } else {
                            0x514122
                        })
                        .into(),
                    ),
                    color: Some(rgb(0xfff0c5).into()),
                    ..Default::default()
                },
            ));
        }
        if styles.is_empty() {
            if let Some(start) = r.text.find(char::from(96))
                && let Some(last) = r.text.rfind(char::from(96))
                && last > start
            {
                styles.push((
                    start..last + 1,
                    HighlightStyle {
                        color: Some(rgb(0xffdb96).into()),
                        ..Default::default()
                    },
                ));
            } else if r.kind == Kind::Command {
                let mut pos = 0;
                for word in r.text.split_inclusive(' ') {
                    if word.starts_with('-') {
                        styles.push((
                            pos..pos + word.len(),
                            HighlightStyle {
                                color: Some(rgb(BLUE).into()),
                                ..Default::default()
                            },
                        ));
                    }
                    pos += word.len();
                }
            }
        }
        let content = StyledText::new(r.text.clone()).with_highlights(styles);
        let room = width - gutter - 48. - r.text.chars().count() as f32 * font * 0.56;
        d = d.child(prefix).child(
            div()
                .flex_shrink_0()
                .text_color(rgb(if fold { BLUE } else { INK }))
                .child(content),
        );
        if let Some(id) = r.kind.issue() {
            let report = &state.reports[&id];
            let detail = self.console[id..report.end].trim().to_owned();
            if !r.continuation {
                if let Some(code) = &report.problem.code
                    && room > 650.
                {
                    d = d.child(
                        div()
                            .ml_4()
                            .text_size(px(13.))
                            .text_color(rgb(SUB))
                            .child(code.clone()),
                    );
                }
                d = d.child(div().flex_1());
                if room > 360. && report.problem.location.is_some() {
                    d = d.child(
                        row(28.)
                            .id(("console-site", i))
                            .max_w(px(215.))
                            .gap_1()
                            .text_color(rgb(BLUE))
                            .hover(|d| d.text_color(rgb(WHITE)))
                            .child(glyph(Icon::File, BLUE))
                            .child(div().truncate().child(self.console_location(id)))
                            .on_click(cx.listener(move |e, _, _, cx| {
                                e.console_go(id, Destination::Source);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    );
                }
                if room > 160.
                    && let Some(node) = self.console_node(id)
                {
                    let name = self
                        .session
                        .graph()
                        .nodes
                        .get(&node)
                        .map(|n| {
                            if variable_set_name(n).is_some() {
                                "SET".into()
                            } else {
                                n.display_name().into_owned()
                            }
                        })
                        .unwrap_or_default();
                    d = d.child(
                        row(28.)
                            .id(("console-origin", i))
                            .ml_3()
                            .w(px(126.))
                            .gap_1()
                            .text_color(rgb(BLUE))
                            .hover(|d| d.text_color(rgb(WHITE)))
                            .child(glyph(Icon::Graph, BLUE))
                            .child(div().truncate().child(format!("{name} #{}", node.0)))
                            .on_click(cx.listener(move |e, _, _, cx| {
                                e.console_go(id, Destination::Graph);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    );
                }
                if room > 40. {
                    d = d.child(glyph(
                        if selected && log.options.inline.is_some() {
                            Icon::Down
                        } else {
                            Icon::Right
                        },
                        SUB,
                    ));
                }
            }
            d = d
                .cursor_pointer()
                .hover(|d| d.bg(rgb(0x293749)))
                .tooltip(move |_, cx| cx.new(|_| Hint(detail.clone())).into())
                .on_click(cx.listener(move |e, _, _, cx| {
                    e.console_panel.selected = (!selected).then_some(id);
                    e.console_panel.paused = true;
                    cx.notify();
                }));
        } else if toggle {
            if !r.continuation && room > 175. {
                d = d.child(div().flex_1()).child(
                    div()
                        .text_color(rgb(BLUE))
                        .font_family("Segoe UI")
                        .text_size(px(14.))
                        .child(if fold {
                            "Expand output"
                        } else if state.full {
                            "Short command"
                        } else {
                            "Full command"
                        }),
                );
            }
            d = d
                .cursor_pointer()
                .hover(|d| d.bg(rgb(0x253143)))
                .on_click(cx.listener(move |e, _, _, cx| {
                    let panel = &mut e.console_panel;
                    if fold {
                        panel.expanded = true;
                    } else {
                        panel.full ^= true;
                    }
                    panel.paused = true;
                    cx.notify();
                }));
        }
        Some(d)
    }
}
