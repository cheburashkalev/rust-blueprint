mod workbench;
pub(super) use workbench::{TraceWorkbench, MINT};

use crate::gpui_editor::graphite as theme;
use super::Editor;
use super::canvas::Hint as Tooltip;
use crate::{
    graph::{NodeId, Pin, Signal},
    project::tracing::{
        TraceEvent, TraceEventKind, TraceFunction, TraceMap, TraceWatch, TraceWatchSnapshot,
    },
};
use anyhow::Context as _;
use gpui::{Context, IntoElement, div, prelude::*, px, rgb};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DebugPane {
    #[default]
    DataFlow,
    CallStack,
    Breakpoints,
    ExecutionTrace,
}

impl DebugPane {
    const ALL: [Self; 4] = [
        Self::DataFlow,
        Self::CallStack,
        Self::Breakpoints,
        Self::ExecutionTrace,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::DataFlow => "Data Flow",
            Self::CallStack => "Call Stack",
            Self::Breakpoints => "Breakpoints",
            Self::ExecutionTrace => "Execution Trace",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BreakpointSurface {
    Graph,
    List,
    Source,
}

#[derive(Clone, Copy)]
pub(super) struct BreakpointMenu {
    id: u64,
    surface: BreakpointSurface,
    anchor: gpui::Point<gpui::Pixels>,
}

#[derive(Clone, Copy)]
enum BreakpointAction {
    Navigate,
    Apply,
    Cancel,
    Toggle,
    MoveHere,
    Remove,
    Edit,
}

impl BreakpointAction {
    fn run(self, id: u64, editor: &mut Editor, cx: &mut Context<Editor>) {
        editor.breakpoint_menu = None;
        let Some(bp) = editor
            .session.execution_preferences.breakpoints
            .all()
            .iter()
            .find(|bp| bp.id == id)
        else {
            return;
        };
        match self {
            Self::Navigate => editor.navigate_to_breakpoint(id),
            Self::Apply => editor.finish_breakpoint_edit(cx),
            Self::Cancel => editor.breakpoint_edit = None,
            Self::Toggle => editor.set_breakpoint_enabled(id, !bp.enabled),
            Self::MoveHere => editor.move_breakpoint_to_cursor(id),
            Self::Remove => editor.remove_source_breakpoint(id),
            Self::Edit => editor.edit_breakpoint(id, cx),
        }
    }
}

fn breakpoint_action(
    cx: &mut Context<Editor>,
    id: u64,
    label: &'static str,
    action: BreakpointAction,
) -> impl IntoElement {
    div()
        .id(format!("breakpoint-action-{id}-{label}"))
        .flex_shrink_0()
        .px_1()
        .cursor_pointer()
        .rounded(gpui::px(theme::CONTROL_RADIUS))
        .text_color(rgb(theme::ACCENT))
        .hover(|style| style.bg(rgb(theme::SUBTLE)))
        .child(label)
        .on_click(cx.listener(move |editor, _, _, cx| {
            action.run(id, editor, cx);
            cx.stop_propagation();
            cx.notify();
        }))
}

fn displayed_events(editor: &Editor) -> &VecDeque<TraceEvent> {
    if editor.trace_view_paused {
        &editor.trace_paused_events
    } else {
        &editor.session.trace_events
    }
}

fn function_name(map: Option<&TraceMap>, id: &str) -> String {
    map.and_then(|map| map.functions.iter().find(|function| function.id == id))
        .map_or_else(|| id.to_owned(), |function| function.name.clone())
}

// Keep the adapter signature in the tooltip. Only shorten names we can
// identify as graph functions, retaining method and module qualifiers.
fn graph_frame_label(name: &str, map: Option<&TraceMap>) -> String {
    let Some(map) = map else {
        return name.to_owned();
    };
    let signature = name
        .split_once('(')
        .map_or(name, |(path, _)| path)
        .trim_end();
    let path = signature.split_whitespace().last().unwrap_or(signature);
    let Some((krate, relative)) = path.split_once("::") else {
        return name.to_owned();
    };
    let leaf = relative.rsplit("::").next().unwrap_or(relative);
    let mut matched = false;
    for function in map.functions.iter().filter(|f| f.name == leaf) {
        let Some((package, _)) = function.id.split_once("::") else {
            continue;
        };
        let target = package
            .strip_suffix(')')
            .and_then(|p| p.rsplit_once(" ("))
            .map_or(package, |(_, target)| target);
        if target.replace('-', "_") != krate {
            // Preserve qualification when several crates define this name.
            return name.to_owned();
        }
        matched = true;
    }
    if matched {
        relative.to_owned()
    } else {
        name.to_owned()
    }
}

fn user_debug_frames<'a>(
    store: &dyn blueprint_application::ports::DocumentStore,
    frames: &'a [crate::project::DebugFrame],
    map: Option<&TraceMap>,
) -> Vec<&'a crate::project::DebugFrame> {
    // Repeated calls usually share one source. Resolve each distinct path once,
    // rather than reopening every file for every recursive frame on each paint.
    let mut sources = BTreeMap::new();
    let mut graph_frames = frames
        .iter()
        .filter(|frame| {
            let (Some(source), Some(map)) = (frame.source.as_deref(), map) else {
                return false;
            };
            *sources.entry(source).or_insert_with(|| {
                if map
                    .functions
                    .iter()
                    .any(|function| function.source_path == source)
                {
                    return true;
                }
                let path = store.canonicalize(source).unwrap_or_else(|_| source.to_owned());
                map.functions.iter().any(|function| {
                    function.source_path == path
                        || store.canonicalize(&function.source_path)
                            .is_ok_and(|candidate| candidate == path)
                })
            })
        })
        .collect::<Vec<_>>();
    if !graph_frames.is_empty() {
        // On Windows CodeLLDB can attribute the C entry trampoline to the
        // Rust source. Keep every real call, including recursive main calls.
        if let [.., rust_main, entry] = graph_frames.as_slice()
            && entry.name == "main"
            && rust_main
                .name
                .split('(')
                .next()
                .is_some_and(|name| name.ends_with("::main"))
            && rust_main.source == entry.source
        {
            graph_frames.pop();
        }
        return graph_frames;
    }

    frames
        .iter()
        .filter(|frame| {
            frame.source.is_some()
                && !frame.name.contains("std::")
                && !frame.name.contains("core::")
                && !frame.name.contains("alloc::")
                && !frame.name.starts_with("__")
        })
        .collect()
}

impl Editor {
    fn debug_object_options(&self) -> Vec<(String, Option<u64>)> {
        let mut objects = self.session.trace_debug_objects.clone();
        let mut keys = self.session.trace_debug_object_keys.clone();
        // Completed runs retain their events, but have no live registry.
        if self.session.job.is_none() {
            for event in self.displayed_trace_events() {
                if let (Some(id), Some(name)) = (event.debug_object_id, &event.debug_object_name) {
                    objects.insert(id, name.clone());
                    if let Some(key) = &event.debug_object_key {
                        keys.insert(id, key.clone());
                    }
                }
            }
        }
        let mut options = vec![("All instances".into(), None)];
        for (id, name) in objects {
            let label = match keys.get(&id) {
                Some(key) => format!("{name} · {key} · #{id}"),
                None if name.ends_with(&format!("_{id}")) => name,
                None => format!("{name} · #{id}"),
            };
            options.push((label, Some(id)));
        }
        options
    }

    pub(super) fn select_debug_object(&mut self, selected: Option<u64>) {
        if let Some(id) = selected
            && !self
                .debug_object_options()
                .iter()
                .any(|(_, value)| *value == Some(id))
        {
            self.status = "This instance is no longer available".into();
            return;
        }
        if let Some(job) = self.session.job.as_ref().filter(|job| job.is_debug_session())
            && let Err(error) =
                job.debug_command(crate::project::DebugCommand::SelectDebugObject(selected))
        {
            self.status = format!("Debug instance · {error:#}");
            return;
        }
        self.trace_debug_object_filter = selected;
        self.trace_instance_filter = None;
        self.trace_task_filter = None;
        self.clear_trace_selection();
    }

    fn frame_matches_instance(&self, snapshot: &crate::project::DebugSnapshot) -> bool {
        self.trace_debug_object_filter.is_none_or(|id| {
            snapshot.runtime_call_id.is_some_and(|call| {
                self.displayed_trace_events()
                    .iter()
                    .rev()
                    .find(|event| {
                        event.call_id == call
                            && event.debug_object_id.is_some()
                            && snapshot
                                .runtime_task_id
                                .is_none_or(|task| task == event.task_id)
                    })
                    .is_some_and(|event| event.debug_object_id == Some(id))
            })
        })
    }

    fn clear_trace_selection(&mut self) {
        self.data_flow_trace_scroll.set_offset(Default::default());
        self.execution_trace_scroll.set_offset(Default::default());
        self.trace_workbench.reset_scroll();
        self.trace_selection_sequence = None;
        self.selected_debug_stop_sequence = None;
    }

    fn select_trace_call(&mut self, call: Option<u64>) {
        if self.use_trace_workbench() && self.session.job.as_ref().is_some_and(|job| job.is_debug_session()) {
            self.trace_workbench.browse_trace = true;
        }
        self.trace_instance_filter = call;
        if let (Some(call), Some(task)) = (call, self.trace_task_filter)
            && !self
                .displayed_trace_events()
                .iter()
                .any(|event| event.call_id == call && event.task_id == task)
        {
            self.trace_task_filter = None;
        }
        self.clear_trace_selection();
    }

    fn trace_selector(
        &self,
        id: &'static str,
        width: f32,
        current: Option<u64>,
        options: Vec<(String, Option<u64>)>,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self, Option<u64>) + 'static,
    ) -> gpui::Div {
        let label = options
            .iter()
            .find(|(_, value)| *value == current)
            .map(|(text, _)| text.clone())
            .unwrap_or_else(|| format!("Unavailable #{}", current.unwrap_or_default()));
        div()
            .w(px(width))
            .min_w_0()
            .text_size(px(11.))
            .child(self.picker(
                id,
                &label,
                options.iter().map(|(text, _)| text.clone()).collect(),
                super::picker::InputMode::DebugTarget,
                cx,
                move |editor, selected, _, cx| {
                    if let Some((_, value)) = options.iter().find(|(text, _)| text == selected) {
                        editor.clear_trace_selection();
                        apply(editor, *value);
                    } else {
                        editor.status = "This target is no longer available in the trace".into();
                    }
                    cx.notify();
                },
            ))
    }
}

fn trace_event_matches_filters(
    editor: &Editor,
    event: &TraceEvent,
    include_kind_filter: bool,
) -> bool {
    let runtime_target = editor.session
        .job
        .as_ref()
        .filter(|job| job.is_debug_session())
        .and(editor.session.debug_snapshot.as_ref())
        // An explicit instance can span many calls and tasks. The paused
        // frame only supplies implicit call filters in automatic mode.
        .filter(|_| editor.trace_debug_object_filter.is_none() && !editor.trace_workbench.browse_trace);
    let call_filter = runtime_target
        .and_then(|snapshot| snapshot.runtime_call_id)
        .or(editor.trace_instance_filter);
    let task_filter = runtime_target
        .and_then(|snapshot| snapshot.runtime_task_id)
        .or(editor.trace_task_filter);
    trace_event_matches(
        event,
        call_filter,
        task_filter,
        editor.trace_debug_object_filter,
        include_kind_filter && editor.trace_await_resumes_only,
    )
}

fn trace_event_matches(
    event: &TraceEvent,
    call_filter: Option<u64>,
    task_filter: Option<u64>,
    debug_object_filter: Option<u64>,
    await_resumes_only: bool,
) -> bool {
    if matches!(&event.kind, TraceEventKind::Gap { .. }) {
        return true;
    }
    call_filter.is_none_or(|call| call == event.call_id)
        && task_filter.is_none_or(|task| task == event.task_id)
        && debug_object_filter.is_none_or(|object| event.debug_object_id == Some(object))
        && (!await_resumes_only || matches!(&event.kind, TraceEventKind::AwaitResume))
}

#[cfg(test)]
use blueprint_application::execution::{clear_debug_object_registry, update_debug_object_registry};

#[expect(clippy::too_many_arguments, reason = "Keep the view builder inputs explicit at the call site")]
fn debug_button(
    cx: &mut Context<Editor>,
    compact: bool,
    glyph: &'static str,
    label: &'static str,
    shortcut: &'static str,
    hint: &'static str,
    command: crate::project::DebugCommand,
    enabled: bool,
) -> impl IntoElement {
    div()
        .id(format!("debug-control-{label}"))
        .flex_shrink_0()
        .px_2()
        .py_1()
        .rounded(gpui::px(theme::CONTROL_RADIUS))
        .when(enabled, |d| d.cursor_pointer())
        .when(!enabled, |d| d.cursor_not_allowed())
        .flex()
        .items_center()
        .gap_1()
        .text_size(px(11.))
        .text_color(rgb(if enabled { theme::TEXT } else { theme::MUTED }))
        .bg(rgb(match label {
            "Continue" => {
                if enabled {
                    theme::RUN_BG
                } else {
                    theme::SUBTLE
                }
            }
            "Step Into" | "Step Over" | "Step Out" => {
                if enabled {
                    theme::WARNING_BG
                } else {
                    theme::SUBTLE
                }
            }
            _ => theme::SUBTLE,
        }))
        .when(enabled, |d| d.hover(|style| style.bg(rgb(theme::HOVER))))
        .tooltip(move |_, cx| {
            cx.new(|_| Tooltip(format!("{label} · {shortcut}\n{hint}")))
                .into()
        })
        .child(div().font_family("Consolas").child(glyph))
        .when(!compact, |d| d.child(label))
        .on_click(cx.listener(move |editor, _, _, cx| {
            if enabled {
                editor.send_debug_command(command.clone());
            }
            cx.notify();
        }))
}

fn toolbar_separator() -> impl IntoElement {
    div()
        .w(px(1.))
        .h(px(16.))
        .mx_1()
        .flex_shrink_0()
        .bg(rgb(theme::FIELD_BORDER))
}

fn thread_label(name: &str, id: i64) -> String {
    // CodeLLDB formats threads as '1: tid=1234 "main"'.
    if let Some((_, suffix)) = name.split_once(": tid=")
        && let Some((tid, label)) = suffix.split_once(' ')
        && tid.parse::<i64>() == Ok(id)
    {
        let label = label.trim_matches('"');
        return if label.is_empty() {
            id.to_string()
        } else {
            format!("{label} · {id}")
        };
    }
    format!("{name} · {id}")
}

impl Editor {
    fn debug_thread_selector(
        &self,
        snapshot: &crate::project::DebugSnapshot,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let sequence = snapshot.stop_sequence;
        let options = snapshot
            .threads
            .iter()
            .map(|thread| (thread_label(&thread.name, thread.id), thread.id))
            .collect::<Vec<_>>();
        let label = options
            .iter()
            .find(|(_, id)| *id == snapshot.thread_id)
            .map(|(label, _)| label.clone())
            .unwrap_or_else(|| snapshot.thread_id.to_string());
        div()
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .text_size(px(11.))
            .child(div().text_color(rgb(theme::QUIET)).child("Thread"))
            .child(div().w(px(158.)).min_w_0().child(self.picker(
                "debug-live-thread",
                &label,
                options.iter().map(|(name, _)| name.clone()).collect(),
                super::picker::InputMode::DebugTarget,
                cx,
                move |editor, selected, _, cx| {
                    let Some((_, id)) = options.iter().find(|(name, _)| name == selected) else {
                        return;
                    };
                    if let Some(stop) = editor.session.debug_snapshot.as_ref()
                        && stop.stop_sequence == sequence
                        && stop.thread_id != *id
                        && stop.threads.iter().any(|t| t.id == *id)
                        && let Some(job) = &editor.session.job
                        && let Err(error) =
                            job.debug_command_at(crate::project::DebugCommand::SelectThread(*id), Some(stop))
                    {
                        editor.status = format!("Debugger · {error:#}");
                    }
                    cx.notify();
                },
            )))
    }
}

fn name_cell() -> gpui::Div {
    div()
        .w(gpui::relative(0.32))
        .max_w(px(160.))
        .min_w_0()
        .truncate()
}

fn type_cell() -> gpui::Div {
    div()
        .w(gpui::relative(0.23))
        .max_w(px(140.))
        .min_w_0()
        .text_right()
        .truncate()
        .text_color(rgb(theme::QUIET))
}

// CodeLLDB can report native scalar spellings for Rust locals on Windows.
// Keep raw adapter types in snapshots (including for index validation).
fn display_debug_type(ty: &str) -> &str {
    match ty {
        "signed char" => "i8",
        "unsigned char" => "u8",
        "short" | "short int" => "i16",
        "unsigned short" | "unsigned short int" => "u16",
        "int" | "signed int" if cfg!(target_pointer_width = "64") => "i32",
        "float" => "f32",
        "double" => "f64",
        // Unsigned integers may stand for usize or char. Long and pointer
        // widths vary by target. Leave those and all compound names intact.
        _ => ty,
    }
}

fn variable_hint(name: &str, value: &str, ty: Option<&str>) -> String {
    match ty.filter(|ty| !ty.is_empty()) {
        Some(ty) if display_debug_type(ty) != ty => {
            format!("{name} = {value} · {} (DAP: {ty})", display_debug_type(ty))
        }
        Some(ty) => format!("{name} = {value} · {ty}"),
        None => format!("{name} = {value}"),
    }
}

fn variable_column_header() -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .pb(px(2.))
        .text_size(px(10.))
        .text_color(rgb(theme::MUTED))
        .child(div().w(px(14.)).flex_shrink_0())
        .child(name_cell().child("Name"))
        .child(div().flex_1().min_w_0().child("Value"))
        .child(type_cell().child("Type"))
}

fn debug_variable_tree(
    cx: &mut Context<Editor>,
    tree_id: &str,
    variables: &[crate::project::DebugVariable],
    parent_path: Vec<usize>,
    depth: usize,
    toggle_command: impl Fn(Vec<usize>) -> crate::project::DebugCommand + Clone + 'static,
) -> gpui::Div {
    let mut tree = div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_shrink_0()
        .when(depth == 0, |tree| tree.child(variable_column_header()));
    for (index, variable) in variables.iter().enumerate() {
        let mut path = parent_path.clone();
        path.push(index);
        let path_id = path
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join("-");
        let toggle_path = path.clone();
        let toggle_command = toggle_command.clone();
        let click_toggle_command = toggle_command.clone();
        let hint = variable_hint(
            &variable.name,
            &variable.value,
            variable.type_name.as_deref(),
        );
        let mut row = div()
            .id(format!("debug-variable-{tree_id}-{path_id}"))
            .when(!tree_id.starts_with("pin-"), |row| {
                row.tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
            })
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .h(px(19.))
            .pl(px(depth.min(6) as f32 * 12.))
            .text_size(px(11.));
        if variable.variables_reference.is_some() {
            row = row.child(
                div()
                    .id(format!("debug-variable-toggle-{tree_id}-{path_id}"))
                    .w(px(14.))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_color(rgb(theme::BODY))
                    .child(if variable.expanded { "▾" } else { "▸" })
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        if let Some(job) = &editor.session.job
                            && let Err(error) =
                                job.debug_command_at(click_toggle_command(toggle_path.clone()), editor.session.debug_snapshot.as_ref())
                        {
                            editor.status = format!("Debugger · {error:#}");
                        }
                        cx.notify();
                    })),
            );
        } else {
            row = row.child(div().w(px(14.)).flex_shrink_0());
        }
        row = row
            .child(name_cell().child(variable.name.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(theme::RUN))
                    .child(variable.value.clone()),
            )
            .child(type_cell().child(
                display_debug_type(variable.type_name.as_deref().unwrap_or_default()).to_owned(),
            ));
        tree = tree.child(row);
        if variable.expanded
            && let Some(children) = &variable.children
        {
            tree = tree.child(debug_variable_tree(
                cx,
                tree_id,
                children,
                path,
                depth + 1,
                toggle_command.clone(),
            ));
        }
    }
    if let Some(token) = variables.last().and_then(|field| field.next_page) {
        tree = tree.child(
            div()
                .id(format!("load-fields-{tree_id}-{token}"))
                .pl(px(22. + depth.min(6) as f32 * 12.))
                .py_1()
                .text_size(px(11.))
                .text_color(rgb(theme::ACCENT))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::BORDER)))
                .child(format!("Load more… ({} shown)", variables.len()))
                .on_click(cx.listener(move |editor, _, _, cx| {
                    editor
                        .send_debug_command(crate::project::DebugCommand::LoadVariablePage(token));
                    cx.stop_propagation();
                    cx.notify();
                })),
        );
    }
    tree
}

#[derive(Default)]
pub(super) struct HistoryScroll {
    stack: gpui::ScrollHandle,
    locals: gpui::ScrollHandle,
    watches: gpui::ScrollHandle,
}

impl HistoryScroll {
    pub(super) fn reset(&self) {
        for handle in [&self.stack, &self.locals, &self.watches] {
            handle.set_offset(Default::default());
        }
    }

    fn panels(
        &self,
        store: &dyn blueprint_application::ports::DocumentStore,
        snapshot: &crate::project::DebugSnapshot,
        selected_frame: i64,
        map: Option<&TraceMap>,
        cx: &mut Context<Editor>,
    ) -> gpui::Div {
        let frames = user_debug_frames(store, &snapshot.frames, map);
        let column = |heading: &str, count: usize| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .min_w_0()
                .max_h(px(120.))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(rgb(theme::QUIET))
                        .child(format!("{heading} · {count}")),
                )
        };
        let mut stack = column("Call Stack", frames.len());
        for (index, frame) in frames.iter().enumerate() {
            let location = frame
                .source
                .as_deref()
                .and_then(|path| path.file_name())
                .map(|file| file.to_string_lossy().into_owned())
                .unwrap_or_default();
            let line = frame
                .line
                .map_or_else(String::new, |line| format!(":{}", line + 1));
            let hint = format!(
                "{} · {}{}",
                frame.name,
                frame
                    .source
                    .as_deref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
                line
            );
            let target = (*frame).clone();
            let sequence = snapshot.stop_sequence;
            let thread = snapshot.thread_id;
            stack = stack.child(
                div()
                    .id(format!("history-frame-{}-{index}", snapshot.stop_sequence))
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(theme::HOVER)))
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        editor.navigate_recorded_frame(sequence, thread, &target);
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .h(px(19.))
                    .text_size(px(11.))
                    .when(frame.id == selected_frame, |row| row.bg(rgb(theme::ACCENT_BG)))
                    .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(theme::ACCENT))
                            .child(index.to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(graph_frame_label(&frame.name, map)),
                    )
                    .child(
                        div()
                            .max_w(px(100.))
                            .truncate()
                            .text_color(rgb(theme::QUIET))
                            .child(format!("{location}{line}")),
                    ),
            );
        }
        let watch_values = snapshot
            .watches
            .iter()
            .map(|watch| {
                let mut value = watch.error.clone().unwrap_or_else(|| watch.value.clone());
                if let Some(last) = &watch.last_executed_value {
                    value.push_str(&format!(" · last executed: {last}"));
                }
                crate::project::DebugVariable {
                    next_page: None,
                    name: watch.name.clone(),
                    value,
                    type_name: watch.type_name.clone(),
                    variables_reference: None,
                    children: watch.children.clone(),
                    expanded: true,
                }
            })
            .collect::<Vec<_>>();
        let variables = |label: &str, values: &[crate::project::DebugVariable]| {
            column(label, values.len()).child(historical_debug_variable_tree(
                &format!("stop-{}-{label}", snapshot.stop_sequence),
                values,
                0,
                "",
            ))
        };
        let panel = |id: &'static str, body, scroll: &gpui::ScrollHandle| {
            super::scroll::ScrollArea::new(id, body)
                .track(scroll)
                .axis(gpui::Axis::Vertical)
                .flex_1()
                .min_w(px(240.))
        };
        let panels = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_2()
            .flex_shrink_0()
            .child(panel("history-stack", stack, &self.stack));
        if selected_frame != snapshot.selected_frame_id {
            return panels.child(div().flex_1().min_w(px(200.)).p_2().text_size(px(11.)).text_color(rgb(theme::QUIET))
                .child("No values recorded for this frame. Select it while paused to capture locals and watches."));
        }
        panels
            .child(panel(
                "history-locals",
                variables("Locals", &snapshot.locals),
                &self.locals,
            ))
            .child(panel(
                "history-watches",
                variables("Watches", &watch_values),
                &self.watches,
            ))
    }
}

fn recorded_pin_tree(sequence: u64, value: crate::project::DebugVariable) -> Option<gpui::Div> {
    if value.children.as_ref().is_none_or(Vec::is_empty) {
        return None;
    }
    Some(
        div()
            .child(format!("Stop #{sequence}"))
            .child(historical_debug_variable_tree(
                "recorded-pin",
                &[value],
                0,
                "",
            )),
    )
}

fn historical_debug_variable_tree(
    tree_id: &str,
    variables: &[crate::project::DebugVariable],
    depth: usize,
    parent_path: &str,
) -> gpui::Div {
    let mut tree = div().flex().flex_col().gap_1().flex_shrink_0();
    for (index, variable) in variables.iter().enumerate() {
        let has_children = variable
            .children
            .as_ref()
            .is_some_and(|children| !children.is_empty());
        let hint = variable_hint(
            &variable.name,
            &variable.value,
            variable.type_name.as_deref(),
        );
        let mut row = div()
            .id(format!(
                "debug-history-variable-{tree_id}-{parent_path}-{index}"
            ))
            .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .h(px(19.))
            .pl(px(depth.min(6) as f32 * 12.))
            .text_size(px(11.))
            .child(
                div()
                    .w(px(14.))
                    .flex_shrink_0()
                    .text_color(rgb(theme::BODY))
                    .child(if has_children { "▾" } else { "" }),
            );
        row = row
            .child(name_cell().child(variable.name.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(theme::RUN))
                    .child(variable.value.clone()),
            )
            .child(type_cell().child(
                display_debug_type(variable.type_name.as_deref().unwrap_or_default()).to_owned(),
            ));
        tree = tree.child(row);
        if let Some(children) = &variable.children {
            tree = tree.child(historical_debug_variable_tree(
                tree_id,
                children,
                depth + 1,
                &format!("{parent_path}-{index}"),
            ));
        }
    }
    tree
}

fn stop_debug_button(
    cx: &mut Context<Editor>,
    shortcut: &'static str,
    compact: bool,
) -> impl IntoElement {
    div()
        .id("debug-control-Stop")
        .flex_shrink_0()
        .px_2()
        .py_1()
        .rounded(gpui::px(theme::CONTROL_RADIUS))
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(rgb(theme::ERROR_TEXT))
        .bg(rgb(theme::ERROR_BG))
        .hover(|style| style.bg(rgb(theme::ERROR_HOVER)))
        .tooltip(move |_, cx| {
            cx.new(|_| Tooltip(format!("Stop debugging · {shortcut}")))
                .into()
        })
        .flex()
        .items_center()
        .gap_1()
        .child(div().w(px(8.)).h(px(8.)).bg(rgb(theme::ERROR)))
        .when(!compact, |d| d.child("Stop"))
        .on_click(cx.listener(move |editor, _, _, cx| {
            editor.stop_debug_session();
            cx.notify();
        }))
}

fn format_utc_millis(timestamp: u128) -> String {
    let seconds = (timestamp / 1000).min(i64::MAX as u128) as i64;
    let days = seconds.div_euclid(86_400);
    let time = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 }.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    let hour = time / 3_600;
    let minute = time % 3_600 / 60;
    let second = time % 60;
    let millis = timestamp % 1_000;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03} UTC")
}

fn trace_event_kind(kind: &TraceEventKind) -> (&'static str, String) {
    match kind {
        TraceEventKind::DebugObjectCreated => ("Debug Object created", String::new()),
        TraceEventKind::DebugObjectDestroyed => ("Debug Object destroyed", String::new()),
        TraceEventKind::DebugObjectSnapshot => ("Debug object state updated", String::new()),
        TraceEventKind::FunctionEnter => ("Function enter", String::new()),
        TraceEventKind::FunctionExit => ("Function exit", String::new()),
        TraceEventKind::NodeEnter => ("Node enter", String::new()),
        TraceEventKind::NodeExit { duration_micros } => (
            "Node exit",
            duration_micros.map_or_else(String::new, |duration| {
                if duration >= 1_000 {
                    format!("{:.2} ms", duration as f64 / 1_000.)
                } else {
                    format!("{duration} µs")
                }
            }),
        ),
        TraceEventKind::AwaitResume => ("Await resumed", String::new()),
        TraceEventKind::Watch { name, redacted: true, .. } => ("Watch", format!("{name} = [redacted]")),
        TraceEventKind::Watch { name, value, .. } => ("Watch", format!("{name} = {value}")),
        TraceEventKind::Branch { arm } => ("Branch", arm.clone()),
        TraceEventKind::Error { message } => ("Error", message.clone()),
        TraceEventKind::Gap {
            first_sequence,
            last_sequence,
            dropped,
        } => (
            "Events dropped",
            format!("{dropped} events · {first_sequence}–{last_sequence}"),
        ),
    }
}

fn debug_watch_summary(watches: &[crate::project::DebugWatchValue]) -> Option<String> {
    let values = watches
        .iter()
        .filter(|watch| watch.error.is_none() && !watch.value.is_empty())
        .take(3)
        .map(|watch| format!("{} = {}", watch.name, watch.value))
        .collect::<Vec<_>>();
    (!values.is_empty()).then(|| values.join(" · "))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TraceDebugNode {
    display: String,
    type_name: Option<String>,
    children: Vec<(String, TraceDebugNode)>,
}

fn parse_trace_debug_node(value: &str, depth: usize) -> TraceDebugNode {
    let value = value.trim();
    if depth >= 8 {
        return TraceDebugNode {
            display: value.to_owned(),
            type_name: None,
            children: Vec::new(),
        };
    }
    let Some((open_index, open, close_index)) = debug_delimited_body(value) else {
        return TraceDebugNode {
            display: value.to_owned(),
            type_name: None,
            children: Vec::new(),
        };
    };
    let body = &value[open_index + 1..close_index];
    let parts = split_debug_items(body)
        .into_iter()
        .take(64)
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return TraceDebugNode {
            display: value.to_owned(),
            type_name: None,
            children: Vec::new(),
        };
    }
    let mut children = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        let (name, child_value) = if open == '{' {
            split_debug_field(part)
                .map(|(name, value)| (name.trim().to_owned(), value.trim()))
                .unwrap_or_else(|| (index.to_string(), part.trim()))
        } else {
            (index.to_string(), part.trim())
        };
        children.push((name, parse_trace_debug_node(child_value, depth + 1)));
    }
    let prefix = value[..open_index].trim();
    let display = if !prefix.is_empty() {
        prefix.to_owned()
    } else {
        match open {
            '[' => format!("[{} items]", children.len()),
            '(' => format!("({} values)", children.len()),
            '{' => format!("{{{} entries}}", children.len()),
            _ => value.to_owned(),
        }
    };
    TraceDebugNode {
        display,
        type_name: None,
        children,
    }
}

fn trace_snapshot_node(snapshot: &TraceWatchSnapshot, depth: usize) -> TraceDebugNode {
    TraceDebugNode {
        display: snapshot.display.clone(),
        type_name: Some(snapshot.type_name.clone()),
        children: if depth >= 8 {
            Vec::new()
        } else {
            snapshot
                .children
                .iter()
                .take(64)
                .map(|field| {
                    (
                        field.name.clone(),
                        trace_snapshot_node(&field.value, depth + 1),
                    )
                })
                .collect()
        },
    }
}

fn truncate_tooltip_summary(value: String) -> String {
    let mut characters = value.chars();
    let bounded = characters.by_ref().take(480).collect::<String>();
    if characters.next().is_some() {
        format!("{bounded}…")
    } else {
        value
    }
}

fn trace_watch_tooltip_summary(snapshot: &TraceWatchSnapshot, depth: usize) -> String {
    if depth >= 2 || snapshot.children.is_empty() {
        return snapshot.display.clone();
    }
    let mut fields = snapshot
        .children
        .iter()
        .take(5)
        .map(|field| {
            format!(
                "{}: {}",
                field.name,
                trace_watch_tooltip_summary(&field.value, depth + 1)
            )
        })
        .collect::<Vec<_>>();
    if snapshot.children.len() > 5 {
        fields.push("…".into());
    }
    truncate_tooltip_summary(format!("{} {{ {} }}", snapshot.display, fields.join(", ")))
}

fn debug_variable_fields_tooltip_summary(
    display: &str,
    children: &[crate::project::DebugVariable],
    depth: usize,
) -> String {
    if depth >= 2 || children.is_empty() {
        return truncate_tooltip_summary(display.to_owned());
    }
    let mut fields = children
        .iter()
        .take(5)
        .map(|child| {
            let value = child
                .children
                .as_deref()
                .filter(|children| !children.is_empty())
                .map_or_else(
                    || child.value.clone(),
                    |children| {
                        debug_variable_fields_tooltip_summary(&child.value, children, depth + 1)
                    },
                );
            format!("{}: {value}", child.name)
        })
        .collect::<Vec<_>>();
    if children.len() > 5 {
        fields.push("…".into());
    }
    truncate_tooltip_summary(format!("{display} {{ {} }}", fields.join(", ")))
}

fn debug_delimited_body(value: &str) -> Option<(usize, char, usize)> {
    let mut quoted = false;
    let mut escaped = false;
    let mut skip_until = 0;
    let (open_index, open) = value.char_indices().find_map(|(index, character)| {
        if index < skip_until {
            return None;
        }
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
            return None;
        }
        if character == '"' {
            quoted = true;
            return None;
        }
        if character == '\''
            && let Some(end) = debug_char_literal_end(value, index)
        {
            skip_until = end + 1;
            return None;
        }
        matches!(character, '{' | '[' | '(').then_some((index, character))
    })?;
    let expected = match open {
        '{' => '}',
        '[' => ']',
        '(' => ')',
        _ => return None,
    };
    let mut stack = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut skip_until = 0;
    for (index, character) in value
        .char_indices()
        .skip_while(|(index, _)| *index < open_index)
    {
        if index < skip_until {
            continue;
        }
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
            continue;
        }
        match character {
            '"' => quoted = true,
            '\'' if let Some(end) = debug_char_literal_end(value, index) => {
                skip_until = end + 1;
            }
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '(' => stack.push(')'),
            '}' | ']' | ')' if stack.pop() != Some(character) => return None,
            '}' | ']' | ')' if stack.is_empty() => {
                return (character == expected && index + character.len_utf8() == value.len())
                    .then_some((open_index, open, index));
            }
            _ => {}
        }
    }
    None
}

fn split_debug_items(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut stack = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut start = 0;
    let mut skip_until = 0;
    for (index, character) in value.char_indices() {
        if index < skip_until {
            continue;
        }
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
            continue;
        }
        match character {
            '"' => quoted = true,
            '\'' if let Some(end) = debug_char_literal_end(value, index) => {
                skip_until = end + 1;
            }
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '(' => stack.push(')'),
            '}' | ']' | ')' if stack.last() == Some(&character) => {
                stack.pop();
            }
            ',' if stack.is_empty() => {
                let part = value[start..index].trim();
                if !part.is_empty() {
                    parts.push(part);
                }
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    let tail = value[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn split_debug_field(value: &str) -> Option<(&str, &str)> {
    let mut stack = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut skip_until = 0;
    for (index, character) in value.char_indices() {
        if index < skip_until {
            continue;
        }
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
            continue;
        }
        match character {
            '"' => quoted = true,
            '\'' if let Some(end) = debug_char_literal_end(value, index) => {
                skip_until = end + 1;
            }
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '(' => stack.push(')'),
            '}' | ']' | ')' if stack.last() == Some(&character) => {
                stack.pop();
            }
            ':' if stack.is_empty()
                && value.as_bytes().get(index.wrapping_sub(1)) != Some(&b':')
                && value.as_bytes().get(index + 1) != Some(&b':') =>
            {
                return Some((&value[..index], &value[index + 1..]));
            }
            _ => {}
        }
    }
    None
}

fn debug_char_literal_end(value: &str, start: usize) -> Option<usize> {
    let mut characters = value[start..].char_indices();
    if characters.next()?.1 != '\'' {
        return None;
    }
    let (_, next) = characters.next()?;
    if next == '\\' {
        return characters
            .take(12)
            .find_map(|(offset, character)| (character == '\'').then_some(start + offset));
    }
    let (offset, closing) = characters.next()?;
    (closing == '\'').then_some(start + offset)
}

#[allow(clippy::too_many_arguments)]
fn trace_debug_watch_tree(
    cx: &mut Context<Editor>,
    watch_name: &str,
    label: &str,
    node: &TraceDebugNode,
    sequence: u64,
    path: Vec<usize>,
    depth: usize,
    tint: u32,
    expanded_nodes: &BTreeSet<(u64, String, Vec<usize>)>,
) -> gpui::Div {
    let key = (sequence, watch_name.to_owned(), path.clone());
    let expanded = expanded_nodes.contains(&key);
    let mut row = div()
        .flex()
        .items_center()
        .gap_2()
        .h(px(19.))
        .pl(px(depth.min(6) as f32 * 12.))
        .text_size(px(11.));
    if node.children.is_empty() {
        row = row.child(div().w(px(14.)).flex_shrink_0());
    } else {
        let click_key = key.clone();
        row = row.child(
            div()
                .id(format!(
                    "trace-watch-toggle-{}-{}-{}",
                    sequence,
                    watch_name,
                    path.iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join("-")
                ))
                .w(px(14.))
                .flex_shrink_0()
                .cursor_pointer()
                .text_color(rgb(theme::BODY))
                .child(if expanded { "▾" } else { "▸" })
                .on_click(cx.listener(move |editor, _, _, cx| {
                    if !editor.trace_expanded_watches.insert(click_key.clone()) {
                        editor.trace_expanded_watches.remove(&click_key);
                    }
                    cx.notify();
                })),
        );
    }
    let hint = variable_hint(label, &node.display, node.type_name.as_deref());
    let mut tree = div().flex().flex_col().flex_shrink_0().child(
        row.id(format!("trace-value-{sequence}-{watch_name}-{path:?}"))
            .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
            .child(name_cell().child(label.to_owned()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(tint))
                    .child(node.display.clone()),
            )
            .child(type_cell().child(
                display_debug_type(node.type_name.as_deref().unwrap_or_default()).to_owned(),
            )),
    );
    if expanded {
        for (index, (child_name, child)) in node.children.iter().enumerate() {
            let mut child_path = path.clone();
            child_path.push(index);
            tree = tree.child(trace_debug_watch_tree(
                cx,
                watch_name,
                child_name,
                child,
                sequence,
                child_path,
                depth + 1,
                tint,
                expanded_nodes,
            ));
        }
    }
    tree
}

fn watch_event_at_selection(event: &TraceEvent, selected: &TraceEvent) -> bool {
    if matches!(event.kind, TraceEventKind::Gap { .. }) {
        return event.build_id == selected.build_id && event.sequence <= selected.sequence;
    }
    event.build_id == selected.build_id
        && event.call_id == selected.call_id
        && event.task_id == selected.task_id
        && event.debug_object_id == selected.debug_object_id
        && event.function_id == selected.function_id
        && event.sequence <= selected.sequence
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MissingCapture {
    NotExecuted,
    Entered,
    Unavailable,
    Gap,
    NotInstrumented,
    Unmapped,
}

impl MissingCapture {
    fn label(self) -> &'static str {
        match self {
            Self::NotExecuted => "Node not executed in this selection",
            Self::Entered => "Node entered · value not captured yet",
            Self::Unavailable => "Node finished · value unavailable",
            Self::Gap => "Value unknown · trace events missing",
            Self::NotInstrumented => "Restart debugging to capture this pin",
            Self::Unmapped => "Pin not mapped in this build",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct CapturedPin<'a> {
    call: u64,
    sequence: u64,
    name: &'a str,
    value: &'a str,
    redacted: bool,
    snapshot: Option<&'a TraceWatchSnapshot>,
}

fn captured_value(event: &TraceEvent) -> Option<CapturedPin<'_>> {
    let TraceEventKind::Watch {
        name,
        value,
        redacted,
        snapshot,
    } = &event.kind
    else {
        return None;
    };
    Some(CapturedPin {
        call: event.call_id,
        sequence: event.sequence,
        name,
        value: if *redacted { "[redacted]" } else { value },
        redacted: *redacted,
        snapshot: if *redacted { None } else { snapshot.as_ref() },
    })
}

// Walk back only as far as the last loss of trace data. A previous loop
// iteration remains the last known value until the new one produces a value.
fn pin_capture<'a>(
    events: &'a VecDeque<TraceEvent>,
    build: crate::project::tracing::BuildId,
    function: &str,
    node: NodeId,
    name: &str,
    expression: Option<&str>,
    in_scope: impl Fn(&TraceEvent) -> bool,
) -> Result<CapturedPin<'a>, MissingCapture> {
    let mut state = MissingCapture::NotExecuted;
    let mut binding = None;
    for event in events.iter().rev() {
        if event.build_id != build || !in_scope(event) {
            continue;
        }
        if matches!(event.kind, TraceEventKind::Gap { .. }) {
            return binding.ok_or(MissingCapture::Gap);
        }
        if event.function_id != function {
            continue;
        }
        if let Some(pin) = captured_value(event) {
            if event.node_id == Some(node) && (pin.name == name || Some(pin.name) == expression) {
                return Ok(pin);
            }
            // A variable binding may be recorded at its declaration. Per-use
            // results and transient DAP hovers never use this fallback.
            if Some(pin.name) == expression && binding.is_none() {
                binding = Some(pin);
            }
        }
        if event.node_id != Some(node) {
            continue;
        }
        match &event.kind {
            TraceEventKind::NodeEnter if state == MissingCapture::NotExecuted => {
                state = MissingCapture::Entered;
            }
            TraceEventKind::NodeExit { .. } if state == MissingCapture::NotExecuted => {
                state = MissingCapture::Unavailable;
            }
            _ => {}
        }
    }
    binding.ok_or(state)
}

#[derive(Debug)]
struct WatchRow {
    call: Option<u64>,
    sequence: u64,
    name: String,
    value: String,
    warning: bool,
    snapshot: Option<TraceWatchSnapshot>,
}

impl WatchRow {
    fn captured(name: String, pin: CapturedPin<'_>) -> Self {
        Self {
            call: Some(pin.call),
            sequence: pin.sequence,
            name,
            value: pin.value.to_owned(),
            warning: pin.redacted,
            snapshot: pin.snapshot.cloned(),
        }
    }
}

fn watch_label(watch: &TraceWatch, aliases: &[TraceWatch]) -> String {
    if aliases.iter().any(|other| {
        other.function_id == watch.function_id
            && other.name == watch.name
            && other.node_id != watch.node_id
    }) {
        format!("#{} · {}", watch.node_id.0, watch.name)
    } else {
        watch.name.clone()
    }
}

fn trace_watch_rows(
    events: &VecDeque<TraceEvent>,
    map: Option<&TraceMap>,
    aliases: &[TraceWatch],
    selected: Option<&TraceEvent>,
    in_scope: impl Fn(&TraceEvent) -> bool,
) -> Vec<WatchRow> {
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let visible = |event: &TraceEvent| {
        map.is_none_or(|map| event.build_id == map.build_id) && in_scope(event)
    };
    for event in events.iter().rev().filter(|event| visible(event)) {
        if matches!(event.kind, TraceEventKind::Gap { .. }) {
            break;
        }
        let Some(pin) = captured_value(event) else {
            continue;
        };
        let label = aliases
            .iter()
            .find(|watch| {
                watch.function_id == event.function_id
                    && Some(watch.node_id) == event.node_id
                    && watch.name == pin.name
            })
            .map_or_else(|| pin.name.to_owned(), |watch| watch_label(watch, aliases));
        if !seen.insert((event.task_id, event.call_id, label.clone())) {
            continue;
        }
        rows.push(WatchRow::captured(label, pin));
    }

    let Some(map) = map else { return rows };
    for watch in aliases {
        if selected.is_some_and(|event| event.function_id != watch.function_id) {
            continue;
        }
        let label = watch_label(watch, aliases);
        if rows.iter().any(|row| row.name == label) {
            continue;
        }
        let missing = if watch.trace_only
            && !map.watches.iter().any(|item| {
                item.function_id == watch.function_id
                    && item.node_id == watch.node_id
                    && item.name == watch.name
                    && item.expression == watch.expression
                    && item.trace_only
            }) {
            MissingCapture::NotInstrumented
        } else {
            match pin_capture(
                events,
                map.build_id,
                &watch.function_id,
                watch.node_id,
                &watch.name,
                (!watch.trace_only).then_some(watch.expression.as_str()),
                visible,
            ) {
                Ok(pin) => {
                    rows.push(WatchRow::captured(label, pin));
                    continue;
                }
                Err(reason) => reason,
            }
        };
        rows.push(WatchRow {
            call: selected.map(|event| event.call_id),
            sequence: selected.map_or(0, |event| event.sequence),
            name: label,
            value: missing.label().to_owned(),
            warning: true,
            snapshot: None,
        });
    }
    rows
}

#[cfg(test)]
fn trace_watch_snapshot(
    events: &VecDeque<TraceEvent>,
    selected: &TraceEvent,
) -> Vec<(String, String, bool, Option<TraceWatchSnapshot>)> {
    trace_watch_snapshot_with_aliases(events, selected, &[])
}

#[cfg(test)]
fn trace_watch_snapshot_with_aliases(
    events: &VecDeque<TraceEvent>,
    selected: &TraceEvent,
    aliases: &[TraceWatch],
) -> Vec<(String, String, bool, Option<TraceWatchSnapshot>)> {
    let mut map = TraceMap::new();
    map.build_id = selected.build_id;
    map.watches = aliases.to_vec();
    trace_watch_rows(events, Some(&map), aliases, Some(selected), |event| {
        watch_event_at_selection(event, selected)
    })
    .into_iter()
    .map(|row| (row.name, row.value, row.warning, row.snapshot))
    .collect()
}
fn node_timings<'a>(
    events: impl Iterator<Item = &'a TraceEvent>,
) -> BTreeMap<u64, (u64, Option<u64>)> {
    let mut starts = BTreeMap::<_, Vec<u64>>::new();
    let mut durations = BTreeMap::new();
    for event in events {
        if matches!(event.kind, TraceEventKind::Gap { .. }) {
            starts.clear();
            continue;
        }
        let Some(node) = event.node_id else { continue };
        let key = (
            event.task_id,
            event.call_id,
            event.function_id.as_str(),
            node,
        );
        match event.kind {
            TraceEventKind::NodeEnter => starts.entry(key).or_default().push(event.sequence),
            TraceEventKind::NodeExit { duration_micros } => {
                if let Some(start) = starts.get_mut(&key).and_then(Vec::pop) {
                    durations.insert(start, (event.sequence, duration_micros));
                }
            }
            _ => {}
        }
    }
    durations
}

#[expect(clippy::too_many_arguments, reason = "Keep view state and borrowed trace data separate")]
fn event_row(
    cx: &mut Context<Editor>,
    event: TraceEvent,
    map: Option<&TraceMap>,
    graph_node: Option<&crate::graph::Node>,
    can_navigate: bool,
    selection: Option<u64>,
    panel_width: f32,
    node_exit: Option<(u64, Option<u64>)>,
) -> impl IntoElement {
    let exit_selected = node_exit.is_some_and(|(exit, _)| Some(exit) == selection);
    let selected = selection == Some(event.sequence) || exit_selected;
    let shown_sequence = selection
        .filter(|_| exit_selected)
        .unwrap_or(event.sequence);
    let (mut kind, mut detail) = trace_event_kind(&event.kind);
    if exit_selected {
        kind = "Node exit";
    }
    if let (Some(node), TraceEventKind::Branch { arm }) = (graph_node, &event.kind)
        && let Some(slot) = branch_output(node.kind, arm)
        && let Some((label, Signal::Flow)) = node.pin(slot, true)
    {
        detail = label.to_owned();
    }
    let name = function_name(map, &event.function_id);
    let node = event
        .node_id
        .map_or_else(String::new, |id| match graph_node {
            Some(node) => format!(" · {} · #{}", node.display_name(), id.0),
            None => format!(" · node {}", id.0),
        });
    let call_id = event.call_id;
    let is_gap = matches!(&event.kind, TraceEventKind::Gap { .. });
    let tint = if matches!(&event.kind, TraceEventKind::Error { .. }) {
        theme::ERROR
    } else if is_gap || matches!(&event.kind, TraceEventKind::Watch { redacted: true, .. }) {
        theme::WARNING
    } else if matches!(&event.kind, TraceEventKind::Watch { .. }) {
        theme::RUN
    } else {
        theme::QUIET
    };
    let compact = panel_width < 640.;
    let heading = div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .when(compact, |line| line.w_full())
        .when(!compact, |line| line.flex_1())
        .child(
            div()
                .w(px(if compact { 42. } else { 52. }))
                .flex_shrink_0()
                .font_family("Consolas")
                .text_color(rgb(theme::MUTED))
                .child(format!("#{shown_sequence:04}")),
        )
        .child(
            div()
                .w(px(if compact { 84. } else { 108. }))
                .flex_shrink_0()
                .text_color(rgb(tint))
                .child(kind),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(format!("{name}{node}")),
        );
    let target = format!("call {} · task {}", event.call_id, event.task_id);
    let row = div()
        .id(format!("trace-event-{}", event.sequence))
        .flex()
        .items_center()
        .gap_2()
        .when(compact, |row| row.flex_wrap().gap_y_0())
        .px_2()
        .py_1()
        .rounded(gpui::px(theme::CONTROL_RADIUS))
        .text_size(px(11.))
        .bg(rgb(if selected { theme::ACCENT_BG } else { theme::FIELD }))
        .when(can_navigate, |row| {
            row.cursor_pointer().hover(|style| style.bg(rgb(theme::SUBTLE)))
        })
        .child(heading)
        .child(
            div()
                .id(format!("trace-call-filter-{}", event.sequence))
                .flex_shrink_0()
                .text_color(rgb(theme::MUTED))
                .child(if compact || node_exit.is_some() {
                    format!("call {call_id}")
                } else {
                    target.clone()
                })
                .tooltip(move |_, cx| cx.new(|_| Tooltip(target.clone())).into())
                .when(!is_gap, |label| {
                    label
                        .cursor_pointer()
                        .hover(|style| style.text_color(rgb(theme::ACCENT)))
                        .on_click(cx.listener(move |editor, _, _, cx| {
                            editor.select_trace_call(Some(call_id));
                            cx.stop_propagation();
                            cx.notify();
                        }))
                }),
        )
        .when_some(node_exit, |row, (exit, duration_micros)| {
            let duration = trace_event_kind(&TraceEventKind::NodeExit { duration_micros }).1;
            row.child(
                div()
                    .id(format!("trace-exit-{exit}"))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_color(rgb(if exit_selected { theme::RUN } else { theme::ACCENT }))
                    .hover(|style| style.text_color(rgb(theme::ACCENT_TEXT)))
                    .child(format!("Exit {duration}"))
                    .tooltip(move |_, cx| {
                        cx.new(|_| {
                            Tooltip(format!("Inspect values after execution · event #{exit}"))
                        })
                        .into()
                    })
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        editor.select_trace_row(exit, can_navigate);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
        })
        .when(!detail.is_empty(), |row| {
            row.child(
                div()
                    .max_w(px(if compact {
                        (panel_width - 190.).clamp(48., 300.)
                    } else {
                        (panel_width - 570.).clamp(90., 300.)
                    }))
                    .truncate()
                    .text_color(rgb(tint))
                    .child(detail),
            )
        });
    let row = row.when(can_navigate && !is_gap, |row| {
        let sequence = shown_sequence;
        row.child(
            div()
                .id(format!("trace-source-{sequence}"))
                .flex_shrink_0()
                .cursor_pointer()
                .text_color(rgb(theme::ACCENT))
                .child("Source")
                .on_click(cx.listener(move |editor, _, _, cx| {
                    editor.open_trace_source(sequence);
                    cx.stop_propagation();
                    cx.notify();
                })),
        )
    });
    row.on_click(cx.listener(move |editor, _, _, cx| {
        if is_gap {
            return;
        }
        editor.select_trace_row(event.sequence, can_navigate);
        cx.notify();
    }))
}

impl Editor {
    fn select_trace_row(&mut self, sequence: u64, can_navigate: bool) {
        let Some(event) = self
            .displayed_trace_events()
            .iter()
            .find(|e| e.sequence == sequence)
            .cloned()
        else {
            self.status = "Selected event expired from Trace history".into();
            return;
        };
        self.trace_selection_sequence = Some(sequence);
        if can_navigate && let Err(error) = self.navigate_trace_event(&event, false) {
            self.status = format!("Trace graph · {error:#}");
        } else if !can_navigate
            && !self.session.trace_map_stale
            && self.session.document.is_none()
            && event.function_id == "standalone::main"
            && let Some(node) = event.node_id.filter(|id| self.session.graph().nodes.contains_key(id))
        {
            self.canvas_state.selection.clear();
            self.selected = Some(node);
            self.frame_selection();
        }
    }

    pub(super) fn send_debug_command(&mut self, command: crate::project::DebugCommand) {
        if self.viewing_recorded_stop() && matches!(command, crate::project::DebugCommand::StepInto
            | crate::project::DebugCommand::StepOver | crate::project::DebugCommand::StepOut) {
            self.status = "Return to the current stop before stepping".into();
            return;
        }
        if let Err(error) = self.session.send_debug_control(command) {
            self.status = format!("Debugger: {error:#}");
        }
    }

    pub(super) fn stop_debug_session(&mut self) {
        if let Some(flag) = self.adapter_install.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
            self.set_status("CodeLLDB installation cancelled".into());
            return;
        }
        if let Err(error) = self.session.stop_execution() {
            self.status = format!("Debugger: {error:#}");
        }
    }
    pub(super) fn toggle_current_breakpoint(&mut self) {
        let result = if self.source_open() && !self.problem.showing
            && let Some(line) = self.source_cursor_line
        {
            self.toggle_source_breakpoint(&self.source_identity(), line)
        } else if let Some(node) = self.selected {
            self.toggle_graph_breakpoint(node)
        } else {
            Err(anyhow::anyhow!(
                "Select a source line or graph node before adding a breakpoint"
            ))
        };
        if let Err(error) = result {
            self.status = format!("Breakpoint · {error:#}");
        }
    }

    fn displayed_trace_events(&self) -> &VecDeque<TraceEvent> {
        displayed_events(self)
    }

    fn selected_trace_event(&self) -> Option<&TraceEvent> {
        let sequence = self.trace_selection_sequence?;
        self.displayed_trace_events()
            .iter()
            .find(|event| event.sequence == sequence)
    }

    pub(super) fn trace_animating(&self) -> bool {
        use crate::project::DebugPhase;
        if !self.session.shows_automatic_trace_overlay()
            || self.trace_view_paused
            || self.selected_trace_event().is_some()
            || self.viewing_recorded_stop()
            || self.session.trace_map_stale
            || !self.session.job.as_ref().is_some_and(|job| job.trace_map.is_some())
        {
            return false;
        }
        match self.session.debug_phase() {
            Some(phase) => matches!(phase, DebugPhase::Running | DebugPhase::Paused | DebugPhase::Waiting),
            None => self.selected_debug_stop_sequence.is_none(),
        }
    }

    pub(super) fn paused_location(&self) -> Option<&crate::project::DebugSnapshot> {
        let active = self.session.debug_snapshot.as_ref()?;
        Some(
            self.session.debug_stop_history
                .back()
                .filter(|entry| entry.snapshot.stop_sequence == active.stop_sequence)
                .map_or(active, |entry| &entry.snapshot),
        )
    }

    fn select_debug_history_stop(&mut self, sequence: u64) {
        self.selected_debug_stop_sequence = Some(sequence);
        self.explicit_debug_overlay_stop = Some(sequence);
    }

    fn selected_watch_stop(&self) -> Option<&super::DebugStopHistoryEntry> {
        let sequence = self.selected_debug_stop_sequence?;
        self.session.debug_stop_history
            .iter()
            .find(|entry| entry.snapshot.stop_sequence == sequence)
    }

    pub(super) fn recorded_values<'a>(
        &self,
        entry: &'a super::DebugStopHistoryEntry,
    ) -> Option<&'a crate::project::DebugSnapshot> {
        match self.recorded_frame_selection {
            Some((stop, thread, frame))
                if stop == entry.snapshot.stop_sequence
                    && (thread, frame)
                        != (entry.snapshot.thread_id, entry.snapshot.selected_frame_id) =>
            {
                entry.inspected_frames.get(&(thread, frame))
            }
            _ => Some(&entry.snapshot),
        }
    }

    fn recorded_stack<'a>(
        &self,
        entry: &'a super::DebugStopHistoryEntry,
    ) -> &'a crate::project::DebugSnapshot {
        self.recorded_values(entry)
            .or_else(|| {
                let (_, thread, _) = self.recorded_frame_selection?;
                entry
                    .inspected_frames
                    .values()
                    .find(|snapshot| snapshot.thread_id == thread)
            })
            .unwrap_or(&entry.snapshot)
    }

    fn select_recorded_thread(&mut self, sequence: u64, thread: i64) {
        let Some(entry) = self
            .session.debug_stop_history
            .iter()
            .find(|entry| entry.snapshot.stop_sequence == sequence)
        else {
            return;
        };
        let Some(snapshot) = std::iter::once(&entry.snapshot)
            .chain(entry.inspected_frames.values())
            .find(|snapshot| snapshot.thread_id == thread)
        else {
            return;
        };
        let id = snapshot.selected_frame_id;
        let target = snapshot.frames.iter().find(|frame| frame.id == id).cloned();
        self.recorded_frame_selection = Some((sequence, thread, id));
        self.select_debug_history_stop(sequence);
        self.trace_selection_sequence = None;
        self.history_scroll.reset();
        self.call_stack_scroll.set_offset(Default::default());
        if let Some(frame) = target {
            self.navigate_recorded_frame(sequence, thread, &frame);
        }
    }

    fn recorded_panels(
        &self,
        entry: &super::DebugStopHistoryEntry,
        map: Option<&TraceMap>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let snapshot = self.recorded_stack(entry);
        let selected = self
            .recorded_frame_selection
            .filter(|(stop, thread, _)| {
                *stop == snapshot.stop_sequence && *thread == snapshot.thread_id
            })
            .map_or(snapshot.selected_frame_id, |(_, _, id)| id);
        self.history_scroll.panels(self.services.documents, snapshot, selected, map, cx)
    }

    fn stopped_receiver(&self) -> Option<(bool, usize, &crate::project::DebugVariable)> {
        let history = self.selected_watch_stop();
        if let Some(event) = self.selected_trace_event()
            && history?.trace_sequence != Some(event.sequence)
        {
            return None;
        }
        let active = self.session.debug_snapshot.as_ref().filter(|stop| {
            history.is_none_or(|entry| entry.snapshot.stop_sequence == stop.stop_sequence)
        });
        let stop = active.or_else(|| history.and_then(|entry| self.recorded_values(entry)))?;
        if !self.frame_matches_instance(stop) {
            return None;
        }
        let (index, receiver) = stop
            .locals
            .iter()
            .enumerate()
            .find(|(_, local)| local.name == "self")?;
        Some((active.is_some(), index, receiver))
    }

    fn selected_instance_state(&self) -> Option<(&TraceEvent, TraceWatchSnapshot)> {
        let selected = self.selected_trace_event();
        let history = self.selected_watch_stop();
        let object = selected
            .and_then(|event| event.debug_object_id)
            .or(self.trace_debug_object_filter);
        let limit = selected
            .map(|event| event.sequence)
            .or_else(|| history.map(|entry| entry.trace_sequence.unwrap_or(0)))
            .unwrap_or(u64::MAX);
        let call = self.trace_instance_filter.or_else(|| {
            (object.is_none())
                .then(|| {
                    self.session.debug_snapshot
                        .as_ref()
                        .or_else(|| history.and_then(|entry| self.recorded_values(entry)))?
                        .runtime_call_id
                })
                .flatten()
        });
        if object.is_none() && call.is_none() {
            return None;
        }
        let event = self.displayed_trace_events().iter().rev().find(|event| {
            event.sequence <= limit
                && event.debug_object_snapshot.is_some()
                && trace_event_matches(event, call, self.trace_task_filter, object, false)
        })?;
        let snapshot =
            serde::Deserialize::deserialize(event.debug_object_snapshot.as_ref()?).ok()?;
        Some((event, snapshot))
    }

    fn watch_event_matches(
        &self,
        event: &TraceEvent,
        selected: Option<&TraceEvent>,
        history: Option<&super::DebugStopHistoryEntry>,
    ) -> bool {
        if let Some(selected) = selected {
            return watch_event_at_selection(event, selected);
        }
        if let Some(entry) = history.filter(|_| !self.trace_workbench.browse_trace || self.viewing_recorded_stop()) {
            let Some(target) = self.session
                .debug_snapshot
                .as_ref()
                .filter(|active| active.stop_sequence == entry.snapshot.stop_sequence)
                .or_else(|| self.recorded_values(entry))
            else {
                return false;
            };
            return entry
                .trace_sequence
                .is_some_and(|limit| event.sequence <= limit)
                && trace_event_matches(
                    event,
                    target.runtime_call_id,
                    target.runtime_task_id,
                    self.trace_debug_object_filter,
                    false,
                );
        }
        trace_event_matches_filters(self, event, false)
    }

    fn graph_watch_capture(
        &self,
        watch: &super::breakpoints::GraphWatch,
    ) -> Result<CapturedPin<'_>, MissingCapture> {
        let map = self.session.trace_map.as_ref().ok_or(MissingCapture::Unmapped)?;
        let function = blueprint_application::execution::preferences::graph_function_id(self.services.documents, map, &watch.path, &watch.target)
            .ok_or(MissingCapture::Unmapped)?;
        let node = watch.trace_node.unwrap_or(watch.target.node);
        if watch.trace_only
            && !map.watches.iter().any(|item| {
                item.function_id == function
                    && item.node_id == node
                    && item.name == watch.name
                    && item.expression == watch.expression
                    && item.trace_only
            })
        {
            return Err(MissingCapture::NotInstrumented);
        }
        let selected = self.selected_trace_event();
        let history = self.selected_watch_stop();
        pin_capture(
            self.displayed_trace_events(),
            map.build_id,
            &function,
            node,
            &watch.name,
            (!watch.trace_only && watch.id != u64::MAX).then_some(watch.expression.as_str()),
            |event| self.watch_event_matches(event, selected, history),
        )
    }

    pub(super) fn pin_inspector(
        &self,
        pin: crate::graph::Pin,
        output: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        if self.viewing_recorded_stop() && self.graph_watch_for_pin(pin, output).is_none() {
            let (sequence, watch, snapshot) = self.recorded_pin_source(pin, output)?;
            let mut value = self
                .selected_watch_stop()?
                .pin_value(self.services.runner, snapshot, &watch.expression)?;
            value.name = watch.name;
            return recorded_pin_tree(sequence, value);
        }
        let watch = self.graph_watch_for_pin(pin, output).or_else(|| {
            self.debug_hover_watch.as_ref().filter(|watch| {
                watch.target.node == pin.node && watch.slot == pin.slot && watch.output == output
            })
        })?;
        if let Ok(capture) = self.graph_watch_capture(watch) {
            let state = capture
                .snapshot
                .filter(|state| !state.children.is_empty())?;
            return Some(trace_debug_watch_tree(
                cx,
                &format!("pin-{}", watch.id),
                capture.name,
                &trace_snapshot_node(state, 0),
                capture.sequence,
                Vec::new(),
                0,
                theme::RUN,
                &self.trace_expanded_watches,
            ));
        }
        if self.viewing_recorded_stop() {
            if self.session.trace_map_stale
                || self.trace_view_paused
                || self.selected_trace_event().is_some()
                || watch.trace_only
            {
                return None;
            }
            let stop = self.recorded_values(self.selected_watch_stop()?)?;
            if !self.frame_matches_instance(stop) {
                return None;
            }
            let value = stop.watches.iter().find(|item| {
                item.id == watch.id && item.expression == watch.expression && item.error.is_none()
            })?;
            return recorded_pin_tree(
                stop.stop_sequence,
                crate::project::DebugVariable {
                    next_page: None,
                    name: value.name.clone(),
                    value: value.value.clone(),
                    type_name: value.type_name.clone(),
                    variables_reference: None,
                    children: value.children.clone(),
                    expanded: true,
                },
            );
        }
        let stop = self.session.debug_snapshot.as_ref()?;
        if self.trace_view_paused
            || self.selected_trace_event().is_some()
            || watch.trace_only
            || !self.frame_matches_instance(stop)
            || self
                .selected_watch_stop()
                .is_some_and(|entry| entry.snapshot.stop_sequence != stop.stop_sequence)
        {
            return None;
        }
        let id = watch.id;
        let value = stop.watches.iter().find(|item| {
            item.id == id
                && item.error.is_none()
                && item.variables_reference.is_some()
                && (id != u64::MAX
                    || (item.expression == watch.expression && item.name == watch.name))
        })?;
        let root = crate::project::DebugVariable {
            next_page: None,
            name: value.name.clone(),
            value: value.value.clone(),
            type_name: value.type_name.clone(),
            variables_reference: value.variables_reference,
            children: value.children.clone(),
            expanded: value.expanded,
        };
        Some(debug_variable_tree(
            cx,
            &format!("pin-{id}"),
            &[root],
            Vec::new(),
            0,
            move |path| crate::project::DebugCommand::ToggleWatchVariable {
                id,
                path: path[1..].to_vec(),
            },
        ))
    }

    pub(super) fn viewing_recorded_stop(&self) -> bool {
        self.selected_watch_stop().is_some_and(|entry| {
            self.session.debug_snapshot
                .as_ref()
                .is_none_or(|active| active.stop_sequence != entry.snapshot.stop_sequence)
        })
    }

    fn recorded_pin_source(
        &self,
        pin: crate::graph::Pin,
        output: bool,
    ) -> Option<(
        u64,
        super::breakpoints::GraphWatch,
        &crate::project::DebugSnapshot,
    )> {
        if self.session.trace_map_stale || self.trace_view_paused || self.selected_trace_event().is_some() {
            return None;
        }
        let snapshot = self.recorded_values(self.selected_watch_stop()?)?;
        if !self.frame_matches_instance(snapshot) {
            return None;
        }
        let watch = self.snapshot_pin_watch(snapshot, output, pin)?;
        Some((snapshot.stop_sequence, watch, snapshot))
    }

    fn recorded_pin_hint(&self, pin: crate::graph::Pin, output: bool) -> Option<String> {
        let (_, watch, snapshot) = self.recorded_pin_source(pin, output)?;
        let value = match self
            .selected_watch_stop()?
            .pin_value(self.services.runner, snapshot, &watch.expression)
        {
            Some(value) => value,
            None => {
                return Some(format!(
                    "Stop #{} · Value not recorded",
                    snapshot.stop_sequence
                ));
            }
        };
        let text = value.children.as_ref().map_or_else(
            || value.value.clone(),
            |fields| debug_variable_fields_tooltip_summary(&value.value, fields, 0),
        );
        Some(format!(
            "Stop #{} · {}",
            snapshot.stop_sequence,
            variable_hint(&watch.name, &text, value.type_name.as_deref())
        ))
    }

    pub(super) fn graph_pin_debug_value(
        &self,
        pin: crate::graph::Pin,
        output: bool,
    ) -> Option<String> {
        if self.viewing_recorded_stop() && self.graph_watch_for_pin(pin, output).is_none() {
            return self.recorded_pin_hint(pin, output);
        }
        let watch = self.graph_watch_for_pin(pin, output).or_else(|| {
            self.debug_hover_watch.as_ref().filter(|watch| {
                watch.target.node == pin.node && watch.slot == pin.slot && watch.output == output
            })
        })?;

        let selected_event = self.selected_trace_event();
        let history = self.selected_watch_stop();
        let snapshot = match (history, self.session.debug_snapshot.as_ref()) {
            (Some(entry), Some(active)) if entry.snapshot.stop_sequence == active.stop_sequence => {
                Some(active)
            }
            (Some(entry), _) => self.recorded_values(entry),
            (None, active) => active,
        };
        let missing = match self.graph_watch_capture(watch) {
            Ok(pin) => {
                let text = pin.snapshot.map_or_else(
                    || pin.value.to_owned(),
                    |snapshot| trace_watch_tooltip_summary(snapshot, 0),
                );
                return Some(format!("{} = {text} · Trace #{}", pin.name, pin.sequence));
            }
            Err(reason) => reason,
        };
        if selected_event.is_some() || self.trace_view_paused || watch.trace_only {
            return Some(missing.label().into());
        }
        let Some(snapshot) = snapshot else {
            return Some(missing.label().into());
        };
        if !self.frame_matches_instance(snapshot) {
            return Some(missing.label().into());
        }
        let Some(value) = snapshot.watches.iter().find(|value| {
            value.id == watch.id
                && (watch.id != u64::MAX
                    || (value.expression == watch.expression && value.name == watch.name))
        }) else {
            return Some(
                if watch.id == u64::MAX && history.is_none() {
                    "Evaluating pin…"
                } else {
                    missing.label()
                }
                .into(),
            );
        };
        if let Some(error) = &value.error {
            return Some(format!("{} · {error}", watch.name));
        }
        let value_text = value
            .last_executed_value
            .as_deref()
            .unwrap_or(value.value.as_str());
        let value_text = value.children.as_ref().map_or_else(
            || value_text.to_owned(),
            |children| debug_variable_fields_tooltip_summary(value_text, children, 0),
        );
        let source = if value.last_executed_value.is_some() {
            "Last execution"
        } else if self.viewing_recorded_stop() {
            "Recorded stop"
        } else {
            "Live stop"
        };
        Some(format!("{} · {source} #{}", variable_hint(
            &watch.name, &value_text, value.type_name.as_deref()
        ), snapshot.stop_sequence))
    }

    fn debugger_tabs(&self, count: Option<usize>, cx: &mut Context<Self>) -> gpui::Div {
        let mut tabs = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .bg(rgb(theme::FIELD))
            .border_b_1()
            .border_color(rgb(theme::BORDER));
        for pane in DebugPane::ALL {
            let selected = self.debug_pane == pane;
            tabs = tabs.child(
                div()
                    .id(format!("debug-pane-{}", pane.title()))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .px_2()
                    .py_1()
                    .text_size(px(11.))
                    .border_t_2()
                    .border_color(rgb(if selected { theme::ACCENT } else { theme::FIELD }))
                    .bg(rgb(if selected { theme::SUBTLE } else { theme::FIELD }))
                    .text_color(rgb(if selected { theme::TEXT } else { theme::QUIET }))
                    .hover(|s| s.bg(rgb(theme::BORDER)).text_color(rgb(theme::TEXT)))
                    .when_some(count, |tab, count| {
                        use theme::Icon;
                        let icon = match pane {
                            DebugPane::DataFlow => Icon::Graph,
                            DebugPane::CallStack => Icon::Collection,
                            DebugPane::Breakpoints => Icon::Target,
                            DebugPane::ExecutionTrace => Icon::Trace,
                        };
                        tab.flex().items_center().gap_2().px_3().h(px(40.)).text_size(px(14.))
                            .child(theme::glyph(icon, if selected { theme::ACCENT } else { theme::QUIET }))
                            .child(pane.title())
                            .when(pane == DebugPane::ExecutionTrace, |tab| {
                                tab.child(div().px_2().rounded_md().text_size(px(12.))
                                    .bg(rgb(if selected { theme::ACCENT_BG } else { theme::HOVER }))
                                    .child(count.to_string()))
                            })
                    })
                    .when(count.is_none(), |tab| tab.child(pane.title()))
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        editor.debug_pane = pane;
                        editor.trace_workbench.session_details = false;
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        if self.session.job.as_ref().is_some_and(|job| job.is_debug_session()) {
            let compact = self.trace_panel_width.get() < 860.;
            let snapshot = self.session.debug_snapshot.as_ref();
            let can_step = self.session.can_debug(&crate::project::DebugCommand::StepOver) && !self.viewing_recorded_stop();
            let controls = div()
                .flex_shrink_0()
                .ml_auto()
                .px_1()
                .py_1()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .when(snapshot.is_some(), |row| {
                    row.child(debug_button(
                        cx,
                        compact,
                        "▶",
                        "Continue",
                        super::shortcuts::DEBUG_RUN,
                        "Resume program execution (continue)",
                        crate::project::DebugCommand::Continue,
                        self.session.can_debug(&crate::project::DebugCommand::Continue),
                    ))
                })
                .when(snapshot.is_none(), |row| {
                    row.child(debug_button(
                        cx,
                        compact,
                        "⏸",
                        "Pause",
                        super::shortcuts::DEBUG_PAUSE,
                        "Pause execution at the next statement",
                        crate::project::DebugCommand::Pause,
                        self.session.can_debug(&crate::project::DebugCommand::Pause),
                    ))
                })
                .when(snapshot.is_some(), |row| {
                    row.child(
                        div()
                            .id("debug-control-focus-stop")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .px_2()
                            .py_1()
                            .rounded(gpui::px(theme::CONTROL_RADIUS))
                            .bg(rgb(theme::SUBTLE))
                            .text_color(rgb(theme::WARNING))
                            .text_size(px(11.))
                            .hover(|style| style.bg(rgb(theme::HOVER)))
                            .tooltip(|_, cx| {
                                cx.new(|_| {
                                    Tooltip(
                                        "Return to the paused node and restore its frame".into(),
                                    )
                                })
                                .into()
                            })
                            .child(if compact { "◎" } else { "◎ Focus" })
                            .on_click(cx.listener(|editor, _, _, cx| {
                                editor.focus_current_stop();
                                cx.notify();
                            })),
                    )
                })
                .child(toolbar_separator())
                .child(debug_button(
                    cx,
                    compact,
                    "↓",
                    "Step Into",
                    super::shortcuts::DEBUG_INTO,
                    "Step into the next call",
                    crate::project::DebugCommand::StepInto,
                    can_step,
                ))
                .child(debug_button(
                    cx,
                    compact,
                    "→",
                    "Step Over",
                    super::shortcuts::DEBUG_OVER,
                    "Step over the next statement",
                    crate::project::DebugCommand::StepOver,
                    can_step,
                ))
                .child(debug_button(
                    cx,
                    compact,
                    "↑",
                    "Step Out",
                    super::shortcuts::DEBUG_OUT,
                    "Step out of the current function",
                    crate::project::DebugCommand::StepOut,
                    can_step,
                ))
                .child(stop_debug_button(cx, super::shortcuts::DEBUG_STOP, compact));

            tabs = tabs.items_center().child(controls);
        }
        tabs
    }

    pub(super) fn focus_current_stop(&mut self) {
        let Some(origin) = self.paused_location() else {
            return;
        };
        let sequence = origin.stop_sequence;
        let target = origin.executed_node.clone();
        let source = origin
            .frames
            .iter()
            .find(|frame| frame.id == origin.selected_frame_id)
            .and_then(|frame| Some((frame.source.clone()?, frame.line?)));
        let command = self.session.debug_snapshot.as_ref().and_then(|active| {
            if active.thread_id != origin.thread_id {
                Some(crate::project::DebugCommand::SelectThread(origin.thread_id))
            } else if active.selected_frame_id != origin.selected_frame_id {
                Some(crate::project::DebugCommand::SelectFrame(
                    origin.selected_frame_id,
                ))
            } else {
                None
            }
        });
        self.trace_selection_sequence = None;
        self.recorded_frame_selection = None;
        self.selected_debug_stop_sequence = Some(sequence);
        self.explicit_debug_overlay_stop = None;
        self.call_stack_scroll.set_offset(Default::default());
        if let Some(command) = command {
            self.send_debug_command(command);
        }
        if let Some((function, node)) = target
            && self.focus_debug_node(&function, node).is_ok()
        {
            let zone = self.settings.dock.zone(super::dock::Pane::Blueprint);
            self.active_panes[zone.index()] = super::dock::Pane::Blueprint;
            self.canvas_state.focused_watch = None;
        } else if let Some((path, line)) = source {
            self.navigate_to_debug_frame(&path, line);
        } else {
            self.status = "No graph or source location for this stop".into();
        }
    }

    fn return_to_stop_control(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if let (Some(active), Some(origin)) = (self.session.debug_snapshot.as_ref(), self.paused_location())
            && (origin.thread_id != active.thread_id
                || origin.selected_frame_id != active.selected_frame_id)
        {
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .text_size(px(10.))
                    .text_color(rgb(theme::WARNING))
                    .child("Inspecting another frame")
                    .child(
                        div()
                            .id("debug-return-to-stop")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded(gpui::px(theme::CONTROL_RADIUS))
                            .bg(rgb(theme::ACCENT_BG))
                            .text_color(rgb(theme::ACCENT))
                            .child("Return to stop")
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                editor.focus_current_stop();
                                cx.notify();
                            })),
                    ),
            );
        }
        None
    }

    pub(super) fn navigate_recorded_frame(
        &mut self,
        sequence: u64,
        thread: i64,
        frame: &crate::project::DebugFrame,
    ) {
        if self.session.trace_map_stale {
            self.status = "Source changed since this stop".into();
            return;
        }
        // A source line can contain several nodes. Prefer the exact invocation
        // recorded for this stop, thread and frame over a source-line guess.
        let location = self
            .session.debug_stop_history
            .iter()
            .find(|entry| entry.snapshot.stop_sequence == sequence)
            .and_then(|entry| {
                let key = (thread, frame.id);
                if key == (entry.snapshot.thread_id, entry.snapshot.selected_frame_id) {
                    Some(&entry.snapshot)
                } else {
                    entry.inspected_frames.get(&key)
                }
            })
            .filter(|_| self.session.trace_map.is_some())
            .and_then(|stop| stop.executed_node.clone())
            .or_else(|| {
                self.session.trace_map
                    .as_ref()
                    .and_then(|map| self.services.runner.trace_node(frame, map))
            });
        if let Some((function, node)) = location {
            if let Err(error) = self.focus_debug_node(&function, node) {
                self.status = format!("Debugger history · {error:#}");
                return;
            }
        } else if let (Some(source), Some(line)) = (&frame.source, frame.line) {
            self.navigate_to_debug_frame(source, line);
        } else {
            return;
        }
        self.recorded_frame_selection = Some((sequence, thread, frame.id));
        self.select_debug_history_stop(sequence);
        self.trace_selection_sequence = None;
        self.history_scroll.locals.set_offset(Default::default());
        self.history_scroll.watches.set_offset(Default::default());
    }

    fn debug_stack(
        &self,
        snapshot: &crate::project::DebugSnapshot,
        wide: bool,
        historical: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut stack = div()
            .flex()
            .flex_col()
            .gap_1()
            .when(!wide, |d| d.w(px(280.)))
            .when(wide, |d| d.w_full())
            .p_2()
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .bg(rgb(theme::STRIP))
            .border_1()
            .border_color(rgb(theme::BORDER))
            .flex_shrink_0()
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(rgb(theme::QUIET))
                    .child(if historical {
                        "CALL STACK · select a frame to open its location"
                    } else {
                        "CALL STACK · select a frame to inspect"
                    }),
            );
        let frames = user_debug_frames(self.services.documents, &snapshot.frames, self.session.trace_map.as_ref());
        if frames.is_empty() {
            stack = stack.child(
                div()
                    .text_size(px(10.))
                    .text_color(rgb(theme::MUTED))
                    .child("No user source frames are available on this thread."),
            );
        }
        let sequence = snapshot.stop_sequence;
        let thread = snapshot.thread_id;
        let selected = self
            .recorded_frame_selection
            .filter(|(stop, target, _)| historical && *stop == sequence && *target == thread)
            .map_or(snapshot.selected_frame_id, |(_, _, id)| id);
        for (index, frame) in frames.iter().enumerate() {
            let frame_id = frame.id;
            let recorded = historical.then(|| (*frame).clone());
            let hint = format!(
                "{} · {}{}",
                frame.name,
                frame
                    .source
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                frame
                    .line
                    .map_or_else(String::new, |n| format!(":{}", n + 1))
            );
            let active = frame_id == selected;
            let current = snapshot
                .frames
                .first()
                .is_some_and(|top| top.id == frame_id);
            let (location, module) = match (&frame.source, frame.line) {
                (Some(path), Some(line)) => (
                    format!(":{}", line + 1),
                    path.file_name().map_or_else(
                        || path.display().to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    ),
                ),
                _ => (String::new(), String::new()),
            };
            stack = stack.child(
                div()
                    .id(format!("debug-frame-{frame_id}"))
                    .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
                    .flex_shrink_0()
                    .h(px(19.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .bg(rgb(if active { theme::ACCENT_BG } else { theme::SUBTLE }))
                    .when(active, |row| row.border_l_2().border_color(rgb(theme::ACCENT)))
                    .child(
                        div()
                            .w(px(30.))
                            .flex_shrink_0()
                            .text_right()
                            .text_color(rgb(if current { theme::WARNING } else { theme::QUIET }))
                            .child(if current {
                                format!("\u{25b6} {index}")
                            } else {
                                index.to_string()
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(graph_frame_label(&frame.name, self.session.trace_map.as_ref())),
                    )
                    .child(
                        div()
                            .max_w(px(if wide { 200. } else { 96. }))
                            .truncate()
                            .text_color(rgb(theme::QUIET))
                            .child(format!("{module}{location}")),
                    )
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        if let Some(frame) = &recorded {
                            editor.navigate_recorded_frame(sequence, thread, frame);
                        } else {
                            editor.send_debug_command(crate::project::DebugCommand::SelectFrame(
                                frame_id,
                            ));
                        }
                        cx.notify();
                    })),
            );
        }
        stack
    }

    pub(super) fn breakpoint_context_target(
        &self,
        target: gpui::Stateful<gpui::Div>,
        bp: &super::breakpoints::Breakpoint,
        surface: BreakpointSurface,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use gpui::MouseButton;
        let id = bp.id;
        let target = target.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |editor, event: &gpui::MouseDownEvent, window, cx| {
                editor.breakpoint_menu = Some(BreakpointMenu {
                    id,
                    surface,
                    anchor: event.position,
                });
                window.focus(&editor.focus, cx);
                cx.stop_propagation();
                cx.notify();
            }),
        );
        let Some(open) = self
            .breakpoint_menu
            .filter(|menu| menu.id == id && menu.surface == surface)
        else {
            return target;
        };
        let mut menu = div()
            .occlude()
            .flex()
            .flex_col()
            .p_1()
            .w(px(205.))
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .shadow_md()
            .border_1()
            .border_color(rgb(theme::EDGE))
            .bg(rgb(theme::CARD))
            .text_size(px(12.))
            .text_color(rgb(theme::TEXT))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|editor, _, _, cx| {
                editor.breakpoint_menu = None;
                cx.notify();
            }));
        let mut actions = vec![("Go to Breakpoint", BreakpointAction::Navigate)];
        if self.session.job.as_ref().is_none_or(|job| job.is_debug_session()) {
            actions.push((
                if bp.enabled {
                    "Disable Breakpoint"
                } else {
                    "Enable Breakpoint"
                },
                BreakpointAction::Toggle,
            ));
            actions.push(("Edit Breakpoint…", BreakpointAction::Edit));
            if self.source_cursor_line.is_some() && bp.graph_target.is_none() {
                actions.push(("Move to Cursor", BreakpointAction::MoveHere));
            }
            actions.push(("Remove Breakpoint", BreakpointAction::Remove));
        }
        for (index, (title, action)) in actions.into_iter().enumerate() {
            menu = menu.child(
                div()
                    .id(("breakpoint-menu-action", index))
                    .flex()
                    .items_center()
                    .h(px(25.))
                    .px_2()
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(theme::ACCENT_HOVER)))
                    .child(title)
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        action.run(id, editor, cx);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        target.child(
            gpui::deferred(
                gpui::anchored()
                    .position(open.anchor)
                    .snap_to_window_with_margin(px(5.))
                    .child(menu),
            )
            .with_priority(2),
        )
    }

    fn breakpoint_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        let active_root = self.debugger_root();
        let active_source = self.source_identity();
        let breakpoints: Vec<_> = self
            .session.execution_preferences.breakpoints
            .all()
            .iter()
            .filter(|breakpoint| {
                active_root
                    .as_ref()
                    .map_or(breakpoint.path == active_source, |root| {
                        breakpoint.path.starts_with(root)
                    })
            })
            .cloned()
            .collect();
        let enabled = breakpoints.iter().filter(|point| point.enabled).count();
        let mut breakpoint_header = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(rgb(theme::ACCENT))
                    .child(format!(
                        "Breakpoints · {enabled}/{} enabled · {}",
                        breakpoints.len(),
                        super::shortcuts::TOGGLE_BREAKPOINT
                    )),
            );
        if !breakpoints.is_empty() && self.session.job.as_ref().is_none_or(|job| job.is_debug_session()) {
            for (id, label, enable_all, available) in [
                (
                    "enable-all-breakpoints",
                    "Enable all",
                    true,
                    enabled < breakpoints.len(),
                ),
                ("disable-all-breakpoints", "Disable all", false, enabled > 0),
            ] {
                if !available {
                    continue;
                }
                breakpoint_header = breakpoint_header.child(
                    div()
                        .id(id)
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_size(px(10.))
                        .text_color(rgb(theme::ACCENT))
                        .hover(|style| style.text_color(rgb(theme::ACCENT_TEXT)))
                        .child(label)
                        .on_click(cx.listener(move |editor, _, _, cx| {
                            editor.set_project_breakpoints_enabled(enable_all);
                            cx.stop_propagation();
                            cx.notify();
                        })),
                );
            }
            breakpoint_header = breakpoint_header.child(
                div()
                    .id("remove-all-breakpoints")
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_size(px(10.))
                    .text_color(rgb(theme::ERROR))
                    .child("Remove all")
                    .tooltip(|_, cx| {
                        cx.new(|_| {
                            Tooltip(format!(
                                "Remove all project breakpoints · {}",
                                super::shortcuts::CLEAR_BREAKPOINTS
                            ))
                        })
                        .into()
                    })
                    .on_click(cx.listener(|editor, _, _, cx| {
                        editor.remove_project_breakpoints();
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        let mut breakpoint_panel = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .flex_shrink_0();
        if self.debug_pane == DebugPane::Breakpoints {
            let adapter_label = match (
                &self.session.execution_preferences.dap_adapter,
                self.services.runner.adapter(),
            ) {
                (Some(path), _) => format!("{} · manual", path.display()),
                (None, Some(path)) => format!("{} · bundled", path.display()),
                (None, None) => "Choose DAP adapter…".into(),
            };
            breakpoint_panel = breakpoint_panel.child(
                div()
                    .id("choose-dap-adapter")
                    .w_full()
                    .truncate()
                    .cursor_pointer()
                    .text_size(px(10.))
                    .text_color(rgb(theme::ACCENT))
                    .hover(|style| style.text_color(rgb(theme::ACCENT_TEXT)))
                    .child(
                        if self.session.job.as_ref().is_some_and(|job| job.is_debug_session()) {
                            format!("Next session · {adapter_label}")
                        } else {
                            adapter_label
                        },
                    )
                    .on_click(cx.listener(|editor, _, _, cx| {
                        editor.choose_debug_adapter();
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        if breakpoints.is_empty() {
            breakpoint_panel = breakpoint_panel.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::MUTED))
                    .child("Add a breakpoint from a graph node or the Source gutter."),
            );
        } else {
            for breakpoint in &breakpoints {
                let id = breakpoint.id;
                let path_label = active_root
                    .as_ref()
                    .and_then(|root| breakpoint.path.strip_prefix(root).ok())
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| breakpoint.path.display().to_string());
                let label = breakpoint.graph_target.as_ref().map_or_else(
                    || format!("{path_label}:{}", breakpoint.line + 1),
                    |target| {
                        format!(
                            "{path_label} · {} · node {}",
                            target.function_name, target.node.0
                        )
                    },
                );
                let note = if let Some(reason) = &breakpoint.unbound_reason {
                    reason.clone()
                } else if !breakpoint.enabled {
                    "Disabled".into()
                } else if let Some(actual_line) = breakpoint.resolved_line {
                    if breakpoint.graph_target.is_some() {
                        format!("Resolved to Rust line {}", actual_line + 1)
                    } else if actual_line == breakpoint.line {
                        "Resolved by debugger".into()
                    } else {
                        format!("Requested line {} · stops at line {}", breakpoint.line + 1, actual_line + 1)
                    }
                } else if breakpoint.adapter_message.is_some() {
                    format!("Unverified · {}", breakpoint.adapter_message.as_deref().unwrap_or_default())
                } else if self.session.debug_phase().is_some() {
                    "Waiting for debugger confirmation".into()
                } else if breakpoint.graph_target.is_some() {
                    "Saved graph breakpoint".into()
                } else {
                    "Saved; waiting for a DAP debug session".into()
                };
                let note_color = if breakpoint.warning().is_some() {
                    theme::WARNING
                } else if !breakpoint.enabled {
                    theme::MUTED
                } else if breakpoint
                    .resolved_line
                    .is_some_and(|line| line != breakpoint.line)
                {
                    theme::WARNING
                } else {
                    theme::QUIET
                };
                let mut row = div()
                    .id(format!("breakpoint-row-{id}"))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .text_size(px(11.))
                    .child(super::canvas::breakpoint_marker(
                        breakpoint,
                        17.,
                        self.session.job.as_ref().is_none_or(|job| job.is_debug_session()),
                        self.breakpoint_menu.is_none(),
                        cx,
                    ))
                    .child(
                        div()
                            .id(format!("breakpoint-location-{id}"))
                            .w(px(150.))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .truncate()
                            .text_color(rgb(if breakpoint.enabled {
                                theme::ERROR
                            } else {
                                theme::QUIET
                            }))
                            .child(label)
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                editor.navigate_to_breakpoint(id);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(note_color))
                            .child(note),
                    );
                if self.session.job.as_ref().is_none_or(|job| job.is_debug_session()) {
                    if self.source_cursor_line.is_some() && breakpoint.graph_target.is_none() {
                        row = row.child(breakpoint_action(
                            cx,
                            id,
                            if breakpoint.unbound_reason.is_some() {
                                "Move here"
                            } else {
                                "Move"
                            },
                            BreakpointAction::MoveHere,
                        ));
                    }
                    if self
                        .breakpoint_edit
                        .as_ref()
                        .is_some_and(|draft| draft.id == id)
                    {
                        row = row
                            .child(breakpoint_action(cx, id, "Apply", BreakpointAction::Apply))
                            .child(breakpoint_action(
                                cx,
                                id,
                                "Cancel",
                                BreakpointAction::Cancel,
                            ));
                    } else {
                        row = row.child(breakpoint_action(cx, id, "Edit", BreakpointAction::Edit));
                    }
                    row = row
                        .child(breakpoint_action(
                            cx,
                            id,
                            if breakpoint.enabled {
                                "Disable"
                            } else {
                                "Enable"
                            },
                            BreakpointAction::Toggle,
                        ))
                        .child(breakpoint_action(cx, id, "×", BreakpointAction::Remove));
                }
                breakpoint_panel = breakpoint_panel.child(self.breakpoint_context_target(
                    row,
                    breakpoint,
                    BreakpointSurface::List,
                    cx,
                ));
                let mut settings_summary = Vec::new();
                if let Some(condition) = &breakpoint.condition {
                    settings_summary.push(format!("if {condition}"));
                }
                if let Some(hit_condition) = &breakpoint.hit_condition {
                    settings_summary.push(format!("hit {hit_condition}"));
                }
                if breakpoint.log_message.is_some() {
                    settings_summary.push("logpoint".into());
                }
                if !settings_summary.is_empty() {
                    breakpoint_panel = breakpoint_panel.child(
                        div()
                            .ml(px(8.))
                            .truncate()
                            .text_size(px(10.))
                            .text_color(rgb(theme::RUN))
                            .child(settings_summary.join(" · ")),
                    );
                }
                if let Some(draft) = self
                    .breakpoint_edit
                    .as_ref()
                    .filter(|draft| draft.id == id)
                    .cloned()
                {
                    breakpoint_panel = breakpoint_panel.child(
                        div()
                            .ml(px(8.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(theme::QUIET))
                                    .child("Condition · Rust expression"),
                            )
                            .child(draft.condition)
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(theme::QUIET))
                                    .child("Hit count · e.g. >= 5"),
                            )
                            .child(draft.hit_condition)
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(theme::QUIET))
                                    .child("Log message · {expression} inserts a value"),
                            )
                            .child(draft.log_message),
                    );
                }
                if let Some(message) = &breakpoint.adapter_message {
                    breakpoint_panel = breakpoint_panel.child(
                        div()
                            .ml(px(8.))
                            .text_size(px(10.))
                            .text_color(rgb(theme::WARNING))
                            .child(message.clone()),
                    );
                }
            }
            if self.debug_pane == DebugPane::Breakpoints {
                breakpoint_panel = breakpoint_panel
                .child(div().text_size(px(10.)).text_color(rgb(theme::MUTED)).child(
                "Run starts DAP when a bound breakpoint is enabled. An expression may bind to another executable Rust line; the adapter-reported line appears above.",
            ));
                if self.session.job.is_some() {
                    breakpoint_panel =
                    breakpoint_panel
                        .child(div().text_size(px(10.)).text_color(rgb(theme::WARNING)).child(
                        if self.session.job.as_ref().is_some_and(|job| job.is_debug_session()) {
                            "Breakpoint changes are sent to the active debug adapter immediately."
                        } else {
                            "Stop the current run to edit breakpoints."
                        },
                    ));
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(breakpoint_header)
            .child(
                super::scroll::ScrollArea::new(
                    "trace-breakpoints",
                    div().size_full().child(breakpoint_panel),
                )
                .track(if self.debug_pane == DebugPane::DataFlow {
                    &self.data_flow_breakpoint_scroll
                } else {
                    &self.breakpoint_scroll
                })
                .axis(gpui::Axis::Vertical)
                .flex_1()
                .min_h_0(),
            )
    }

    fn saved_watch_list(&self, cx: &mut Context<Self>) -> gpui::Div {
        let recorded = self.selected_watch_stop();
        let event_selected = self.selected_trace_event().is_some() || self.trace_view_paused;
        let live = self.session.debug_snapshot.as_ref().filter(|stop| {
            recorded.is_none_or(|entry| entry.snapshot.stop_sequence == stop.stop_sequence)
        });
        let snapshot = live
            .or_else(|| recorded.and_then(|entry| self.recorded_values(entry)))
            .filter(|stop| !event_selected && self.frame_matches_instance(stop));
        let mut watch_list = div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_w(px(220.))
            .p_2()
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .bg(rgb(theme::STRIP))
            .border_1()
            .border_color(rgb(theme::BORDER))
            .min_w_0()
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(rgb(theme::QUIET))
                    .child("WATCHES & EXPRESSION EVALUATOR"),
            );
        let expression_input = self.watch_expression_input.clone();
        watch_list = watch_list.child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().flex_1().min_w_0().child(expression_input))
                .child(
                    div()
                        .id("add-expression-watch")
                        .px_2()
                        .py_1()
                        .rounded(gpui::px(theme::CONTROL_RADIUS))
                        .cursor_pointer()
                        .text_size(px(10.))
                        .bg(rgb(theme::ACCENT_BG))
                        .text_color(rgb(theme::ACCENT_TEXT))
                        .child("Add")
                        .on_click(cx.listener(|editor, _, _, cx| {
                            let expression =
                                editor.watch_expression_input.read(cx).value().to_owned();
                            match editor.add_expression_watch(&expression) {
                                Ok(()) => editor.watch_expression_input.update(cx, |input, cx| {
                                    input.set_value("", cx);
                                }),
                                Err(error) => {
                                    editor.status = format!("Watch · {error:#}");
                                }
                            }
                            cx.stop_propagation();
                            cx.notify();
                        })),
                ),
        );
        let root = self.debugger_root();
        let source = self.source_identity();
        let mut saved_watches: Vec<_> = self
            .session.execution_preferences.graph_watches
            .iter()
            .filter(|watch| {
                root.as_ref()
                    .map_or_else(|| watch.path == source, |root| watch.path.starts_with(root))
            })
            .map(|watch| (watch.id, watch.name.clone()))
            .collect();
        saved_watches.extend(
            self.session.execution_preferences.expression_watches
                .iter()
                .map(|watch| (watch.id, watch.expression.clone())),
        );
        if saved_watches.is_empty() {
            watch_list = watch_list.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::MUTED))
                    .child("Enter an expression above or right-click a graph pin."),
            );
        } else {
            for (id, name) in saved_watches {
                let graph_watch = self
                    .session.execution_preferences.graph_watches
                    .iter()
                    .find(|watch| watch.id == id);
                let current = snapshot
                    .and_then(|snapshot| snapshot.watches.iter().find(|value| value.id == id));
                let trace_watch = graph_watch.filter(|watch| {
                    self.session.trace_map.is_some()
                        && (watch.trace_only
                            || event_selected
                            || (current.is_none()
                                && recorded.is_none()
                                && live.is_none()
                                && !self.displayed_trace_events().is_empty()))
                });
                let capture = trace_watch.map(|watch| self.graph_watch_capture(watch));
                let (value, tint) = if let Some(result) = capture {
                    match result {
                        Ok(pin) => (
                            pin.value.to_owned(),
                            if pin.redacted { theme::WARNING } else { theme::RUN },
                        ),
                        Err(reason) => (reason.label().to_owned(), theme::BODY),
                    }
                } else {
                    current.map_or_else(
                        || {
                            (
                                if event_selected {
                                    "No expression value at this event".to_owned()
                                } else if recorded.is_some() && live.is_none() {
                                    "Not recorded in this frame".to_owned()
                                } else if self.session.debug_snapshot.is_some() {
                                    "Not executed in this call".to_owned()
                                } else {
                                    "Waiting for a debug stop".to_owned()
                                },
                                theme::MUTED,
                            )
                        },
                        |value| {
                            (
                                value.error.clone().unwrap_or_else(|| value.value.clone()),
                                if value.error.is_some() {
                                    theme::WARNING
                                } else {
                                    theme::RUN
                                },
                            )
                        },
                    )
                };
                let type_name = match capture {
                    Some(Ok(CapturedPin {
                        snapshot: Some(snapshot),
                        ..
                    })) => Some(snapshot.type_name.clone()),
                    _ => current
                        .and_then(|value| value.type_name.clone())
                        .or_else(|| graph_watch.and_then(|watch| watch.type_name.clone())),
                }
                .unwrap_or_default();
                let origin = match capture {
                    Some(Ok(pin)) => format!("Trace #{}", pin.sequence),
                    _ if live.is_some() => "Live stop".to_owned(),
                    _ if recorded.is_some() => "Recorded stop".to_owned(),
                    _ => "Watch".to_owned(),
                };
                let hint = format!("{origin} · {}", variable_hint(&name, &value, Some(&type_name)));
                let last_value = current
                    .and_then(|watch| watch.last_executed_value.as_ref())
                    .filter(|last| **last != value);
                let unavailable = current.is_none_or(|watch| watch.error.is_some())
                    && !matches!(capture, Some(Ok(_)));
                let display_value = if unavailable {
                    match value.as_str() {
                        "Watch is not in scope for the selected graph function" => {
                            "Out of scope".to_owned()
                        }
                        "Waiting for the local binding to be initialized" => {
                            "Not initialized".to_owned()
                        }
                        "Waiting for a debug stop" => "Awaiting stop".to_owned(),
                        _ => value,
                    }
                } else {
                    value
                };
                let mut watch_row = div()
                    .id(format!("debug-watch-row-{id}"))
                    .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(11.));
                if live.is_some()
                    && current.is_some_and(|watch| watch.variables_reference.is_some())
                {
                    let expanded = current.is_some_and(|watch| watch.expanded);
                    watch_row = watch_row.child(
                        div()
                            .id(format!("debug-watch-toggle-{id}"))
                            .w(px(14.))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_color(rgb(theme::BODY))
                            .child(if expanded { "▾" } else { "▸" })
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                if let Some(job) = &editor.session.job
                                    && let Err(error) = job.debug_command_at(
                                        crate::project::DebugCommand::ToggleWatchVariable {
                                            id,
                                            path: Vec::new(),
                                        },
                                        editor.session.debug_snapshot.as_ref(),
                                    )
                                {
                                    editor.status = format!("Debugger · {error:#}");
                                }
                                cx.notify();
                            })),
                    );
                } else {
                    watch_row = watch_row.child(div().w(px(14.)).flex_shrink_0());
                }
                watch_row = watch_row
                    .child(
                        name_cell()
                            .id(format!("go-to-watch-{id}"))
                            .child(name)
                            .when_some(graph_watch, |cell, watch| {
                                let direction = if watch.output { "output" } else { "input" };
                                let hint = format!(
                                    "Go to watched {direction} · {} · node {}",
                                    watch.target.function_name, watch.target.node.0
                                );
                                cell.cursor_pointer()
                                    .text_color(rgb(theme::ACCENT))
                                    .hover(|style| style.text_color(rgb(theme::ACCENT_TEXT)))
                                    .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
                                    .on_click(cx.listener(move |editor, _, _, cx| {
                                        if let Err(error) = editor.navigate_to_graph_watch(id) {
                                            editor.status = format!("Watch · {error:#}");
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    }))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(tint))
                            .child(display_value),
                    )
                    .when(!unavailable && !type_name.is_empty(), |row| {
                        row.child(type_cell().child(display_debug_type(&type_name).to_owned()))
                    })
                    .child(
                        div()
                            .id(format!("remove-debug-watch-{id}"))
                            .flex_shrink_0()
                            .px_1()
                            .rounded(gpui::px(theme::CONTROL_RADIUS))
                            .cursor_pointer()
                            .text_color(rgb(theme::MUTED))
                            .hover(|style| style.text_color(rgb(theme::ERROR)))
                            .child("×")
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                editor.remove_debug_watch(id);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    );
                watch_list = watch_list.child(watch_row);
                if let Some(last_value) = last_value {
                    watch_list = watch_list.child(
                        div()
                            .ml(px(166.))
                            .truncate()
                            .text_size(px(10.))
                            .text_color(rgb(theme::MUTED))
                            .child(format!("Trace · {last_value}")),
                    );
                }
                if live.is_some()
                    && let Some(watch) = current
                    && watch.expanded
                    && let Some(children) = &watch.children
                {
                    watch_list = watch_list.child(debug_variable_tree(
                        cx,
                        &format!("watch-{id}"),
                        children,
                        Vec::new(),
                        1,
                        move |path| crate::project::DebugCommand::ToggleWatchVariable { id, path },
                    ));
                }
            }
        }
        watch_list
    }

    fn data_flow_section(
        &self,
        pane: DebugPane,
        open: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(format!("data-flow-{}", pane.title()))
            .flex()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .px_2()
            .py_1()
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .bg(rgb(theme::STRIP))
            .hover(|row| row.bg(rgb(theme::BORDER)))
            .cursor_pointer()
            .text_size(px(11.))
            .text_color(rgb(theme::BODY))
            .child(if open { "▾" } else { "▸" })
            .child(pane.title())
            .on_click(cx.listener(move |editor, _, _, cx| {
                match pane {
                    DebugPane::Breakpoints => editor.data_flow_breakpoints_open = !open,
                    DebugPane::ExecutionTrace => editor.data_flow_trace_open = !open,
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
    }

    fn visible_trace_events(&self) -> impl Iterator<Item = &TraceEvent> {
        let nodes_only = !self.trace_all_events && !self.trace_await_resumes_only;
        self.displayed_trace_events().iter().rev().filter(move |event| {
            (!nodes_only || matches!(event.kind,
                TraceEventKind::NodeEnter | TraceEventKind::Gap { .. }
                    | TraceEventKind::Error { .. } | TraceEventKind::AwaitResume))
                && trace_event_matches_filters(self, event, true)
        })
    }

    fn execution_rows(&self, cx: &mut Context<Self>) -> (gpui::Div, usize) {
        let map = self.session.trace_map.as_ref();
        let stale = self.session.trace_map_stale;
        let mut list = div().flex().flex_col().gap_1().p_1();
        let can_navigate = map.is_some() && !stale;
        let active_function = map
            .filter(|_| !stale)
            .and_then(|map| active_trace_function(self, map));
        let mut visible = 0usize;
        let nodes_only = !self.trace_all_events && !self.trace_await_resumes_only;
        let timings = nodes_only.then(|| node_timings(self.displayed_trace_events().iter()));
        for event in self.visible_trace_events() {
            let event_can_navigate = can_navigate
                && map.is_some_and(|map| {
                    map.functions
                        .iter()
                        .find(|function| function.id == event.function_id)
                        .is_some_and(|function| {
                            !function
                                .source_path
                                .to_string_lossy()
                                .starts_with("blueprint-graph://")
                        })
                });
            list = list.child(event_row(
                cx,
                event.clone(),
                map,
                active_function
                    .filter(|function| function.id == event.function_id)
                    .and_then(|_| self.session.graph().nodes.get(&event.node_id?)),
                event_can_navigate,
                self.trace_selection_sequence,
                self.trace_panel_width.get(),
                timings
                    .as_ref()
                    .and_then(|items| items.get(&event.sequence).copied()),
            ));
            visible += 1;
        }
        if visible == 0 {
            list = list.child(
                div()
                    .px_2()
                    .py_3()
                    .text_size(px(12.))
                    .text_color(rgb(theme::QUIET))
                    .child(if self.session.trace_map.is_some() {
                        if self.session.job.as_ref().is_some_and(|job| job.is_debug_session()) {
                            "DAP shows stops and steps only. Use Trace to record every node execution."
                        } else {
                            "No trace events for the selected instance."
                        }
                    } else {
                        "Press Trace to run the program and record its execution."
                    }),
            );
        }
        (list, visible)
    }

    fn trace_values(&self) -> Vec<WatchRow> {
        let selected_trace_event = self.selected_trace_event();
        let watch_stop = self.selected_watch_stop();
        let mut aliases = Vec::new();
        if let Some(map) = self.session.trace_map.as_ref() {
            aliases.clone_from(&map.watches);
            for watch in &self.session.execution_preferences.graph_watches {
                let Some(function_id) =
                    blueprint_application::execution::preferences::graph_function_id(self.services.documents, map, &watch.path, &watch.target)
                else {
                    continue;
                };
                let node_id = watch.trace_node.unwrap_or(watch.target.node);
                if aliases.iter().any(|item| {
                    item.function_id == function_id
                        && item.node_id == node_id
                        && item.name == watch.name
                }) {
                    continue;
                }
                aliases.push(TraceWatch {
                    function_id,
                    node_id,
                    name: watch.name.clone(),
                    expression: watch.expression.clone(),
                    trace_only: watch.trace_only,
                    output: watch.output,
                    type_name: watch.type_name.clone(),
                });
            }
        }
        trace_watch_rows(
            self.displayed_trace_events(),
            self.session.trace_map.as_ref(),
            &aliases,
            selected_trace_event,
            |event| self.watch_event_matches(event, selected_trace_event, watch_stop),
        )
    }

    pub(super) fn trace_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let paused = self.trace_view_paused;
        let stale = self.session.trace_map_stale;
        let map = self.session.trace_map.as_ref();

        let debug_session = self.session.job.as_ref().is_some_and(|job| job.is_debug_session());
        let wide = self.use_trace_workbench();
        let mut controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .flex_shrink_0();
        let objects = self.debug_object_options();
        if objects.len() > 1 || self.trace_debug_object_filter.is_some() {
            controls = controls.child(self.trace_selector(
                "trace-object-selector",
                176.,
                self.trace_debug_object_filter,
                objects,
                cx,
                Self::select_debug_object,
            ));
        }
        if debug_session {
            if let Some(snapshot) = self.session.debug_snapshot.as_ref() {
                controls = controls.child(self.debug_thread_selector(snapshot, cx));
                if let Some(pid) = snapshot.debuggee_process_id {
                    controls = controls.child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(theme::QUIET))
                            .child(format!("Process {pid}")),
                    );
                }
            }
            if wide || self.trace_workbench.browse_trace {
                let browse = self.trace_workbench.browse_trace;
                controls = controls.child(
                    div().id("trace-browse-scope").cursor_pointer().px_2().py_1()
                        .rounded_md().text_size(px(13.)).bg(rgb(theme::ACCENT_BG))
                        .text_color(rgb(theme::ACCENT_TEXT))
                        .child(if browse { "Follow frame" } else { "Browse trace" })
                        .on_click(cx.listener(|editor, _, _, cx| {
                            editor.trace_workbench.browse_trace = !editor.trace_workbench.browse_trace;
                            editor.trace_instance_filter = None;
                            editor.trace_task_filter = None;
                            editor.trace_await_resumes_only = false;
                            editor.trace_selection_sequence = None;
                            editor.trace_workbench.reset_scroll();
                            cx.notify();
                        })),
                );
            }
            let runtime_target = if self.trace_workbench.browse_trace {
                String::new()
            } else if self.trace_debug_object_filter.is_some() {
                "Instance filter · Trace and breakpoints".to_owned()
            } else {
                self.session.debug_snapshot
                    .as_ref()
                    .and_then(|snapshot| {
                        Some((snapshot.runtime_call_id?, snapshot.runtime_task_id?))
                    })
                    .map_or_else(String::new, |(call_id, task_id)| {
                        format!("call {call_id} · task {task_id}")
                    })
            };
            controls = controls.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::ACCENT))
                    .min_w_0()
                    .truncate()
                    .child(runtime_target),
            );
        }
        if !debug_session || self.trace_workbench.browse_trace {
            let mut calls = vec![("All calls".to_owned(), None)];
            let mut tasks = vec![("All tasks".to_owned(), None)];
            let mut seen_calls = BTreeSet::new();
            let mut seen_tasks = BTreeSet::new();
            let mut names = BTreeMap::new();
            for event in self.displayed_trace_events().iter().rev() {
                if matches!(event.kind, TraceEventKind::Gap { .. })
                    || self
                        .trace_debug_object_filter
                        .is_some_and(|id| event.debug_object_id != Some(id))
                {
                    continue;
                }
                if event.task_id > 0 && seen_tasks.insert(event.task_id) {
                    tasks.push((format!("Task {}", event.task_id), Some(event.task_id)));
                }
                if event.call_id > 0 && seen_calls.insert(event.call_id) {
                    let name = names
                        .entry(&event.function_id)
                        .or_insert_with(|| function_name(map, &event.function_id));
                    calls.push((
                        format!("Call {} · {name} · task {}", event.call_id, event.task_id),
                        Some(event.call_id),
                    ));
                }
            }
            controls = controls
                .child(self.trace_selector(
                    "trace-call-selector",
                    142.,
                    self.trace_instance_filter,
                    calls,
                    cx,
                    Self::select_trace_call,
                ))
                .child(self.trace_selector(
                    "trace-task-selector",
                    152.,
                    self.trace_task_filter,
                    tasks,
                    cx,
                    |editor, task| {
                        editor.trace_task_filter = task;
                        if let (Some(call), Some(task)) = (editor.trace_instance_filter, task)
                            && !editor
                                .displayed_trace_events()
                                .iter()
                                .any(|event| event.call_id == call && event.task_id == task)
                        {
                            editor.trace_instance_filter = None;
                        }
                    },
                ));
            controls = controls.child(
                div()
                    .id("trace-await-resumes-filter")
                    .flex_shrink_0()
                    .px_2()
                    .py_1()
                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(rgb(if self.trace_await_resumes_only {
                        theme::TEXT
                    } else {
                        theme::QUIET
                    }))
                    .bg(rgb(if self.trace_await_resumes_only {
                        theme::ACCENT_BG
                    } else {
                        theme::SUBTLE
                    }))
                    .hover(|style| style.bg(rgb(theme::HOVER)))
                    .child(if self.trace_await_resumes_only {
                        "All events"
                    } else {
                        "Await resumes"
                    })
                    .on_click(cx.listener(|editor, _, _, cx| {
                        editor.trace_await_resumes_only = !editor.trace_await_resumes_only;
                        editor.trace_workbench.reset_scroll();
                        editor.data_flow_trace_scroll.set_offset(Default::default());
                        editor.execution_trace_scroll.set_offset(Default::default());
                        cx.notify();
                    })),
            );
            if !debug_session && (!wide || paused || self.session.job.is_some()) {
                controls = controls.child(
                    div()
                        .id("trace-view-pause")
                        .flex_shrink_0()
                        .ml_auto()
                        .px_2()
                        .py_1()
                        .rounded(gpui::px(theme::CONTROL_RADIUS))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT))
                        .bg(rgb(if paused { theme::ACCENT_BG } else { theme::SUBTLE }))
                        .hover(|style| style.bg(rgb(theme::HOVER)))
                        .child(if paused { "Resume view" } else { "Pause view" })
                        .on_click(cx.listener(|editor, _, _, cx| {
                            if editor.trace_view_paused {
                                editor.trace_view_paused = false;
                                editor.trace_paused_events.clear();
                                if editor.selected_trace_event().is_none() {
                                    editor.trace_selection_sequence = None;
                                }
                            } else {
                                editor.trace_paused_events.clone_from(&editor.session.trace_events);
                                editor.trace_view_paused = true;
                            }
                            cx.notify();
                        })),
                );
            }
        }
        if let Some(event) = self.selected_trace_event() {
            controls = controls.child(
                div()
                    .id("trace-return-to-live")
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                    .bg(rgb(theme::ACCENT_BG))
                    .text_size(px(11.))
                    .text_color(rgb(theme::ACCENT_TEXT))
                    .hover(|style| style.bg(rgb(theme::HOVER)))
                    .child(format!("Event #{}  ×", event.sequence))
                    .on_click(cx.listener(|editor, _, _, cx| {
                        editor.clear_trace_selection();
                        cx.notify();
                    })),
            );
        }
        let width = self.trace_panel_width.clone();
        let height = self.trace_workbench.height.clone();
        let panel = div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .relative()
            .child(
                gpui::canvas(
                    move |bounds, window, _| {
                        let measured = f32::from(bounds.size.width);
                        let tall = f32::from(bounds.size.height);
                        let previous_height = height.replace(tall);
                        if (width.replace(measured) - measured).abs() > 0.5
                            || (previous_height - tall).abs() > 0.5
                        {
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        if wide {
            if self.debug_pane == DebugPane::DataFlow && (debug_session
                || !self.session.debug_stop_history.is_empty() || self.selected_instance_state().is_some()
                || self.trace_workbench.session_details) {
                let details = self.trace_workbench.session_details;
                controls = controls.child(
                    div().id("debug-session-details").cursor_pointer().px_2().py_1()
                        .text_size(px(13.)).rounded_md().bg(rgb(theme::ACCENT_BG))
                        .text_color(rgb(theme::ACCENT_TEXT))
                        .child(if details { "Back to values" } else { "Session & history" })
                        .on_click(cx.listener(|ed, _, _, cx| {
                            ed.trace_workbench.session_details = !ed.trace_workbench.session_details;
                            cx.notify();
                        })),
                );
            }
            match self.debug_pane {
                DebugPane::Breakpoints => return panel.child(self.points_dashboard(cx)),
                DebugPane::CallStack => return panel.child(self.stack_dashboard(cx)),
                DebugPane::DataFlow if self.trace_workbench.session_details => {}
                _ => return panel.child(self.trace_dashboard(controls, cx)),
            }
        }
        let panel = panel.child(self.debugger_tabs(wide.then(|| self.visible_trace_events().count()), cx))
            .when(
                matches!(
                    self.debug_pane,
                    DebugPane::DataFlow | DebugPane::ExecutionTrace
                ),
                |d| d.child(controls),
            );
        let mut frame = div().size_full().flex().flex_col().min_h_0();
        if paused {
            frame = frame.child(
                div()
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(rgb(theme::ACCENT))
                    .child("View is frozen. Trace collection and the process continue."),
            );
        }
        if stale {
            frame = frame.child(
                div()
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(rgb(theme::WARNING))
                    .child("Graph or source changed since this run. Wire highlighting and source navigation are disabled."),
            );
        }

        if self.debug_pane == DebugPane::Breakpoints {
            return panel.child(self.breakpoint_panel(cx));
        }
        if self.debug_pane == DebugPane::CallStack {
            let live = self.session.debug_snapshot.as_ref();
            let recorded = self
                .selected_watch_stop()
                .or_else(|| {
                    (!debug_session)
                        .then(|| self.session.debug_stop_history.back())
                        .flatten()
                })
                .filter(|entry| {
                    live.is_none_or(|snapshot| {
                        snapshot.stop_sequence != entry.snapshot.stop_sequence
                    })
                });
            if let Some(snapshot) = recorded.map(|entry| self.recorded_stack(entry)).or(live) {
                if let Some(entry) = recorded {
                    let sequence = snapshot.stop_sequence;
                    let threads = std::iter::once(entry.snapshot.thread_id)
                        .chain(entry.inspected_frames.keys().map(|&(thread, _)| thread))
                        .collect::<std::collections::BTreeSet<_>>();
                    if threads.len() > 1 {
                        let mut row = div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .flex_shrink_0();
                        for thread in threads {
                            let label = snapshot
                                .threads
                                .iter()
                                .find(|item| item.id == thread)
                                .map_or_else(
                                    || format!("Thread #{thread}"),
                                    |item| thread_label(&item.name, thread),
                                );
                            row = row.child(
                                div()
                                    .id(format!("recorded-thread-{thread}"))
                                    .cursor_pointer()
                                    .text_size(px(11.))
                                    .px_2()
                                    .py_1()
                                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                                    .bg(rgb(if thread == snapshot.thread_id {
                                        theme::ACCENT_BG
                                    } else {
                                        theme::SUBTLE
                                    }))
                                    .hover(|row| row.bg(rgb(theme::HOVER)))
                                    .child(label)
                                    .on_click(cx.listener(move |editor, _, _, cx| {
                                        editor.select_recorded_thread(sequence, thread);
                                        cx.notify();
                                    })),
                            );
                        }
                        frame = frame.child(row);
                    }
                    frame = frame.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_size(px(11.))
                            .text_color(rgb(theme::ACCENT))
                            .child(format!(
                                "Recorded stop #{} · {}",
                                snapshot.stop_sequence, snapshot.reason
                            )),
                    );
                }
                if recorded.is_none() {
                    frame = frame.child(
                        div()
                            .px_2()
                            .py_1()
                            .flex_shrink_0()
                            .child(self.debug_thread_selector(snapshot, cx)),
                    );
                }
                if recorded.is_none()
                    && let Some(back) = self.return_to_stop_control(cx)
                {
                    frame = frame.child(back);
                }
                frame = frame.child(self.debug_stack(snapshot, true, recorded.is_some(), cx));
            } else {
                frame = frame.child(
                    div()
                        .p_2()
                        .text_size(px(11.))
                        .text_color(rgb(theme::QUIET))
                        .child(
                            "Pause execution or select a recorded stop to inspect the call stack.",
                        ),
                );
            }
            return panel.child(
                super::scroll::ScrollArea::new("debug-full-stack", frame)
                    .track(&self.call_stack_scroll)
                    .axis(gpui::Axis::Vertical)
                    .flex_1()
                    .min_h_0(),
            );
        }

        if self.debug_pane == DebugPane::DataFlow {
            if let Some((live, index, receiver)) = self.stopped_receiver() {
                let values = std::slice::from_ref(receiver);
                let tree = if live {
                    debug_variable_tree(
                        cx,
                        "receiver-live",
                        values,
                        Vec::new(),
                        0,
                        move |mut path| {
                            path[0] = index;
                            crate::project::DebugCommand::ToggleVariable(path)
                        },
                    )
                } else {
                    historical_debug_variable_tree("receiver-history", values, 0, "self")
                };
                frame = frame.child(
                    super::scroll::ScrollArea::new(
                        "instance-state",
                        tree.px_2().py_1().max_h(px(112.)),
                    )
                    .axis(gpui::Axis::Vertical)
                    .flex_shrink_0(),
                );
            } else if let Some((event, state)) = self.selected_instance_state() {
                let name = event.debug_object_name.as_deref().unwrap_or("Instance");
                let label = format!(
                    "{name} · {} entry · #{}",
                    function_name(map, &event.function_id),
                    event.sequence
                );
                let tree = trace_snapshot_node(&state, 0);
                frame = frame.child(
                    super::scroll::ScrollArea::new(
                        "instance-state",
                        div()
                            .px_2()
                            .py_1()
                            .max_h(px(112.))
                            .child(trace_debug_watch_tree(
                                cx,
                                "instance-state",
                                &label,
                                &tree,
                                event.sequence,
                                Vec::new(),
                                0,
                                theme::RUN,
                                &self.trace_expanded_watches,
                            )),
                    )
                    .axis(gpui::Axis::Vertical)
                    .flex_shrink_0(),
                );
            }
            if self.session
                .debug_snapshot
                .as_ref()
                .is_some_and(|stop| !self.frame_matches_instance(stop))
            {
                frame = frame.child(div().px_2().text_size(px(11.)).text_color(rgb(theme::WARNING))
                    .child("Locals and expressions below belong to the paused frame, outside the selected instance."));
            }
        }
        if self.debug_pane == DebugPane::DataFlow && debug_session {
            let snapshot = self.session.debug_snapshot.as_ref();

            let status_label = self.paused_location().map_or_else(
                || "▶ Running".to_owned(),
                |location| {
                    let place = location
                        .executed_node
                        .as_ref()
                        .map(|(function_id, node)| {
                            format!("{} · node {}", function_name(map, function_id), node.0)
                        })
                        .or_else(|| {
                            location.frames.first().and_then(|frame| {
                                match (&frame.source, frame.line) {
                                    (Some(path), Some(line)) => Some(format!(
                                        "{}:{}",
                                        path.file_name().map_or_else(
                                            || path.display().to_string(),
                                            |name| name.to_string_lossy().into_owned(),
                                        ),
                                        line + 1
                                    )),
                                    _ => None,
                                }
                            })
                        });
                    match place {
                        Some(place) if location.reason == "pause" => format!("● Paused · {place}"),
                        None if location.reason == "pause" => "● Paused".to_owned(),
                        Some(place) => format!("● Paused on {} · {}", location.reason, place),
                        None => format!("● Paused · {}", location.reason),
                    }
                },
            );
            let mut debugger = div()
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .py_1()
                .min_h_0()
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(if status_label.starts_with('●') {
                            theme::WARNING
                        } else {
                            theme::ACCENT
                        }))
                        .child(status_label),
                );
            let watch_card = self.saved_watch_list(cx);
            let watches =
                super::scroll::ScrollArea::new("debug-live-watches", watch_card.min_h_0())
                    .axis(gpui::Axis::Vertical)
                    .flex_1()
                    .min_w(px(220.));
            let mut inspection = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap_2()
                .child(watches)
                .min_h_0()
                .min_w_0();
            if let Some(back) = self.return_to_stop_control(cx) {
                debugger = debugger.child(back);
            }
            if let Some(snapshot) = snapshot {
                let stack = self.debug_stack(snapshot, false, false, cx);
                let mut locals = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_1()
                    .min_w(px(220.))
                    .p_2()
                    .rounded(gpui::px(theme::PANEL_RADIUS))
                    .bg(rgb(theme::STRIP))
                    .border_1()
                    .border_color(rgb(theme::BORDER))
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(theme::QUIET))
                            .child("LOCALS & VARIABLES · frame locals"),
                    );
                if snapshot.locals.is_empty() {
                    locals = locals.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::MUTED))
                            .child("No local values are available for this frame."),
                    );
                } else {
                    locals = locals.child(debug_variable_tree(
                        cx,
                        &format!("frame-{}", snapshot.selected_frame_id),
                        &snapshot.locals,
                        Vec::new(),
                        0,
                        crate::project::DebugCommand::ToggleVariable,
                    ));
                }
                let stack = super::scroll::ScrollArea::new("debug-live-stack", stack.min_h_0())
                    .axis(gpui::Axis::Vertical)
                    .w(px(280.))
                    .flex_shrink_0();
                let locals = super::scroll::ScrollArea::new("debug-live-locals", locals.min_h_0())
                    .axis(gpui::Axis::Vertical)
                    .flex_1()
                    .min_w(px(220.));
                inspection = inspection.child(locals).child(stack);
            }
            let history_limit = if self.debug_history_expanded { 64 } else { 4 };
            let mut stop_history = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(gpui::px(theme::PANEL_RADIUS))
                .bg(rgb(theme::STRIP))
                .border_1()
                .border_color(rgb(theme::BORDER))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(10.))
                                .text_color(rgb(theme::QUIET))
                                .child(format!(
                                    "GRAPH CONTEXT & EXECUTION HISTORY · {}",
                                    self.session.debug_stop_history.len()
                                )),
                        )
                        .when(self.session.debug_stop_history.len() > 4, |header| {
                            header.child(
                                div()
                                    .id("toggle-debug-stop-history")
                                    .px_1()
                                    .cursor_pointer()
                                    .text_size(px(10.))
                                    .text_color(rgb(theme::ACCENT))
                                    .child(if self.debug_history_expanded {
                                        "Show recent"
                                    } else {
                                        "Show all"
                                    })
                                    .on_click(cx.listener(|editor, _, _, cx| {
                                        editor.debug_history_expanded =
                                            !editor.debug_history_expanded;
                                        cx.notify();
                                    })),
                            )
                        }),
                );
            if self.session.debug_stop_history.is_empty() {
                stop_history = stop_history.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme::MUTED))
                        .child("Stops will appear here as you step or hit breakpoints."),
                );
            } else {
                for entry in self.session.debug_stop_history.iter().rev().take(history_limit) {
                    let snapshot = &entry.snapshot;
                    let graph_location =
                        snapshot.executed_node.as_ref().map(|(function_id, node)| {
                            format!("{} · node {}", function_name(map, function_id), node.0)
                        });
                    let frame = snapshot.frames.first();
                    let source = frame.and_then(|frame| frame.source.clone());
                    let line = frame.and_then(|frame| frame.line);
                    let source_location = frame.map_or_else(
                        || "No source location".to_owned(),
                        |frame| match (&frame.source, frame.line) {
                            (Some(path), Some(line)) => format!(
                                "{}:{}",
                                path.file_name().map_or_else(
                                    || path.display().to_string(),
                                    |name| name.to_string_lossy().into_owned()
                                ),
                                line + 1
                            ),
                            _ => frame.name.clone(),
                        },
                    );
                    let location = graph_location.unwrap_or(source_location);
                    let watch_summary = debug_watch_summary(&snapshot.watches);
                    let reason = snapshot.reason.clone();
                    let stop_sequence = snapshot.stop_sequence;
                    let executed_node = snapshot.executed_node.clone();
                    let timestamp = format_utc_millis(entry.timestamp_millis);
                    let can_navigate = !self.session.trace_map_stale
                        && (executed_node.is_some() || (source.is_some() && line.is_some()));
                    let selected = self.selected_debug_stop_sequence == Some(stop_sequence);
                    let header = div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(rgb(theme::WARNING))
                                .child(reason),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(location))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(rgb(theme::MUTED))
                                .child(timestamp),
                        );
                    let mut stop_row = div()
                        .id(format!("debug-stop-{stop_sequence}"))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .px_1()
                        .rounded(gpui::px(theme::CONTROL_RADIUS))
                        .text_size(px(11.))
                        .cursor_pointer()
                        .bg(rgb(if selected { theme::ACCENT_BG } else { theme::FIELD }))
                        .hover(|style| style.bg(rgb(theme::SUBTLE)))
                        .child(header);
                    if let Some(summary) = watch_summary {
                        stop_row = stop_row.child(
                            div()
                                .ml(px(4.))
                                .truncate()
                                .text_size(px(10.))
                                .text_color(rgb(theme::RUN))
                                .child(summary),
                        );
                    }
                    stop_history = stop_history.child(stop_row.on_click(cx.listener(
                        move |editor, _, _, cx| {
                            editor.history_scroll.reset();
                            editor.recorded_frame_selection = None;
                            editor.select_debug_history_stop(stop_sequence);
                            editor.trace_selection_sequence = None;
                            if can_navigate {
                                if let Some((function_id, node_id)) = &executed_node {
                                    if let Err(error) =
                                        editor.focus_debug_node(function_id, *node_id)
                                    {
                                        editor.status = format!("Debugger history · {error:#}");
                                    }
                                } else if let (Some(source), Some(line)) = (&source, line) {
                                    editor.navigate_to_debug_frame(source, line);
                                }
                            }
                            cx.stop_propagation();
                            cx.notify();
                        },
                    )));
                }
            }
            let history_column =
                super::scroll::ScrollArea::new("debug-execution-history", stop_history.min_h_0())
                    .axis(gpui::Axis::Vertical)
                    .flex_1()
                    .min_w(px(240.));
            debugger = debugger.child(inspection.child(history_column));
            if let Some(entry) = self.selected_debug_stop_sequence.and_then(|sequence| {
                self.session.debug_stop_history
                    .iter()
                    .find(|entry| entry.snapshot.stop_sequence == sequence)
                    .filter(|entry| {
                        self.session.debug_snapshot.as_ref().is_none_or(|snapshot| {
                            snapshot.stop_sequence != entry.snapshot.stop_sequence
                        })
                    })
            }) {
                let snapshot = self.recorded_stack(entry);
                let graph_location = snapshot.executed_node.as_ref().map(|(function_id, node)| {
                    format!("{} · node {}", function_name(map, function_id), node.0)
                });
                let location = graph_location.unwrap_or_else(|| {
                    snapshot.frames.first().map_or_else(
                        || "No source location".into(),
                        |frame| match (&frame.source, frame.line) {
                            (Some(path), Some(line)) => format!(
                                "{}:{}",
                                path.file_name().map_or_else(
                                    || path.display().to_string(),
                                    |name| name.to_string_lossy().into_owned()
                                ),
                                line + 1
                            ),
                            _ => frame.name.clone(),
                        },
                    )
                });
                let mut historical = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .mt_1()
                    .pt_1()
                    .border_t_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(theme::ACCENT))
                            .child(format!(
                                "Selected stop · thread #{} · {} · {} · {}",
                                snapshot.thread_id,
                                snapshot.reason,
                                location,
                                format_utc_millis(entry.timestamp_millis)
                            )),
                    );
                historical = historical.child(self.recorded_panels(entry, map, cx));
                debugger = debugger.child(historical);
            }
            frame = frame.child(
                super::scroll::ScrollArea::new("debugger-inspection", debugger.min_h_0().pb_1())
                    .axis(gpui::Axis::Vertical)
                    .flex_1(),
            );
        } else if self.debug_pane == DebugPane::DataFlow && !self.session.debug_stop_history.is_empty() {
            let mut debugger = div()
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .py_1()
                .flex_shrink_0()
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme::ACCENT))
                        .child("Debugger · Last session · stopped"),
                );
            let history_limit = if self.debug_history_expanded { 64 } else { 4 };
            let mut history = div().flex().flex_col().gap_1().child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(10.))
                            .text_color(rgb(theme::QUIET))
                            .child(format!(
                                "Recent debugger stops · {}",
                                self.session.debug_stop_history.len()
                            )),
                    )
                    .when(self.session.debug_stop_history.len() > 4, |header| {
                        header.child(
                            div()
                                .id("toggle-finished-debug-stop-history")
                                .px_1()
                                .cursor_pointer()
                                .text_size(px(10.))
                                .text_color(rgb(theme::ACCENT))
                                .child(if self.debug_history_expanded {
                                    "Show recent"
                                } else {
                                    "Show all"
                                })
                                .on_click(cx.listener(|editor, _, _, cx| {
                                    editor.debug_history_expanded = !editor.debug_history_expanded;
                                    cx.notify();
                                })),
                        )
                    }),
            );
            for entry in self.session.debug_stop_history.iter().rev().take(history_limit) {
                let snapshot = &entry.snapshot;
                let stop_sequence = snapshot.stop_sequence;
                let executed_node = snapshot.executed_node.clone();
                let source_frame = snapshot
                    .frames
                    .first()
                    .and_then(|frame| Some((frame.source.clone()?, frame.line?)));
                let can_navigate =
                    !self.session.trace_map_stale && (executed_node.is_some() || source_frame.is_some());
                let location = snapshot
                    .executed_node
                    .as_ref()
                    .map(|(function_id, node)| {
                        format!("{} · node {}", function_name(map, function_id), node.0)
                    })
                    .unwrap_or_else(|| {
                        snapshot.frames.first().map_or_else(
                            || "No source location".to_owned(),
                            |frame| match (&frame.source, frame.line) {
                                (Some(path), Some(line)) => format!(
                                    "{}:{}",
                                    path.file_name().map_or_else(
                                        || path.display().to_string(),
                                        |name| name.to_string_lossy().into_owned()
                                    ),
                                    line + 1
                                ),
                                _ => frame.name.clone(),
                            },
                        )
                    });
                let selected = self.selected_debug_stop_sequence == Some(stop_sequence);
                let watch_summary = debug_watch_summary(&snapshot.watches);
                let row = div()
                    .id(format!("finished-debug-stop-{stop_sequence}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                    .text_size(px(11.))
                    .cursor_pointer()
                    .bg(rgb(if selected { theme::ACCENT_BG } else { theme::FIELD }))
                    .hover(|style| style.bg(rgb(theme::SUBTLE)))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(theme::WARNING))
                            .child(snapshot.reason.clone()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(location))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(theme::MUTED))
                            .child(format_utc_millis(entry.timestamp_millis)),
                    );
                let mut row = row;
                if let Some(summary) = watch_summary {
                    row = row.child(
                        div()
                            .ml(px(4.))
                            .truncate()
                            .text_size(px(10.))
                            .text_color(rgb(theme::RUN))
                            .child(summary),
                    );
                }
                history = history.child(row.on_click(cx.listener(move |editor, _, _, cx| {
                    editor.history_scroll.reset();
                    editor.select_debug_history_stop(stop_sequence);
                    editor.recorded_frame_selection = None;
                    editor.trace_selection_sequence = None;
                    if can_navigate {
                        if let Some((function_id, node_id)) = &executed_node {
                            if let Err(error) = editor.focus_debug_node(function_id, *node_id) {
                                editor.status = format!("Debugger history · {error:#}");
                            }
                        } else if let Some((source, line)) = &source_frame {
                            editor.navigate_to_debug_frame(source, *line);
                        }
                    }
                    cx.stop_propagation();
                    cx.notify();
                })));
            }
            debugger = debugger.child(history);
            if let Some(entry) = self.selected_debug_stop_sequence.and_then(|sequence| {
                self.session.debug_stop_history
                    .iter()
                    .find(|entry| entry.snapshot.stop_sequence == sequence)
            }) {
                let snapshot = self.recorded_stack(entry);
                let location = snapshot
                    .executed_node
                    .as_ref()
                    .map(|(function_id, node)| {
                        format!("{} · node {}", function_name(map, function_id), node.0)
                    })
                    .unwrap_or_else(|| "Source location".to_owned());
                let mut details = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .mt_1()
                    .pt_1()
                    .border_t_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(theme::ACCENT))
                            .child(format!(
                                "Selected stop · thread #{} · {} · {} · {}",
                                snapshot.thread_id,
                                snapshot.reason,
                                location,
                                format_utc_millis(entry.timestamp_millis)
                            )),
                    );
                details = details.child(self.recorded_panels(entry, map, cx));
                debugger = debugger.child(details);
            }
            frame = frame.child(
                super::scroll::ScrollArea::new(
                    "finished-debugger-history",
                    debugger.max_h(px(300.)),
                )
                .axis(gpui::Axis::Vertical)
                .flex_shrink_0(),
            );
        }

        if self.debug_pane == DebugPane::DataFlow && !debug_session {
            frame = frame.child(
                super::scroll::ScrollArea::new(
                    "saved-debug-watches",
                    div()
                        .max_h(px(190.))
                        .child(self.saved_watch_list(cx).flex_none()),
                )
                .track(&self.saved_watch_scroll)
                .axis(gpui::Axis::Vertical)
                .flex_shrink_0(),
            );
        }
        let selected_trace_event = self.selected_trace_event();
        let watch_stop = self.selected_watch_stop();
        let watches = self.trace_values();
        let mut watch_panel = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(11.)).text_color(rgb(theme::ACCENT)).child(
                        selected_trace_event.map_or_else(
                            || {
                                watch_stop.map_or_else(
                                    || {
                                        if paused {
                                            "Watch · Frozen".to_owned()
                                        } else {
                                            "Watch · Live".to_owned()
                                        }
                                    },
                                    |entry| {
                                        format!("Watch · stop #{}", entry.snapshot.stop_sequence)
                                    },
                                )
                            },
                            |event| format!("Watch · event #{}", event.sequence),
                        ),
                    ))
                    .when(
                        selected_trace_event.is_some() || watch_stop.is_some(),
                        |header| {
                            header.child(
                                div()
                                    .id("trace-watch-live")
                                    .px_1()
                                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                                    .cursor_pointer()
                                    .text_size(px(10.))
                                    .text_color(rgb(theme::QUIET))
                                    .hover(|style| style.bg(rgb(theme::SUBTLE)))
                                    .child(if paused { "Frozen view" } else { "Live" })
                                    .on_click(cx.listener(|editor, _, _, cx| {
                                        editor.trace_selection_sequence = None;
                                        editor.selected_debug_stop_sequence = None;
                                        cx.notify();
                                    })),
                            )
                        },
                    ),
            )
            .child(variable_column_header());
        if watches.is_empty() {
            watch_panel =
                watch_panel.child(div().text_size(px(11.)).text_color(rgb(theme::MUTED)).child(
                    "No supported values in this trace. Simple typed bindings appear here.",
                ));
        } else {
            for WatchRow {
                call,
                sequence,
                name,
                value,
                warning,
                snapshot,
            } in watches
            {
                let tree = snapshot
                    .as_ref()
                    .map(|snapshot| trace_snapshot_node(snapshot, 0))
                    .unwrap_or_else(|| parse_trace_debug_node(&value, 0));
                watch_panel = watch_panel.child(trace_debug_watch_tree(
                    cx,
                    &name,
                    &name,
                    &tree,
                    sequence,
                    Vec::new(),
                    0,
                    if warning { theme::WARNING } else { theme::RUN },
                    &self.trace_expanded_watches,
                ));
                if call.is_some() && self.trace_instance_filter.is_none() {
                    watch_panel = watch_panel.child(
                        div()
                            .ml(px(146.))
                            .text_size(px(9.))
                            .text_color(rgb(theme::MUTED))
                            .child(format!("call {}", call.unwrap_or_default())),
                    );
                }
            }
        }
        if self.debug_pane == DebugPane::DataFlow {
            frame = frame
                .child(watch_panel.flex_shrink_0())
                .child(self.data_flow_section(
                    DebugPane::Breakpoints,
                    self.data_flow_breakpoints_open,
                    cx,
                ));
            if self.data_flow_breakpoints_open {
                frame = frame.child(
                    div()
                        .flex()
                        .flex_col()
                        .h(px(180.))
                        .flex_shrink_0()
                        .child(self.breakpoint_panel(cx)),
                );
            }
            frame = frame.child(self.data_flow_section(
                DebugPane::ExecutionTrace,
                self.data_flow_trace_open,
                cx,
            ));
            if self.data_flow_trace_open {
                let (rows, _) = self.execution_rows(cx);
                frame = frame.child(
                    super::scroll::ScrollArea::new(
                        "data-flow-events",
                        div().max_h(px(190.)).child(rows),
                    )
                    .track(&self.data_flow_trace_scroll)
                    .axis(gpui::Axis::Vertical)
                    .flex_shrink_0(),
                );
            }
            return panel.child(
                super::scroll::ScrollArea::new("debug-data-flow", frame)
                    .track(&self.data_flow_scroll)
                    .axis(gpui::Axis::Vertical)
                    .flex_1()
                    .min_h_0(),
            );
        }
        if selected_trace_event.is_some() {
            frame = frame.child(
                super::scroll::ScrollArea::new("trace-watch-values", watch_panel.max_h(px(112.)))
                    .axis(gpui::Axis::Vertical)
                    .flex_shrink_0(),
            );
        }

        let scoped = self.trace_debug_object_filter.is_some()
            || self.trace_instance_filter.is_some()
            || self.trace_task_filter.is_some()
            || self.trace_view_paused
            || self.session.debug_snapshot.is_some();
        let debugger_stop_selected = !scoped
            && self.selected.is_some_and(|node| {
                self.session.trace_map
                    .as_ref()
                    .and_then(|map| active_trace_function(self, map))
                    .is_some_and(|function| {
                        self.session.debugger_stopped_nodes
                            .contains(&(function.id.clone(), node))
                    })
            });
        let mut last_execution = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .flex_shrink_0()
            .text_size(px(11.))
            .child(div().text_color(rgb(theme::ACCENT)).child(if scoped {
                "Last node execution in view"
            } else if debugger_stop_selected {
                "Last debugger stop"
            } else {
                "Last pin execution"
            }));
        if let Some(node) = self.selected {
            last_execution = last_execution.child(div().child(format!("node {}", node.0)));
            let function = self.session
                .trace_map
                .as_ref()
                .and_then(|map| active_trace_function(self, map));
            let timestamp = function
                .and_then(|function| self.session.last_node_execution.get(&(function.id.clone(), node)));
            if self.session.trace_map_stale {
                last_execution = last_execution.child(
                    div()
                        .text_color(rgb(theme::WARNING))
                        .child("Source changed since this run."),
                );
            } else if scoped {
                let entry =
                    function.and_then(|function| self.last_scoped_node_entry(&function.id, node));
                last_execution = last_execution.child(
                    div()
                        .text_color(rgb(if entry.is_some() { theme::RUN } else { theme::MUTED }))
                        .child(entry.map_or_else(
                            || "No matching event in retained history".to_owned(),
                            |event| format!("Event #{} · call #{}", event.sequence, event.call_id),
                        )),
                );
            } else if let Some(timestamp) = timestamp {
                last_execution = last_execution.child(
                    div()
                        .text_color(rgb(theme::RUN))
                        .child(format_utc_millis(*timestamp)),
                );
            } else {
                last_execution = last_execution.child(
                    div()
                        .text_color(rgb(theme::MUTED))
                        .child("Not executed in this run."),
                );
            }
        } else {
            last_execution = last_execution.child(
                div()
                    .text_color(rgb(theme::MUTED))
                    .child("Select a node to see its most recent execution time."),
            );
        }
        frame = frame.child(last_execution);

        let (list, visible) = self.execution_rows(cx);
        let nodes_only = !self.trace_all_events && !self.trace_await_resumes_only;
        frame = frame
            .child(
                div()
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(rgb(theme::ACCENT))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(format!("Execution Trace · {visible}"))
                    .when(!self.trace_await_resumes_only, |header| {
                        header.child(
                            div()
                                .id("trace-detail-mode")
                                .px_2()
                                .py_1()
                                .rounded(gpui::px(theme::CONTROL_RADIUS))
                                .cursor_pointer()
                                .bg(rgb(theme::SUBTLE))
                                .hover(|item| item.bg(rgb(theme::HOVER)))
                                .child(if nodes_only {
                                    "Show all events"
                                } else {
                                    "Show nodes"
                                })
                                .on_click(cx.listener(|editor, _, _, cx| {
                                    editor.trace_all_events = !editor.trace_all_events;
                                    editor.data_flow_trace_scroll.set_offset(Default::default());
                                    editor.execution_trace_scroll.set_offset(Default::default());
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(list.flex_shrink_0());
        panel.child(
            super::scroll::ScrollArea::new("trace-events", frame)
                .track(&self.execution_trace_scroll)
                .axis(gpui::Axis::Vertical)
                .flex_1()
                .min_h_0(),
        )
    }

    fn last_scoped_node_entry(
        &self,
        function: &str,
        node: crate::graph::NodeId,
    ) -> Option<&TraceEvent> {
        self.displayed_trace_events().iter().rev().find(|event| {
            event.function_id == function
                && event.node_id == Some(node)
                && matches!(event.kind, TraceEventKind::NodeEnter)
                && trace_event_matches_filters(self, event, false)
        })
    }

    fn navigate_trace_event(
        &mut self,
        event: &TraceEvent,
        show_source: bool,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.session.trace_map_stale,
            "The source map is stale after an edit"
        );
        let function = self.session
            .trace_map
            .as_ref()
            .context("No trace source map")?
            .functions
            .iter()
            .find(|function| function.id == event.function_id)
            .cloned()
            .context("Trace function is missing from the source map")?;
        anyhow::ensure!(
            !function
                .source_path
                .to_string_lossy()
                .starts_with("blueprint-graph://"),
            "This standalone graph has generated source but no Rust file to open"
        );
        let range = event
            .node_id
            .and_then(|node| function.nodes.iter().find(|item| item.id == node))
            .map_or_else(
                || function.source_range.clone(),
                |node| node.source_range.clone(),
            );

        let same_document = self.session.document.as_ref().is_some_and(|document| {
            document.identity == function.source_path
                && document
                    .functions
                    .items
                    .get(self.session.function)
                    .is_some_and(|item| item.item_range.start == function.source_range.start)
        });
        if !same_document {
            let path = &function.source_path;
            let index =
                if self.session
                    .document
                    .as_ref()
                    .is_some_and(|document| document.identity == *path)
                {
                    self.session.document
                        .as_ref()
                        .and_then(|document| {
                            document.functions.items.iter().position(|item| {
                                item.item_range.start == function.source_range.start
                            })
                        })
                        .context("Trace function no longer exists in the open document")?
                } else {
                    let document = super::document::Document::open_with(self.services.documents, path)?;
                    document
                        .functions
                        .items
                        .iter()
                        .position(|item| item.item_range.start == function.source_range.start)
                        .context("Trace function no longer exists in the source file")?
                };
            self.open_source(path, Some(index))?;
        }
        if show_source {
            self.navigate_trace_source(range, event.node_id);
        } else {
            self.canvas_state.selection.clear();
            self.selected = event.node_id.filter(|id| self.session.graph().nodes.contains_key(id));
            if self.selected.is_some() {
                self.frame_selection();
            }
            self.show_tab(super::Tab::Trace);
        }
        Ok(())
    }
}

pub(super) fn active_trace_function<'a>(
    editor: &Editor,
    map: &'a TraceMap,
) -> Option<&'a TraceFunction> {
    if let Some(document) = &editor.session.document {
        let start = document
            .functions
            .items
            .get(editor.session.function)?
            .item_range
            .start;
        map.functions.iter().find(|function| {
            function.source_path == document.identity && function.source_range.start == start
        })
    } else {
        map.functions
            .iter()
            .find(|function| function.id == "standalone::main")
    }
}

#[derive(Default)]
pub(super) struct WireHighlights {
    pub(super) executed: BTreeSet<(Pin, Pin)>,
    pub(super) current: BTreeSet<(Pin, Pin)>,
}

fn branch_output(kind: crate::graph::Kind, arm: &str) -> Option<usize> {
    use crate::graph::Kind;
    match kind {
        Kind::RustMatch(_) => arm
            .strip_prefix("arm:")?
            .parse::<usize>()
            .ok()?
            .checked_add(1),
        Kind::Branch
        | Kind::RustIf
        | Kind::RustElseIf
        | Kind::RustLetElse
        | Kind::RustLoop
        | Kind::Loop(_, _) => match arm {
            "true" => Some(0),
            "false" => Some(1),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn wire_highlights(editor: &Editor) -> WireHighlights {
    let Some(map) = editor.session
        .trace_map
        .as_ref()
        .filter(|_| !editor.session.trace_map_stale)
    else {
        return WireHighlights::default();
    };
    let Some(function) = active_trace_function(editor, map) else {
        return WireHighlights::default();
    };
    let selected = editor.selected_trace_event();
    let history = editor.selected_watch_stop();
    let reviewing_history = selected.is_some()
        || history.is_some_and(|entry| {
            editor.explicit_debug_overlay_stop == Some(entry.snapshot.stop_sequence)
        })
        || editor.trace_view_paused;
    if !editor.session.shows_automatic_trace_overlay() && !reviewing_history {
        return WireHighlights::default();
    }
    let inferred = editor.session.graph().inferred_pins().ok();
    let mut flow_nodes = BTreeSet::new();
    let mut outgoing = BTreeMap::<Pin, Vec<(Pin, Pin)>>::new();
    let mut flow_pairs = std::collections::BTreeMap::<(NodeId, NodeId), Vec<(Pin, Pin)>>::new();
    for link in &editor.session.graph().links {
        let is_flow = {
            inferred
                .as_ref()
                .and_then(|pins| pins.signal(link.from, true))
                .or_else(|| {
                    editor.session.graph()
                        .nodes
                        .get(&link.from.node)
                        .and_then(|node| node.pin(link.from.slot, true))
                        .map(|(_, signal)| signal)
                })
                == Some(Signal::Flow)
        };
        if is_flow {
            flow_nodes.extend([link.from.node, link.to.node]);
            outgoing
                .entry(link.from)
                .or_default()
                .push((link.from, link.to));
            flow_pairs
                .entry((link.from.node, link.to.node))
                .or_default()
                .push((link.from, link.to));
        }
    }
    let mut highlights = WireHighlights::default();
    let mut previous = BTreeMap::<(u64, u64), (NodeId, Option<usize>)>::new();
    let limit = selected
        .map(|event| event.sequence)
        .or_else(|| history.map(|entry| entry.trace_sequence.unwrap_or(0)))
        .unwrap_or(u64::MAX);
    for event in editor.displayed_trace_events() {
        if event.sequence > limit {
            continue;
        }
        if matches!(event.kind, TraceEventKind::Gap { .. }) {
            previous.clear();
            highlights.current.clear();
            continue;
        }
        if event.function_id != function.id || !editor.watch_event_matches(event, selected, history)
        {
            continue;
        }
        let Some(node) = event.node_id.filter(|node| flow_nodes.contains(node)) else {
            continue;
        };
        let key = (event.task_id, event.call_id);
        match &event.kind {
            TraceEventKind::Branch { arm } => {
                let Some(slot) = editor.session.graph()
                    .nodes
                    .get(&node)
                    .and_then(|n| branch_output(n.kind, arm))
                else {
                    continue;
                };
                previous.insert(key, (node, Some(slot)));
                highlights.current.clear();
                if let Some(links) = outgoing.get(&Pin { node, slot }) {
                    highlights.current.extend(links);
                }
            }
            TraceEventKind::NodeEnter => {
                let from = previous.insert(key, (node, None));
                highlights.current.clear();
                if let Some((from, slot)) = from
                    && let Some(links) = flow_pairs.get(&(from, node))
                {
                    highlights.current.extend(
                        links
                            .iter()
                            .filter(|(pin, _)| {
                                slot.map_or(links.len() == 1, |slot| slot == pin.slot)
                            })
                            .copied(),
                    );
                }
            }
            _ => continue,
        }
        highlights.executed.extend(&highlights.current);
    }
    highlights
}

#[cfg(test)]
mod tests {
    use super::{
        clear_debug_object_registry, debug_watch_summary, format_utc_millis,
        parse_trace_debug_node, trace_event_matches, trace_watch_snapshot,
        update_debug_object_registry,
    };
    use crate::project::DebugWatchValue;
    use crate::project::tracing::{BuildId, TraceEvent, TraceEventKind};
    use std::collections::VecDeque;

    #[test]
    fn recorded_pin_fields_survive_rehover_and_stay_in_their_frame() {
        use crate::project::{DebugSnapshot, DebugVariable};
        let child = DebugVariable {
            next_page: None,
            name: "count".into(),
            value: "42".into(),
            type_name: Some("usize".into()),
            variables_reference: Some(123),
            children: None,
            expanded: false,
        };
        let mut stop = DebugSnapshot {
            trace_sequence: None,
            stop_sequence: 7,
            reason: "step".into(),
            thread_id: 1,
            selected_frame_id: 2,
            threads: vec![],
            frames: vec![],
            locals: vec![],
            watches: vec![],
            runtime_call_id: Some(3),
            runtime_task_id: Some(4),
            executed_node: None,
            debuggee_process_id: None,
        };
        let mut history = super::super::DebugStopHistoryEntry {
            snapshot: stop.clone(),
            inspected_frames: Default::default(),
            pin_previews: Default::default(),
            trace_sequence: None,
            timestamp_millis: 0,
        };
        stop.watches.push(DebugWatchValue {
            id: u64::MAX,
            name: "Result".into(),
            expression: "state".into(),
            value: "State".into(),
            type_name: Some("State".into()),
            variables_reference: Some(12),
            children: Some(vec![child]),
            expanded: true,
            error: None,
            last_executed_value: None,
        });
        history.remember_pin_preview(&stop);
        stop.watches[0].children = None;
        history.remember_pin_preview(&stop);
        let Some(captured) = history.pin_value(blueprint_infrastructure::services().runner, &stop, "state") else { panic!("Missing captured watch data") };
        assert!(captured.variables_reference.is_none());
        let Some(fields) = captured.children else { panic!("Missing captured watch data") };
        assert_eq!(fields[0].value, "42");
        assert!(fields[0].variables_reference.is_none());
        assert_eq!(history.pin_previews.len(), 1);
        for (seq, thread, frame) in [(8, 1, 2), (7, 2, 2), (7, 1, 3)] {
            stop.stop_sequence = seq;
            stop.thread_id = thread;
            stop.selected_frame_id = frame;
            assert!(history.pin_value(blueprint_infrastructure::services().runner, &stop, "state").is_none());
        }
    }

    #[test]
    fn debug_scalar_labels_preserve_ambiguous_types_and_raw_hints() {
        for ty in [
            "unsigned int",
            "unsigned __int64",
            "long",
            "char",
            "usize",
            "Vec<int>",
            "my::int",
        ] {
            assert_eq!(super::display_debug_type(ty), ty);
        }
        for (native, rust) in [
            ("float", "f32"),
            ("double", "f64"),
            ("unsigned short", "u16"),
        ] {
            assert_eq!(super::display_debug_type(native), rust);
        }
        if cfg!(target_pointer_width = "64") {
            assert_eq!(
                super::variable_hint("total", "10", Some("int")),
                "total = 10 · i32 (DAP: int)"
            );
        }
        assert_eq!(
            super::variable_hint("total", "10", Some("i32")),
            "total = 10 · i32"
        );
    }

    #[test]
    fn debug_targets_keep_distinct_threads_and_recursive_calls() {
        assert_eq!(
            super::thread_label("1: tid=1234 \"main\"", 1234),
            "main · 1234"
        );
        assert_eq!(super::thread_label("2: tid=55 \"\"", 55), "55");
        assert_eq!(super::thread_label("worker", 101), "worker · 101");
        let mut map = super::TraceMap::new();
        map.functions.push(super::TraceFunction {
            id: "demo::main".into(),
            name: "main".into(),
            source_path: "src/main.rs".into(),
            source_range: 0..100,
            nodes: vec![],
        });
        let frame = |id, name: &str| crate::project::DebugFrame {
            id,
            name: name.into(),
            source: Some("src/main.rs".into()),
            line: Some(1),
            binding_line: None,
        };
        let frames = [
            frame(1, "void demo::main()"),
            frame(2, "void demo::main()"),
            frame(3, "main"),
        ];
        assert_eq!(
            super::graph_frame_label(&frames[0].name, Some(&map)),
            "main"
        );
        let mut nested = map.functions[0].clone();
        nested.id = "Cargo.toml (demo)::src/main.rs::sub::free::inherent::main@5".into();
        map.functions.push(nested);
        assert_eq!(
            super::graph_frame_label("void other::main()", Some(&map)),
            "void other::main()"
        );
        assert_eq!(
            super::graph_frame_label("static void demo::sub::main()", Some(&map)),
            "sub::main"
        );
        assert_eq!(
            super::graph_frame_label("void demo::unknown()", Some(&map)),
            "void demo::unknown()"
        );
        assert_eq!(
            super::graph_frame_label("void demo::main()", None),
            "void demo::main()"
        );
        let visible = super::user_debug_frames(&blueprint_infrastructure::storage::Disk, &frames, Some(&map));
        let mut actual = super::TraceMap::new();
        let mut work = map.functions[0].clone();
        work.name = "work".into();
        work.id = "Cargo.toml (flow-check)::src/main.rs::::free::inherent::work@0".into();
        actual.functions.push(work);
        assert_eq!(
            super::graph_frame_label("static void flow_check::work()", Some(&actual)),
            "work"
        );
        let mut duplicate = map.functions[0].clone();
        duplicate.id = "Cargo.toml (other)::main".into();
        map.functions.push(duplicate);
        assert_eq!(
            super::graph_frame_label("void demo::main()", Some(&map)),
            "void demo::main()"
        );
        assert_eq!(visible, vec![&frames[0], &frames[1]]);
        assert_eq!(super::user_debug_frames(&blueprint_infrastructure::storage::Disk, &frames[2..], Some(&map)).len(), 1);
    }

    fn event(call_id: u64, task_id: u64, kind: TraceEventKind) -> TraceEvent {
        TraceEvent {
            build_id: BuildId::fresh(),
            sequence: 1,
            function_id: "pkg::work".into(),
            node_id: None,
            call_id,
            task_id,
            debug_object_id: None,
            debug_object_name: None,
            debug_object_key: None,
            debug_object_snapshot: None,
            kind,
        }
    }

    #[test]
    fn node_timings_match_nested_and_parallel_entries_without_crossing_gaps() {
        use TraceEventKind::*;
        let exit = |time| NodeExit {
            duration_micros: Some(time),
        };
        let events = [
            (1, NodeEnter),
            (2, NodeEnter),
            (1, NodeEnter),
            (1, exit(5)),
            (2, exit(8)),
            (1, exit(12)),
            (1, NodeEnter),
            (
                1,
                Gap {
                    first_sequence: 8,
                    last_sequence: 8,
                    dropped: 1,
                },
            ),
            (1, exit(40)),
            (1, NodeEnter),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (task, kind))| {
            let mut entry = event(1, task, kind);
            entry.sequence = i as u64 + 1;
            entry.node_id = Some(crate::graph::NodeId(3));
            entry
        })
        .collect::<Vec<_>>();
        assert_eq!(
            super::node_timings(events.iter()),
            [(1, (6, Some(12))), (2, (5, Some(8))), (3, (4, Some(5)))].into()
        );
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn trace_panel_uses_actual_dock_width_and_preserves_selection() -> anyhow::Result<()> {
        use crate::gpui_editor::DebugStopHistoryEntry;
        use crate::gpui_editor::{Editor, Tab, input, picker, run_window_test, shortcuts};
        use crate::project::{DebugFrame, DebugSnapshot, DebugVariable};
        use gpui::prelude::*;
        use gpui::{AnyWindowHandle, Bounds, WindowBounds, WindowOptions, point, px, size};
        run_window_test(
            |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                picker::init(cx);
                cx.open_window(
                    WindowOptions {
                        // Windows reports a zero viewport for a hidden native window.
                        show: true,
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(1100.), px(760.)),
                        ))),
                        ..Default::default()
                    },
                    |w, cx| {
                        cx.new(|cx| {
                            let mut editor = Editor::new(w, cx);
                            editor.welcome = false;
                            editor.settings = Default::default();
                            editor.show_tab(Tab::Trace);
                            editor.data_flow_breakpoints_open = true;
                            editor.data_flow_trace_open = true;
                            editor.session.execution_preferences.expression_watches = (1..=40)
                                .map(|id| crate::gpui_editor::breakpoints::ExpressionWatch {
                                    id,
                                    expression: format!("value_{id}"),
                                })
                                .collect();
                            let path = editor.source_identity();
                            let source = (0..40)
                                .map(|i| format!("let value = {i};\n"))
                                .collect::<String>();
                            for line in 0..40 {
                                assert!(
                                    editor
                                        .session.execution_preferences.breakpoints
                                        .toggle(&path, line, &source)
                                        .is_ok_and(|enabled| enabled)
                                );
                            }
                            let first = editor.session.execution_preferences.breakpoints.all()[0].id;
                            editor.session.execution_preferences.breakpoints.set_enabled(first, false);
                            for sequence in 1..=64 {
                                let mut item = event(1, u64::MAX, TraceEventKind::NodeEnter);
                                item.sequence = sequence;
                                editor.session.trace_events.push_back(item);
                            }
                            editor.trace_selection_sequence = Some(64);
                            let snapshot = DebugSnapshot {
                                trace_sequence: None,
                                stop_sequence: 1,
                                reason: "breakpoint".into(),
                                thread_id: 1,
                                threads: Vec::new(),
                                selected_frame_id: 1,
                                frames: (1..=80)
                                    .map(|id| DebugFrame {
                                        binding_line: None,
                                        id,
                                        name: "recurse".into(),
                                        source: Some("src/main.rs".into()),
                                        line: Some(id as usize),
                                    })
                                    .collect(),
                                locals: (0..80)
                                    .map(|n| DebugVariable {
                                        next_page: None,
                                        name: format!("local_{n}"),
                                        value: n.to_string(),
                                        type_name: Some("i32".into()),
                                        variables_reference: None,
                                        children: None,
                                        expanded: false,
                                    })
                                    .collect(),
                                watches: (0..80)
                                    .map(|id| DebugWatchValue {
                                        id,
                                        name: format!("watch_{id}"),
                                        expression: format!("local_{id}"),
                                        value: id.to_string(),
                                        type_name: Some("i32".into()),
                                        variables_reference: None,
                                        children: None,
                                        expanded: false,
                                        last_executed_value: None,
                                        error: None,
                                    })
                                    .collect(),
                                runtime_call_id: None,
                                runtime_task_id: None,
                                executed_node: None,
                                debuggee_process_id: None,
                            };
                            let mut other = snapshot.clone();
                            other.thread_id = 2;
                            other.frames[0].source = None;
                            other.locals[0].value = "other thread".into();
                            editor.session.debug_stop_history.push_back(DebugStopHistoryEntry {
                                pin_previews: Default::default(),
                                snapshot,
                                inspected_frames: [((2, other.selected_frame_id), other)].into(),
                                trace_sequence: Some(64),
                                timestamp_millis: 0,
                            });
                            editor.selected_debug_stop_sequence = Some(1);
                            editor
                        })
                    },
                )
            },
            |cx, handle| {
                let window = AnyWindowHandle::from(handle);
                handle.update(cx, |editor, _, cx| {
                    editor.show_tab(Tab::Source);
                    let text = (0..40)
                        .map(|i| format!("let value = {i};\n"))
                        .collect::<String>();
                    editor.source_view = Some(crate::gpui_editor::source::SourceView::new(
                        text,
                        Default::default(),
                    ));
                    let id = editor.session.execution_preferences.breakpoints.all()[1].id;
                    editor.session.execution_preferences.breakpoints.set_adapter_location(
                        id,
                        None,
                        Some("Unresolved line".into()),
                    );
                    editor.breakpoint_menu = Some(super::BreakpointMenu {
                        id,
                        surface: super::BreakpointSurface::Source,
                        anchor: point(px(100.), px(420.)),
                    });
                    cx.notify();
                })?;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                handle.update(cx, |editor, _, cx| {
                    editor.breakpoint_menu = None;
                    editor.show_tab(Tab::Trace);
                    cx.notify();
                })?;
                // The bottom drawer now spans the entire window. Dock the same
                // pane on the right for a genuine compact layout.
                for (narrow, height) in [(true, 300.), (false, 220.), (false, 300.), (true, 220.)] {
                    handle.update(cx, |editor, _, cx| {
                        use crate::gpui_editor::dock::{Pane, Zone};
                        let zone = if narrow { Zone::Right } else { Zone::Bottom };
                        editor.settings.dock.move_pane(Pane::Trace, zone);
                        editor.settings.left = false;
                        editor.settings.right = narrow;
                        editor.settings.bottom = !narrow;
                        editor.settings.right_width = 560.;
                        editor.settings.bottom_height = height;
                        editor.show_tab(Tab::Trace);
                        cx.notify();
                    })?;
                    for _ in 0..2 {
                        window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                    }
                    handle.update(cx, |editor, _, _| -> anyhow::Result<()> {
                        let width = editor.trace_panel_width.get();
                        anyhow::ensure!(
                            width > 0. && (width < 640.) == narrow,
                            "panel width {width}, canvas {:?}, active {:?}, narrow {narrow}",
                            editor.bounds,
                            editor.active_panes
                        );
                        anyhow::ensure!(
                            editor.selected_trace_event().map(|e| e.sequence) == Some(64),
                            "lost selection"
                        );
                        let history = &editor.history_scroll;
                        let saved = &editor.saved_watch_scroll;
                        anyhow::ensure!(
                            editor.data_flow_trace_scroll.max_offset().y > px(200.)
                                && editor.data_flow_breakpoint_scroll.max_offset().y > px(200.),
                            "embedded lists did not overflow"
                        );
                        for scroll in [
                            &editor.data_flow_scroll,
                            &editor.data_flow_trace_scroll,
                            &editor.data_flow_breakpoint_scroll,
                        ] {
                            anyhow::ensure!(
                                scroll.max_offset().y > px(0.),
                                "Data Flow content not scrollable"
                            );
                            scroll.set_offset(point(px(0.), -scroll.max_offset().y));
                        }
                        anyhow::ensure!(
                            saved.max_offset().y > px(200.),
                            "saved watches overflow {:?}",
                            saved.max_offset()
                        );
                        saved.set_offset(point(px(0.), -saved.max_offset().y));
                        for handle in [&history.stack, &history.locals, &history.watches] {
                            anyhow::ensure!(
                                handle.max_offset().y > px(1300.),
                                "80 rows must overflow: {:?}, bounds {:?}",
                                handle.max_offset(),
                                handle.bounds()
                            );
                        }
                        history.reset();
                        history
                            .watches
                            .set_offset(point(px(0.), -history.watches.max_offset().y));
                        Ok(())
                    })??;
                    window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                    let history = &handle.read(cx)?.history_scroll;
                    let saved = &handle.read(cx)?.saved_watch_scroll;
                    let editor = handle.read(cx)?;
                    for scroll in [
                        &editor.data_flow_scroll,
                        &editor.data_flow_trace_scroll,
                        &editor.data_flow_breakpoint_scroll,
                    ] {
                        anyhow::ensure!(
                            scroll.offset().y == -scroll.max_offset().y,
                            "Data Flow final row inaccessible"
                        );
                    }
                    anyhow::ensure!(
                        saved.offset().y == -saved.max_offset().y,
                        "cannot reach last saved watch"
                    );
                    anyhow::ensure!(
                        history.watches.offset().y == -history.watches.max_offset().y
                            && history.locals.offset().y == px(0.)
                            && history.stack.offset().y == px(0.),
                        "watch scroll did not reach the end independently"
                    );
                    for pane in [
                        super::DebugPane::CallStack,
                        super::DebugPane::Breakpoints,
                        super::DebugPane::ExecutionTrace,
                        super::DebugPane::DataFlow,
                    ] {
                        handle.update(cx, |editor, _, cx| {
                            editor.debug_pane = pane;
                            cx.notify();
                        })?;
                        window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                        let editor = handle.read(cx)?;
                        let scroll = match pane {
                            super::DebugPane::CallStack => Some(editor.call_stack_scroll.clone()),
                            super::DebugPane::ExecutionTrace => {
                                Some(editor.execution_trace_scroll.clone())
                            }
                            super::DebugPane::Breakpoints => Some(editor.breakpoint_scroll.clone()),
                            _ => None,
                        };
                        if let Some(scroll) = scroll {
                            let bottom = scroll.max_offset().y;
                            anyhow::ensure!(
                                bottom > px(200.),
                                "{} overflow {bottom:?}",
                                pane.title()
                            );
                            scroll.set_offset(point(px(0.), -bottom));
                            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                            anyhow::ensure!(
                                scroll.offset().y == -bottom,
                                "cannot reach final row of {}",
                                pane.title()
                            );
                            for next in [super::DebugPane::DataFlow, pane] {
                                handle.update(cx, |editor, _, cx| {
                                    editor.debug_pane = next;
                                    cx.notify();
                                })?;
                                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                            }
                            anyhow::ensure!(
                                scroll.offset().y == -bottom,
                                "{} lost scroll position",
                                pane.title()
                            );
                        }
                        let editor = handle.read(cx)?;
                        anyhow::ensure!(
                            editor.selected_debug_stop_sequence == Some(1)
                                && editor.selected_trace_event().map(|e| e.sequence) == Some(64),
                            "selection lost in {}",
                            pane.title()
                        );
                    }
                }
                handle.update(cx, |editor, _, cx| -> anyhow::Result<()> {
                    editor.select_recorded_thread(1, 2);
                    let entry = &editor.session.debug_stop_history[0];
                    anyhow::ensure!(editor.recorded_values(entry).ok_or_else(|| anyhow::anyhow!("Missing recorded state"))?.locals[0].value == "other thread");
                    editor.recorded_frame_selection = Some((1, 2, 2));
                    anyhow::ensure!(editor.recorded_values(entry).is_none() && editor.recorded_stack(entry).thread_id == 2);
                    editor.select_recorded_thread(1, 1);
                    let entry = &editor.session.debug_stop_history[0];
                    anyhow::ensure!(editor.recorded_values(entry) == Some(&entry.snapshot));
                    editor.session.trace_events.clear();
                    editor.session.debug_stop_history.clear();
                    let build = BuildId::fresh();
                    for (sequence, id, amount) in [(1, 7, 10), (2, 8, 100), (3, 7, 30)] {
                        let mut item = event(sequence, 1, TraceEventKind::DebugObjectSnapshot);
                        item.build_id = build;
                        item.sequence = sequence;
                        item.debug_object_id = Some(id);
                        item.debug_object_name = Some("Worker".into());
                        item.debug_object_snapshot = Some(serde_json::json!({
                            "type_name":"Worker", "display":"Worker",
                            "children":[{"name":"amount","value":{"type_name":"i32","display":amount.to_string()}}]
                        }));
                        editor.session.trace_events.push_back(item);
                    }
                    editor.select_debug_object(Some(7));
                    anyhow::ensure!(editor.debug_object_options().len() == 3);
                    for (id, sequence, expected) in [(7, None, "30"), (7, Some(1), "10"), (8, None, "100")] {
                        if let Some(sequence) = sequence {
                            editor.trace_selection_sequence = Some(sequence);
                        } else {
                            editor.select_debug_object(Some(id));
                            anyhow::ensure!(editor.trace_selection_sequence.is_none());
                        }
                        let (entry, state) = editor.selected_instance_state().ok_or_else(|| anyhow::anyhow!("Missing recorded state"))?;
                        anyhow::ensure!(entry.debug_object_id == Some(id));
                        anyhow::ensure!(state.children[0].value.display == expected);
                    }
                    let node = crate::graph::NodeId(12);
                    for (sequence, id) in [(4, 8), (5, 7)] {
                        let mut item = event(sequence, 1, TraceEventKind::NodeEnter);
                        item.sequence = sequence;
                        item.debug_object_id = Some(id);
                        item.node_id = Some(node);
                        editor.session.trace_events.push_back(item);
                    }
                    anyhow::ensure!(editor.last_scoped_node_entry("pkg::work", node).map(|e| e.sequence) == Some(4));
                    editor.select_debug_object(Some(7));
                    anyhow::ensure!(editor.last_scoped_node_entry("pkg::work", node).map(|e| e.sequence) == Some(5));
                    cx.notify();
                    Ok(())
                })??;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                Ok(())
            },
        )
    }

    #[test]
    fn debugger_timestamps_are_formatted_as_utc() {
        assert_eq!(format_utc_millis(0), "1970-01-01 00:00:00.000 UTC");
        assert_eq!(
            format_utc_millis(1_600_000_000_123),
            "2020-09-13 12:26:40.123 UTC"
        );
    }

    #[test]
    fn debug_object_registry_tracks_live_instances_and_clears_destroyed_selection() {
        let mut objects = std::collections::BTreeMap::new();
        let mut object_keys = std::collections::BTreeMap::new();
        let mut selected = Some(7);
        let mut created = event(0, 1, TraceEventKind::DebugObjectCreated);
        created.debug_object_id = Some(7);
        created.debug_object_name = Some("Worker_7".into());
        created.debug_object_key = Some("worker-key-7".into());
        update_debug_object_registry(&mut objects, &mut object_keys, &mut selected, &created);
        assert_eq!(objects.get(&7).map(String::as_str), Some("Worker_7"));
        assert_eq!(
            object_keys.get(&7).map(String::as_str),
            Some("worker-key-7")
        );

        let mut destroyed = event(0, 1, TraceEventKind::DebugObjectDestroyed);
        destroyed.debug_object_id = Some(7);
        destroyed.debug_object_name = Some("Worker_7".into());
        update_debug_object_registry(&mut objects, &mut object_keys, &mut selected, &destroyed);
        assert!(!objects.contains_key(&7));
        assert!(!object_keys.contains_key(&7));
        assert_eq!(selected, None);

        objects.insert(8, "Fallback_8".into());
        selected = Some(8);
        clear_debug_object_registry(&mut objects, &mut object_keys, &mut selected);
        assert!(objects.is_empty());
        assert!(object_keys.is_empty());
        assert_eq!(selected, None);
    }

    #[test]
    fn trace_watch_parser_exposes_custom_struct_and_nested_compound_values() {
        let tree = parse_trace_debug_node(
            "Local { value: 40, nested: Some([1, 2]), text: \"a, {value}\", delimiter: ',' }",
            0,
        );

        assert_eq!(tree.display, "Local");
        assert_eq!(tree.children.len(), 4);
        assert_eq!(tree.children[0].0, "value");
        assert_eq!(tree.children[0].1.display, "40");
        assert_eq!(tree.children[1].0, "nested");
        assert_eq!(tree.children[1].1.display, "Some");
        assert_eq!(tree.children[1].1.children[0].1.display, "[2 items]");
        assert_eq!(tree.children[1].1.children[0].1.children[1].1.display, "2");
        assert_eq!(tree.children[2].0, "text");
        assert_eq!(tree.children[2].1.display, "\"a, {value}\"");
        assert!(tree.children[2].1.children.is_empty());
        assert_eq!(tree.children[3].0, "delimiter");
        assert_eq!(tree.children[3].1.display, "','");
    }

    #[test]
    fn trace_watch_parser_keeps_tuple_and_sequence_indices() {
        let tree = parse_trace_debug_node("(Some(3), [4, 5])", 0);

        assert_eq!(tree.display, "(2 values)");
        assert_eq!(tree.children[0].0, "0");
        assert_eq!(tree.children[0].1.display, "Some");
        assert_eq!(tree.children[0].1.children[0].1.display, "3");
        assert_eq!(tree.children[1].0, "1");
        assert_eq!(tree.children[1].1.display, "[2 items]");
    }

    #[test]
    fn task_and_await_filters_preserve_gaps_and_match_both_ids() {
        let node_event = event(7, 41, TraceEventKind::NodeEnter);
        let resume_event = event(7, 41, TraceEventKind::AwaitResume);
        let other_task = event(7, 42, TraceEventKind::AwaitResume);
        let gap = event(
            0,
            0,
            TraceEventKind::Gap {
                first_sequence: 8,
                last_sequence: 9,
                dropped: 2,
            },
        );

        assert!(!trace_event_matches(
            &node_event,
            Some(7),
            Some(41),
            None,
            true
        ));
        assert!(trace_event_matches(
            &resume_event,
            Some(7),
            Some(41),
            None,
            true
        ));
        assert!(!trace_event_matches(
            &other_task,
            Some(7),
            Some(41),
            None,
            true
        ));
        assert!(trace_event_matches(&gap, Some(7), Some(41), Some(99), true));
        assert!(trace_event_matches(
            &node_event,
            Some(7),
            Some(41),
            None,
            false
        ));

        let mut selected_object = event(7, 41, TraceEventKind::NodeEnter);
        selected_object.debug_object_id = Some(42);
        assert!(trace_event_matches(
            &selected_object,
            Some(7),
            Some(41),
            Some(42),
            false
        ));
        assert!(!trace_event_matches(
            &selected_object,
            Some(7),
            Some(41),
            Some(99),
            false
        ));
    }

    #[test]
    fn stop_history_shows_captured_watch_values_and_omits_errors() {
        let watches = vec![
            DebugWatchValue {
                id: 1,
                name: "Subtract · Result".into(),
                expression: "result".into(),
                last_executed_value: Some("90".into()),
                value: "90".into(),
                type_name: Some("i32".into()),
                variables_reference: None,
                children: None,
                expanded: false,
                error: None,
            },
            DebugWatchValue {
                id: 2,
                name: "not in this frame".into(),
                expression: "missing".into(),
                last_executed_value: None,
                value: String::new(),
                type_name: None,
                variables_reference: None,
                children: None,
                expanded: false,
                error: Some("out of scope".into()),
            },
        ];

        assert_eq!(
            debug_watch_summary(&watches).as_deref(),
            Some("Subtract · Result = 90")
        );
        assert_eq!(debug_watch_summary(&[]), None);
    }

    #[test]
    fn branch_decisions_select_only_the_taken_flow_pin() {
        use crate::graph::Kind;
        for kind in [
            Kind::Branch,
            Kind::RustIf,
            Kind::RustElseIf,
            Kind::RustLoop,
            Kind::RustLetElse,
        ] {
            assert_eq!(super::branch_output(kind, "true"), Some(0));
            assert_eq!(super::branch_output(kind, "false"), Some(1));
            assert_eq!(super::branch_output(kind, "arm:0"), None);
        }
        assert_eq!(
            super::branch_output(Kind::RustMatch(false), "arm:0"),
            Some(1)
        );
        assert_eq!(
            super::branch_output(Kind::RustMatch(true), "arm:2"),
            Some(3)
        );
        assert_eq!(super::branch_output(Kind::RustMatch(true), "false"), None);
    }

    #[test]
    fn identical_output_names_keep_their_own_values_and_execution_state() {
        use super::{
            MissingCapture, NodeId, TraceMap, TraceWatch, trace_watch_rows,
            watch_event_at_selection,
        };
        let mut first = event(
            7,
            41,
            TraceEventKind::Watch {
                name: "Result".into(),
                value: "17".into(),
                redacted: false,
                snapshot: None,
            },
        );
        first.node_id = Some(NodeId(9));
        let mut second = first.clone();
        second.node_id = Some(NodeId(11));
        second.sequence = 2;
        if let TraceEventKind::Watch { value, .. } = &mut second.kind {
            *value = "28".into();
        }
        let mut map = TraceMap::new();
        map.build_id = first.build_id;
        let aliases = [9, 11].map(|node| TraceWatch {
            function_id: first.function_id.clone(),
            node_id: NodeId(node),
            name: "Result".into(),
            expression: "calculate()".into(),
            trace_only: true,
            output: true,
            type_name: None,
        });
        let events = VecDeque::from([first.clone(), second.clone()]);
        let read = |map: &TraceMap, at: &TraceEvent| {
            trace_watch_rows(&events, Some(map), &aliases, Some(at), |e| {
                watch_event_at_selection(e, at)
            })
            .into_iter()
            .map(|row| (row.name, row.value))
            .collect::<std::collections::BTreeMap<_, _>>()
        };
        map.watches.push(aliases[0].clone());
        assert_eq!(
            read(&map, &first)["#11 · Result"],
            MissingCapture::NotInstrumented.label()
        );
        map.watches.push(aliases[1].clone());
        assert_eq!(
            read(&map, &first)["#11 · Result"],
            MissingCapture::NotExecuted.label()
        );
        let rows = read(&map, &second);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows["#9 · Result"], "17");
        assert_eq!(rows["#11 · Result"], "28");
    }

    #[test]
    fn pin_history_distinguishes_pending_missing_and_interrupted_values() {
        use super::{MissingCapture, NodeId, trace_watch_snapshot_with_aliases};
        let mut at = event(7, 41, TraceEventKind::FunctionEnter);
        at.node_id = Some(NodeId(9));
        let watch = crate::project::tracing::TraceWatch {
            function_id: at.function_id.clone(),
            node_id: NodeId(9),
            name: "Result".into(),
            expression: "calculate()".into(),
            trace_only: true,
            output: true,
            type_name: None,
        };
        let mut events = VecDeque::new();
        let mut append = |kind, expected: &str| {
            at.sequence += 1;
            at.kind = kind;
            events.push_back(at.clone());
            let values =
                trace_watch_snapshot_with_aliases(&events, &at, std::slice::from_ref(&watch));
            assert_eq!(values[0].1, expected);
        };
        append(
            TraceEventKind::FunctionEnter,
            MissingCapture::NotExecuted.label(),
        );
        append(TraceEventKind::NodeEnter, MissingCapture::Entered.label());
        append(
            TraceEventKind::NodeExit {
                duration_micros: None,
            },
            MissingCapture::Unavailable.label(),
        );
        append(
            TraceEventKind::Watch {
                name: "Result".into(),
                value: "42".into(),
                redacted: false,
                snapshot: None,
            },
            "42",
        );
        append(TraceEventKind::NodeEnter, "42");
        append(
            TraceEventKind::Gap {
                first_sequence: 7,
                last_sequence: 9,
                dropped: 3,
            },
            MissingCapture::Gap.label(),
        );
        append(
            TraceEventKind::Watch {
                name: "Result".into(),
                value: "hidden".into(),
                redacted: true,
                snapshot: None,
            },
            "[redacted]",
        );
        let earlier = trace_watch_snapshot_with_aliases(&events, &events[4], &[watch]);
        assert_eq!(earlier[0].1, "42");
    }

    #[test]
    fn watch_selection_excludes_other_tasks_objects_and_future_values() {
        let mut selected = event(7, 41, TraceEventKind::NodeEnter);
        selected.sequence = 5;
        selected.debug_object_id = Some(10);
        let mut value = selected.clone();
        value.sequence = 1;
        value.kind = TraceEventKind::Watch {
            name: "amount".into(),
            value: "10".into(),
            redacted: false,
            snapshot: None,
        };
        let mut wrong_task = value.clone();
        wrong_task.task_id = 42;
        let mut wrong_object = value.clone();
        wrong_object.debug_object_id = Some(11);
        let mut future = value.clone();
        future.sequence = 6;
        let events = VecDeque::from([wrong_task, wrong_object, future]);
        assert!(trace_watch_snapshot(&events, &selected).is_empty());
        assert_eq!(
            trace_watch_snapshot(&VecDeque::from([value]), &selected).len(),
            1
        );
    }

    #[test]
    fn trace_watch_history_restores_values_at_selected_event() {
        let mut initial = event(
            7,
            41,
            TraceEventKind::Watch {
                name: "amount".into(),
                value: "10".into(),
                redacted: false,
                snapshot: None,
            },
        );
        initial.sequence = 1;
        let mut selected = event(7, 41, TraceEventKind::NodeEnter);
        selected.node_id = Some(crate::graph::NodeId(9));
        selected.sequence = 2;
        selected.build_id = initial.build_id;
        let mut other_call = event(
            8,
            41,
            TraceEventKind::Watch {
                name: "amount".into(),
                value: "999".into(),
                redacted: false,
                snapshot: None,
            },
        );
        other_call.sequence = 2;
        other_call.build_id = initial.build_id;
        let mut updated = event(
            7,
            41,
            TraceEventKind::Watch {
                name: "amount".into(),
                value: "20".into(),
                redacted: false,
                snapshot: None,
            },
        );
        updated.sequence = 3;
        updated.build_id = initial.build_id;
        let mut later = event(
            7,
            41,
            TraceEventKind::NodeExit {
                duration_micros: None,
            },
        );
        later.sequence = 4;
        later.node_id = selected.node_id;
        later.build_id = initial.build_id;
        let events = VecDeque::from([initial, selected.clone(), other_call, updated, later]);

        assert_eq!(
            trace_watch_snapshot(&events, &selected),
            vec![("amount".into(), "10".into(), false, None)]
        );
        let (exit, duration) = super::node_timings(events.iter())[&selected.sequence];
        assert_eq!(duration, None);
        let Some(later) = events
            .iter()
            .find(|event| event.sequence == exit) else { panic!("Missing paired exit") };
        assert_eq!(
            trace_watch_snapshot(&events, later),
            vec![("amount".into(), "20".into(), false, None)]
        );
    }
}
