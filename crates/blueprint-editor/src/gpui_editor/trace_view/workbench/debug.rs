//! Debugger tables keep adapter identities separate from their display order.
use super::*;
use crate::gpui_editor::{
    DebugStopHistoryEntry, breakpoints::Breakpoint, canvas::breakpoint_marker,
};
use crate::project::{DebugCommand, DebugSnapshot};
use std::path::Path;

fn source_label(path: &Path, root: Option<&Path>) -> String {
    root.and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path)
        .display()
        .to_string()
}

impl Editor {
    fn recorded_context(&self) -> Option<&DebugStopHistoryEntry> {
        let live = self.session.debug_snapshot.as_ref();
        self.selected_watch_stop()
            .or_else(|| {
                (live.is_none()
                    && !self
                        .session
                        .job
                        .as_ref()
                        .is_some_and(|j| j.is_debug_session()))
                .then(|| self.session.debug_stop_history.back())
                .flatten()
            })
            .filter(|entry| live.is_none_or(|s| s.stop_sequence != entry.snapshot.stop_sequence))
    }

    fn frame_snapshot(&self) -> Option<&DebugSnapshot> {
        match self.recorded_context() {
            Some(entry) => self.recorded_values(entry),
            None => self.session.debug_snapshot.as_ref(),
        }
    }

    pub(super) fn frame_locals(&self, width: f32, query: &str, cx: &mut Context<Self>) -> Div {
        let recorded = self.recorded_context().is_some();
        let Some(snapshot) = self.frame_snapshot() else {
            return notice(if recorded {
                "No variables were captured for this frame."
            } else {
                "Pause execution to inspect local variables."
            });
        };
        let sort = self.trace_workbench.sort(Table::Locals);
        let mut vars = snapshot
            .locals
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                query.is_empty()
                    || [&v.name, &v.value]
                        .iter()
                        .any(|s| s.to_lowercase().contains(query))
                    || v.type_name
                        .as_ref()
                        .is_some_and(|t| t.to_lowercase().contains(query))
            })
            .collect::<Vec<_>>();
        vars.sort_by(|(_, a), (_, b)| {
            sort.order(match sort.column {
                Col::Type => return sort.optional(a.type_name.as_deref(), b.type_name.as_deref()),
                Col::Value => sorting::value(&a.value, &b.value),
                _ => sorting::text(&a.name, &b.name),
            })
        });
        let name = width * 0.34;
        let ty = width * 0.25;
        let mut list = div().size_full().flex().flex_col();
        if vars.is_empty() {
            list = list.child(notice(if query.is_empty() {
                "No locals available for this frame."
            } else {
                "No matching locals."
            }));
        }
        for (index, v) in vars {
            let open = if recorded {
                v.children.as_ref().is_some_and(|c| !c.is_empty())
            } else {
                v.expanded
            };
            let expandable = !recorded && v.variables_reference.is_some();
            let hint = variable_hint(&v.name, &v.value, v.type_name.as_deref());
            let seq = snapshot.stop_sequence;
            let frame = snapshot.selected_frame_id;
            let thread = snapshot.thread_id;
            list =
                list.child(
                    data_row(false, 32.)
                        .id(("frame-local", index))
                        .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
                        .when(expandable, |r| {
                            r.cursor_pointer()
                                .hover(|s| s.bg(rgb(theme::HOVER)))
                                .on_click(cx.listener(move |ed, _, _, cx| {
                                    if let Some(s) = ed.session.debug_snapshot.as_ref()
                                        && (s.stop_sequence, s.thread_id, s.selected_frame_id)
                                            == (seq, thread, frame)
                                    {
                                        ed.send_debug_command(DebugCommand::ToggleVariable(vec![
                                            index,
                                        ]));
                                        cx.notify();
                                    }
                                }))
                        })
                        .child(
                            row(30.)
                                .w(px(name))
                                .child(div().w(px(19.)).text_color(rgb(theme::ACCENT)).child(
                                    if open {
                                        "▾"
                                    } else if expandable {
                                        "▸"
                                    } else {
                                        ""
                                    },
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .font_family("Consolas")
                                        .child(v.name.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .pr_2()
                                .truncate()
                                .text_color(rgb(MINT))
                                .font_family("Consolas")
                                .child(v.value.clone()),
                        )
                        .child(
                            mono(
                                ty - 10.,
                                display_debug_type(v.type_name.as_deref().unwrap_or_default()),
                            )
                            .text_color(rgb(TYPE)),
                        ),
                );
            if open && let Some(children) = v.children.as_ref() {
                let id = format!("local-{frame}-{index}");
                list = list.child(if recorded {
                    historical_debug_variable_tree(&id, children, 1, "")
                } else {
                    debug_variable_tree(
                        cx,
                        &id,
                        children,
                        vec![index],
                        1,
                        DebugCommand::ToggleVariable,
                    )
                });
            }
        }
        if !recorded && let Some(token) = snapshot.locals.last().and_then(|v| v.next_page) {
            list = list.child(
                button("more-locals", "Load more…", false).on_click(cx.listener(
                    move |ed, _, _, cx| {
                        ed.send_debug_command(DebugCommand::LoadVariablePage(token));
                        cx.notify();
                    },
                )),
            );
        }
        column()
            .flex_1()
            .child(self.trace_workbench.header(
                Table::Locals,
                &[(Col::Name, name), (Col::Value, 0.), (Col::Type, ty)],
                cx,
            ))
            .child(
                ScrollArea::new("frame-locals", list)
                    .axis(gpui::Axis::Vertical)
                    .track(&self.trace_workbench.locals_scroll)
                    .flex_1()
                    .min_h_0(),
            )
    }

    fn debug_root(&self, cx: &mut Context<Self>) -> Div {
        column()
            .flex_1()
            .bg(rgb(SHEET))
            .text_color(rgb(theme::TEXT))
            .text_size(px(14.))
            .child(self.debugger_tabs(Some(self.visible_trace_events().count()), cx))
            .when(self.session.trace_map_stale, |root| {
                root.child(
                    notice("Source changed since this run. Recorded locations may be stale.")
                        .py_1()
                        .text_color(rgb(theme::WARNING)),
                )
            })
    }

    pub(in crate::gpui_editor::trace_view) fn stack_dashboard(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Div {
        let field = self
            .trace_workbench
            .frame_search
            .field("Find frame or file…", cx);
        let query = field.read(cx).value().trim().to_lowercase();
        let root = self.debug_root(cx);
        let recorded = self.recorded_context();
        let Some(snapshot) = recorded
            .map(|entry| self.recorded_stack(entry))
            .or(self.session.debug_snapshot.as_ref())
        else {
            return root
                .child(
                    bar()
                        .child(glyph(Icon::Collection, theme::ACCENT))
                        .child("Call Stack"),
                )
                .child(notice(
                    "Pause execution or select a recorded stop in Data Flow to inspect its frames.",
                ));
        };
        let width = self.trace_panel_width.get();
        let left = width * 0.58;
        let seq = snapshot.stop_sequence;
        let thread = snapshot.thread_id;
        let selected = self
            .recorded_frame_selection
            .filter(|(s, t, _)| recorded.is_some() && *s == seq && *t == thread)
            .map_or(snapshot.selected_frame_id, |(_, _, id)| id);
        let mut tools = bar().child(div().w(px((left * 0.32).min(315.))).child(field));
        if let Some(entry) = recorded {
            let threads = std::iter::once(entry.snapshot.thread_id)
                .chain(entry.inspected_frames.keys().map(|&(id, _)| id))
                .collect::<BTreeSet<_>>();
            let options = threads
                .into_iter()
                .map(|id| {
                    let name = snapshot
                        .threads
                        .iter()
                        .find(|t| t.id == id)
                        .map_or_else(|| format!("Thread #{id}"), |t| thread_label(&t.name, id));
                    (name, id)
                })
                .collect::<Vec<_>>();
            let current = options
                .iter()
                .find(|(_, id)| *id == thread)
                .map(|(s, _)| s.clone())
                .unwrap_or_default();
            tools = tools.child(div().w(px(180.)).child(self.picker(
                "recorded-thread",
                &current,
                options.iter().map(|(s, _)| s.clone()).collect(),
                InputMode::DebugTarget,
                cx,
                move |ed, choice, _, cx| {
                    if let Some((_, id)) = options.iter().find(|(s, _)| s == choice) {
                        ed.select_recorded_thread(seq, *id);
                        cx.notify();
                    }
                },
            )));
        } else {
            tools = tools.child(self.debug_thread_selector(snapshot, cx));
            if let Some(back) = self.return_to_stop_control(cx) {
                tools = tools.child(back);
            }
        }
        let state = if recorded.is_some() {
            "Recorded"
        } else {
            "Paused"
        };
        tools = tools.child(
            div()
                .ml_auto()
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .text_color(rgb(theme::WARNING))
                .child(format!("{state}  #{seq}  ·  {}", snapshot.reason)),
        );
        let map = self.session.trace_map.as_ref();
        let project = self.debugger_root();
        let mut frames = user_debug_frames(self.services.documents, &snapshot.frames, map)
            .into_iter()
            .enumerate()
            .filter_map(|(i, f)| {
                let function = graph_frame_label(&f.name, map);
                let file = f
                    .source
                    .as_deref()
                    .map(|p| source_label(p, project.as_deref()))
                    .unwrap_or_default();
                (query.is_empty()
                    || function.to_lowercase().contains(&query)
                    || file.to_lowercase().contains(&query))
                .then_some((i, f, function, file))
            })
            .collect::<Vec<_>>();
        let sort = self.trace_workbench.sort(Table::Frames);
        frames.sort_by(|(i, a, af, ap), (j, b, bf, bp)| {
            sort.order(match sort.column {
                Col::Function => sorting::text(af, bf),
                Col::File => sorting::text(ap, bp),
                Col::Line => return sort.optional(a.line, b.line),
                _ => i.cmp(j),
            })
        });
        let file_width = left * 0.38;
        let mut list = div().size_full().flex().flex_col();
        if frames.is_empty() {
            list = list.child(notice("No matching user frames on this thread."));
        }
        for (depth, frame, function, file) in frames {
            let id = frame.id;
            let top = snapshot.frames.first().is_some_and(|f| f.id == id);
            let saved = recorded.map(|_| frame.clone());
            let hint = format!(
                "{} · {}:{}",
                frame.name,
                frame.source.as_deref().unwrap_or(Path::new("")).display(),
                frame.line.map_or(0, |n| n + 1)
            );
            list = list.child(
                data_row(id == selected, 36.)
                    .id(format!("debug-frame-{id}"))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
                    .child(
                        mono(
                            96.,
                            if top {
                                format!("▶ {depth}")
                            } else {
                                format!("  {depth}")
                            },
                        )
                        .text_color(rgb(if top {
                            theme::WARNING
                        } else {
                            theme::QUIET
                        })),
                    )
                    .child(
                        row(32.)
                            .flex_1()
                            .gap_2()
                            .child(glyph(Icon::Function, theme::ACCENT))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .font_family("Consolas")
                                    .child(function),
                            ),
                    )
                    .child(cell(file_width, file).text_color(rgb(theme::BODY)))
                    .child(
                        mono(
                            84.,
                            frame
                                .line
                                .map_or_else(|| "—".into(), |line| (line + 1).to_string()),
                        )
                        .text_color(rgb(theme::ACCENT)),
                    )
                    .on_click(cx.listener(move |ed, _, _, cx| {
                        if let Some(f) = &saved {
                            ed.navigate_recorded_frame(seq, thread, f);
                        } else if ed
                            .session
                            .debug_snapshot
                            .as_ref()
                            .is_some_and(|s| s.stop_sequence == seq && s.thread_id == thread)
                        {
                            ed.send_debug_command(DebugCommand::SelectFrame(id));
                        }
                        ed.trace_workbench
                            .locals_scroll
                            .set_offset(Default::default());
                        cx.notify();
                    })),
            );
        }
        let name = snapshot
            .frames
            .iter()
            .find(|f| f.id == selected)
            .map(|f| graph_frame_label(&f.name, map))
            .unwrap_or_default();
        let table = column()
            .w(px(left))
            .child(tools)
            .child(self.trace_workbench.header(
                Table::Frames,
                &[
                    (Col::Depth, 96.),
                    (Col::Function, 0.),
                    (Col::File, file_width),
                    (Col::Line, 94.),
                ],
                cx,
            ))
            .child(
                ScrollArea::new("stack-frames", list)
                    .axis(gpui::Axis::Vertical)
                    .track(&self.call_stack_scroll)
                    .flex_1()
                    .min_h_0(),
            );
        let locals = column()
            .flex_1()
            .border_l_1()
            .border_color(rgb(theme::BORDER))
            .child(
                bar()
                    .child(glyph(Icon::Graph, theme::ACCENT))
                    .child("Frame locals")
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family("Consolas")
                            .text_color(rgb(MINT))
                            .child(name),
                    )
                    .child(
                        button("stack-data-flow", "Data Flow  ›", false)
                            .ml_auto()
                            .on_click(cx.listener(|ed, _, _, cx| {
                                ed.debug_pane = DebugPane::DataFlow;
                                ed.trace_workbench.view = Some(DataView::Locals);
                                ed.trace_workbench.session_details = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(self.frame_locals(width - left, "", cx));
        root.child(div().flex().flex_1().min_h_0().child(table).child(locals))
    }
}

struct PointRow<'a> {
    point: &'a Breakpoint,
    file: String,
    target: String,
    line: Option<usize>,
    status: &'static str,
    condition: String,
}

impl<'a> PointRow<'a> {
    fn new(point: &'a Breakpoint, root: Option<&Path>, active: bool) -> Self {
        let target = point.graph_target.as_ref().map_or_else(
            || format!("Source · {}", point.line + 1),
            |t| format!("{} · node {}", t.function_name, t.node.0),
        );
        let status = if !point.enabled {
            "Disabled"
        } else if point.unbound_reason.is_some() {
            "Unbound"
        } else if point.resolved_line.is_some() {
            "Resolved"
        } else if point.adapter_message.is_some() {
            "Unverified"
        } else if active {
            "Pending"
        } else {
            "Saved"
        };
        let mut condition = Vec::new();
        if let Some(s) = &point.condition {
            condition.push(format!("if {s}"));
        }
        if let Some(s) = &point.hit_condition {
            condition.push(format!("hit {s}"));
        }
        if let Some(s) = &point.log_message {
            condition.push(format!("log {s}"));
        }
        Self {
            point,
            file: source_label(&point.path, root),
            target,
            line: point
                .resolved_line
                .or_else(|| point.graph_target.is_none().then_some(point.line)),
            status,
            condition: condition.join(" · "),
        }
    }
    fn compare(&self, other: &Self, sort: Sort) -> std::cmp::Ordering {
        sort.order(match sort.column {
            Col::Enabled => self.point.enabled.cmp(&other.point.enabled),
            Col::Target => match (&self.point.graph_target, &other.point.graph_target) {
                (Some(a), Some(b)) => {
                    sorting::text(&a.function_name, &b.function_name).then(a.node.cmp(&b.node))
                }
                (None, None) => self.point.line.cmp(&other.point.line),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
            },
            Col::Line => return sort.optional(self.line, other.line),
            Col::Status => self.status.cmp(other.status),
            Col::Condition => sorting::text(&self.condition, &other.condition),
            _ => {
                sorting::text(&self.file, &other.file).then(self.point.line.cmp(&other.point.line))
            }
        })
    }
}

impl Editor {
    pub(in crate::gpui_editor::trace_view) fn points_dashboard(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Div {
        let field = self
            .trace_workbench
            .point_search
            .field("Find file, node or condition…", cx);
        let query = field.read(cx).value().trim().to_lowercase();
        let width = self.trace_panel_width.get();
        let root = self.debugger_root();
        let source = self.source_identity();
        let live = self
            .session
            .job
            .as_ref()
            .is_some_and(|j| j.is_debug_session());
        let editable = live || self.session.job.is_none();
        let only = self.trace_workbench.enabled_only;
        let mut points = self
            .session
            .execution_preferences
            .breakpoints
            .all()
            .iter()
            .filter(|p| {
                root.as_ref()
                    .map_or(p.path == source, |r| p.path.starts_with(r))
            })
            .map(|p| PointRow::new(p, root.as_deref(), live))
            .collect::<Vec<_>>();
        let total = points.len();
        let enabled = points.iter().filter(|r| r.point.enabled).count();
        points.retain(|r| {
            self.breakpoint_edit
                .as_ref()
                .is_some_and(|d| d.id == r.point.id)
                || ((!only || r.point.enabled)
                    && (query.is_empty()
                        || [r.file.as_str(), &r.target, r.status, &r.condition]
                            .iter()
                            .any(|s| s.to_lowercase().contains(&query))
                        || r.line.is_some_and(|line| (line + 1).to_string() == query)))
        });
        let sort = self.trace_workbench.sort(Table::Points);
        points.sort_by(|a, b| a.compare(b, sort));

        let mut tools = bar()
            .child(div().w(px((width * 0.21).min(340.))).child(field))
            .child(
                button("only-enabled", "Enabled only", only).on_click(cx.listener(
                    |ed, _, _, cx| {
                        ed.trace_workbench.enabled_only = !ed.trace_workbench.enabled_only;
                        ed.breakpoint_scroll.set_offset(Default::default());
                        cx.notify();
                    },
                )),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(theme::QUIET))
                    .child(format!("{enabled} / {total} enabled")),
            )
            .child(div().flex_1());
        if editable && total > 0 {
            for (id, title, on) in [
                ("enable-all-breakpoints", "Enable all", true),
                ("disable-all-breakpoints", "Disable all", false),
            ] {
                if (on && enabled < total) || (!on && enabled > 0) {
                    tools = tools.child(button(id, title, false).on_click(cx.listener(
                        move |ed, _, _, cx| {
                            ed.set_project_breakpoints_enabled(on);
                            cx.notify();
                        },
                    )));
                }
            }
            tools = tools.child(
                button("remove-all-breakpoints", "Remove all", false)
                    .text_color(rgb(theme::ERROR))
                    .on_click(cx.listener(|ed, _, _, cx| {
                        ed.remove_project_breakpoints();
                        cx.notify();
                    })),
            );
        }
        let adapter = self
            .session
            .execution_preferences
            .dap_adapter
            .clone()
            .or_else(|| self.services.runner.adapter());
        let hint = adapter
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Choose a debug adapter".into());
        let label = adapter
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Choose adapter".into());
        tools = tools.child(
            div()
                .id("choose-dap-adapter")
                .cursor_pointer()
                .text_color(rgb(theme::ACCENT))
                .text_size(px(13.))
                .max_w(px(225.))
                .truncate()
                .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
                .child(format!(
                    "{}  {label}  ▾",
                    if live { "Next session" } else { "DAP" }
                ))
                .on_click(cx.listener(|ed, _, _, cx| {
                    ed.choose_debug_adapter();
                    cx.notify();
                })),
        );
        let file = width * 0.20;
        let target = width * 0.17;
        let status = width * 0.17;
        let cols = [
            (Col::Enabled, 100.),
            (Col::File, file),
            (Col::Target, target),
            (Col::Line, 76.),
            (Col::Status, status),
            (Col::Condition, 0.),
        ];
        let header = self
            .trace_workbench
            .header(Table::Points, &cols, cx)
            .child(cell(215., "ACTIONS"));
        let mut list = div().size_full().flex().flex_col();
        if points.is_empty() {
            list = list.child(notice(if total == 0 {
                "Select a graph node or a source line and press F9 to add a breakpoint."
            } else {
                "No breakpoints match these filters."
            }));
        }
        for item in points {
            let p = item.point;
            let id = p.id;
            let editing = self.breakpoint_edit.as_ref().filter(|d| d.id == id);
            let detail = p
                .unbound_reason
                .as_deref()
                .or(p.adapter_message.as_deref())
                .unwrap_or("");
            let note = if detail.is_empty() {
                item.status.to_owned()
            } else {
                format!("{} · {detail}", item.status)
            };
            let tint = if !p.enabled {
                theme::MUTED
            } else if p.warning().is_some() {
                theme::WARNING
            } else if p.resolved_line.is_some() {
                MINT
            } else {
                theme::BODY
            };
            let hint = format!(
                "{} · {} · {note}  {}",
                p.path.display(),
                item.target,
                item.condition
            );
            let mut actions = row(32.).w(px(205.)).gap_2().text_size(px(13.));
            if editable {
                if p.graph_target.is_none() && self.source_cursor_line.is_some() {
                    actions = actions.child(breakpoint_action(
                        cx,
                        id,
                        "Move",
                        BreakpointAction::MoveHere,
                    ));
                }
                if editing.is_some() {
                    actions = actions
                        .child(breakpoint_action(cx, id, "Apply", BreakpointAction::Apply))
                        .child(breakpoint_action(
                            cx,
                            id,
                            "Cancel",
                            BreakpointAction::Cancel,
                        ));
                } else {
                    actions =
                        actions.child(breakpoint_action(cx, id, "Edit", BreakpointAction::Edit));
                }
                actions = actions
                    .child(breakpoint_action(
                        cx,
                        id,
                        if p.enabled { "Disable" } else { "Enable" },
                        BreakpointAction::Toggle,
                    ))
                    .child(breakpoint_action(cx, id, "×", BreakpointAction::Remove));
            }
            let point = data_row(editing.is_some(), 40.)
                .id(format!("breakpoint-row-{id}"))
                .hover(|s| s.bg(rgb(theme::HOVER)))
                .child(
                    row(36.)
                        .w(px(100.))
                        .gap_2()
                        .child(breakpoint_marker(
                            p,
                            20.,
                            editable,
                            self.breakpoint_menu.is_none(),
                            cx,
                        ))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(if p.enabled { theme::TEXT } else { theme::MUTED }))
                                .child(if p.enabled { "On" } else { "Off" }),
                        ),
                )
                .child(
                    row(36.)
                        .id(format!("breakpoint-location-{id}"))
                        .flex_1()
                        .cursor_pointer()
                        .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
                        .child(
                            row(36.)
                                .w(px(file))
                                .gap_2()
                                .child(glyph(Icon::File, theme::ACCENT))
                                .child(div().flex_1().truncate().pr_2().child(item.file)),
                        )
                        .child(mono(target, item.target))
                        .child(
                            mono(
                                76.,
                                item.line
                                    .map_or_else(|| "—".into(), |n| (n + 1).to_string()),
                            )
                            .text_color(rgb(theme::ACCENT)),
                        )
                        .child(cell(status, note).text_color(rgb(tint)).text_size(px(13.)))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .pr_2()
                                .font_family("Consolas")
                                .text_color(rgb(theme::QUIET))
                                .child(if item.condition.is_empty() {
                                    "—".to_string()
                                } else {
                                    item.condition
                                }),
                        )
                        .on_click(cx.listener(move |ed, _, _, cx| {
                            ed.navigate_to_breakpoint(id);
                            cx.stop_propagation();
                            cx.notify();
                        })),
                )
                .child(actions);
            list =
                list.child(self.breakpoint_context_target(point, p, BreakpointSurface::List, cx));
            if let Some(draft) = editing {
                let mut form = row(76.).px_3().gap_3().bg(rgb(theme::BAR));
                for (title, input) in [
                    ("Condition", draft.condition.clone()),
                    ("Hit count", draft.hit_condition.clone()),
                    ("Log message", draft.log_message.clone()),
                ] {
                    form = form.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(rgb(theme::QUIET))
                            .child(title)
                            .child(input),
                    );
                }
                list = list.child(form);
            }
        }
        self.debug_root(cx)
            .child(tools)
            .child(header)
            .child(
                ScrollArea::new("debug-points", list)
                    .track(&self.breakpoint_scroll)
                    .axis(gpui::Axis::Vertical)
                    .flex_1()
                    .min_h_0(),
            )
            .child(
                row(27.)
                    .px_3()
                    .bg(rgb(theme::STRIP))
                    .text_size(px(12.))
                    .text_color(rgb(theme::QUIET))
                    .child(if live {
                        "Changes apply to the active debug session."
                    } else if editable {
                        "F9   Toggle breakpoint     ·     Click a location to focus it."
                    } else {
                        "Stop the current run to edit breakpoints."
                    }),
            )
    }
}
