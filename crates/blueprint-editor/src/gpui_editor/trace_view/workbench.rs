//! Wide debugger drawer. Compact docks retain the stacked layout.
mod debug;
mod sorting;
use sorting::{Col, Sort, Table};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DataView {
    Values,
    Locals,
    Watches,
}
use super::*;
use crate::gpui_editor::{
    graphite::{Icon, glyph},
    picker::InputMode,
    scroll::ScrollArea,
    sidebar::Filter,
};
use gpui::{Div, FontWeight, ScrollStrategy, UniformListScrollHandle, uniform_list};

pub(in crate::gpui_editor) const MINT: u32 = 0x70e2c0;
const SELECTED: u32 = 0x263d42;
const SHEET: u32 = 0x202124;
const HEADER: u32 = 0x2a2b2f;
const TYPE: u32 = 0xc1aaff;

#[derive(Default)]
pub(in crate::gpui_editor) struct TraceWorkbench {
    pub(super) height: std::rc::Rc<std::cell::Cell<f32>>,
    event_search: Filter,
    value_search: Filter,
    function: Option<String>,
    events: UniformListScrollHandle,
    recent: UniformListScrollHandle,
    view: Option<DataView>,
    pub(super) session_details: bool,
    pub(super) browse_trace: bool,
    frame_search: Filter,
    point_search: Filter,
    enabled_only: bool,
    locals_scroll: gpui::ScrollHandle,
    sorts: BTreeMap<Table, Sort>,
    pub(in crate::gpui_editor) outcome: Option<String>,
}

impl TraceWorkbench {
    pub(super) fn reset_scroll(&self) {
        self.events.scroll_to_item(0, ScrollStrategy::Top);
        self.recent.scroll_to_item(0, ScrollStrategy::Top);
    }
}

fn row(h: f32) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(h))
        .flex_shrink_0()
        .min_w_0()
}
fn bar() -> Div {
    row(48.)
        .px_3()
        .gap_2()
        .bg(rgb(theme::CARD))
        .border_b_1()
        .border_color(rgb(theme::BORDER))
}
fn column() -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .min_h_0()
        .h_full()
        .overflow_hidden()
}
fn cell(width: f32, text: impl Into<String>) -> Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .pr_2()
        .truncate()
        .child(text.into())
}
fn mono(width: f32, text: impl Into<String>) -> Div {
    cell(width, text).font_family("Consolas")
}
fn button(id: &'static str, title: &'static str, selected: bool) -> gpui::Stateful<Div> {
    row(28.)
        .id(id)
        .px_2()
        .gap_1()
        .cursor_pointer()
        .text_size(px(13.))
        .rounded(px(5.))
        .bg(rgb(if selected {
            theme::ACCENT_BG
        } else {
            theme::SUBTLE
        }))
        .text_color(rgb(if selected {
            theme::ACCENT_TEXT
        } else {
            theme::BODY
        }))
        .hover(|s| s.bg(rgb(theme::HOVER)))
        .child(title)
}
fn heading() -> Div {
    row(29.)
        .pl(px(18.))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme::QUIET))
        .bg(rgb(HEADER))
}
fn notice(message: impl Into<String>) -> Div {
    div()
        .p_3()
        .text_size(px(13.))
        .text_color(rgb(theme::QUIET))
        .child(message.into())
}
fn data_row(active: bool, height: f32) -> Div {
    row(height)
        .pl(px(15.))
        .border_l(px(3.))
        .when(!active, |r| r.border_b_1())
        .border_color(rgb(if active { MINT } else { theme::SUBTLE }))
        .bg(rgb(if active { SELECTED } else { SHEET }))
        .text_color(rgb(theme::BODY))
        .text_size(px(14.))
}
fn time_label(duration: Option<u64>) -> String {
    trace_event_kind(&TraceEventKind::NodeExit {
        duration_micros: duration,
    })
    .1
}

struct Entry {
    seq: u64,
    exit: Option<u64>,
    duration: Option<u64>,
    call: u64,
    task: u64,
    function: String,
    node: String,
    kind: &'static str,
    detail: String,
    gap: bool,
    source: bool,
    tint: u32,
}
impl Entry {
    fn selected(&self, seq: Option<u64>) -> bool {
        seq.is_some_and(|s| s == self.seq || Some(s) == self.exit)
    }
    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || self.gap
            || [self.function.as_str(), &self.node, self.kind, &self.detail]
                .iter()
                .any(|v| v.to_lowercase().contains(query))
            || format!("#{} call #{} task #{}", self.seq, self.call, self.task).contains(query)
    }
}

fn active_node<'a>(editor: &'a Editor, event: &TraceEvent) -> Option<&'a crate::graph::Node> {
    let map = editor.session.trace_map.as_ref()?;
    if editor.session.trace_map_stale
        || event.build_id != map.build_id
        || active_trace_function(editor, map)?.id != event.function_id
    {
        return None;
    }
    editor.session.graph().nodes.get(&event.node_id?)
}

fn can_open(editor: &Editor, event: &TraceEvent) -> bool {
    !editor.session.trace_map_stale
        && editor.session.trace_map.as_ref().is_some_and(|map| {
            map.build_id == event.build_id
                && map.functions.iter().any(|f| {
                    f.id == event.function_id
                        && !f
                            .source_path
                            .to_string_lossy()
                            .starts_with("blueprint-graph://")
                })
        })
}

impl Editor {
    pub(in crate::gpui_editor) fn use_trace_workbench(&self) -> bool {
        self.trace_panel_width.get() >= 1160. && self.trace_workbench.height.get() >= 190.
    }

    fn trace_entries(&self, query: &str) -> Vec<Entry> {
        let events = self.displayed_trace_events();
        let nodes = !self.trace_all_events && !self.trace_await_resumes_only;
        let times = nodes.then(|| node_timings(events.iter()));
        let map = self.session.trace_map.as_ref();
        self.visible_trace_events()
            .filter_map(|e| {
                let gap = matches!(e.kind, TraceEventKind::Gap { .. });
                let function = function_name(map, &e.function_id);
                if !gap
                    && self
                        .trace_workbench
                        .function
                        .as_ref()
                        .is_some_and(|f| f != &function)
                {
                    return None;
                }
                let graph_node = active_node(self, e);
                let node = e.node_id.map_or_else(String::new, |id| {
                    graph_node.map_or_else(
                        || format!("Node {}", id.0),
                        |n| format!("{}  #{}", n.display_name(), id.0),
                    )
                });
                let (kind, mut detail) = trace_event_kind(&e.kind);
                if let (Some(n), TraceEventKind::Branch { arm }) = (graph_node, &e.kind)
                    && let Some(slot) = branch_output(n.kind, arm)
                    && let Some((pin, Signal::Flow)) = n.pin(slot, true)
                {
                    detail = pin.into();
                }
                let timing = times.as_ref().and_then(|t| t.get(&e.sequence));
                let duration = if let TraceEventKind::NodeExit { duration_micros } = e.kind {
                    detail.clear();
                    duration_micros
                } else {
                    timing.and_then(|t| t.1)
                };
                let tint = match e.kind {
                    TraceEventKind::Gap { .. } | TraceEventKind::Watch { redacted: true, .. } => {
                        theme::WARNING
                    }
                    TraceEventKind::Error { .. } => theme::ERROR,
                    TraceEventKind::Watch { .. } => MINT,
                    TraceEventKind::Branch { .. } => TYPE,
                    _ => theme::QUIET,
                };
                let item = Entry {
                    seq: e.sequence,
                    exit: timing.map(|t| t.0),
                    duration,
                    call: e.call_id,
                    task: e.task_id,
                    function,
                    node,
                    kind,
                    detail,
                    gap,
                    source: !gap && can_open(self, e),
                    tint,
                };
                item.matches(query).then_some(item)
            })
            .collect()
    }

    pub(super) fn open_trace_source(&mut self, seq: u64) {
        if let Some(e) = self
            .displayed_trace_events()
            .iter()
            .find(|e| e.sequence == seq)
            .cloned()
        {
            self.trace_selection_sequence = Some(seq);
            if let Err(err) = self.navigate_trace_event(&e, true) {
                self.status = format!("Trace source · {err:#}")
            }
        }
    }

    pub(super) fn trace_dashboard(&mut self, controls: Div, cx: &mut Context<Self>) -> Div {
        let flow = self.debug_pane == DebugPane::DataFlow;
        let width = self.trace_panel_width.get();
        let field = if flow {
            self.trace_workbench
                .value_search
                .field("Find a variable or function…", cx)
        } else {
            self.trace_workbench
                .event_search
                .field("Find a node, function or event…", cx)
        };
        let query = field.read(cx).value().trim().to_lowercase();
        let mut entries = self.trace_entries(if flow { "" } else { &query });
        self.trace_workbench
            .sort(if flow { Table::Recent } else { Table::Events })
            .events(&mut entries);
        let debugging = self
            .session
            .job
            .as_ref()
            .is_some_and(|j| j.is_debug_session());
        let has_frame =
            self.session.debug_snapshot.is_some() || self.selected_watch_stop().is_some();
        let view = self.trace_workbench.view.unwrap_or(
            if has_frame
                && self.trace_selection_sequence.is_none()
                && !self.trace_workbench.browse_trace
            {
                DataView::Locals
            } else {
                DataView::Values
            },
        );
        let current = self.trace_selection_sequence;
        let pos = entries.iter().position(|r| r.selected(current));
        let focus = pos.or_else(|| entries.iter().position(|r| !r.gap));
        let mut nav = row(36.).gap_2().ml_auto().px_2();
        if width >= 1580. {
            let label = if self.trace_view_paused {
                "View paused".into()
            } else if debugging {
                self.session
                    .debug_snapshot
                    .as_ref()
                    .map_or_else(|| "Running".into(), |s| format!("Paused · {}", s.reason))
            } else if self.session.job.is_some() {
                "Recording".into()
            } else if entries.is_empty() && self.displayed_trace_events().is_empty() {
                "No trace".into()
            } else {
                self.trace_workbench
                    .outcome
                    .clone()
                    .unwrap_or_else(|| "Trace complete".into())
            };
            nav = nav.child(
                div()
                    .max_w(px(258.))
                    .truncate()
                    .text_size(px(13.))
                    .text_color(rgb(theme::BODY))
                    .child(label),
            );
        }
        if let Some(i) = focus {
            for (id, title, next) in [
                (
                    "trace-older",
                    "‹",
                    (i + 1..entries.len()).find(|&j| !entries[j].gap),
                ),
                ("trace-newer", "›", (0..i).rev().find(|&j| !entries[j].gap)),
            ] {
                if id == "trace-newer" {
                    nav = nav.child(
                        div()
                            .font_family("Consolas")
                            .text_color(rgb(MINT))
                            .child(format!("#{}", current.unwrap_or(entries[i].seq))),
                    )
                }
                nav = nav.child(
                    button(id, title, false)
                        .text_size(px(18.))
                        .when(next.is_none(), |b| b.opacity(0.35).cursor_default())
                        .when_some(next, |b, j| {
                            let seq = entries[j].seq;
                            let source = entries[j].source;
                            b.on_click(cx.listener(move |ed, _, _, cx| {
                                ed.select_trace_row(seq, source);
                                let scroll = if flow {
                                    &ed.trace_workbench.recent
                                } else {
                                    &ed.trace_workbench.events
                                };
                                scroll.scroll_to_item(j, ScrollStrategy::Center);
                                cx.notify();
                            }))
                        }),
                );
            }
        }
        let tabs = self.debugger_tabs(Some(entries.len()), cx).items_center();
        let mut root = column()
            .flex_1()
            .bg(rgb(SHEET))
            .text_color(rgb(theme::TEXT))
            .text_size(px(14.));
        if debugging {
            root = root.child(tabs).child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .flex_shrink_0()
                    .bg(rgb(theme::STRIP))
                    .child(controls)
                    .child(nav),
            );
        } else {
            root = root.child(tabs.child(controls).child(nav));
        }
        if self.session.trace_map_stale {
            root = root.child(
                notice("Source changed since this run. Graph and source navigation are disabled.")
                    .py_1()
                    .text_color(rgb(theme::WARNING)),
            )
        }
        let show_recent = flow && width >= 1620.;
        let detail_width = if flow {
            (width * 0.305).max(390.)
        } else {
            width / 3.
        };
        let list_width = width - detail_width - if show_recent { width * 0.257 } else { 0. };
        let mut toolbar = bar();
        if !flow || view != DataView::Watches {
            toolbar = toolbar.child(
                div()
                    .min_w_0()
                    .w(px((list_width * 0.29).min(320.)))
                    .child(field),
            );
        }
        if flow {
            if view == DataView::Values {
                toolbar = toolbar.child(self.function_filter(cx));
            }
            toolbar = toolbar.child(div().flex_1());
            for (tab, title) in [
                (DataView::Values, "Values"),
                (DataView::Locals, "Locals"),
                (DataView::Watches, "Watches"),
            ] {
                if tab == DataView::Locals && !has_frame && !debugging && view != tab {
                    continue;
                }
                toolbar = toolbar.child(button(title, title, view == tab).on_click(cx.listener(
                    move |ed, _, _, cx| {
                        ed.trace_workbench.view = Some(tab);
                        cx.notify();
                    },
                )));
            }
        } else {
            if !self.trace_await_resumes_only {
                for (all, title) in [(false, "Nodes only"), (true, "All events")] {
                    toolbar =
                        toolbar.child(button(title, title, self.trace_all_events == all).on_click(
                            cx.listener(move |ed, _, _, cx| {
                                ed.trace_all_events = all;
                                ed.trace_workbench.reset_scroll();
                                cx.notify();
                            }),
                        ));
                }
            }
            toolbar = toolbar.child(self.function_filter(cx));
            if list_width > 1020.
                && let Some(id) = self.selected
                && !self.session.trace_map_stale
                && let Some(function) = self
                    .session
                    .trace_map
                    .as_ref()
                    .and_then(|m| active_trace_function(self, m))
            {
                let seq = self
                    .last_scoped_node_entry(&function.id, id)
                    .map(|e| e.sequence);
                let scoped = self.trace_view_paused
                    || self.trace_instance_filter.is_some()
                    || self.trace_debug_object_filter.is_some()
                    || self.trace_task_filter.is_some();
                let stamp = if scoped {
                    None
                } else {
                    self.session
                        .last_node_execution
                        .get(&(function.id.clone(), id))
                        .map(|v| format_utc_millis(*v))
                };
                let label = seq.map_or_else(|| "—".into(), |s| format!("#{s}"));
                toolbar = toolbar.child(
                    div()
                        .ml_auto()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(rgb(theme::QUIET))
                        .child(format!(
                            "Last pin execution   {label}  {}",
                            stamp.unwrap_or_default()
                        )),
                );
            }
        }
        let details =
            self.trace_inspector(flow, detail_width, focus.and_then(|i| entries.get(i)), cx);
        let mut body = div().flex().flex_1().min_h_0().overflow_hidden();
        if flow {
            body = body
                .child(
                    column().w(px(list_width)).child(toolbar).child(match view {
                        DataView::Values => self.value_table(list_width, &query, cx),
                        DataView::Watches => column().flex_1().child(
                            ScrollArea::new("trace-saved", self.saved_watch_list(cx).flex_none())
                                .track(&self.saved_watch_scroll)
                                .axis(gpui::Axis::Vertical)
                                .flex_1()
                                .min_h_0(),
                        ),
                        DataView::Locals => self.frame_locals(list_width, &query, cx),
                    }),
                )
                .child(details);
            if show_recent {
                body = body.child(
                    column()
                        .flex_1()
                        .border_l_1()
                        .border_color(rgb(theme::BORDER))
                        .child(
                            bar()
                                .child(glyph(Icon::Trace, theme::ACCENT))
                                .child("Recent events")
                                .child(
                                    button("trace-view-all", "View trace  ›", false)
                                        .ml_auto()
                                        .on_click(cx.listener(|ed, _, _, cx| {
                                            ed.debug_pane = DebugPane::ExecutionTrace;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(self.event_table(entries, width * 0.257, true, cx)),
                );
            }
        } else {
            body = body
                .child(
                    column()
                        .flex_1()
                        .child(toolbar)
                        .child(self.event_table(entries, list_width, false, cx)),
                )
                .child(details);
        }
        root.child(body)
    }

    fn function_filter(&self, cx: &mut Context<Self>) -> Div {
        let functions = self
            .displayed_trace_events()
            .iter()
            .filter(|e| !matches!(e.kind, TraceEventKind::Gap { .. }))
            .map(|e| function_name(self.session.trace_map.as_ref(), &e.function_id))
            .collect::<BTreeSet<_>>();
        let options = std::iter::once("All functions".to_owned())
            .chain(functions)
            .collect();
        div().w(px(150.)).text_size(px(13.)).child(
            self.picker(
                "trace-function",
                self.trace_workbench
                    .function
                    .as_deref()
                    .unwrap_or("All functions"),
                options,
                InputMode::DebugTarget,
                cx,
                |ed, choice, _, cx| {
                    ed.trace_workbench.function =
                        (choice != "All functions").then(|| choice.to_owned());
                    ed.clear_trace_selection();
                    cx.notify();
                },
            ),
        )
    }

    fn event_table(
        &self,
        entries: Vec<Entry>,
        width: f32,
        recent: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        if entries.is_empty() {
            return notice(
                if self
                    .session
                    .job
                    .as_ref()
                    .is_some_and(|job| job.is_debug_session())
                    && self.displayed_trace_events().is_empty()
                {
                    "No trace events yet. Frame variables are available in Data Flow when paused."
                } else if self.displayed_trace_events().is_empty() {
                    "Press Trace to record node execution."
                } else {
                    "No events match the current filters."
                },
            );
        }
        let full = width >= 1000.;
        let bars = !recent;
        let open_w = if width < 1150. { 74. } else { 100. };
        let seq_w = (width * 0.08).clamp(68., 136.);
        let fn_w = (width * if recent { 0.29 } else { 0.16 }).clamp(100., 260.);
        let kind_w = (width * 0.11).max(104.);
        let call_w = width * 0.08;
        let bar_w = width * if width < 1150. { 0.15 } else { 0.20 };
        let max = entries
            .iter()
            .filter_map(|e| e.duration)
            .max()
            .unwrap_or(0)
            .max(1);
        let mut table = column().flex_1();
        let mut cols = vec![(Col::Event, seq_w)];
        if !recent {
            cols.push((Col::Kind, kind_w))
        }
        cols.extend([(Col::Function, fn_w), (Col::Node, 0.)]);
        if full && !recent {
            cols.push((Col::Call, call_w))
        }
        cols.push((Col::Duration, if recent { 94. } else { 104. }));
        table = table.child(
            self.trace_workbench
                .header(
                    if recent { Table::Recent } else { Table::Events },
                    &cols,
                    cx,
                )
                .when(bars, |r| {
                    r.child(
                        row(28.)
                            .w(px(bar_w))
                            .pr_3()
                            .justify_between()
                            .child("0")
                            .child(time_label(Some(max))),
                    )
                })
                .when(!recent, |r| r.child(cell(open_w + 10., "OPEN"))),
        );
        let handle = if recent {
            &self.trace_workbench.recent
        } else {
            &self.trace_workbench.events
        };
        let list = uniform_list(
            if recent {
                "recent-trace"
            } else {
                "execution-trace"
            },
            entries.len(),
            cx.processor(move |ed, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|idx| {
                        let e = entries.get(idx)?;
                        let selected = e.selected(ed.trace_selection_sequence);
                        let seq = e.seq;
                        let source = e.source;
                        let call = e.call;
                        let gap = e.gap;
                        let shown = if selected {
                            ed.trace_selection_sequence.unwrap_or(seq)
                        } else {
                            seq
                        };
                        let label = if e.detail.is_empty() {
                            e.node.clone()
                        } else {
                            format!("{}  {}", e.node, e.detail)
                        };
                        let kind = if shown != seq { "Node exit" } else { e.kind };
                        let tip = format!(
                            "{kind} · {} · {label} · call #{call} · task #{}",
                            e.function, e.task
                        );
                        let tint = if selected { MINT } else { e.tint };
                        let exit = e.exit;
                        let duration = time_label(e.duration);
                        let mut r = data_row(selected, if recent { 35. } else { 31. })
                            .id(("trace-entry", seq))
                            .w_full()
                            .tooltip(move |_, cx| cx.new(|_| Tooltip(tip.clone())).into())
                            .when(!gap, |r| {
                                r.cursor_pointer()
                                    .hover(|s| s.bg(rgb(theme::HOVER)))
                                    .on_click(cx.listener(move |ed, _, _, cx| {
                                        ed.select_trace_row(seq, source);
                                        cx.notify();
                                    }))
                            })
                            .child(mono(seq_w, format!("#{shown}")).text_color(rgb(tint)))
                            .when(!recent, |r| {
                                r.child(cell(kind_w, kind).text_color(rgb(tint)).text_size(px(13.)))
                            })
                            .child(mono(fn_w, &e.function))
                            .child(
                                row(28.)
                                    .flex_1()
                                    .gap_1()
                                    .pr_2()
                                    .overflow_hidden()
                                    .child(glyph(
                                        if gap {
                                            Icon::Alert
                                        } else if e.node.starts_with("Print") {
                                            Icon::Console
                                        } else {
                                            Icon::Function
                                        },
                                        if selected { MINT } else { theme::ACCENT },
                                    ))
                                    .child(div().flex_1().truncate().child(label)),
                            )
                            .when(full && !recent, |r| {
                                r.child(
                                    mono(
                                        call_w,
                                        if gap {
                                            String::new()
                                        } else {
                                            format!("#{call}")
                                        },
                                    )
                                    .id(("trace-filter-call", seq))
                                    .when(!gap, |c| {
                                        c.cursor_pointer()
                                            .hover(|s| s.text_color(rgb(theme::ACCENT)))
                                            .on_click(cx.listener(move |ed, _, _, cx| {
                                                ed.select_trace_call(Some(call));
                                                cx.stop_propagation();
                                                cx.notify();
                                            }))
                                    }),
                                )
                            });
                        let color = if selected { MINT } else { theme::ACCENT };
                        let duration_cell = mono(
                            if recent { 85. } else { 104. },
                            if exit.is_some() && duration.is_empty() {
                                "Exit".to_string()
                            } else {
                                duration
                            },
                        )
                        .id(("trace-duration", seq))
                        .text_color(rgb(if selected { MINT } else { theme::BODY }))
                        .when_some(exit, |d, exit| {
                            d.cursor_pointer()
                                .hover(|s| s.text_color(rgb(theme::ACCENT)))
                                .tooltip(move |_, cx| {
                                    cx.new(|_| {
                                        Tooltip(format!("Inspect values after execution · #{exit}"))
                                    })
                                    .into()
                                })
                                .on_click(cx.listener(move |ed, _, _, cx| {
                                    ed.select_trace_row(exit, source);
                                    cx.stop_propagation();
                                    cx.notify();
                                }))
                        });
                        r = r.child(duration_cell);
                        if bars {
                            r = r.child(row(20.).w(px(bar_w)).pr_3().when_some(
                                e.duration,
                                |track, d| {
                                    track.child(
                                        div()
                                            .w_full()
                                            .h(px(2.))
                                            .bg(rgb(theme::HOVER))
                                            .flex()
                                            .items_center()
                                            .child(
                                                div()
                                                    .w(px(((bar_w - 14.) * d as f32 / max as f32)
                                                        .max(4.)))
                                                    .h(px(6.))
                                                    .rounded(px(3.))
                                                    .bg(rgb(if d == 0 {
                                                        theme::MUTED
                                                    } else {
                                                        color
                                                    })),
                                            ),
                                    )
                                },
                            ));
                        }
                        if !recent {
                            r = r.child(div().w(px(open_w)).when(source, |r| {
                                r.child(
                                    div()
                                        .id(("trace-source", seq))
                                        .cursor_pointer()
                                        .text_size(px(13.))
                                        .text_color(rgb(theme::ACCENT))
                                        .child("Source  ↗")
                                        .on_click(cx.listener(move |ed, _, _, cx| {
                                            ed.open_trace_source(shown);
                                            cx.stop_propagation();
                                            cx.notify();
                                        })),
                                )
                            }));
                        }
                        Some(r)
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full();
        table.child(
            ScrollArea::list(
                if recent {
                    "trace-recent-scroll"
                } else {
                    "trace-table-scroll"
                },
                list,
                Some(handle.clone()),
            )
            .flex_1()
            .min_h_0(),
        )
    }

    fn value_table(&self, width: f32, query: &str, cx: &mut Context<Self>) -> Div {
        let mut table = column().flex_1();
        let name = width * 0.22;
        let value = width * 0.17;
        let ty = width * 0.12;
        let call = width * 0.105;
        table = table.child(self.trace_workbench.header(
            Table::Values,
            &[
                (Col::Name, name),
                (Col::Value, value),
                (Col::Type, ty),
                (Col::Function, 0.),
                (Col::Call, call),
                (Col::Event, 110.),
            ],
            cx,
        ));
        let mut list = div().size_full().flex().flex_col();
        let events = self
            .displayed_trace_events()
            .iter()
            .filter(|event| matches!(event.kind, TraceEventKind::Watch { .. }))
            .map(|event| (event.sequence, event))
            .collect::<BTreeMap<_, _>>();
        let sort = self.trace_workbench.sort(Table::Values);
        let mut rows = self
            .trace_values()
            .into_iter()
            .filter_map(|watch| {
                let event = events.get(&watch.sequence).copied();
                let function = event
                    .map(|e| function_name(self.session.trace_map.as_ref(), &e.function_id))
                    .unwrap_or_default();
                if self
                    .trace_workbench
                    .function
                    .as_ref()
                    .is_some_and(|f| f != &function)
                    || !query.is_empty()
                        && ![&watch.name, &function, &watch.value]
                            .iter()
                            .any(|s| s.to_lowercase().contains(query))
                {
                    return None;
                }
                let tree = watch
                    .snapshot
                    .as_ref()
                    .map(|s| trace_snapshot_node(s, 0))
                    .unwrap_or_else(|| parse_trace_debug_node(&watch.value, 0));
                Some((watch, event, function, tree))
            })
            .collect::<Vec<_>>();
        rows.sort_by(|(a, ae, af, at), (b, be, bf, bt)| {
            sort.order(match sort.column {
                Col::Name => sorting::text(&a.name, &b.name),
                Col::Value => sorting::value(&at.display, &bt.display),
                Col::Type => {
                    return sort.optional(at.type_name.as_deref(), bt.type_name.as_deref());
                }
                Col::Function => sorting::text(af, bf),
                Col::Call => return sort.optional(a.call, b.call),
                _ => return sort.optional(ae.map(|e| e.sequence), be.map(|e| e.sequence)),
            })
        });
        let mut count = 0usize;
        for (watch, event, function, tree) in rows {
            let seq = watch.sequence;
            let active = event.is_some() && self.trace_selection_sequence == Some(seq);
            let key = (seq, watch.name.clone(), Vec::<usize>::new());
            let expanded = self.trace_expanded_watches.contains(&key);
            let tip = variable_hint(&watch.name, &tree.display, tree.type_name.as_deref());
            let color = if watch.warning { theme::WARNING } else { MINT };
            let source = event.is_some_and(|e| can_open(self, e));
            let label = row(32.)
                .w(px(name))
                .gap_1()
                .pr_2()
                .when(tree.children.is_empty(), |r| {
                    r.child(glyph(Icon::Target, color))
                })
                .when(!tree.children.is_empty(), |r| {
                    r.child(
                        div()
                            .id(("expand-value", count))
                            .cursor_pointer()
                            .child(glyph(
                                if expanded { Icon::Down } else { Icon::Right },
                                theme::BODY,
                            ))
                            .on_click(cx.listener(move |ed, _, _, cx| {
                                if !ed.trace_expanded_watches.insert(key.clone()) {
                                    ed.trace_expanded_watches.remove(&key);
                                }
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                })
                .child(div().flex_1().truncate().child(watch.name.clone()));
            list = list.child(
                data_row(active, 36.)
                    .id(("trace-value", count))
                    .font_family("Consolas")
                    .tooltip(move |_, cx| cx.new(|_| Tooltip(tip.clone())).into())
                    .child(label)
                    .child(cell(value, tree.display).text_color(rgb(color)))
                    .child(
                        cell(ty, tree.type_name.unwrap_or_else(|| "—".into()))
                            .text_color(rgb(TYPE)),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(function))
                    .child(cell(
                        call,
                        watch.call.map_or_else(String::new, |v| format!("#{v}")),
                    ))
                    .child(
                        cell(
                            100.,
                            if event.is_some() {
                                format!("#{seq}")
                            } else {
                                "—".into()
                            },
                        )
                        .text_color(rgb(theme::ACCENT)),
                    )
                    .when(event.is_some(), |r| {
                        r.cursor_pointer()
                            .hover(|s| s.bg(rgb(theme::HOVER)))
                            .on_click(cx.listener(move |ed, _, _, cx| {
                                ed.select_trace_row(seq, source);
                                cx.notify();
                            }))
                    }),
            );
            if expanded {
                for (i, (field, child)) in tree.children.iter().enumerate() {
                    list = list.child(trace_debug_watch_tree(
                        cx,
                        &watch.name,
                        field,
                        child,
                        seq,
                        vec![i],
                        1,
                        color,
                        &self.trace_expanded_watches,
                    ));
                }
            }
            count += 1;
        }
        if count == 0 {
            list = list.child(notice(
                "No captured values in this view. Check filters or select another event.",
            ))
        }
        table.child(
            ScrollArea::new("trace-values", list)
                .axis(gpui::Axis::Vertical)
                .track(&self.data_flow_scroll)
                .flex_1()
                .min_h_0(),
        )
    }

    fn trace_inspector(
        &self,
        flow: bool,
        width: f32,
        fallback: Option<&Entry>,
        cx: &mut Context<Self>,
    ) -> Div {
        let event = self.selected_trace_event().or_else(|| {
            let events = self.displayed_trace_events();
            if flow
                && let Some(e) = events
                    .iter()
                    .rev()
                    .take_while(|e| !matches!(e.kind, TraceEventKind::Gap { .. }))
                    .find(|e| {
                        matches!(e.kind, TraceEventKind::Watch { .. })
                            && trace_event_matches_filters(self, e, false)
                            && self.trace_workbench.function.as_ref().is_none_or(|f| {
                                f == &function_name(self.session.trace_map.as_ref(), &e.function_id)
                            })
                    })
            {
                return Some(e);
            }
            events
                .iter()
                .find(|e| Some(e.sequence) == fallback.map(|r| r.seq))
        });
        let panel = column()
            .w(px(width))
            .flex_shrink_0()
            .border_l_1()
            .border_color(rgb(theme::BORDER));
        let head = bar()
            .child(glyph(
                if flow { Icon::Graph } else { Icon::Trace },
                theme::ACCENT,
            ))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if flow { "Value path" } else { "Event details" }),
            );
        let Some(e) = event else {
            return panel
                .child(head)
                .child(notice("Choose an event to inspect its graph connections."));
        };
        let seq = e.sequence;
        let source = can_open(self, e);
        let node = active_node(self, e);
        let standalone = node.is_some() && self.session.document.is_none();
        let head = head
            .when((source || standalone) && e.node_id.is_some(), |r| {
                r.child(
                    button("focus-trace", "◎  Focus node", true).on_click(cx.listener(
                        move |ed, _, _, cx| {
                            ed.select_trace_row(seq, source);
                            cx.notify();
                        },
                    )),
                )
            })
            .when(source, |r| {
                r.child(
                    button("open-trace-source", "↗  Source", false).on_click(cx.listener(
                        move |ed, _, _, cx| {
                            ed.open_trace_source(seq);
                            cx.notify();
                        },
                    )),
                )
            });
        let (kind, detail) = trace_event_kind(&e.kind);
        let function = function_name(self.session.trace_map.as_ref(), &e.function_id);
        let captured = captured_value(e);
        let name = captured
            .map(|v| v.name.to_owned())
            .or_else(|| node.map(|n| n.display_name().into_owned()))
            .unwrap_or_else(|| {
                e.node_id
                    .map_or_else(|| kind.into(), |id| format!("Node {}", id.0))
            });
        let value = captured.map(|v| v.value.to_owned()).unwrap_or_else(|| {
            fallback
                .filter(|r| r.selected(Some(seq)))
                .map(|r| time_label(r.duration))
                .filter(|s| !s.is_empty())
                .unwrap_or(detail)
        });
        let mut content = div().size_full().flex().flex_col().px_3().pb_3().child(
            row(50.)
                .gap_2()
                .child(
                    div()
                        .max_w(px(width * 0.25))
                        .truncate()
                        .font_family("Consolas")
                        .text_color(rgb(theme::QUIET))
                        .child(function),
                )
                .child(glyph(Icon::Right, theme::MUTED))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(16.))
                        .child(name),
                )
                .child(
                    div()
                        .text_color(rgb(MINT))
                        .font_family("Consolas")
                        .child(format!("#{seq}")),
                )
                .child(
                    div()
                        .ml_auto()
                        .max_w(px(width * 0.32))
                        .truncate()
                        .font_family("Consolas")
                        .text_size(px(15.))
                        .text_color(rgb(MINT))
                        .child(value),
                ),
        );
        if let Some(id) = e.node_id.filter(|_| node.is_some()) {
            content = content.child(node_path(self.session.graph(), id));
        } else {
            content = content.child(notice(if self.session.trace_map_stale {
                "Graph unavailable for an edited trace."
            } else if source {
                "Focus this event to inspect its function graph."
            } else {
                "No mapped graph node for this event."
            }));
        }
        let mut meta = row(67.).gap_2();
        for (title, value) in [
            ("Event", kind.to_owned()),
            (
                "Node",
                e.node_id
                    .map_or_else(|| "—".into(), |id| format!("#{}", id.0)),
            ),
            ("Call", format!("#{}", e.call_id)),
            ("Task", format!("#{}", e.task_id)),
        ] {
            meta = meta.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme::QUIET))
                            .child(title),
                    )
                    .child(div().truncate().font_family("Consolas").child(value)),
            );
        }
        content = content.child(meta);
        if !flow && self.selected_trace_event().is_some() {
            for v in self.trace_values() {
                let tree = v
                    .snapshot
                    .as_ref()
                    .map(|s| trace_snapshot_node(s, 0))
                    .unwrap_or_else(|| parse_trace_debug_node(&v.value, 0));
                content = content.child(trace_debug_watch_tree(
                    cx,
                    &v.name,
                    &v.name,
                    &tree,
                    v.sequence,
                    Vec::new(),
                    0,
                    if v.warning { theme::WARNING } else { MINT },
                    &self.trace_expanded_watches,
                ));
            }
        }
        panel.child(head).child(
            ScrollArea::new("trace-inspector", content)
                .axis(gpui::Axis::Vertical)
                .flex_1()
                .min_h_0(),
        )
    }

    pub(in crate::gpui_editor) fn trace_badge(&self) -> Option<(NodeId, String)> {
        let e = self.selected_trace_event()?;
        active_node(self, e)?;
        let text = match e.kind {
            TraceEventKind::NodeEnter => time_label(
                node_timings(
                    self.displayed_trace_events()
                        .iter()
                        .skip_while(|t| t.sequence < e.sequence),
                )
                .get(&e.sequence)
                .and_then(|t| t.1),
            ),
            TraceEventKind::NodeExit { duration_micros } => time_label(duration_micros),
            _ => captured_value(e).map_or_else(
                || trace_event_kind(&e.kind).0.to_owned(),
                |v| v.value.chars().take(30).collect(),
            ),
        };
        Some((e.node_id?, format!("#{}  {text}", e.sequence)))
    }
}

// Only show actual data edges. An execution sequence alone doesn't imply a data dependency.
fn connection_path(graph: &crate::graph::Graph, id: NodeId) -> Vec<NodeId> {
    let mut path = vec![id];
    for upstream in [true, false, true, false] {
        if path.len() >= 3 {
            break;
        }
        let next = graph.links.iter().find_map(|link| {
            let (near, far) = if upstream {
                (link.to.node, link.from.node)
            } else {
                (link.from.node, link.to.node)
            };
            if near != path[if upstream { 0 } else { path.len() - 1 }] || path.contains(&far) {
                return None;
            }
            let (_, signal) = graph
                .nodes
                .get(&link.from.node)?
                .pin(link.from.slot, true)?;
            (signal != Signal::Flow && graph.nodes.contains_key(&far)).then_some(far)
        });
        if let Some(next) = next {
            if upstream {
                path.insert(0, next)
            } else {
                path.push(next)
            }
        }
    }
    path
}
fn node_path(graph: &crate::graph::Graph, id: NodeId) -> Div {
    let mut strip = row(102.)
        .px_3()
        .bg(rgb(theme::BG))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(theme::BORDER));
    for (i, n) in connection_path(graph, id).into_iter().enumerate() {
        if i > 0 {
            strip = strip.child(
                row(20.)
                    .flex_1()
                    .min_w(px(18.))
                    .child(div().flex_1().h(px(2.)).bg(rgb(MINT)))
                    .child(glyph(Icon::Right, MINT)),
            )
        }
        let active = id == n;
        strip = strip.child(
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(165.))
                .h(px(66.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(if active { MINT } else { theme::EDGE }))
                .overflow_hidden()
                .bg(rgb(theme::CARD))
                .child(
                    row(30.)
                        .px_2()
                        .gap_1()
                        .bg(rgb(if active { 0x294639 } else { 0x354356 }))
                        .child(glyph(
                            Icon::Graph,
                            if active { MINT } else { theme::ACCENT },
                        ))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .child(graph.nodes[&n].display_name().into_owned()),
                        ),
                )
                .child(
                    row(33.)
                        .justify_center()
                        .font_family("Consolas")
                        .text_color(rgb(if active { MINT } else { theme::BODY }))
                        .child(format!("#{}", n.0)),
                ),
        );
    }
    strip.justify_center()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_path_follows_data_not_execution() {
        let graph = crate::graph::Graph::demo();
        assert_eq!(
            connection_path(&graph, NodeId(4)),
            [NodeId(1), NodeId(3), NodeId(4)]
        );
        assert_eq!(connection_path(&graph, NodeId(0)), [NodeId(0)]);
        assert_eq!(
            connection_path(&graph, NodeId(2)),
            [NodeId(2), NodeId(3), NodeId(4)]
        );
    }

    #[test]
    fn trace_redaction_applies_to_search_and_display() {
        let (_, detail) = trace_event_kind(&TraceEventKind::Watch {
            name: "token".into(),
            value: "private".into(),
            redacted: true,
            snapshot: None,
        });
        assert_eq!(detail, "token = [redacted]");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "native Windows GPUI renderer and Rust toolchain"]
    fn trace_drawer_real_run_and_selection() -> anyhow::Result<()> {
        use crate::gpui_editor::{
            Document, Tab, graphite_tests::click_after_draw, input, picker, run_window_test,
            shortcuts,
        };
        use crate::project::RunEvent;
        use anyhow::{Context as _, ensure};
        use gpui::{AnyWindowHandle, Bounds, WindowBounds, WindowOptions, point, size};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("main.rs");
        let code = r#"fn main() {
            let start: i64 = 1;
            let end: i64 = 12;
            let mut total: i64 = 0;
            for i in start..end { total += i; }
            println!("{}",total);
        }"#;
        std::fs::write(&path, code)?;
        let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        let mut map = TraceMap::new();
        blueprint_application::workspace::add_document_to_trace_map(
            &mut map,
            "trace-test",
            &[],
            &doc,
        )?;
        let job = blueprint_infrastructure::project::run_traced(
            code.into(),
            Default::default(),
            map.clone(),
            (),
        )?;
        loop {
            match job
                .events
                .recv_timeout(std::time::Duration::from_secs(60))?
            {
                RunEvent::Problem(p) => anyhow::bail!("{}", p.message),
                RunEvent::Finished(outcome) => {
                    ensure!(outcome?.ends_with('0'));
                    break;
                }
                _ => {}
            }
        }
        let events = job.trace_events.try_iter().collect::<VecDeque<_>>();
        ensure!(events.iter().any(|e| captured_value(e).is_some()));
        run_window_test(
            move |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                picker::init(cx);
                cx.open_window(
                    WindowOptions {
                        show: true,
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(1920.), px(900.)),
                        ))),
                        ..Default::default()
                    },
                    |w, cx| {
                        cx.new(|cx| {
                            let mut services = blueprint_infrastructure::services();
                            services.settings = Box::leak(Box::<
                                crate::gpui_editor::graphite_tests::TestSettings,
                            >::default());
                            let mut ed = Editor::with_services(w, cx, services);
                            ed.welcome = false;
                            ed.settings = Default::default();
                            ed.settings.right = false;
                            ed.settings.bottom_height = 340.;
                            ed.show_tab(Tab::Trace);
                            ed.debug_pane = DebugPane::ExecutionTrace;
                            ed
                        })
                    },
                )
            },
            move |cx, handle| {
                let window = AnyWindowHandle::from(handle);
                handle.update(cx, |ed, _, cx| -> anyhow::Result<()> {
                    ed.session
                        .install_document(ed.services.documents, doc, Some(0))?;
                    ed.session.trace_events = events;
                    ed.session.trace_map = Some(map);
                    ed.session.trace_map_stale = false;
                    ed.show_tab(Tab::Trace);
                    cx.notify();
                    Ok(())
                })??;
                for _ in 0..3 {
                    window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                }
                let ed = handle.read(cx)?;
                ensure!(
                    ed.use_trace_workbench(),
                    "width {}",
                    ed.trace_panel_width.get()
                );
                let entries = ed.trace_entries("");
                ensure!(
                    entries.len() > 7 && entries.iter().any(|r| r.duration.is_some()),
                    "no paired rows: {}",
                    entries.len()
                );
                let bounds = ed.trace_workbench.events.0.borrow().base_handle.bounds();
                ensure!(
                    bounds.size.height > px(100.) && bounds.size.width > px(720.),
                    "bounds {bounds:?}"
                );
                ensure!(ed.trace_entries("not_in_this_program").is_empty());
                ensure!(!ed.trace_entries("main").is_empty());
                // Reverse the event order with an actual header click. The next
                // row click must navigate by trace sequence, not by display index.
                click_after_draw(
                    cx,
                    window,
                    f32::from(bounds.origin.x) + 35.,
                    f32::from(bounds.origin.y) - 14.,
                )?;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                let ed = handle.read(cx)?;
                let mut sorted = ed.trace_entries("");
                ed.trace_workbench.sort(Table::Events).events(&mut sorted);
                ensure!(
                    sorted[0].seq == entries.last().context("last event")?.seq,
                    "event header did not reverse order"
                );
                let selected = sorted[1].seq;
                click_after_draw(
                    cx,
                    window,
                    f32::from(bounds.origin.x) + 35.,
                    f32::from(bounds.origin.y) + 46.,
                )?;
                let ed = handle.read(cx)?;
                ensure!(
                    ed.trace_selection_sequence == Some(selected),
                    "selection {:?}, expected {selected}",
                    ed.trace_selection_sequence
                );
                ensure!(ed.trace_badge().is_some());
                handle.update(cx, |ed, _, cx| {
                    ed.clear_trace_selection();
                    ed.debug_pane = DebugPane::DataFlow;
                    cx.notify();
                })?;
                for _ in 0..2 {
                    window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                }
                let ed = handle.read(cx)?;
                let bounds = ed.data_flow_scroll.bounds();
                ensure!(bounds.size.height > px(100.), "data table {bounds:?}");
                click_after_draw(
                    cx,
                    window,
                    f32::from(bounds.origin.x) + 55.,
                    f32::from(bounds.origin.y) - 14.,
                )?;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                let ed = handle.read(cx)?;
                ensure!(ed.trace_workbench.sort(Table::Values).column == Col::Name);
                let first = ed
                    .trace_values()
                    .iter()
                    .min_by_key(|v| v.name.to_lowercase())
                    .context("first value")?
                    .sequence;
                click_after_draw(
                    cx,
                    window,
                    f32::from(bounds.origin.x) + 70.,
                    f32::from(bounds.origin.y) + 17.,
                )?;
                ensure!(handle.read(cx)?.trace_selection_sequence == Some(first));
                handle.update(cx, |ed, _, cx| -> anyhow::Result<()> {
                    ed.debug_pane = DebugPane::Breakpoints;
                    let source = ed.source_identity();
                    let store = &mut ed.session.execution_preferences.breakpoints;
                    store.toggle(&source, 2, code)?;
                    store.toggle(&source, 1, code)?;
                    cx.notify();
                    Ok(())
                })??;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                let ed = handle.read(cx)?;
                let bp_bounds = ed.breakpoint_scroll.bounds();
                let bpx = f32::from(bp_bounds.origin.x);
                let bpy = f32::from(bp_bounds.origin.y);
                let line_x = bpx + 18. + 100. + ed.trace_panel_width.get() * 0.37 + 14.;
                for _ in 0..2 {
                    click_after_draw(cx, window, line_x, bpy - 14.)?;
                    window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                }
                let ed = handle.read(cx)?;
                ensure!(ed.trace_workbench.sort(Table::Points).column == Col::Line);
                let edit_x = bpx + f32::from(bp_bounds.size.width) - 205. + 10.;
                click_after_draw(cx, window, edit_x, bpy + 19.)?;
                let ed = handle.read(cx)?;
                let draft = ed
                    .breakpoint_edit
                    .as_ref()
                    .context("edit after line sort")?;
                ensure!(
                    ed.session
                        .execution_preferences
                        .breakpoints
                        .all()
                        .iter()
                        .any(|p| p.id == draft.id && p.line == 2)
                );
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                handle.update(cx, |ed, _, cx| {
                    ed.breakpoint_edit = None;
                    cx.notify();
                })?;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                handle.update(cx, |ed, _, cx| {
                    ed.session.trace_map_stale = true;
                    ed.debug_pane = DebugPane::ExecutionTrace;
                    cx.notify();
                })?;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                let ed = handle.read(cx)?;
                ensure!(
                    ed.trace_badge().is_none() && ed.trace_entries("").iter().all(|e| !e.source)
                );
                Ok(())
            },
        )
    }
}
