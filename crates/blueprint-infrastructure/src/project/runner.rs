use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::OsString,
    fs::{self, File, OpenOptions, TryLockError},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{
        Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

use super::{
    Problem, Severity, cargo_command,
    dap::Client as DapClient,
    diagnostics::CargoMessage,
    hide_console,
    tracing::{BuildId, TraceEvent, TraceEventKind, TraceFunction, TraceMap},
    artifacts::write_project,
};
use crate::dependencies::CargoSetup;
use blueprint_application::project::runner::*;

#[cfg(windows)]
#[path = "interactive_console.rs"]
mod interactive_console;

type RunInput = Receiver<Vec<u8>>;

fn trace_path_identity(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

const TRACE_EVENT_BUFFER_LIMIT: usize = 512;
// A recursive call or another task can update the same binding between stops.
type TraceWatchValues = BTreeMap<(u64, u64), BTreeMap<(String, String), String>>;

#[derive(Clone)]
struct RuntimeGraphStop {
    function_id: String,
    node_id: crate::graph::NodeId,
    breakpoint_ids: Vec<u64>,
    call_id: u64,
    task_id: u64,
    gate_id: u64,
}

#[derive(Default)]
struct TraceCallStacks {
    active_nodes: BTreeMap<(u64, u64), Vec<crate::graph::NodeId>>,
    by_task: BTreeMap<u64, Vec<(u64, String)>>,
    debug_object_by_call: BTreeMap<u64, u64>,
}

impl TraceCallStacks {
    // DAP may report the enclosing loop or a return address for a caller.
    // Walk outward from the confirmed invocation, preserving recursive order.
    fn locate_callers(&self, stop: &mut DebugSnapshot, map: &TraceMap) {
        let Some((task, call)) = stop.runtime_task_id.zip(stop.runtime_call_id) else {
            return;
        };
        let Some(stack) = self.by_task.get(&task) else {
            return;
        };
        let Some(mut cursor) = stack.iter().rposition(|(id, _)| *id == call) else {
            return;
        };
        let Some(selected) = stop
            .frames
            .iter()
            .position(|f| f.id == stop.selected_frame_id)
        else {
            return;
        };
        if !trace_function_for_frame(&stop.frames[selected], map)
            .is_some_and(|f| f.id == stack[cursor].1)
        {
            return;
        }
        let mut sources = BTreeMap::new();
        for frame in &mut stop.frames[selected + 1..] {
            if cursor == 0 {
                break;
            }
            let Some(function) = trace_function_for_frame(frame, map) else {
                continue;
            };
            let (caller, name) = &stack[cursor - 1];
            if *name != function.id {
                continue;
            }
            cursor -= 1;
            let Some(id) = self
                .active_nodes
                .get(&(task, *caller))
                .and_then(|nodes| nodes.last())
            else {
                continue;
            };
            let Some(node) = function.nodes.iter().find(|node| node.id == *id) else {
                continue;
            };
            let source = sources
                .entry(&function.source_path)
                .or_insert_with(|| fs::read_to_string(&function.source_path).ok());
            if let Some(source) = source {
                frame.line = Some(source_line_for_offset(source, node.source_range.start));
            }
        }
    }

    fn locate_pause(&self, stop: &mut DebugSnapshot, map: &TraceMap) {
        let Some(key) = stop.runtime_task_id.zip(stop.runtime_call_id) else {
            return;
        };
        let Some(id) = self.active_nodes.get(&key).and_then(|nodes| nodes.last()) else {
            return;
        };
        let Some(frame) = stop
            .frames
            .iter_mut()
            .find(|frame| frame.id == stop.selected_frame_id)
        else {
            return;
        };
        let Some(function) = trace_function_for_frame(frame, map) else {
            return;
        };
        let Some(node) = function.nodes.iter().find(|node| node.id == *id) else {
            return;
        };
        stop.executed_node = Some((function.id.clone(), *id));
        if let Ok(source) = fs::read_to_string(&function.source_path) {
            frame.line = Some(source_line_for_offset(&source, node.source_range.start));
        }
    }

    fn record(&mut self, event: &TraceEvent) {
        if event.call_id > 0
            && let Some(object_id) = event.debug_object_id
        {
            self.debug_object_by_call.insert(event.call_id, object_id);
        }
        match &event.kind {
            TraceEventKind::NodeEnter => {
                if let Some(id) = event.node_id {
                    self.active_nodes
                        .entry((event.task_id, event.call_id))
                        .or_default()
                        .push(id);
                }
            }
            TraceEventKind::NodeExit { .. } => {
                if let Some(nodes) = self.active_nodes.get_mut(&(event.task_id, event.call_id))
                    && let Some(index) = nodes.iter().rposition(|id| Some(*id) == event.node_id)
                {
                    nodes.truncate(index);
                }
            }
            TraceEventKind::Gap { .. } => self.active_nodes.clear(),
            TraceEventKind::FunctionEnter => self
                .by_task
                .entry(event.task_id)
                .or_default()
                .push((event.call_id, event.function_id.clone())),
            TraceEventKind::FunctionExit => {
                self.active_nodes.remove(&(event.task_id, event.call_id));
                self.debug_object_by_call.remove(&event.call_id);
                let remove_task = if let Some(stack) = self.by_task.get_mut(&event.task_id) {
                    if let Some(index) = stack
                        .iter()
                        .rposition(|(call_id, _)| *call_id == event.call_id)
                    {
                        stack.remove(index);
                    }
                    stack.is_empty()
                } else {
                    false
                };
                if remove_task {
                    self.by_task.remove(&event.task_id);
                }
            }
            _ => {}
        }
    }
}

struct StepOutOrigin {
    function: String,
    node: Option<crate::graph::NodeId>,
    thread: i64,
    frame_count: usize,
    call: Option<u64>,
    task: Option<u64>,
    source_ids: Vec<u64>,
    attempts: u8,
}

impl StepOutOrigin {
    fn observe_trace(&mut self, events: &[TraceEvent]) {
        if events.iter().any(|event| {
            matches!(event.kind, TraceEventKind::Gap { .. })
                || (Some(event.call_id) == self.call
                    && Some(event.task_id) == self.task
                    && event.function_id == self.function
                    && match event.kind {
                        TraceEventKind::NodeEnter => event.node_id != self.node,
                        TraceEventKind::NodeExit { .. } | TraceEventKind::FunctionExit => true,
                        _ => false,
                    })
        }) {
            self.source_ids.clear();
        }
    }

    fn same_invocation(&self, stop: &DebugSnapshot) -> bool {
        self.thread == stop.thread_id
            && self.frame_count == stop.frames.len()
            && self.call == stop.runtime_call_id
            && self.task == stop.runtime_task_id
    }

    fn repeated_source_hit(&self, stop: &DebugSnapshot, ids: &[u64]) -> bool {
        stop.reason == "breakpoint"
            && self.call.is_some()
            && self.same_invocation(stop)
            && !ids.is_empty()
            && ids.iter().all(|id| self.source_ids.contains(id))
    }
}

fn should_skip_object_scoped_breakpoint(
    reason: &str,
    hit_breakpoints: &[u64],
    is_runtime_graph_stop: bool,
    snapshot: &DebugSnapshot,
    call_stacks: &TraceCallStacks,
    trace_events_path: Option<&Path>,
) -> bool {
    if reason != "breakpoint" || hit_breakpoints.is_empty() || is_runtime_graph_stop {
        return false;
    }
    let Some(selected_object) = trace_events_path
        .map(|path| path.with_extension("debug-object-filter"))
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
    else {
        return false;
    };
    snapshot
        .runtime_call_id
        .and_then(|call_id| call_stacks.debug_object_by_call.get(&call_id))
        .is_none_or(|object_id| *object_id != selected_object)
}

pub fn run(code: String, setup: CargoSetup, ctx: impl super::WakeUi) -> Result<RunJob> {
    spawn(None, ctx, move |reporter, cancel| {
        execute(&code, &setup, None, reporter, cancel)
    })
}

pub fn run_traced(
    code: String,
    setup: CargoSetup,
    trace_map: TraceMap,
    ctx: impl super::WakeUi,
) -> Result<RunJob> {
    spawn(Some(trace_map.clone()), ctx, move |reporter, cancel| {
        execute(&code, &setup, Some(trace_map), reporter, cancel)
    })
}

pub fn run_cargo(
    command: Command,
    root: PathBuf,
    isolated_targets: Option<PathBuf>,
    ctx: impl super::WakeUi,
) -> Result<RunJob> {
    cargo_job(command, root, false, isolated_targets, None, false, ctx)
}

pub fn run_cargo_interactive(
    command: Command,
    root: PathBuf,
    isolated_targets: Option<PathBuf>,
    ctx: impl super::WakeUi,
) -> Result<RunJob> {
    cargo_job(command, root, false, isolated_targets, None, true, ctx)
}

pub fn run_cargo_traced(
    mut command: Command,
    root: PathBuf,
    trace_targets: PathBuf,
    trace_map: TraceMap,
    ctx: impl super::WakeUi,
) -> Result<RunJob> {
    let wrapper = trace_wrapper_executable();
    if let Some(wrapper) = wrapper {
        command
            .env("RUSTC_WORKSPACE_WRAPPER", wrapper)
            .env("RUST_BLUEPRINT_TRACE_WRAPPER", "1");
    }
    cargo_job(
        command,
        root,
        false,
        Some(trace_targets),
        Some(trace_map),
        false,
        ctx,
    )
}

fn trace_wrapper_executable() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RUST_BLUEPRINT_TRACE_WRAPPER_EXECUTABLE") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    std::env::current_exe().ok().filter(|wrapper| {
        wrapper
            .file_stem()
            .is_some_and(|name| name == "rust-blueprint")
    })
}

pub fn debug_cargo(
    command: Command,
    root: PathBuf,
    target_name: DebugTarget,
    adapter: PathBuf,
    breakpoints: Vec<DebugBreakpoint>,
    trace_map: TraceMap,
    ctx: impl super::WakeUi,
) -> Result<RunJob> {
    let (controls, commands) = mpsc::channel();
    let progress = DebugProgress::default();
    let queue = DebugQueue { commands, next: None, progress: progress.clone() };
    let mut job = spawn(Some(trace_map.clone()), ctx, move |reporter, cancel| {
        execute_debug_cargo(
            command,
            &root,
            &target_name,
            &adapter,
            &breakpoints,
            &trace_map,
            reporter,
            cancel,
            queue,
        )
    })?;
    job.debug_controls = Some(controls);
    job.debug_progress = progress;
    Ok(job)
}



pub fn check_cargo(command: Command, root: PathBuf, ctx: impl super::WakeUi) -> Result<RunJob> {
    cargo_job(command, root, true, None, None, false, ctx)
}

fn cargo_job(
    mut command: Command,
    root: PathBuf,
    checking: bool,
    isolated_targets: Option<PathBuf>,
    trace_map: Option<TraceMap>,
    interactive: bool,
    ctx: impl super::WakeUi,
) -> Result<RunJob> {
    // Probe the actual build volume. Respect explicit Cargo overrides and avoid
    // disabling incremental builds on volumes which support hard links.
    if isolated_targets.is_none()
        && std::env::var_os("CARGO_INCREMENTAL").is_none()
        && !command.get_envs().any(|(k, _)| k == "CARGO_INCREMENTAL")
    {
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map_or_else(|| root.join("target"), |dir| root.join(dir));
        let dir = if target.is_dir() { &target } else { &root };
        if let Ok(probe) = tempfile::tempdir_in(dir)
            && std::fs::write(probe.path().join("a"), []).is_ok()
            && std::fs::hard_link(probe.path().join("a"), probe.path().join("b")).is_err()
        {
            command.env("CARGO_INCREMENTAL", "0");
        }
    }
    let testing = command
        .get_args()
        .next()
        .is_some_and(|argument| argument == std::ffi::OsStr::new("test"));
    anyhow::ensure!(
        !checking || trace_map.is_none(),
        "Workspace checks cannot start in trace mode"
    );
    let graceful_stop = !checking && supports_graceful_stop(&root);
    if !checking
        && !command
            .get_args()
            .take_while(|argument| *argument != std::ffi::OsStr::new("--"))
            .any(|argument| argument == std::ffi::OsStr::new("--message-format=json"))
    {
        insert_command_args_before_separator(
            &mut command,
            &[OsString::from("--message-format=json")],
        );
    }
    let enable_input = cfg!(windows)
        && interactive
        && !checking
        && !graceful_stop
        && command.get_args().next().is_some_and(|arg| arg == "run");
    let job = spawn_with_input(
        trace_map.clone(),
        ctx,
        enable_input,
        move |reporter, cancel, input| {
            let isolated = isolated_targets
                .as_deref()
                .map(|root| {
                    reserve_target(root, &std::env::current_exe()?).with_context(|| {
                        format!(
                            "Could not reserve an isolated Cargo target in {}",
                            root.display()
                        )
                    })
                })
                .transpose()?;
            if let Some((target, _)) = &isolated {
                insert_command_args_before_separator(
                    &mut command,
                    &[
                        OsString::from("--target-dir"),
                        target.as_os_str().to_owned(),
                    ],
                );
                command.env("CARGO_BUILD_BUILD_DIR", target);
                reporter.send(RunEvent::Output(format!(
                    "Using isolated Cargo target: {}\n",
                    target.display()
                )));
            }
            let dir = tempfile::tempdir()?;
            let events_path = trace_map
                .as_ref()
                .map(|_| dir.path().join("trace-events.jsonl"));
            if let (Some(trace_map), Some(events_path)) = (&trace_map, &events_path) {
                let path = write_trace_map(dir.path(), trace_map)?;
                File::create(events_path)?;
                set_trace_environment(&mut command, trace_map, &path, events_path);
                reporter.send(RunEvent::Output(format!(
                    "Tracing build {}\n",
                    trace_map.build_id
                )));
            }
            reporter.send(RunEvent::Output(format_cargo_command(&command, &root)));
            #[cfg(windows)]
            if let Some(input) = input {
                return interactive_console::run_cargo(&command, input, reporter, cancel, &root)
                    .context("Could not run Cargo in the interactive console");
            }
            #[cfg(not(windows))]
            let _ = input;
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                command.process_group(0);
            }
            let result = monitored(
                &mut command,
                &dir.path().join("cargo.log"),
                reporter,
                cancel,
                true,
                graceful_stop,
                Some(DiagnosticSource {
                    root: &root,
                    generated: None,
                }),
                events_path.as_deref(),
            )
            .context("Could not run Cargo project")?;
            let MonitoredResult { status, build } = result;
            Ok(match status {
                Some(status) if testing => build.tests.status(
                    status,
                    build.has_error || build.finished == Some(false) && !build.tests.result_seen,
                ),
                Some(status) if checking && status.success() => CHECK_PASSED.into(),
                Some(status) if checking => format!("Workspace check failed ({status})"),
                Some(status) => format!("Cargo exited with {status}"),
                None => "Stopped".into(),
            })
        },
    )?;
    Ok(job)
}

fn format_cargo_command(command: &Command, root: &Path) -> String {
    let quote = |value: &std::ffi::OsStr| {
        serde_json::to_string(&value.to_string_lossy())
            .unwrap_or_else(|_| format!("{:?}", value.to_string_lossy()))
    };
    let mut command_line = vec![quote(command.get_program())];
    command_line.extend(command.get_args().map(quote));
    format!(
        "Cargo command: {}\nWorking directory: {}\n",
        command_line.join(" "),
        command.get_current_dir().unwrap_or(root).display()
    )
}

fn insert_command_args_before_separator(command: &mut Command, inserted: &[OsString]) {
    let program = command.get_program().to_owned();
    let arguments: Vec<_> = command.get_args().map(OsString::from).collect();
    let separator = arguments.iter().position(|argument| argument == "--");
    let split = separator.unwrap_or(arguments.len());
    let current_dir = command.get_current_dir().map(std::path::Path::to_owned);
    let environment: Vec<_> = command
        .get_envs()
        .map(|(key, value)| (OsString::from(key), value.map(OsString::from)))
        .collect();

    let mut rebuilt = Command::new(program);
    rebuilt.args(&arguments[..split]).args(inserted);
    if let Some(separator) = separator {
        rebuilt.arg("--").args(&arguments[separator + 1..]);
    }
    if let Some(current_dir) = current_dir {
        rebuilt.current_dir(current_dir);
    }
    for (key, value) in environment {
        if let Some(value) = value {
            rebuilt.env(key, value);
        } else {
            rebuilt.env_remove(key);
        }
    }
    hide_console(&mut rebuilt);
    *command = rebuilt;
}

fn reserve_target(root: &Path, host: &Path) -> Result<(PathBuf, File)> {
    fs::create_dir_all(root)?;
    let host = host.canonicalize()?;
    let root = root.canonicalize()?;
    for index in 0..=u32::MAX {
        let path = root.join(index.to_string());
        // A copy of the IDE launched from this slot can also run the same workspace.
        if host.starts_with(&path) {
            continue;
        }
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(format!("{index}.lock")))?;
        match lock.try_lock() {
            Ok(()) => return Ok((path, lock)),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    anyhow::bail!("No isolated Cargo target is available")
}

fn spawn(
    trace_map: Option<TraceMap>,
    ctx: impl super::WakeUi,
    execute: impl FnOnce(&Reporter, &Receiver<()>) -> Result<String> + Send + 'static,
) -> Result<RunJob> {
    spawn_with_input(trace_map, ctx, false, move |reporter, cancel, _| {
        execute(reporter, cancel)
    })
}

fn spawn_with_input(
    trace_map: Option<TraceMap>,
    ctx: impl super::WakeUi,
    interactive: bool,
    execute: impl FnOnce(&Reporter, &Receiver<()>, Option<RunInput>) -> Result<String> + Send + 'static,
) -> Result<RunJob> {
    let (tx, events) = mpsc::channel();
    let (input, keys) = if interactive {
        let (send, receive) = mpsc::sync_channel(64);
        (Some(send), Some(receive))
    } else {
        (None, None)
    };
    let (trace_tx, trace_events) = mpsc::sync_channel(TRACE_EVENT_BUFFER_LIMIT);
    let (stop, cancel) = mpsc::channel();
    let trace_build_id = trace_map.as_ref().map(|trace| trace.build_id);
    let worker = thread::Builder::new()
        .name("blueprint-run".into())
        .spawn(move || {
            let reporter = Reporter {
                tx,
                trace_tx,
                trace_build_id,
                dropped_trace: Mutex::new(None),
                ctx: Box::new(ctx),
            };
            let outcome = execute(&reporter, &cancel, keys);
            reporter.flush_trace_gap();
            reporter.send(RunEvent::Finished(outcome));
        })?;
    Ok(RunJob {
        events,
        trace_events,
        trace_map,
        debug_controls: None,
        debug_progress: Default::default(),
        input,
        stop: Some(stop),
        worker: Some(worker),
    })
}

struct Reporter {
    tx: Sender<RunEvent>,
    trace_tx: SyncSender<TraceEvent>,
    trace_build_id: Option<BuildId>,
    dropped_trace: Mutex<Option<(u64, u64, u64)>>,
    ctx: Box<dyn super::WakeUi>,
}

impl Reporter {
    fn send(&self, event: RunEvent) {
        if self.tx.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }

    fn trace(&self, event: TraceEvent) {
        let Ok(mut dropped) = self.dropped_trace.lock() else {
            return;
        };
        if let Some((first, last, count)) = *dropped {
            let Some(build_id) = self.trace_build_id else {
                *dropped = None;
                return;
            };
            let gap = TraceEvent {
                build_id,
                sequence: last,
                function_id: String::new(),
                node_id: None,
                call_id: 0,
                task_id: 0,
                debug_object_id: None,
                debug_object_name: None,
                debug_object_key: None,
                debug_object_snapshot: None,
                kind: TraceEventKind::Gap {
                    first_sequence: first,
                    last_sequence: last,
                    dropped: count,
                },
            };
            match self.trace_tx.try_send(gap) {
                Ok(()) => {
                    *dropped = None;
                    self.ctx.request_repaint();
                }
                Err(TrySendError::Full(_)) => {
                    record_drop(&mut dropped, event.sequence);
                    return;
                }
                Err(TrySendError::Disconnected(_)) => return,
            }
        }
        match self.trace_tx.try_send(event) {
            Ok(()) => self.ctx.request_repaint(),
            Err(TrySendError::Full(event)) => record_drop(&mut dropped, event.sequence),
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    fn flush_trace_gap(&self) {
        let Ok(mut dropped) = self.dropped_trace.lock() else {
            return;
        };
        let Some((first, last, count)) = dropped.take() else {
            return;
        };
        let Some(build_id) = self.trace_build_id else {
            return;
        };
        let gap = TraceEvent {
            build_id,
            sequence: last,
            function_id: String::new(),
            node_id: None,
            call_id: 0,
            task_id: 0,
            debug_object_id: None,
            debug_object_name: None,
            debug_object_key: None,
            debug_object_snapshot: None,
            kind: TraceEventKind::Gap {
                first_sequence: first,
                last_sequence: last,
                dropped: count,
            },
        };
        match self.trace_tx.try_send(gap) {
            Ok(()) => self.ctx.request_repaint(),
            Err(TrySendError::Full(_)) => self.send(RunEvent::Output(format!(
                "Trace gap · dropped {count} events (sequence {first}–{last}); event buffer was full.\n"
            ))),
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    fn cargo_line(&self, line: &[u8], source: &DiagnosticSource<'_>, build: &mut BuildDiagnostics) {
        build.tests.observe_line(&String::from_utf8_lossy(line));
        if build.finished.is_some() {
            self.send(RunEvent::Output(String::from_utf8_lossy(line).into_owned()));
            return;
        }
        match serde_json::from_slice::<CargoMessage>(line) {
            Ok(CargoMessage::CompilerMessage {
                message,
                manifest_path,
            }) => {
                let (problem, rendered) =
                    message.into_problem(&crate::storage::Disk, source.root, manifest_path.as_deref(), source.generated);
                if let Some(problem) = problem {
                    build.has_error |= problem.severity == Severity::Error;
                    self.send(RunEvent::Problem(Box::new(problem)));
                }
                self.send(RunEvent::Output(rendered));
            }
            Ok(CargoMessage::BuildFinished { success }) => build.finished = Some(success),
            Ok(CargoMessage::CompilerArtifact | CargoMessage::BuildScriptExecuted) => {}
            Err(_) => self.send(RunEvent::Output(String::from_utf8_lossy(line).into_owned())),
        }
    }
}

fn execute(
    code: &str,
    setup: &CargoSetup,
    trace_map: Option<TraceMap>,
    output: &Reporter,
    stop: &Receiver<()>,
) -> Result<String> {
    let dir = tempfile::tempdir()?;
    let traced_code = trace_map
        .as_ref()
        .map(|trace| super::tracing::instrument_code(code, trace, trace_path_identity))
        .transpose()?;
    write_project(traced_code.as_deref().unwrap_or(code), dir.path(), setup)?;
    let trace_path = trace_map
        .as_ref()
        .map(|trace| write_trace_map(dir.path(), trace))
        .transpose()?;
    let events_path = trace_map
        .as_ref()
        .map(|_| dir.path().join("trace-events.jsonl"));
    if let Some(path) = &events_path {
        File::create(path)?;
    }
    let mut cargo = cargo_command(dir.path());
    cargo.args([
        "build",
        "--quiet",
        "--target-dir",
        "target",
        "--message-format=json",
        "--color",
        "never",
    ]);
    if setup.dependencies.is_empty() {
        cargo.arg("--offline");
    }
    if setup.cargo_lock.is_some() {
        cargo.arg("--locked");
    }
    if let (Some(trace), Some(path), Some(events)) = (&trace_map, &trace_path, &events_path) {
        set_trace_environment(&mut cargo, trace, path, events);
        output.send(RunEvent::Output(format!(
            "Tracing build {}\n",
            trace.build_id
        )));
    }
    let main = dir.path().join("src/main.rs");
    let Some(status) = monitored(
        &mut cargo,
        &dir.path().join("build.log"),
        output,
        stop,
        false,
        false,
        Some(DiagnosticSource {
            root: dir.path(),
            generated: Some(&main),
        }),
        events_path.as_deref(),
    )
    .context("Could not build Rust project")?
    .status
    else {
        return Ok("Stopped".into());
    };
    if !status.success() {
        return Ok(format!("Build failed with {status}"));
    }

    let exe = executable(&dir.path().join("target"))?;
    let mut command = Command::new(exe);
    command.current_dir(dir.path());
    if let (Some(trace), Some(path), Some(events)) = (&trace_map, &trace_path, &events_path) {
        set_trace_environment(&mut command, trace, path, events);
    }
    hide_console(&mut command);
    Ok(
        match monitored(
            &mut command,
            &dir.path().join("program.log"),
            output,
            stop,
            false,
            code.contains("RUST_BLUEPRINT_STOP"),
            None,
            events_path.as_deref(),
        )?
        .status
        {
            Some(status) => format!("Process exited with {status}"),
            None => "Stopped".into(),
        },
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "Debug session state is borrowed separately across adapter callbacks"
)]
fn execute_debug_cargo(
    mut command: Command,
    root: &Path,
    target_name: &DebugTarget,
    adapter: &Path,
    breakpoints: &[DebugBreakpoint],
    trace_map: &TraceMap,
    output: &Reporter,
    stop: &Receiver<()>,
    mut controls: DebugQueue,
) -> Result<String> {
    let cwd = command.get_current_dir().unwrap_or(root).to_owned();
    let dir = tempfile::tempdir()?;
    let build_log = dir.path().join("debug-build.log");
    let started = Instant::now();
    // Dependency reuse is opt-in until measured on larger workspaces. Hold the
    // slot lock through shutdown, including when the editor debugs itself.
    let cache = target_name
        .cache_root
        .as_ref()
        .filter(|_| {
            std::env::var_os("RUST_BLUEPRINT_DEBUG_CACHE").as_deref()
                == Some(std::ffi::OsStr::new("1"))
        })
        .map(|base| reserve_target(base, &std::env::current_exe()?))
        .transpose()?;
    let target_dir = cache
        .as_ref()
        .map_or_else(|| dir.path().join("target"), |(path, _)| path.clone());
    command.arg("--target-dir").arg(target_dir);
    let mut trace_events_path = None;
    let mut debuggee_environment = serde_json::Map::new();
    let trace_wrapper = trace_wrapper_executable();
    if let Some(wrapper) = trace_wrapper {
        let trace_map_path = write_trace_map(dir.path(), trace_map)?;
        let events_path = dir.path().join("debug-trace-events.jsonl");
        File::create(&events_path)?;
        update_runtime_graph_breakpoints(
            Some(&events_path),
            breakpoints,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )?;
        fs::write(events_path.with_extension("graph-resume"), "")?;
        set_trace_environment(&mut command, trace_map, &trace_map_path, &events_path);
        debuggee_environment.insert(
            "RUST_BLUEPRINT_TRACE_BUILD_ID".into(),
            serde_json::json!(trace_map.build_id.to_string()),
        );
        debuggee_environment.insert(
            "RUST_BLUEPRINT_TRACE_MAP".into(),
            serde_json::json!(trace_map_path.to_string_lossy()),
        );
        debuggee_environment.insert(
            "RUST_BLUEPRINT_TRACE_EVENTS".into(),
            serde_json::json!(events_path.to_string_lossy()),
        );
        debuggee_environment.insert(
            "RUST_BLUEPRINT_TRACE_GRAPH_BREAKPOINTS".into(),
            serde_json::json!(
                events_path
                    .with_extension("graph-breakpoints")
                    .to_string_lossy()
            ),
        );
        debuggee_environment.insert(
            "RUST_BLUEPRINT_TRACE_GRAPH_RESUME".into(),
            serde_json::json!(events_path.with_extension("graph-resume").to_string_lossy()),
        );
        let debug_object_filter_path = events_path.with_extension("debug-object-filter");
        fs::write(&debug_object_filter_path, "")?;
        debuggee_environment.insert(
            "RUST_BLUEPRINT_TRACE_DEBUG_OBJECT".into(),
            serde_json::json!(debug_object_filter_path.to_string_lossy()),
        );
        command
            .env("RUSTC_WORKSPACE_WRAPPER", wrapper)
            .env("RUST_BLUEPRINT_TRACE_WRAPPER", "1");
        trace_events_path = Some(events_path);
    }
    output.send(RunEvent::Output(format!(
        "Building {} with debug information...\n",
        target_name.name
    )));
    let Some(status) = monitored(
        &mut command,
        &build_log,
        output,
        stop,
        true,
        false,
        Some(DiagnosticSource {
            root,
            generated: None,
        }),
        None,
    )?
    .status
    else {
        return Ok("Stopped during debug build".into());
    };
    if !status.success() {
        return Ok(format!("Debug build failed with {status}"));
    }
    let executable = cargo_artifact(&build_log, target_name)?;
    if std::env::var_os("RUST_BLUEPRINT_DEBUG_TIMINGS").is_some() {
        eprintln!(
            "debug-metric build-ms={} cached-slot={}",
            started.elapsed().as_millis(),
            cache.is_some()
        );
    }
    if stop.try_recv().is_ok() {
        return Ok("Stopped".into());
    }
    output.send(RunEvent::Output(format!(
        "Starting DAP adapter {}\n",
        adapter.display()
    )));
    controls.progress.set(DebugPhase::Connecting);
    let mut client = DapClient::start(adapter, stop)?;
    let result = run_dap_session(
        &mut client,
        &executable,
        &cwd,
        target_name,
        debuggee_environment,
        trace_events_path,
        breakpoints,
        trace_map,
        output,
        &mut controls,
    );
    let cancelled = client.cancelled();
    if result.is_err() || cancelled {
        let cleanup = client.shutdown();
        if cancelled {
            cleanup.context("Could not confirm Stop")?;
            return Ok("Stopped".into());
        }
        if let Err(error) = cleanup {
            return result.context(format!("Could not confirm debuggee cleanup: {error:#}"));
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn run_dap_session(
    mut client: &mut DapClient,
    executable: &Path,
    cwd: &Path,
    target_name: &DebugTarget,
    debuggee_environment: serde_json::Map<String, serde_json::Value>,
    trace_events_path: Option<PathBuf>,
    breakpoints: &[DebugBreakpoint],
    trace_map: &TraceMap,
    output: &Reporter,
    controls: &mut DebugQueue,
) -> Result<String> {
    client.request(
        "initialize",
        serde_json::json!({
            "clientID": "rust-blueprint",
            "clientName": "Rust Blueprint",
            "adapterID": "lldb",
            "locale": "en-US",
            "linesStartAt1": true,
            "columnsStartAt1": true,
            "pathFormat": "path",
            "supportsRunInTerminalRequest": false,
            "supportsVariableType": true,
            "supportsVariablePaging": true,
            "supportsStepInTargetsRequest": true,
            "supportsProgressReporting": false,
        }),
        Duration::from_secs(15),
    )?;
    let temporary_entry_breakpoints = if breakpoints.is_empty() {
        trace_entry_breakpoints(trace_map)
    } else {
        Vec::new()
    };
    let launch_breakpoints = if temporary_entry_breakpoints.is_empty() {
        breakpoints.to_vec()
    } else {
        temporary_entry_breakpoints.clone()
    };
    let mut temporary_entry_breakpoints_active = !temporary_entry_breakpoints.is_empty();
    let launch = serde_json::json!({
            "program": executable,
            "cwd": cwd,
            "args": target_name.arguments,
            "stopOnEntry": launch_breakpoints.is_empty(),
            "terminal": "console",
            "env": debuggee_environment,
            "initCommands": [
                "settings set target.process.thread.step-avoid-regexp .*(std::|alloc::|core::|rust_blueprint_trace_).*"
            ],
        });
    let mut test_summary = CargoTestSummary::default();
    let launch_request = client.send_request("launch", launch)?;
    client.wait_initialized(launch_request, Duration::from_secs(30))?;

    let mut adapter_ids = AdapterBreakpoints::new();
    let mut source_breakpoint_ids = BTreeMap::<PathBuf, Vec<(u64, usize)>>::new();
    let mut breakpoint_specs = BTreeMap::<u64, DebugBreakpoint>::new();
    let mut breakpoint_hits = BTreeMap::<u64, u64>::new();
    let mut configured_breakpoints = breakpoints.to_vec();
    let runtime_graph_breakpoints_enabled = trace_events_path.is_some();
    let mut temporary_step_breakpoints = Vec::new();
    apply_dap_breakpoints(
        &mut client,
        &launch_breakpoints,
        &mut adapter_ids,
        &mut source_breakpoint_ids,
        &mut breakpoint_specs,
        output,
        runtime_graph_breakpoints_enabled,
    );
    client.request(
        "configurationDone",
        serde_json::json!({}),
        Duration::from_secs(15),
    )?;
    client.wait_response(launch_request, "launch", Duration::from_secs(30))?;
    controls.progress.set(DebugPhase::Running);
    output.send(RunEvent::Output(
        "DAP debug session started. Use Continue or Step controls in the Trace panel.\n".into(),
    ));

    let mut snapshot: Option<DebugSnapshot> = None;
    let mut debug_stop_sequence = 0u64;
    let mut watches: Vec<DebugWatch> = Vec::new();
    let mut debuggee_process_id = None;

    let mut trace_watch_values = TraceWatchValues::new();
    let mut trace_call_stacks = TraceCallStacks::default();
    let mut paused_threads = BTreeMap::<i64, DebugSnapshot>::new();
    let mut temporary_step_call_ids = BTreeMap::<u64, BTreeSet<u64>>::new();
    let mut temporary_step_task_ids = BTreeMap::<u64, u64>::new();
    let mut pending_runtime_graph_stop = None;
    let mut runtime_graph_stops = VecDeque::new();
    let mut active_runtime_graph_gate = None;
    let mut runtime_graph_pause_requested = false;
    let mut pause_state = DebugPauseState::default();
    pause_state.reader.track_pauses = true;
    let mut pending_step_out: Option<StepOutOrigin> = None;
    loop {
        anyhow::ensure!(!client.cancelled(), "Stopped");
        let message = client.receive_timeout(Duration::from_millis(40)).map_err(|error| {
            if super::dap::is_disconnected(&error) {
                error.context("DAP adapter disconnected")
            } else { error }
        })?;
        if let Some(path) = &trace_events_path {
            let events = pause_state.reader.read(path, output);
            if let Some(origin) = pending_step_out.as_mut() {
                origin.observe_trace(&events);
            }
            if runtime_graph_breakpoints_enabled {
                runtime_graph_stops.extend(runtime_graph_breakpoint_hits(
                    &events,
                    &configured_breakpoints
                        .iter()
                        .chain(&temporary_step_breakpoints)
                        .cloned()
                        .collect::<Vec<_>>(),
                    &temporary_step_call_ids,
                    &temporary_step_task_ids,
                ));
            }
            record_runtime_watch_values(&events, &mut trace_watch_values, &mut trace_call_stacks);
            if !events.is_empty()
                && let Some(current) = snapshot.as_mut()
            {
                apply_runtime_watch_values(current, trace_map, &trace_watch_values);
                mask_unentered_top_frame(current, trace_map, &trace_call_stacks, &watches);
                output.send(RunEvent::DebugSnapshot(Some(current.clone())));
            }
        }
        if pending_runtime_graph_stop.is_none() && snapshot.is_none() {
            pending_runtime_graph_stop = runtime_graph_stops.pop_front();
        }
        if pending_runtime_graph_stop.is_some()
            && !runtime_graph_pause_requested
            && snapshot.is_none()
            && message.as_ref().is_none_or(|message| {
                message.get("event").and_then(serde_json::Value::as_str) != Some("stopped")
            })
        {
            request_dap_pause(&mut client)?;
            runtime_graph_pause_requested = true;
        }
        // Timeouts and unrelated replies still give the command queue a turn.
        let message = message.unwrap_or_default();
        match message
            .get("event")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
        {
            "process" => {
                debuggee_process_id = message
                    .get("body")
                    .and_then(|body| body.get("systemProcessId"))
                    .or_else(|| message.get("body").and_then(|body| body.get("processId")))
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|pid| u32::try_from(pid).ok());
                if let Some(current) = snapshot.as_mut() {
                    current.debuggee_process_id = debuggee_process_id;
                    output.send(RunEvent::DebugSnapshot(Some(current.clone())));
                }
            }
            "breakpoint" => {
                let breakpoint = message.get("body").and_then(|body| body.get("breakpoint"));
                let Some(id) = breakpoint
                    .and_then(|item| dap_breakpoint_id(item, &adapter_ids, &source_breakpoint_ids))
                else {
                    continue;
                };
                let verified = breakpoint
                    .and_then(|item| item.get("verified"))
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let line = verified
                    .then(|| breakpoint_specs.get(&id).map(|spec| spec.line))
                    .flatten();
                let message = breakpoint
                    .and_then(|item| item.get("message"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        (!verified).then(|| "DAP could not resolve this breakpoint".into())
                    });
                output.send(RunEvent::BreakpointResolution { id, line, message });
            }
            "stopped" => {
                let stopped_at = Instant::now();
                runtime_graph_pause_requested = false;
                let entry_hit = if temporary_entry_breakpoints_active {
                    // Resolve the stop before uninstalling the one-shot entry
                    // breakpoints, which also removes their adapter IDs.
                    let entry = message
                        .pointer("/body/hitBreakpointIds")
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(serde_json::Value::as_u64)
                        .filter_map(|id| adapter_ids.get(&id).map(|hit| &hit.0))
                        .find_map(|id| breakpoint_specs.get(id).cloned());
                    let mut active_breakpoints = configured_breakpoints.clone();
                    active_breakpoints.extend(temporary_step_breakpoints.iter().cloned());
                    apply_dap_breakpoints(
                        &mut client,
                        &active_breakpoints,
                        &mut adapter_ids,
                        &mut source_breakpoint_ids,
                        &mut breakpoint_specs,
                        output,
                        runtime_graph_breakpoints_enabled,
                    );
                    temporary_entry_breakpoints_active = false;
                    entry
                } else {
                    None
                };
                let body = message.get("body");
                let reason = body
                    .and_then(|body| body.get("reason"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown reason");
                let manual_target = pause_state.pending.take();
                let runtime_graph_stop = pending_runtime_graph_stop.take();
                active_runtime_graph_gate = runtime_graph_stop.as_ref().map(|stop| stop.gate_id);
                let reason = if runtime_graph_stop.is_some() {
                    "breakpoint"
                } else {
                    reason
                };
                let mut thread_id = body
                    .and_then(|body| body.get("threadId"))
                    .and_then(serde_json::Value::as_i64)
                    .or_else(|| snapshot.as_ref().map(|snapshot| snapshot.thread_id))
                    .or(manual_target);
                if let Some(stop) = &runtime_graph_stop {
                    thread_id = select_runtime_graph_thread(
                        &mut client,
                        thread_id,
                        &stop.function_id,
                        stop.call_id,
                        stop.task_id,
                        trace_map,
                    )?
                    .or(thread_id);
                }
                let adapter_hits = body
                    .and_then(|body| body.get("hitBreakpointIds"))
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_u64)
                    .filter_map(|adapter_id| adapter_ids.get(&adapter_id).copied())
                    .collect::<Vec<_>>();
                let mut hit_breakpoints = adapter_hits.iter().map(|hit| hit.0).collect::<Vec<_>>();
                if let Some(stop) = &runtime_graph_stop {
                    hit_breakpoints.extend(stop.breakpoint_ids.iter().copied());
                    hit_breakpoints.sort_unstable();
                    hit_breakpoints.dedup();
                }
                if let Some(thread_id) = thread_id {
                    let breakpoint = hit_breakpoints
                        .iter()
                        .find_map(|id| breakpoint_specs.get(id))
                        .or(entry_hit.as_ref());
                    let mut current = query_debug_snapshot(
                        &mut client,
                        thread_id,
                        reason,
                        trace_map,
                        if breakpoint.is_some() { &[] } else { &watches },
                    )?;
                    if let Some(target) = manual_target
                        && runtime_graph_stop.is_none()
                        && breakpoint.is_none()
                        && (reason == "pause"
                            || (reason == "exception"
                                && current.frames.first().is_some_and(|frame| {
                                    frame.name.contains("DbgBreakPoint")
                                        || frame.name.contains("DbgUiRemoteBreakin")
                                })))
                    {
                        // Windows may report the interrupt helper instead of the requested thread.
                        let mut candidates = vec![target];
                        candidates.extend(
                            current
                                .threads
                                .iter()
                                .map(|t| t.id)
                                .filter(|id| *id != target && *id != current.thread_id),
                        );
                        current.reason = "pause".into();
                        for id in candidates {
                            if let Ok(requested) =
                                query_debug_snapshot(&mut client, id, "pause", trace_map, &watches)
                            {
                                let mapped = requested.frames.first().is_some_and(|f| {
                                    trace_function_for_frame(f, trace_map).is_some()
                                });
                                if mapped || id == target {
                                    current = requested;
                                }
                                if mapped {
                                    break;
                                }
                            }
                        }
                    }
                    current.debuggee_process_id = debuggee_process_id;
                    if let Some(breakpoint) = breakpoint {
                        map_snapshot_to_hit_breakpoint(
                            &mut client,
                            &mut current,
                            breakpoint,
                            adapter_hits
                                .iter()
                                .find(|hit| hit.0 == breakpoint.id)
                                .and_then(|hit| hit.1),
                            trace_map,
                            &watches,
                        )?;
                    }
                    if let Some(stop) = &runtime_graph_stop {
                        focus_runtime_graph_frame(&mut current, &stop.function_id, trace_map);
                        current.executed_node = Some((stop.function_id.clone(), stop.node_id));
                        current.runtime_call_id = Some(stop.call_id);
                        current.runtime_task_id = Some(stop.task_id);
                    } else if reason == "step" {
                        focus_first_trace_frame(&mut client, &mut current, trace_map, &watches)?;
                    }
                    restore_receiver_identity(
                        &mut client,
                        &mut current,
                        trace_map,
                        &trace_call_stacks,
                    );
                    if current.reason == "pause" {
                        trace_call_stacks.locate_pause(&mut current, trace_map);
                    }
                    trace_call_stacks.locate_callers(&mut current, trace_map);
                    apply_runtime_watch_values(&mut current, trace_map, &trace_watch_values);
                    mask_unentered_top_frame(&mut current, trace_map, &trace_call_stacks, &watches);
                    let skip_for_object = should_skip_object_scoped_breakpoint(
                        reason,
                        &hit_breakpoints,
                        runtime_graph_stop.is_some(),
                        &current,
                        &trace_call_stacks,
                        trace_events_path.as_deref(),
                    );
                    // Several machine instructions can map to the source line we
                    // are leaving. Do not count them as a second user stop.
                    let repeated_origin = runtime_graph_stop.is_none()
                        && pending_step_out.as_ref().is_some_and(|origin| {
                            origin.repeated_source_hit(&current, &hit_breakpoints)
                        });
                    let should_pause = !skip_for_object
                        && !repeated_origin
                        && breakpoint_should_pause(
                            &mut client,
                            &current,
                            &hit_breakpoints,
                            &breakpoint_specs,
                            &mut breakpoint_hits,
                            output,
                        )?;
                    if reason == "step"
                        && let Some(origin) = pending_step_out.as_mut()
                    {
                        let still_in_function = current
                            .frames
                            .first()
                            .and_then(|frame| trace_function_for_frame(frame, trace_map))
                            .is_some_and(|function| function.id == origin.function);
                        if still_in_function
                            && origin.same_invocation(&current)
                            && origin.attempts < 16
                        {
                            origin.attempts += 1;
                            client.request(
                                "stepOut",
                                serde_json::json!({
                                    "threadId": current.thread_id,
                                    "granularity": "line"
                                }),
                                Duration::from_secs(15),
                            )?;
                            snapshot = None;
                            output.send(RunEvent::DebugSnapshot(None));
                            continue;
                        }
                        pending_step_out = None;
                    }
                    let completed_node_step = hit_breakpoints
                        .iter()
                        .any(|id| temporary_step_breakpoints.iter().any(|step| step.id == *id));
                    if should_pause {
                        pending_step_out = None;
                    }
                    if completed_node_step
                        || (should_pause && !temporary_step_breakpoints.is_empty())
                    {
                        if completed_node_step
                            && current.reason == "breakpoint"
                            && !configured_breakpoints
                                .iter()
                                .any(|bp| hit_breakpoints.contains(&bp.id))
                        {
                            current.reason = "step".to_owned();
                        }
                        temporary_step_breakpoints.clear();
                        temporary_step_call_ids.clear();
                        temporary_step_task_ids.clear();
                        update_runtime_graph_breakpoints(
                            trace_events_path.as_deref(),
                            &configured_breakpoints,
                            &BTreeMap::new(),
                            &BTreeMap::new(),
                        )?;
                        apply_dap_breakpoints(
                            &mut client,
                            &configured_breakpoints,
                            &mut adapter_ids,
                            &mut source_breakpoint_ids,
                            &mut breakpoint_specs,
                            output,
                            runtime_graph_breakpoints_enabled,
                        );
                    }
                    if !should_pause {
                        if runtime_graph_stop.is_some() {
                            if let Some(stop) = &runtime_graph_stop {
                                resume_runtime_graph_pause(
                                    trace_events_path.as_deref(),
                                    stop.gate_id,
                                )?;
                            }
                            active_runtime_graph_gate = None;
                        }
                        client.request(
                            "continue",
                            serde_json::json!({ "threadId": thread_id, "singleThread": false }),
                            Duration::from_secs(15),
                        )?;
                        snapshot = None;
                        output.send(RunEvent::DebugSnapshot(None));
                        continue;
                    }
                    debug_stop_sequence = debug_stop_sequence.saturating_add(1).max(1);
                    current.stop_sequence = debug_stop_sequence;
                    current.trace_sequence = trace_events_path.as_ref().map(|_| pause_state.reader.last_sequence);
                    // Graph gates already discount their wait inside the runtime.
                    if runtime_graph_stop.is_none() {
                        pause_state.stopped_at.get_or_insert(stopped_at);
                    }
                    // The exact graph target cannot always be recovered from a source
                    // line shared by several nodes. Keep it until this pause ends.
                    paused_threads.clear();
                    paused_threads.insert(current.thread_id, current.clone());
                    output.send(RunEvent::DebugSnapshot(Some(current.clone())));
                    snapshot = Some(current);
                }
                let thread =
                    thread_id.map_or_else(String::new, |thread| format!(" · thread {thread}"));
                let reason = snapshot
                    .as_ref()
                    .map_or(reason, |stop| stop.reason.as_str());
                output.send(RunEvent::Output(format!(
                    "Paused by DAP · {reason}{thread}.\n"
                )));
            }
            "continued" => {
                pause_state.resume_clock();
                snapshot = None;
                output.send(RunEvent::DebugSnapshot(None));
            }
            "output" => {
                if let Some(text) = message
                    .get("body")
                    .and_then(|body| body.get("output"))
                    .and_then(serde_json::Value::as_str)
                {
                    if target_name.is_test {
                        for line in text.lines() { test_summary.observe_line(line); }
                    }
                    output.send(RunEvent::Output(text.to_owned()));
                }
            }
            "exited" | "terminated" => {
                if let Some(path) = &trace_events_path {
                    let events = pause_state.reader.read(path, output);
                    record_runtime_watch_values(
                        &events,
                        &mut trace_watch_values,
                        &mut trace_call_stacks,
                    );
                }
                if target_name.is_test {
                    anyhow::ensure!(!test_summary.result_seen || test_summary.passed + test_summary.failed != 0,
                        "No test ran. Check the exact name and ignored-test options");
                    anyhow::ensure!(test_summary.failed == 0 && message["body"]["exitCode"].as_i64().is_none_or(|code| code == 0),
                        "Tests failed under the debugger");
                }
                return Ok("Debugged process exited".into());
            }
            _ => {}
        }
        if let Some(command) = controls.next_command(snapshot.as_ref()) {
            let movement = matches!(command, DebugCommand::StepInto | DebugCommand::StepOver
                | DebugCommand::StepOut | DebugCommand::Continue | DebugCommand::Pause);
            if let Err(error) = process_debug_command(
                command,
                &mut client,
                &mut snapshot,
                &mut adapter_ids,
                &mut source_breakpoint_ids,
                &mut breakpoint_specs,
                &mut configured_breakpoints,
                &mut temporary_step_breakpoints,
                &mut watches,
                trace_map,
                &trace_watch_values,
                &trace_call_stacks,
                &mut paused_threads,
                &mut pause_state,
                output,
                trace_events_path.as_deref(),
                &mut active_runtime_graph_gate,
                &mut pending_step_out,
                &mut temporary_step_call_ids,
                &mut temporary_step_task_ids,
            ) {
                if !error.is::<super::dap::Rejected>() { return Err(error); }
                if movement {
                    pending_step_out = None;
                    temporary_step_breakpoints.clear();
                    temporary_step_call_ids.clear();
                    temporary_step_task_ids.clear();
                    update_runtime_graph_breakpoints(trace_events_path.as_deref(), &configured_breakpoints,
                        &temporary_step_call_ids, &temporary_step_task_ids)?;
                    apply_dap_breakpoints(&mut client, &configured_breakpoints, &mut adapter_ids,
                        &mut source_breakpoint_ids, &mut breakpoint_specs, output, runtime_graph_breakpoints_enabled);
                    controls.progress.set(if snapshot.is_some() { DebugPhase::Paused } else { DebugPhase::Running });
                }
                output.send(RunEvent::Output(format!("Debugger command rejected: {error:#}\n")));
            }
        }
    }
}

struct DebugQueue {
    commands: Receiver<DebugRequest>,
    next: Option<DebugRequest>,
    progress: DebugProgress,
}

impl DebugQueue {
    fn next_command(&mut self, snapshot: Option<&DebugSnapshot>) -> Option<DebugCommand> {
        loop {
            let mut request = self.next.take().or_else(|| self.commands.try_recv().ok())?;
            if matches!(request.command, DebugCommand::HoverWatch(_)) {
                while let Ok(newer) = self.commands.try_recv() {
                    if !matches!(newer.command, DebugCommand::HoverWatch(_)) {
                        self.next = Some(newer);
                        break;
                    }
                    request = newer;
                }
            }
            if request.origin.is_none() || request.origin == snapshot.map(DebugSnapshot::location) {
                return Some(request.command);
            }
            if matches!(
                request.command,
                DebugCommand::Continue
                    | DebugCommand::StepOver
                    | DebugCommand::StepInto
                    | DebugCommand::StepOut
            ) {
                self.progress.set(if snapshot.is_some() {
                    DebugPhase::Paused
                } else {
                    DebugPhase::Running
                });
            }
        }
    }
}

#[derive(Default)]
struct DebugPauseState {
    reader: TraceEventReader,
    stopped_at: Option<Instant>,
    preferred: Option<i64>,
    pending: Option<i64>,
}

impl DebugPauseState {
    fn resume_clock(&mut self) {
        if let Some(start) = self.stopped_at.take() {
            self.reader.paused += start.elapsed();
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "Debugger commands share the live adapter state and event channels")]
fn process_debug_command(
    command: DebugCommand,
    client: &mut DapClient,
    snapshot: &mut Option<DebugSnapshot>,
    adapter_ids: &mut AdapterBreakpoints,
    source_breakpoint_ids: &mut BTreeMap<PathBuf, Vec<(u64, usize)>>,
    breakpoint_specs: &mut BTreeMap<u64, DebugBreakpoint>,
    configured_breakpoints: &mut Vec<DebugBreakpoint>,
    temporary_step_breakpoints: &mut Vec<DebugBreakpoint>,
    watches: &mut Vec<DebugWatch>,
    trace_map: &TraceMap,
    trace_watch_values: &TraceWatchValues,
    trace_call_stacks: &TraceCallStacks,
    paused_threads: &mut BTreeMap<i64, DebugSnapshot>,
    pause_state: &mut DebugPauseState,
    output: &Reporter,
    trace_events_path: Option<&Path>,
    active_runtime_graph_gate: &mut Option<u64>,
    pending_step_out: &mut Option<StepOutOrigin>,
    temporary_step_call_ids: &mut BTreeMap<u64, BTreeSet<u64>>,
    temporary_step_task_ids: &mut BTreeMap<u64, u64>,
) -> Result<()> {
    // Input can be queued while the adapter resumes. A second keypress or an
    // obsolete frame selection must not tear down a healthy debug session.
    if snapshot.is_none()
        && matches!(
            command,
            DebugCommand::Continue
                | DebugCommand::StepInto
                | DebugCommand::StepOver
                | DebugCommand::StepOut
                | DebugCommand::SelectThread(_)
                | DebugCommand::SelectFrame(_)
                | DebugCommand::LoadVariablePage(_)
                | DebugCommand::ToggleVariable(_)
                | DebugCommand::ToggleWatchVariable { .. }
        )
    {
        return Ok(());
    }
    let command = match command {
        DebugCommand::SelectDebugObject(object_id) => {
            update_runtime_debug_object(trace_events_path, object_id)?;
            return Ok(());
        }
        DebugCommand::ReplaceBreakpoints(breakpoints) => {
            *configured_breakpoints = breakpoints;
            let mut active_breakpoints = configured_breakpoints.clone();
            active_breakpoints.extend(temporary_step_breakpoints.iter().cloned());
            update_runtime_graph_breakpoints(
                trace_events_path,
                &active_breakpoints,
                temporary_step_call_ids,
                temporary_step_task_ids,
            )?;
            apply_dap_breakpoints(
                client,
                &active_breakpoints,
                adapter_ids,
                source_breakpoint_ids,
                breakpoint_specs,
                output,
                trace_events_path.is_some(),
            );
            return Ok(());
        }
        DebugCommand::ReplaceWatches(replacement) => {
            *watches = replacement;
            if let Some(active) = snapshot.as_mut() {
                active.watches = query_watch_values(
                    client,
                    active.selected_frame_id,
                    &active.frames,
                    trace_map,
                    &mut active.locals,
                    watches,
                );
                apply_runtime_watch_values(active, trace_map, trace_watch_values);
                mask_unentered_top_frame(active, trace_map, trace_call_stacks, watches);
                output.send(RunEvent::DebugSnapshot(snapshot.clone()));
            }
            return Ok(());
        }
        DebugCommand::HoverWatch(watch) => {
            if let Some(active) = snapshot.as_mut() {
                active.watches.retain(|watch| watch.id != u64::MAX);
                if let Some(watch) = watch {
                    let mut values = query_watch_values(
                        client,
                        active.selected_frame_id,
                        &active.frames,
                        trace_map,
                        &mut active.locals,
                        &[watch],
                    );
                    active.watches.append(&mut values);
                }
                output.send(RunEvent::DebugSnapshot(snapshot.clone()));
            }
            return Ok(());
        }
        DebugCommand::LoadVariablePage(token) => {
            let Some(active) = snapshot.as_mut() else {
                return Ok(());
            };
            let Some((reference, fields)) = find_variable_page(active, token) else {
                // A step, frame switch, or a second click invalidated the continuation.
                return Ok(());
            };
            match load_variable_page(client, reference, fields) {
                Ok(()) => output.send(RunEvent::DebugSnapshot(snapshot.clone())),
                Err(error) => output.send(RunEvent::Output(format!(
                    "Could not load more fields: {error}\n"
                ))),
            }
            return Ok(());
        }
        DebugCommand::ToggleVariable(path) => {
            let active = snapshot
                .as_mut()
                .context("The debug process is not paused")?;
            let variable = variable_at_mut(&mut active.locals, &path)
                .context("The selected variable is no longer available")?;
            if variable.expanded {
                variable.expanded = false;
            } else if variable.children.is_some() {
                variable.expanded = true;
            } else {
                let reference = variable
                    .variables_reference
                    .context("The selected variable cannot be expanded")?;
                let children = first_variable_page(client, reference)?;
                let variable = variable_at_mut(&mut active.locals, &path)
                    .context("The selected variable is no longer available")?;
                variable.children = Some(children);
                variable.expanded = true;
            }
            output.send(RunEvent::DebugSnapshot(snapshot.clone()));
            return Ok(());
        }
        DebugCommand::ToggleWatchVariable { id, path } => {
            let active = snapshot
                .as_mut()
                .context("The debug process is not paused")?;
            let watch = active
                .watches
                .iter_mut()
                .find(|watch| watch.id == id)
                .context("The selected watch is no longer available")?;
            if path.is_empty() {
                if watch.expanded {
                    watch.expanded = false;
                } else if watch
                    .children
                    .as_ref()
                    .is_some_and(|fields| id != u64::MAX || fields.len() != HOVER_PREVIEW_LIMIT)
                {
                    watch.expanded = true;
                } else {
                    let reference = watch
                        .variables_reference
                        .context("The selected watch cannot be expanded")?;
                    watch.children = Some(first_variable_page(client, reference)?);
                    watch.expanded = true;
                }
            } else {
                let variable = variable_at_mut(
                    watch
                        .children
                        .as_mut()
                        .context("The selected watch is not expanded")?,
                    &path,
                )
                .context("The selected watch value is no longer available")?;
                if variable.expanded {
                    variable.expanded = false;
                } else if variable.children.is_some() {
                    variable.expanded = true;
                } else {
                    let reference = variable
                        .variables_reference
                        .context("The selected watch value cannot be expanded")?;
                    let children = first_variable_page(client, reference)?;
                    variable.children = Some(children);
                    variable.expanded = true;
                }
            }
            output.send(RunEvent::DebugSnapshot(snapshot.clone()));
            return Ok(());
        }
        command => command,
    };
    if command == DebugCommand::Pause {
        if snapshot.is_some() || pause_state.pending.is_some() {
            return Ok(());
        }
        let threads = client
            .request("threads", serde_json::json!({}), Duration::from_secs(15))
            .context("DAP threads request failed")?;
        let thread_id = threads
            .get("threads")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|thread| thread.get("id").and_then(serde_json::Value::as_i64))
            .min_by_key(|id| Some(*id) != pause_state.preferred)
            .context("DAP adapter reported no thread to pause")?;
        client
            .request(
                "pause",
                serde_json::json!({ "threadId": thread_id }),
                Duration::from_secs(15),
            )
            .context("DAP pause request failed")?;
        pause_state.pending = Some(thread_id);
        return Ok(());
    }
    let active = snapshot
        .as_ref()
        .context("The debug process is not paused")?;
    let node_step_command = matches!(
        command,
        DebugCommand::StepInto | DebugCommand::StepOver | DebugCommand::StepOut
    );
    if node_step_command && !active.can_step() {
        output.send(RunEvent::Output(
            "Select the top frame before stepping.\n".into(),
        ));
        return Ok(());
    }
    let node_step_breakpoints = if node_step_command {
        trace_node_step_breakpoints(
            &command,
            active,
            trace_map,
            trace_events_path.is_some(),
            active_runtime_graph_gate.is_some(),
        )
    } else {
        Vec::new()
    };
    let use_trace_node_step = !node_step_breakpoints.is_empty();
    if command == DebugCommand::StepOut {
        *pending_step_out = active.frames.first().and_then(|frame| {
            let function = trace_function_for_frame(frame, trace_map)?;
            let source_ids = configured_breakpoints
                .iter()
                .filter(|bp| {
                    active.reason == "breakpoint"
                        && active_runtime_graph_gate.is_none()
                        && bp.trace_node.is_none()
                        && Some(bp.line) == frame.line
                        && frame.source.as_ref() == Some(&bp.path)
                })
                .map(|bp| bp.id)
                .collect();
            Some(StepOutOrigin {
                function: function.id.clone(),
                node: active.executed_node.as_ref().map(|(_, node)| *node),
                thread: active.thread_id,
                frame_count: active.frames.len(),
                call: active.runtime_call_id,
                task: active.runtime_task_id,
                source_ids,
                attempts: 0,
            })
        });
    } else {
        *pending_step_out = None;
    }
    if node_step_command {
        *temporary_step_breakpoints = node_step_breakpoints;
        temporary_step_call_ids.clear();
        temporary_step_task_ids.clear();
        let selected_index = active
            .frames
            .iter()
            .position(|frame| frame.id == active.selected_frame_id);
        let selected_frame = selected_index.and_then(|index| active.frames.get(index));
        let caller_frame = selected_index.and_then(|index| {
            active
                .frames
                .iter()
                .skip(index + 1)
                .find(|frame| trace_function_for_frame(frame, trace_map).is_some())
        });
        let selected_call_id = active.runtime_call_id.or_else(|| {
            selected_frame.and_then(|frame| {
                trace_call_id_for_frame(frame, active, trace_map, trace_call_stacks)
            })
        });
        let caller_call_id = caller_frame
            .and_then(|frame| trace_call_id_for_frame(frame, active, trace_map, trace_call_stacks));
        let selected_task_id = active.runtime_task_id;
        for breakpoint in temporary_step_breakpoints.iter() {
            if let Some(task_id) = selected_task_id {
                temporary_step_task_ids.insert(breakpoint.id, task_id);
            }
            let function_id = breakpoint.trace_node.as_ref().map(|(id, _)| id.as_str());
            let selected_function_matches = function_id.is_some_and(|id| {
                selected_frame
                    .and_then(|frame| trace_function_for_frame(frame, trace_map))
                    .is_some_and(|function| function.id == id)
            });
            let caller_function_matches = function_id.is_some_and(|id| {
                caller_frame
                    .and_then(|frame| trace_function_for_frame(frame, trace_map))
                    .is_some_and(|function| function.id == id)
            });
            match &command {
                DebugCommand::StepOver => {
                    if selected_function_matches && let Some(call_id) = selected_call_id {
                        temporary_step_call_ids
                            .entry(breakpoint.id)
                            .or_default()
                            .insert(call_id);
                    }
                    if caller_function_matches && let Some(call_id) = caller_call_id {
                        temporary_step_call_ids
                            .entry(breakpoint.id)
                            .or_default()
                            .insert(call_id);
                    }
                }
                DebugCommand::StepOut if caller_function_matches => {
                    if let Some(call_id) = caller_call_id {
                        temporary_step_call_ids
                            .entry(breakpoint.id)
                            .or_default()
                            .insert(call_id);
                    }
                }
                _ => {}
            }
        }
        let mut active_breakpoints = configured_breakpoints.clone();
        active_breakpoints.extend(temporary_step_breakpoints.iter().cloned());
        update_runtime_graph_breakpoints(
            trace_events_path,
            &active_breakpoints,
            temporary_step_call_ids,
            temporary_step_task_ids,
        )?;
        apply_dap_breakpoints(
            client,
            &active_breakpoints,
            adapter_ids,
            source_breakpoint_ids,
            breakpoint_specs,
            output,
            trace_events_path.is_some(),
        );
        if use_trace_node_step {
            output.send(RunEvent::Output(
                "Stepping to the next executable graph node.\n".into(),
            ));
        }
    }
    match command {
        DebugCommand::Pause => unreachable!(),
        DebugCommand::ReplaceBreakpoints(_) => unreachable!(),
        DebugCommand::ReplaceWatches(_) => unreachable!(),
        DebugCommand::HoverWatch(_) => unreachable!(),
        DebugCommand::LoadVariablePage(_) | DebugCommand::ToggleVariable(_) => unreachable!(),
        DebugCommand::ToggleWatchVariable { .. } => unreachable!(),
        DebugCommand::SelectDebugObject(_) => unreachable!(),
        DebugCommand::DisconnectAdapterForTest => client.disconnect_channel_for_test(),
        DebugCommand::SelectFrame(frame_id) => {
            if !active.frames.iter().any(|frame| frame.id == frame_id) {
                return Ok(());
            }
            let mut selected = active.clone();
            selected.selected_frame_id = frame_id;
            let mut locals = query_locals(client, frame_id)?;
            let (call, task) = runtime_trace_identity(&locals);
            selected.runtime_task_id = task.or(active.runtime_task_id);
            selected.runtime_call_id = call.or_else(|| {
                let frame = selected.frames.iter().find(|frame| frame.id == frame_id)?;
                trace_call_id_for_frame(frame, &selected, trace_map, trace_call_stacks)
            });
            capture_receiver_fields(client, &mut locals);
            retain_user_variables(&mut locals);
            selected.locals = locals;
            selected.executed_node = selected
                .frames
                .iter()
                .find(|frame| frame.id == frame_id)
                .and_then(|frame| trace_node_for_frame(frame, trace_map));
            if let Some(initial) = paused_threads.get(&active.thread_id)
                && initial.selected_frame_id == frame_id
            {
                selected.executed_node.clone_from(&initial.executed_node);
                selected.runtime_call_id = initial.runtime_call_id.or(selected.runtime_call_id);
                selected.runtime_task_id = initial.runtime_task_id.or(selected.runtime_task_id);
            } else {
                trace_call_stacks.locate_pause(&mut selected, trace_map);
            }
            selected.watches = query_watch_values(
                client,
                frame_id,
                &selected.frames,
                trace_map,
                &mut selected.locals,
                watches,
            );
            *snapshot = Some(selected);
        }
        DebugCommand::SelectThread(thread_id) => {
            if !active.threads.iter().any(|thread| thread.id == thread_id) {
                return Ok(());
            }
            let mut selected = if let Some(initial) = paused_threads.get(&thread_id) {
                let mut selected = initial.clone();
                selected.watches = query_watch_values(
                    client,
                    selected.selected_frame_id,
                    &selected.frames,
                    trace_map,
                    &mut selected.locals,
                    watches,
                );
                selected
            } else {
                let mut target =
                    query_debug_snapshot(client, thread_id, &active.reason, trace_map, watches)?;
                restore_receiver_identity(client, &mut target, trace_map, trace_call_stacks);
                trace_call_stacks.locate_pause(&mut target, trace_map);
                trace_call_stacks.locate_callers(&mut target, trace_map);
                target
            };
            selected.stop_sequence = active.stop_sequence;
            selected.trace_sequence = active.trace_sequence;
            selected.debuggee_process_id = active.debuggee_process_id;
            paused_threads
                .entry(thread_id)
                .or_insert_with(|| selected.clone());
            *snapshot = Some(selected);
        }
        DebugCommand::Continue
        | DebugCommand::StepInto
        | DebugCommand::StepOver
        | DebugCommand::StepOut => {
            let (request, arguments) = match command {
                DebugCommand::Pause => unreachable!(),
                DebugCommand::ReplaceBreakpoints(_) => unreachable!(),
                DebugCommand::ReplaceWatches(_) => unreachable!(),
                DebugCommand::HoverWatch(_) => unreachable!(),
                DebugCommand::LoadVariablePage(_) | DebugCommand::ToggleVariable(_) => {
                    unreachable!()
                }
                DebugCommand::ToggleWatchVariable { .. } => unreachable!(),
                DebugCommand::Continue => ("continue", serde_json::json!({})),
                DebugCommand::StepInto if use_trace_node_step => {
                    ("continue", serde_json::json!({}))
                }
                DebugCommand::StepInto => ("stepIn", serde_json::json!({ "granularity": "line" })),
                DebugCommand::StepOver if use_trace_node_step => {
                    ("continue", serde_json::json!({}))
                }
                DebugCommand::StepOver => ("next", serde_json::json!({ "granularity": "line" })),
                DebugCommand::StepOut if use_trace_node_step => ("continue", serde_json::json!({})),
                DebugCommand::StepOut => ("stepOut", serde_json::json!({ "granularity": "line" })),
                DebugCommand::SelectFrame(_) => unreachable!(),
                DebugCommand::SelectThread(_) => unreachable!(),
                DebugCommand::SelectDebugObject(_) => unreachable!(),
                DebugCommand::DisconnectAdapterForTest => unreachable!(),
            };
            let mut arguments = arguments;
            arguments["threadId"] = serde_json::json!(active.thread_id);
            if let Some(gate_id) = active_runtime_graph_gate.take() {
                resume_runtime_graph_pause(trace_events_path, gate_id)?;
            }
            pause_state.resume_clock();
            client.request(request, arguments, Duration::from_secs(15))?;
            pause_state.preferred = Some(active.thread_id);
            *snapshot = None;
            output.send(RunEvent::DebugSnapshot(None));
        }
    }
    if let Some(current) = snapshot.as_mut() {
        apply_runtime_watch_values(current, trace_map, trace_watch_values);
        output.send(RunEvent::DebugSnapshot(Some(current.clone())));
    }
    Ok(())
}

fn request_dap_pause(client: &mut DapClient) -> Result<()> {
    let threads = client
        .request("threads", serde_json::json!({}), Duration::from_secs(15))
        .context("DAP threads request failed while pausing at a runtime graph node")?;
    let thread_id = threads
        .get("threads")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|thread| thread.get("id").and_then(serde_json::Value::as_i64))
        .context("DAP adapter reported no thread to pause at a runtime graph node")?;
    client
        .request(
            "pause",
            serde_json::json!({ "threadId": thread_id }),
            Duration::from_secs(15),
        )
        .context("DAP pause request failed at a runtime graph node")?;
    Ok(())
}

fn select_runtime_graph_thread(
    client: &mut DapClient,
    suggested_thread: Option<i64>,
    function_id: &str,
    expected_call_id: u64,
    expected_task_id: u64,
    trace_map: &TraceMap,
) -> Result<Option<i64>> {
    let threads = client
        .request("threads", serde_json::json!({}), Duration::from_secs(15))
        .context("DAP threads request failed while matching a runtime graph stop")?;
    let mut candidates = Vec::new();
    if let Some(thread_id) = suggested_thread {
        candidates.push(thread_id);
    }
    if let Some(threads) = threads.get("threads").and_then(serde_json::Value::as_array) {
        for thread_id in threads
            .iter()
            .filter_map(|thread| thread.get("id").and_then(serde_json::Value::as_i64))
        {
            if !candidates.contains(&thread_id) {
                candidates.push(thread_id);
            }
        }
    }
    let mut function_match = None;
    for thread_id in candidates {
        let Ok(stack) = client.request(
            "stackTrace",
            serde_json::json!({ "threadId": thread_id, "startFrame": 0 }),
            Duration::from_secs(15),
        ) else {
            continue;
        };
        let mut frames = stack
            .get("stackFrames")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| {
                Some(DebugFrame {
                    binding_line: None,
                    id: item.get("id")?.as_i64()?,
                    name: item
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("<frame>")
                        .to_owned(),
                    source: item
                        .get("source")
                        .and_then(|source| source.get("path"))
                        .and_then(serde_json::Value::as_str)
                        .map(PathBuf::from),
                    line: item
                        .get("line")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|line| usize::try_from(line).ok())
                        .and_then(|line| line.checked_sub(1)),
                })
            })
            .collect::<Vec<_>>();
        normalize_trace_frames(&mut frames, trace_map);
        for frame in frames.iter().filter(|frame| {
            trace_function_for_frame(frame, trace_map)
                .is_some_and(|function| function.id == function_id)
        }) {
            function_match.get_or_insert(thread_id);
            let locals = query_locals(client, frame.id).unwrap_or_default();
            let call_id_matches = locals.iter().any(|local| {
                local.name.starts_with("_rbp_function_call_id_")
                    && debug_local_u64(&local.value) == Some(expected_call_id)
            });
            let task_id_matches = locals.iter().any(|local| {
                local.name.starts_with("_rbp_function_task_id_")
                    && debug_local_u64(&local.value) == Some(expected_task_id)
            });
            if call_id_matches && task_id_matches {
                return Ok(Some(thread_id));
            }
        }
    }
    Ok(function_match)
}

fn runtime_trace_identity(variables: &[DebugVariable]) -> (Option<u64>, Option<u64>) {
    let call_id = variables
        .iter()
        .find(|local| local.name.starts_with("_rbp_function_call_id_"))
        .and_then(|local| debug_local_u64(&local.value));
    let task_id = variables
        .iter()
        .find(|local| local.name.starts_with("_rbp_function_task_id_"))
        .and_then(|local| debug_local_u64(&local.value));
    (call_id, task_id)
}

fn debug_local_u64(value: &str) -> Option<u64> {
    value
        .split_whitespace()
        .last()?
        .trim_matches(|character: char| !character.is_ascii_digit())
        .parse()
        .ok()
}

fn query_debug_snapshot(
    client: &mut DapClient,
    thread_id: i64,
    reason: &str,
    trace_map: &TraceMap,
    watches: &[DebugWatch],
) -> Result<DebugSnapshot> {
    let body = client
        .request(
            "stackTrace",
            serde_json::json!({ "threadId": thread_id, "startFrame": 0 }),
            Duration::from_secs(15),
        )
        .context("DAP stackTrace request failed")?;
    let threads_body = client
        .request("threads", serde_json::json!({}), Duration::from_secs(15))
        .context("DAP threads request failed")?;
    let threads = threads_body
        .get("threads")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some(DebugThread {
                id: item.get("id")?.as_i64()?,
                name: item
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("Thread")
                    .to_owned(),
            })
        })
        .collect::<Vec<_>>();
    let mut frames = body
        .get("stackFrames")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let id = item.get("id")?.as_i64()?;
            let source = item
                .get("source")
                .and_then(|source| source.get("path"))
                .and_then(serde_json::Value::as_str)
                .map(PathBuf::from);
            let line = item
                .get("line")
                .and_then(serde_json::Value::as_u64)
                .and_then(|line| usize::try_from(line).ok())
                .and_then(|line| line.checked_sub(1));
            Some(DebugFrame {
                binding_line: None,
                id,
                name: item
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("<frame>")
                    .to_owned(),
                source,
                line,
            })
        })
        .collect::<Vec<_>>();
    normalize_trace_frames(&mut frames, trace_map);
    if reason == "pause"
        && let Some(index) = frames
            .iter()
            .position(|frame| trace_function_for_frame(frame, trace_map).is_some())
    {
        frames.drain(..index);
    }
    let selected_frame_id = frames
        .first()
        .map(|frame| frame.id)
        .context("DAP stopped without a stack frame")?;
    let mut raw_locals = query_locals(client, selected_frame_id)?;
    let (runtime_call_id, runtime_task_id) = runtime_trace_identity(&raw_locals);
    capture_receiver_fields(client, &mut raw_locals);
    retain_user_variables(&mut raw_locals);
    let mut locals = raw_locals;
    let executed_node = frames
        .first()
        .and_then(|frame| trace_node_for_frame(frame, trace_map));
    let watch_values = query_watch_values(
        client,
        selected_frame_id,
        &frames,
        trace_map,
        &mut locals,
        watches,
    );
    Ok(DebugSnapshot {
        trace_sequence: None,
        stop_sequence: 0,
        reason: reason.to_owned(),
        thread_id,
        threads,
        frames,
        selected_frame_id,
        locals,
        watches: watch_values,
        runtime_call_id,
        runtime_task_id,
        executed_node,
        debuggee_process_id: None,
    })
}

fn normalize_trace_frames(frames: &mut [DebugFrame], trace_map: &TraceMap) {
    for frame in frames {
        let Some(function) = trace_function_for_frame(frame, trace_map).cloned() else {
            continue;
        };
        let source_matches = frame
            .source
            .as_ref()
            .and_then(|source| source.canonicalize().ok())
            == function.source_path.canonicalize().ok();
        if source_matches {
            continue;
        }
        frame.source = Some(function.source_path.clone());
        let line_count = fs::read_to_string(&function.source_path)
            .map(|source| source.bytes().filter(|byte| *byte == b'\n').count() + 1)
            .unwrap_or_default();
        if frame.line.is_none_or(|line| line >= line_count) {
            let node_offset = function
                .nodes
                .iter()
                .min_by_key(|node| node.source_range.start)
                .map(|node| node.source_range.start)
                .unwrap_or(function.source_range.start);
            frame.line = fs::read_to_string(&function.source_path)
                .ok()
                .map(|source| source_line_for_offset(&source, node_offset));
        }
    }
}

fn focus_runtime_graph_frame(
    snapshot: &mut DebugSnapshot,
    function_id: &str,
    trace_map: &TraceMap,
) {
    let Some(frame_index) = snapshot.frames.iter().position(|frame| {
        trace_function_for_frame(frame, trace_map)
            .is_some_and(|function| function.id == function_id)
    }) else {
        return;
    };
    snapshot.frames.drain(..frame_index);
    if let Some(frame) = snapshot.frames.first() {
        snapshot.selected_frame_id = frame.id;
    }
}

fn focus_first_trace_frame(
    client: &mut DapClient,
    snapshot: &mut DebugSnapshot,
    trace_map: &TraceMap,
    watches: &[DebugWatch],
) -> Result<()> {
    let Some(frame_index) = snapshot
        .frames
        .iter()
        .position(|frame| trace_function_for_frame(frame, trace_map).is_some())
    else {
        return Ok(());
    };
    if frame_index == 0
        || snapshot.reason != "pause"
            && snapshot.frames[..frame_index]
                .iter()
                .any(|frame| frame.source.is_some())
    {
        return Ok(());
    }
    snapshot.frames.drain(..frame_index);
    let Some(frame) = snapshot.frames.first() else {
        return Ok(());
    };
    snapshot.selected_frame_id = frame.id;
    snapshot.executed_node = trace_node_for_frame(frame, trace_map);
    snapshot.locals = query_locals(client, frame.id)?;
    (snapshot.runtime_call_id, snapshot.runtime_task_id) = runtime_trace_identity(&snapshot.locals);
    capture_receiver_fields(client, &mut snapshot.locals);
    retain_user_variables(&mut snapshot.locals);
    snapshot.watches = query_watch_values(
        client,
        frame.id,
        &snapshot.frames,
        trace_map,
        &mut snapshot.locals,
        watches,
    );
    Ok(())
}

fn map_snapshot_to_hit_breakpoint(
    client: &mut DapClient,
    snapshot: &mut DebugSnapshot,
    breakpoint: &DebugBreakpoint,
    binding_line: Option<usize>,
    trace_map: &TraceMap,
    watches: &[DebugWatch],
) -> Result<()> {
    let breakpoint_source = breakpoint
        .path
        .canonicalize()
        .unwrap_or_else(|_| breakpoint.path.clone());
    let breakpoint_path = breakpoint.path.clone();
    let breakpoint_line = breakpoint
        .trace_node
        .as_ref()
        .and_then(|(function, node)| {
            let mapped = trace_map.node(function, *node).next()?;
            let source = fs::read_to_string(&breakpoint_path).ok()?;
            Some(source_line_for_offset(&source, mapped.source_range.start))
        })
        .unwrap_or(breakpoint.line);
    let source_function = debug_function_at_line(&breakpoint_path, breakpoint_line);
    let frame_index = source_function
        .as_deref()
        .and_then(|function_name| {
            snapshot.frames.iter().position(|frame| {
                frame
                    .name
                    .split('(')
                    .next()
                    .unwrap_or(&frame.name)
                    .ends_with(&format!("::{function_name}"))
            })
        })
        .or_else(|| {
            snapshot.frames.iter().position(|frame| {
                let mapped_source = frame
                    .source
                    .as_deref()
                    .map(|path| path.canonicalize().unwrap_or_else(|_| path.to_owned()));
                mapped_source.as_ref() == Some(&breakpoint_source)
                    || trace_function_for_frame(frame, trace_map).is_some_and(|function| {
                        function
                            .source_path
                            .canonicalize()
                            .unwrap_or_else(|_| function.source_path.clone())
                            == breakpoint_source
                    })
            })
        })
        .unwrap_or(0);
    let frame = &mut snapshot.frames[frame_index];
    frame.binding_line = binding_line;
    // Adapters may resolve a macro breakpoint to the next executable source line.
    // Keep the editor focused on the source location the user actually marked.
    frame.source = Some(breakpoint_path);
    frame.line = Some(breakpoint_line);
    snapshot.selected_frame_id = frame.id;
    snapshot.locals = query_user_locals(client, frame.id)?;
    snapshot.executed_node = trace_node_for_frame(frame, trace_map);
    snapshot.watches = query_watch_values(
        client,
        frame.id,
        &snapshot.frames,
        trace_map,
        &mut snapshot.locals,
        watches,
    );
    Ok(())
}

fn debug_function_at_line(path: &Path, line: usize) -> Option<String> {
    use syn::{spanned::Spanned, visit::Visit};

    struct FunctionAtLine {
        offset: usize,
        best: Option<(usize, String)>,
    }

    impl FunctionAtLine {
        fn consider(&mut self, range: std::ops::Range<usize>, name: &syn::Ident) {
            if range.start <= self.offset
                && self.offset < range.end
                && self
                    .best
                    .as_ref()
                    .is_none_or(|(best_len, _)| range.len() < *best_len)
            {
                self.best = Some((range.len(), name.to_string()));
            }
        }
    }

    impl<'ast> Visit<'ast> for FunctionAtLine {
        fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
            self.consider(function.span().byte_range(), &function.sig.ident);
            syn::visit::visit_item_fn(self, function);
        }

        fn visit_impl_item_fn(&mut self, function: &'ast syn::ImplItemFn) {
            self.consider(function.span().byte_range(), &function.sig.ident);
            syn::visit::visit_impl_item_fn(self, function);
        }

        fn visit_trait_item_fn(&mut self, function: &'ast syn::TraitItemFn) {
            self.consider(function.span().byte_range(), &function.sig.ident);
            syn::visit::visit_trait_item_fn(self, function);
        }
    }

    let source = fs::read_to_string(path).ok()?;
    let offset = source
        .split_inclusive('\n')
        .take(line)
        .map(str::len)
        .sum::<usize>();
    let parsed = syn::parse_file(&source).ok()?;
    let mut visitor = FunctionAtLine { offset, best: None };
    visitor.visit_file(&parsed);
    visitor.best.map(|(_, name)| name)
}

pub(super) fn debug_process_alive(pid: u32) -> Result<bool> {
    #[cfg(windows)]
    {
        let mut command = Command::new("tasklist.exe");
        hide_console(&mut command);
        let result = command
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()?;
        anyhow::ensure!(result.status.success(), "Could not check debuggee PID");
        let id = pid.to_string();
        Ok(String::from_utf8_lossy(&result.stdout).lines().any(|line| {
            line.split(',')
                .nth(1)
                .is_some_and(|v| v.trim_matches('"') == id)
        }))
    }
    #[cfg(unix)]
    {
        Ok(Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()?
            .success())
    }
}

pub(super) fn terminate_debug_process(adapter_pid: u32, debuggee_pid: Option<u32>) -> Result<bool> {
    #[cfg(unix)]
    {
        let mut stopped = false;
        if let Some(pid) = debuggee_pid {
            let mut process = Command::new("/bin/kill");
            process
                .args(["-KILL", "--", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            hide_console(&mut process);
            stopped |= process
                .status()
                .context("Could not stop the DAP debuggee")?
                .success();
        }
        let mut group = Command::new("/bin/kill");
        group
            .args(["-KILL", "--", &format!("-{adapter_pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console(&mut group);
        stopped |= group
            .status()
            .context("Could not stop the DAP adapter process group")?
            .success();
        return Ok(stopped);
    }
    #[cfg(windows)]
    {
        let mut command = Command::new("taskkill.exe");
        let pid = debuggee_pid.unwrap_or(adapter_pid);
        command
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console(&mut command);
        Ok(command
            .status()
            .context("Could not stop the DAP debuggee")?
            .success())
    }
}

pub fn trace_node_for_frame(
    frame: &DebugFrame,
    trace_map: &TraceMap,
) -> Option<(String, crate::graph::NodeId)> {
    let function = trace_function_for_frame(frame, trace_map)?;
    let line_range =
        frame_line_range(frame, Some(&function.source_path)).map(|(_, line_range)| line_range);
    // The line alone is not enough to distinguish two instructions. Runtime
    // gates and breakpoint IDs can refine this later. Never pick a nearby node.
    let line_range = line_range?;
    let mut matching = function.nodes.iter().filter(|node| {
        node.source_range.start < line_range.end && line_range.start < node.source_range.end
    });
    let node = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    Some((function.id.clone(), node.id))
}

// CodeLLDB may omit compiler-generated locals even at a method breakpoint.
// Never guess between concurrent invocations of the same method.
fn restore_receiver_identity(
    client: &mut DapClient,
    stop: &mut DebugSnapshot,
    map: &TraceMap,
    stacks: &TraceCallStacks,
) {
    let identity = stop
        .locals
        .iter_mut()
        .find(|v| v.name == "self")
        .and_then(|v| v.children.as_mut())
        .and_then(|fields| {
            let index = fields.iter().position(|v| {
                v.name == "__rbp_debug_identity"
                    && v.type_name
                        .as_deref()
                        .is_some_and(|ty| ty.ends_with("DebugObjectIdentity"))
            })?;
            fields.remove(index).variables_reference
        });
    if stop.runtime_call_id.is_some() || !stop.locals.iter().any(|local| local.name == "self") {
        return;
    }
    let Some(function) = stop
        .frames
        .first()
        .filter(|frame| frame.id == stop.selected_frame_id)
        .and_then(|frame| trace_function_for_frame(frame, map))
    else {
        return;
    };
    let mut candidates = stacks
        .by_task
        .iter()
        .filter_map(|(&task, stack)| {
            let (call, name) = stack.last()?;
            (name == &function.id && stop.runtime_task_id.is_none_or(|id| id == task))
                .then_some((task, *call))
        })
        .collect::<Vec<_>>();
    if candidates.len() > 1
        && let Some(reference) = identity
        && let Ok(fields) = query_variables(client, reference, 2)
        && let Some(id) = fields
            .iter()
            .find(|field| field.name == "id")
            .and_then(|field| debug_local_u64(&field.value))
    {
        candidates.retain(|(_, call)| stacks.debug_object_by_call.get(call) == Some(&id));
    }
    if let [(task, call)] = candidates.as_slice() {
        stop.runtime_call_id = Some(*call);
        stop.runtime_task_id = Some(*task);
    }
}

fn trace_call_id_for_frame(
    frame: &DebugFrame,
    snapshot: &DebugSnapshot,
    trace_map: &TraceMap,
    call_stacks: &TraceCallStacks,
) -> Option<u64> {
    let task_id = snapshot.runtime_task_id?;
    let function_id = &trace_function_for_frame(frame, trace_map)?.id;
    let frame_index = snapshot
        .frames
        .iter()
        .position(|candidate| candidate.id == frame.id)?;
    let occurrence = snapshot.frames[..=frame_index]
        .iter()
        .filter(|candidate| {
            trace_function_for_frame(candidate, trace_map)
                .is_some_and(|function| function.id == *function_id)
        })
        .count()
        .saturating_sub(1);
    call_stacks
        .by_task
        .get(&task_id)?
        .iter()
        .rev()
        .filter(|(_, active_function)| active_function == function_id)
        .nth(occurrence)
        .map(|(call_id, _)| *call_id)
}

fn frame_line_range(
    frame: &DebugFrame,
    fallback_source: Option<&Path>,
) -> Option<(PathBuf, std::ops::Range<usize>)> {
    let source_path = frame
        .source
        .as_deref()
        .or(fallback_source)?
        .canonicalize()
        .ok()?;
    let line = frame.line?;
    let source = fs::read_to_string(&source_path).ok()?;
    let mut line_start = 0usize;
    let line_range = source
        .split_inclusive('\n')
        .enumerate()
        .find_map(|(index, text)| {
            if index == line {
                Some(line_start..line_start + text.len())
            } else {
                line_start += text.len();
                None
            }
        })
        .or_else(|| {
            (line == source.bytes().filter(|byte| *byte == b'\n').count())
                .then_some(line_start..source.len())
        })?;
    Some((source_path, line_range))
}

fn trace_function_for_frame<'a>(
    frame: &DebugFrame,
    trace_map: &'a TraceMap,
) -> Option<&'a super::tracing::TraceFunction> {
    let source_path = frame
        .source
        .as_ref()
        .and_then(|path| path.canonicalize().ok());
    let named = trace_map
        .functions
        .iter()
        .filter(|function| trace_frame_name_matches(&frame.name, function))
        .collect::<Vec<_>>();
    let source_matched = named
        .iter()
        .copied()
        .filter(|function| {
            source_path.as_ref().is_some_and(|source_path| {
                function.source_path.canonicalize().ok().as_ref() == Some(source_path)
            })
        })
        .collect::<Vec<_>>();
    if source_matched.len() == 1 {
        return source_matched.first().copied();
    }
    if let Some(source_path) = source_path
        && let Some((_, line_range)) = frame_line_range(frame, None)
    {
        if let Some(function) = source_matched.iter().copied().find(|function| {
            function.source_range.start <= line_range.start
                && line_range.start < function.source_range.end
        }) {
            return Some(function);
        }
        if source_matched.len() > 1 {
            return None;
        }
        if let Some(function) = trace_map.functions.iter().find(|function| {
            function.source_path.canonicalize().ok().as_ref() == Some(&source_path)
                && function.source_range.start <= line_range.start
                && line_range.start < function.source_range.end
        }) {
            return Some(function);
        }
    }
    (named.len() == 1).then(|| named[0])
}

fn trace_frame_name_matches(frame_name: &str, function: &super::tracing::TraceFunction) -> bool {
    let demangled_path = frame_name.split('(').next().unwrap_or(frame_name).trim();
    if frame_name == function.name
        || frame_name.ends_with(&format!("::{}", function.name))
        || demangled_path.ends_with(&format!("::{}", function.name))
    {
        return true;
    }
    let Some((_, crate_and_path)) = function.id.split_once(" (") else {
        return false;
    };
    let Some((crate_name, function_path)) = crate_and_path.split_once(")::") else {
        return false;
    };
    demangled_path.ends_with(&format!("{crate_name}::{function_path}"))
}

fn breakpoint_should_pause(
    client: &mut DapClient,
    snapshot: &DebugSnapshot,
    hit_breakpoints: &[u64],
    breakpoints: &BTreeMap<u64, DebugBreakpoint>,
    hit_counts: &mut BTreeMap<u64, u64>,
    output: &Reporter,
) -> Result<bool> {
    if hit_breakpoints.is_empty() {
        return Ok(true);
    }
    let mut known_breakpoint = false;
    let mut should_pause = false;
    for id in hit_breakpoints {
        let Some(breakpoint) = breakpoints.get(id) else {
            should_pause = true;
            continue;
        };
        known_breakpoint = true;
        let hit_count = hit_counts.entry(*id).or_default();
        *hit_count = hit_count.saturating_add(1);
        if let Some(condition) = &breakpoint.hit_condition {
            match hit_condition_matches(*hit_count, condition) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    output.send(RunEvent::Output(format!(
                        "Breakpoint {id} has an invalid hit condition: {error:#}\n"
                    )));
                    should_pause = true;
                    continue;
                }
            }
        }
        if let Some(condition) = &breakpoint.condition {
            match evaluate_debug_expression(client, snapshot.selected_frame_id, condition) {
                Ok(value) if value.trim() == "true" => {}
                Ok(value) if value.trim() == "false" => continue,
                Ok(value) => {
                    output.send(RunEvent::Output(format!(
                        "Breakpoint {id} condition returned `{value}` instead of a bool; stopping.\n"
                    )));
                    should_pause = true;
                    continue;
                }
                Err(error) => {
                    output.send(RunEvent::Output(format!(
                        "Breakpoint {id} condition could not be evaluated: {error:#}; stopping.\n"
                    )));
                    should_pause = true;
                    continue;
                }
            }
        }
        if let Some(message) = &breakpoint.log_message {
            output.send(RunEvent::Output(format!(
                "{}\n",
                interpolate_log_message(client, snapshot.selected_frame_id, message)
            )));
        } else {
            should_pause = true;
        }
    }
    Ok(should_pause || !known_breakpoint)
}

fn hit_condition_matches(hit_count: u64, condition: &str) -> Result<bool> {
    let condition = condition.trim();
    anyhow::ensure!(!condition.is_empty(), "hit condition is empty");
    let operator = [">=", "<=", "==", "=", ">", "<", "%"]
        .into_iter()
        .find(|operator| condition.starts_with(operator));
    let Some(operator) = operator else {
        let target = condition
            .parse::<u64>()
            .with_context(|| format!("`{condition}` is not a hit count"))?;
        return Ok(hit_count == target);
    };
    let target = condition[operator.len()..]
        .trim()
        .parse::<u64>()
        .with_context(|| format!("`{condition}` has an invalid hit count"))?;
    Ok(match operator {
        ">=" => hit_count >= target,
        "<=" => hit_count <= target,
        "==" | "=" => hit_count == target,
        ">" => hit_count > target,
        "<" => hit_count < target,
        "%" => {
            anyhow::ensure!(target != 0, "hit count modulus cannot be zero");
            hit_count.is_multiple_of(target)
        }
        _ => unreachable!(),
    })
}

fn evaluate_debug_expression(
    client: &mut DapClient,
    frame_id: i64,
    expression: &str,
) -> Result<String> {
    let body = client.request(
        "evaluate",
        serde_json::json!({
            "expression": expression,
            "frameId": frame_id,
            "context": "watch",
        }),
        Duration::from_secs(15),
    )?;
    body.get("result")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .context("DAP evaluate returned no expression value")
}

fn interpolate_log_message(client: &mut DapClient, frame_id: i64, message: &str) -> String {
    let mut rendered = String::new();
    let mut cursor = 0;
    while cursor < message.len() {
        let remaining = &message[cursor..];
        if remaining.starts_with("{{") {
            rendered.push('{');
            cursor += 2;
            continue;
        }
        if remaining.starts_with("}}") {
            rendered.push('}');
            cursor += 2;
            continue;
        }
        if remaining.starts_with('{')
            && let Some(end) = remaining[1..].find('}')
        {
            let expression = remaining[1..end + 1].trim();
            if expression.is_empty() {
                rendered.push_str("{}");
            } else {
                match evaluate_debug_expression(client, frame_id, expression) {
                    Ok(value) => rendered.push_str(&value),
                    Err(error) => rendered.push_str(&format!("<error: {error:#}>")),
                }
            }
            cursor += end + 2;
            continue;
        }
        let Some(character) = remaining.chars().next() else { break };
        rendered.push(character);
        cursor += character.len_utf8();
    }
    rendered
}

// Some adapters expose storage for the entire function, including slots whose
// initializers have not run. Only hide a name if there is no earlier binding.
fn pending_bindings(function: &TraceFunction, line: usize) -> BTreeSet<String> {
    use syn::{spanned::Spanned, visit::Visit};
    let Ok(source) = fs::read_to_string(&function.source_path) else {
        return BTreeSet::new();
    };
    let Some(text) = source.get(function.source_range.clone()) else {
        return BTreeSet::new();
    };
    let mut lines = source.split_inclusive('\n');
    let start = lines.by_ref().take(line).map(str::len).sum::<usize>();
    let Some(current) = lines.next() else {
        return BTreeSet::new();
    };
    let end = start + current.trim_end().len();
    if end <= function.source_range.start || start >= function.source_range.end {
        return BTreeSet::new();
    }
    let Ok(item) = syn::parse_str::<syn::ItemFn>(text) else {
        return BTreeSet::new();
    };
    struct Bindings<'s> {
        source: &'s str,
        offset: usize,
        start: usize,
        end: usize,
        seen: BTreeSet<String>,
        pending: BTreeSet<String>,
    }
    impl<'ast> Visit<'ast> for Bindings<'_> {
        fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
            self.seen.insert(pat.ident.to_string());
            syn::visit::visit_pat_ident(self, pat);
        }
        fn visit_local(&mut self, local: &'ast syn::Local) {
            let range = local.span().byte_range();
            let after = self.offset + range.end;
            // A trailing comment does not advance execution past the initializer.
            let pending_init = after >= self.end
                || (after >= self.start
                    && self.source[after..self.end].trim_start().starts_with("//"));
            if self.offset + range.start >= self.end || (pending_init && local.init.is_some()) {
                for ident in super::tracing::pattern_identifiers(&local.pat) {
                    let name = ident.to_string();
                    if !self.seen.contains(&name) {
                        self.pending.insert(name);
                    }
                }
            }
            syn::visit::visit_local(self, local);
        }
        fn visit_item(&mut self, _: &'ast syn::Item) {}
        fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}
    }
    let mut bindings = Bindings {
        source: &source,
        offset: function.source_range.start,
        start,
        end,
        seen: BTreeSet::new(),
        pending: BTreeSet::new(),
    };
    bindings.visit_item_fn(&item);
    bindings.pending
}

// Hover is inspection only. Walk DAP variables instead of asking the adapter
// to evaluate Rust expressions (including overloaded indexing).
// Only calculate offsets from primitive values already reported by the
// selected frame. Never send an expression to DAP evaluate for a hover.
#[derive(Debug)]
enum HoverOffset {
    Literal(usize),
    Local(String, Vec<HoverMember>),
    Binary(char, Box<Self>, Box<Self>),
}

impl HoverOffset {
    fn parse(expr: &syn::Expr, depth: usize) -> Option<Self> {
        if depth > 24 {
            return None;
        }
        let child = |e| Self::parse(e, depth + 1);
        match expr {
            syn::Expr::Lit(l) => {
                let syn::Lit::Int(n) = &l.lit else {
                    return None;
                };
                matches!(n.suffix(), "" | "usize")
                    .then(|| n.base10_parse().ok())
                    .flatten()
                    .map(Self::Literal)
            }
            syn::Expr::Path(p) if p.qself.is_none() => {
                Some(Self::Local(p.path.get_ident()?.to_string(), Vec::new()))
            }
            syn::Expr::Field(f) => {
                let Self::Local(name, mut fields) = child(&f.base)? else {
                    return None;
                };
                fields.push(match &f.member {
                    syn::Member::Named(name) => HoverMember::Field(name.to_string()),
                    syn::Member::Unnamed(index) => HoverMember::Tuple(index.index),
                });
                Some(Self::Local(name, fields))
            }
            syn::Expr::Reference(r) if r.mutability.is_none() => child(&r.expr),
            syn::Expr::Paren(p) => child(&p.expr),
            syn::Expr::Group(g) => child(&g.expr),
            syn::Expr::Binary(b) => {
                let op = match b.op {
                    syn::BinOp::Add(_) => '+',
                    syn::BinOp::Sub(_) => '-',
                    syn::BinOp::Mul(_) => '*',
                    _ => return None,
                };
                Some(Self::Binary(
                    op,
                    Box::new(child(&b.left)?),
                    Box::new(child(&b.right)?),
                ))
            }
            _ => None,
        }
    }

    fn resolve(
        &self,
        mut client: Option<&mut DapClient>,
        locals: &[DebugVariable],
        budget: &mut usize,
    ) -> Result<usize> {
        *budget = budget
            .checked_sub(1)
            .context("Index expression exceeds preview limit")?;
        match self {
            Self::Literal(n) => Ok(*n),
            Self::Local(name, fields) => {
                let mut matches = locals.iter().filter(|v| v.name == *name);
                let local = matches
                    .next()
                    .with_context(|| format!("{name} is unavailable in this frame"))?;
                anyhow::ensure!(matches.next().is_none(), "Ambiguous index {name}");
                let mut local = local.clone();
                for field in fields {
                    *budget = budget
                        .checked_sub(1)
                        .context("Index field path exceeds preview limit")?;
                    local = hover_child(client.as_deref_mut(), local, field, None)?;
                }
                let ty = local.type_name.as_deref().unwrap_or("unknown");
                anyhow::ensure!(
                    matches!(
                        ty,
                        "usize"
                            | "unsigned long long"
                            | "unsigned long"
                            | "unsigned int"
                            | "unsigned __int64"
                    ),
                    "Index {name} must be usize, debugger reported {}",
                    ty
                );
                let value = local.value.trim();
                if let Some(hex) = value.strip_prefix("0x") {
                    usize::from_str_radix(hex, 16)
                } else {
                    value.parse::<usize>()
                }
                .with_context(|| format!("Unreadable index {name}"))
            }
            Self::Binary(op, left, right) => {
                let (a, b) = (
                    left.resolve(client.as_deref_mut(), locals, budget)?,
                    right.resolve(client, locals, budget)?,
                );
                match op {
                    '+' => a.checked_add(b),
                    '-' => a.checked_sub(b),
                    '*' => a.checked_mul(b),
                    _ => None,
                }
                .context("Index arithmetic overflow")
            }
        }
    }
}

#[derive(Debug)]
enum HoverMember {
    Field(String),
    Tuple(u32),
    Index(HoverOffset),
}

fn hover_path(text: &str) -> Option<(String, Vec<HoverMember>)> {
    let expr = syn::parse_str::<syn::Expr>(text).ok()?;
    let mut current = &expr;
    let mut members = Vec::new();
    loop {
        current = match current {
            syn::Expr::Path(path) if path.qself.is_none() => {
                let root = path.path.get_ident()?.to_string();
                members.reverse();
                return Some((root, members));
            }
            syn::Expr::Field(field) => {
                members.push(match &field.member {
                    syn::Member::Named(name) => HoverMember::Field(name.to_string()),
                    syn::Member::Unnamed(index) => HoverMember::Tuple(index.index),
                });
                &field.base
            }
            syn::Expr::Index(index) => {
                members.push(HoverMember::Index(HoverOffset::parse(&index.index, 0)?));
                &index.expr
            }
            syn::Expr::Reference(reference) if reference.mutability.is_none() => &reference.expr,
            syn::Expr::Paren(paren) => &paren.expr,
            syn::Expr::Group(group) => &group.expr,
            _ => return None,
        };
    }
}

// Preview offset pins using the same checked reads as an indexed local.
// Without a local operand there is no frame type to anchor an unsuffixed literal.
fn hover_arithmetic(text: &str) -> Option<HoverOffset> {
    fn has_local(offset: &HoverOffset) -> bool {
        match offset {
            HoverOffset::Local(..) => true,
            HoverOffset::Literal(_) => false,
            HoverOffset::Binary(_, left, right) => has_local(left) || has_local(right),
        }
    }
    let expr = syn::parse_str::<syn::Expr>(text).ok()?;
    let offset = HoverOffset::parse(&expr, 0)?;
    (matches!(offset, HoverOffset::Binary(..)) && has_local(&offset)).then_some(offset)
}

pub fn safe_hover_expression(text: &str) -> bool {
    hover_path(text).is_some() || hover_arithmetic(text).is_some()
}

const HOVER_PREVIEW_LIMIT: usize = 6;

/// Resolve only captured data. Never reuse a DAP reference from a previous stop.
pub fn recorded_pin_value(
    locals: &[DebugVariable],
    expression: &str,
) -> Result<DebugVariable> {
    inspect_hover(None, locals, hover_path(expression), expression)
}

fn inspect_hover(
    mut client: Option<&mut DapClient>,
    locals: &[DebugVariable],
    path: Option<(String, Vec<HoverMember>)>,
    expression: &str,
) -> Result<DebugVariable> {
    let Some((root, members)) = path else {
        let offset = hover_arithmetic(expression).context("Pin is not a readable local path")?;
        let mut budget = 32;
        let value = offset.resolve(client.as_deref_mut(), locals, &mut budget)?;
        return Ok(DebugVariable {
            next_page: None,
            name: expression.into(),
            value: value.to_string(),
            type_name: Some("computed offset".into()),
            variables_reference: None,
            children: None,
            expanded: false,
        });
    };
    let mut value = locals
        .iter()
        .find(|v| v.name == root)
        .with_context(|| format!("{root} is unavailable in this frame"))?
        .clone();
    let mut budget = 32;
    for member in members {
        let offset = match &member {
            HoverMember::Index(expr) => {
                Some(expr.resolve(client.as_deref_mut(), locals, &mut budget)?)
            }
            _ => None,
        };
        value = hover_child(client.as_deref_mut(), value, &member, offset)?;
    }
    if let Some(client) = client
        && value.children.is_none()
        && let Some(reference) = value.variables_reference
    {
        // One extra field signals truncation to the five-field tooltip.
        value.children = query_variables(client, reference, HOVER_PREVIEW_LIMIT).ok();
    }
    Ok(value)
}

fn hover_child(
    client: Option<&mut DapClient>,
    mut value: DebugVariable,
    member: &HoverMember,
    offset: Option<usize>,
) -> Result<DebugVariable> {
    let children = match (offset, value.children.take()) {
        (Some(index), children) if children.as_ref().is_none_or(|items| index >= items.len()) => {
            anyhow::ensure!(
                index < i32::MAX as usize,
                "Index exceeds the debugger range"
            );
            query_variable_page(
                client.context("Element not recorded")?,
                value.variables_reference.context("No elements available")?,
                Some(index),
                1,
                0,
            )?
        }
        (_, Some(children)) => children,
        (_, None) => query_variables(
            client.context("Field not recorded")?,
            value.variables_reference.context("No fields available")?,
            128,
        )?,
    };
    children
        .into_iter()
        .find(|child| match member {
            HoverMember::Field(field) => child.name == *field,
            HoverMember::Tuple(i) => {
                child.name == format!("__{i}")
                    || child.name == i.to_string()
                    || child.name == format!("[{i}]")
            }
            HoverMember::Index(_) => offset
                .is_some_and(|i| child.name == format!("[{i}]") || child.name == i.to_string()),
        })
        .context("Field or element unavailable in this frame")
}

fn query_watch_values(
    client: &mut DapClient,
    frame_id: i64,
    frames: &[DebugFrame],
    trace_map: &TraceMap,
    locals: &mut Vec<DebugVariable>,
    watches: &[DebugWatch],
) -> Vec<DebugWatchValue> {
    let frame = frames.iter().find(|frame| frame.id == frame_id);
    let function = frame.and_then(|frame| trace_function_for_frame(frame, trace_map));
    let function_id = function.map(|function| function.id.as_str());
    let pending = function
        .zip(frame.and_then(|frame| frame.binding_line.or(frame.line)))
        .map(|(function, line)| pending_bindings(function, line))
        .unwrap_or_default();
    locals.retain(|local| !pending.contains(&local.name));
    watches
        .iter()
        .map(|watch| {
            let outside = watch
                .function_id
                .as_deref()
                .is_some_and(|expected| function_id != Some(expected));
            let path = hover_path(&watch.expression);
            let name = path
                .as_ref()
                .map(|(root, _)| root.as_str())
                .unwrap_or_else(|| {
                    watch
                        .expression
                        .trim()
                        .split(['.', '['])
                        .next()
                        .unwrap_or_default()
                });
            if outside || pending.contains(name) {
                return DebugWatchValue {
                    id: watch.id,
                    name: watch.name.clone(),
                    expression: watch.expression.clone(),
                    last_executed_value: None,
                    value: String::new(),
                    type_name: None,
                    variables_reference: None,
                    children: None,
                    expanded: false,
                    error: Some(
                        if outside {
                            "Watch is not in scope for the selected graph function"
                        } else {
                            "Waiting for the local binding to be initialized"
                        }
                        .into(),
                    ),
                };
            }
            let local = locals.iter().find(|local| local.name == watch.expression);
            let fallback = watch.inline_offset.as_deref().filter(|_| local.is_none());
            if watch.id == u64::MAX || fallback.is_some() {
                let inspected = if let Some(offset) = fallback {
                    inspect_hover(Some(client), locals, None, offset)
                } else {
                    inspect_hover(Some(client), locals, path, &watch.expression)
                };
                let mut result = DebugWatchValue {
                    id: watch.id,
                    name: watch.name.clone(),
                    expression: watch.expression.clone(),
                    last_executed_value: None,
                    value: String::new(),
                    type_name: None,
                    variables_reference: None,
                    children: None,
                    expanded: false,
                    error: None,
                };
                match inspected {
                    Ok(value) => {
                        result.value = value.value;
                        result.type_name = value.type_name;
                        result.variables_reference = value.variables_reference;
                        result.children = value.children;
                    }
                    Err(error) => result.error = Some(error.to_string()),
                }
                return result;
            }
            let response = client.request(
                "evaluate",
                serde_json::json!({
                    "expression": watch.expression,
                    "frameId": frame_id,
                    "context": "watch",
                }),
                Duration::from_secs(15),
            );
            match response {
                Ok(body) => DebugWatchValue {
                    id: watch.id,
                    name: watch.name.clone(),
                    expression: watch.expression.clone(),
                    last_executed_value: None,
                    value: body
                        .get("result")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            local.map_or_else(
                                || "<no value>".to_owned(),
                                |local| local.value.clone(),
                            )
                        }),
                    type_name: body
                        .get("type")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| local.and_then(|local| local.type_name.clone())),
                    variables_reference: body
                        .get("variablesReference")
                        .and_then(serde_json::Value::as_i64)
                        .filter(|reference| *reference != 0)
                        .or_else(|| local.and_then(|local| local.variables_reference)),
                    children: None,
                    expanded: false,
                    error: None,
                },
                Err(error) => DebugWatchValue {
                    id: watch.id,
                    name: watch.name.clone(),
                    expression: watch.expression.clone(),
                    last_executed_value: None,
                    value: String::new(),
                    type_name: None,
                    variables_reference: None,
                    children: None,
                    expanded: false,
                    error: Some(format!("{error:#}")),
                },
            }
        })
        .collect()
}

fn record_runtime_watch_values(
    events: &[TraceEvent],
    watches: &mut TraceWatchValues,
    call_stacks: &mut TraceCallStacks,
) {
    for event in events {
        call_stacks.record(event);
        let key = (event.task_id, event.call_id);
        match &event.kind {
            TraceEventKind::Watch { name, value, .. } => {
                watches
                    .entry(key)
                    .or_default()
                    .insert((event.function_id.clone(), name.clone()), value.clone());
            }
            TraceEventKind::FunctionExit => {
                watches.remove(&key);
            }
            TraceEventKind::Gap { .. } => watches.clear(),
            _ => {}
        }
    }
}

fn apply_runtime_watch_values(
    snapshot: &mut DebugSnapshot,
    trace_map: &TraceMap,
    watch_values: &TraceWatchValues,
) {
    let Some(function_id) = snapshot
        .frames
        .iter()
        .find(|frame| frame.id == snapshot.selected_frame_id)
        .and_then(|frame| trace_function_for_frame(frame, trace_map))
        .map(|function| function.id.clone())
    else {
        return;
    };
    let values = snapshot
        .runtime_task_id
        .zip(snapshot.runtime_call_id)
        .and_then(|key| watch_values.get(&key));
    for watch in &mut snapshot.watches {
        watch.last_executed_value = None;
        let expression = watch.expression.trim();
        if watch.error.is_some() || !is_simple_debug_identifier(expression) {
            continue;
        }
        if let Some(value) =
            values.and_then(|values| values.get(&(function_id.clone(), expression.to_owned())))
        {
            watch.last_executed_value = Some(value.clone());
        }
    }
}

fn mask_unentered_top_frame(
    snapshot: &mut DebugSnapshot,
    trace_map: &TraceMap,
    call_stacks: &TraceCallStacks,
    watches: &[DebugWatch],
) {
    if snapshot
        .frames
        .first()
        .is_none_or(|frame| frame.id != snapshot.selected_frame_id)
    {
        return;
    }
    let mut mapped_frames = Vec::new();
    for frame in &snapshot.frames {
        let Some(function) = trace_function_for_frame(frame, trace_map) else {
            continue;
        };
        let duplicate_runtime_trampoline = mapped_frames.last().copied()
            == Some(function.id.as_str())
            && frame.name == function.name;
        if !duplicate_runtime_trampoline {
            mapped_frames.push(function.id.as_str());
        }
    }
    let Some(pending_function) = mapped_frames.first().copied() else {
        return;
    };
    let pending_entry = call_stacks.by_task.values().any(|stack| {
        let active_frames = stack
            .iter()
            .rev()
            .map(|(_, function_id)| function_id.as_str())
            .collect::<Vec<_>>();
        active_frames.len() < mapped_frames.len()
            && !active_frames.is_empty()
            && mapped_frames.ends_with(&active_frames)
    });
    if !pending_entry {
        return;
    }

    snapshot.locals.clear();
    for value in &mut snapshot.watches {
        let Some(watch) = watches.iter().find(|watch| watch.id == value.id) else {
            continue;
        };
        let belongs_to_pending_frame = watch.function_id.as_deref() == Some(pending_function)
            || (watch.function_id.is_none() && is_simple_debug_identifier(watch.expression.trim()));
        if !belongs_to_pending_frame {
            continue;
        }
        value.last_executed_value = None;
        value.value.clear();
        value.type_name = None;
        value.variables_reference = None;
        value.children = None;
        value.expanded = false;
        value.error = Some("Waiting for the function body to execute".into());
    }
}

fn is_simple_debug_identifier(expression: &str) -> bool {
    let mut bytes = expression.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
        && bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
}

fn query_locals(client: &mut DapClient, frame_id: i64) -> Result<Vec<DebugVariable>> {
    let scopes = client
        .request(
            "scopes",
            serde_json::json!({ "frameId": frame_id }),
            Duration::from_secs(15),
        )
        .context("DAP scopes request failed")?;
    let mut variables = Vec::new();
    for scope in scopes
        .get("scopes")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let scope_name = scope
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if !matches!(scope_name, "Local" | "Locals" | "Arguments") {
            continue;
        }
        let Some(reference) = scope
            .get("variablesReference")
            .and_then(serde_json::Value::as_i64)
            .filter(|reference| *reference != 0)
        else {
            continue;
        };
        let scope_variables =
            query_variables(client, reference, 128usize.saturating_sub(variables.len()))
                .with_context(|| format!("DAP variables request failed for {scope_name}"))?;
        variables.extend(scope_variables);
        if variables.len() >= 128 {
            break;
        }
    }
    Ok(variables)
}

fn query_user_locals(client: &mut DapClient, frame_id: i64) -> Result<Vec<DebugVariable>> {
    let mut locals = query_locals(client, frame_id)?;
    capture_receiver_fields(client, &mut locals);
    retain_user_variables(&mut locals);
    Ok(locals)
}

// DAP variable handles expire on resume. Keep one level for the stop history.
fn capture_receiver_fields(client: &mut DapClient, locals: &mut [DebugVariable]) {
    if let Some(receiver) = locals.iter_mut().find(|local| local.name == "self")
        && receiver.children.is_none()
        && let Some(reference) = receiver.variables_reference
    {
        receiver.children = first_variable_page(client, reference).ok();
    }
}

fn retain_user_variables(variables: &mut Vec<DebugVariable>) {
    variables.retain(|variable| !variable.name.starts_with("_rbp_"));
    for variable in variables {
        if let Some(children) = &mut variable.children {
            retain_user_variables(children);
        }
    }
}

const VARIABLE_PAGE_SIZE: usize = 128;

fn find_variable_page(
    snapshot: &mut DebugSnapshot,
    token: u64,
) -> Option<(i64, &mut Vec<DebugVariable>)> {
    fn search(
        reference: Option<i64>,
        fields: &mut Vec<DebugVariable>,
        token: u64,
    ) -> Option<(i64, &mut Vec<DebugVariable>)> {
        if fields.last().and_then(|child| child.next_page) == Some(token) {
            return Some((reference?, fields));
        }
        fields
            .iter_mut()
            .find_map(|field| search(field.variables_reference, field.children.as_mut()?, token))
    }
    search(None, &mut snapshot.locals, token).or_else(|| {
        snapshot
            .watches
            .iter_mut()
            .find_map(|watch| search(watch.variables_reference, watch.children.as_mut()?, token))
    })
}

fn first_variable_page(client: &mut DapClient, reference: i64) -> Result<Vec<DebugVariable>> {
    let mut fields = Vec::new();
    load_variable_page(client, reference, &mut fields)?;
    Ok(fields)
}

fn load_variable_page(
    client: &mut DapClient,
    reference: i64,
    fields: &mut Vec<DebugVariable>,
) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_PAGE: AtomicU64 = AtomicU64::new(1);
    let start = fields.len();
    let mut page = query_variable_page(client, reference, None, VARIABLE_PAGE_SIZE + 1, start)?;
    // Some adapters honor count but ignore start. Verify the prefix before
    // falling back to a larger request, keeping already expanded children.
    if start > 0
        && page.len() >= VARIABLE_PAGE_SIZE
        && page
            .iter()
            .zip(fields.iter())
            .all(|(new, old)| new.name == old.name)
    {
        page = query_variables(client, reference, start + VARIABLE_PAGE_SIZE + 1)?
            .into_iter()
            .skip(start)
            .collect();
    }
    if let Some(last) = fields.last_mut() {
        last.next_page = None;
    }
    if page.len() > VARIABLE_PAGE_SIZE {
        page.truncate(VARIABLE_PAGE_SIZE);
        page[VARIABLE_PAGE_SIZE - 1].next_page = Some(NEXT_PAGE.fetch_add(1, Ordering::Relaxed));
    }
    fields.extend(page);
    Ok(())
}

fn query_variables(
    client: &mut DapClient,
    reference: i64,
    count: usize,
) -> Result<Vec<DebugVariable>> {
    query_variable_page(client, reference, None, count, 0)
}

fn query_variable_page(
    client: &mut DapClient,
    reference: i64,
    index: Option<usize>,
    count: usize,
    start: usize,
) -> Result<Vec<DebugVariable>> {
    let mut args = serde_json::json!({ "variablesReference": reference, "count": count });
    if start != 0 {
        args["start"] = start.into();
    }
    if let Some(index) = index {
        args["filter"] = "indexed".into();
        args["start"] = index.into();
    }
    let body = client
        .request("variables", args, Duration::from_secs(15))
        .context("DAP variables request failed")?;
    // Some adapters ignore paging and send the entire array. Match the
    // requested element before limiting how many children we materialize.
    let names = index.map(|i| (i.to_string(), format!("[{i}]")));
    Ok(body
        .get("variables")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| {
            names.as_ref().is_none_or(|(plain, bracketed)| {
                item.get("name")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|name| name == plain || name == bracketed)
            })
        })
        .take(count)
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?;
            Some(DebugVariable {
                next_page: None,
                name: name.to_owned(),
                value: item
                    .get("value")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("<unavailable>")
                    .to_owned(),
                type_name: item
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                variables_reference: item
                    .get("variablesReference")
                    .and_then(serde_json::Value::as_i64)
                    .filter(|reference| *reference != 0),
                children: None,
                expanded: false,
            })
        })
        .collect())
}

fn variable_at_mut<'a>(
    variables: &'a mut [DebugVariable],
    path: &[usize],
) -> Option<&'a mut DebugVariable> {
    let (index, remaining) = path.split_first()?;
    let variable = variables.get_mut(*index)?;
    if remaining.is_empty() {
        Some(variable)
    } else {
        variable_at_mut(variable.children.as_mut()?, remaining)
    }
}

// A partially mapped Rust function can have source statements after its last
// graph node. Stop at the next sibling statement before another call takes over.
fn unmapped_step_line(function: &TraceFunction, line: usize) -> Option<usize> {
    use syn::{spanned::Spanned, visit::Visit};
    let source = fs::read_to_string(&function.source_path).ok()?;
    let mut lines = source.split_inclusive('\n');
    let start = lines.by_ref().take(line).map(str::len).sum::<usize>();
    let end = start + lines.next()?.len();
    struct Next {
        line: std::ops::Range<usize>,
        next: Option<usize>,
    }
    impl<'ast> Visit<'ast> for Next {
        fn visit_block(&mut self, block: &'ast syn::Block) {
            for pair in block.stmts.windows(2) {
                let current = pair[0].span().byte_range();
                let next = pair[1].span().byte_range().start;
                if current.start < self.line.end
                    && self.line.start < current.end
                    && next >= self.line.end
                {
                    self.next = Some(next);
                }
            }
            syn::visit::visit_block(self, block);
        }
    }
    let mut finder = Next {
        line: start..end,
        next: None,
    };
    finder.visit_file(&syn::parse_file(&source).ok()?);
    let offset = finder.next?;
    if !function.source_range.contains(&offset)
        || function
            .nodes
            .iter()
            .any(|node| node.source_range.contains(&offset))
    {
        return None;
    }
    Some(source_line_for_offset(&source, offset))
}

fn trace_node_step_breakpoints(
    command: &DebugCommand,
    snapshot: &DebugSnapshot,
    trace_map: &TraceMap,
    runtime_graph_breakpoints_enabled: bool,
    stopped_at_node_entry: bool,
) -> Vec<DebugBreakpoint> {
    let selected_index = snapshot
        .frames
        .iter()
        .position(|frame| frame.id == snapshot.selected_frame_id);
    let selected_frame = selected_index.and_then(|index| snapshot.frames.get(index));
    let selected_line = selected_frame.and_then(|frame| frame.line);
    let selected_function_id = selected_frame
        .and_then(|frame| trace_function_for_frame(frame, trace_map))
        .map(|function| function.id.as_str());
    let caller_frame = selected_index.and_then(|index| {
        snapshot
            .frames
            .iter()
            .skip(index + 1)
            .find(|frame| trace_function_for_frame(frame, trace_map).is_some())
    });
    let caller_line = caller_frame.and_then(|frame| frame.line);
    let caller_function_id = caller_frame
        .and_then(|frame| trace_function_for_frame(frame, trace_map))
        .map(|function| function.id.as_str());
    let functions = match command {
        DebugCommand::StepInto
            if selected_index
                .and_then(|index| snapshot.frames.get(index))
                .and_then(|frame| trace_function_for_frame(frame, trace_map))
                .is_some() =>
        {
            trace_map.functions.iter().collect::<Vec<_>>()
        }
        DebugCommand::StepInto => Vec::new(),
        DebugCommand::StepOver => selected_index
            .into_iter()
            .flat_map(|index| snapshot.frames.iter().skip(index).take(2))
            .filter_map(|frame| trace_function_for_frame(frame, trace_map))
            .collect(),
        DebugCommand::StepOut => selected_index
            .into_iter()
            .flat_map(|index| snapshot.frames.iter().skip(index + 1))
            .find_map(|frame| trace_function_for_frame(frame, trace_map))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    };
    if runtime_graph_breakpoints_enabled {
        let targets = functions
            .into_iter()
            .flat_map(|function| {
                let reads = trace_map.variable_reads.get(&function.id);
                function
                    .nodes
                    .iter()
                    .filter(move |node| !reads.is_some_and(|ids| ids.contains(&node.id)))
                    .map(move |node| (function.source_path.clone(), function.id.clone(), node.id))
            })
            .filter(|(_, function, node)| {
                // A source breakpoint fires before the node guard on the same line.
                // A runtime stop has already crossed that guard and may revisit it.
                stopped_at_node_entry
                    || matches!(command, DebugCommand::StepOut)
                    || !snapshot
                        .executed_node
                        .as_ref()
                        .is_some_and(|(id, current)| id == function && current == node)
            })
            .collect::<BTreeSet<_>>();
        let mut steps = targets
            .into_iter()
            .enumerate()
            .map(|(index, (path, function_id, node_id))| DebugBreakpoint {
                id: u64::MAX.saturating_sub(2_000_000 + u64::try_from(index).unwrap_or(0)),
                path,
                line: 0,
                trace_node: Some((function_id, node_id)),
                condition: None,
                hit_condition: None,
                log_message: None,
            })
            .collect::<Vec<_>>();
        let fallback = match command {
            DebugCommand::StepOver => selected_frame.zip(selected_line),
            DebugCommand::StepOut => caller_frame.zip(caller_line),
            _ => None,
        };
        if let Some((frame, line)) = fallback
            && let Some(function) = trace_function_for_frame(frame, trace_map)
            && let Some(line) = unmapped_step_line(function, line)
        {
            steps.push(DebugBreakpoint {
                id: u64::MAX - 1_000_000,
                path: function.source_path.clone(),
                line,
                ..Default::default()
            });
        }
        return steps;
    }
    let mut locations = BTreeSet::new();
    for function in functions {
        if function
            .source_path
            .to_string_lossy()
            .starts_with("blueprint-graph://")
        {
            continue;
        }
        let Ok(source) = fs::read_to_string(&function.source_path) else {
            continue;
        };
        let first_statement = first_function_statement_offset(&source, function);
        let reads = trace_map.variable_reads.get(&function.id);
        for node in &function.nodes {
            if reads.is_some_and(|ids| ids.contains(&node.id))
                || node.source_range.start > source.len()
                || !source.is_char_boundary(node.source_range.start)
            {
                continue;
            }
            if matches!(command, DebugCommand::StepInto | DebugCommand::StepOver)
                && snapshot
                    .executed_node
                    .as_ref()
                    .is_some_and(|(function_id, node_id)| {
                        function_id == &function.id && *node_id == node.id
                    })
            {
                continue;
            }
            let offset = first_statement
                .filter(|offset| {
                    node.source_range.start <= *offset && *offset < node.source_range.end
                })
                .unwrap_or(node.source_range.start);
            let line = source_line_for_offset(&source, offset);
            if matches!(command, DebugCommand::StepOver)
                && selected_function_id == Some(function.id.as_str())
                && selected_line.is_some_and(|current_line| line <= current_line)
            {
                continue;
            }
            if matches!(command, DebugCommand::StepOut)
                && caller_function_id == Some(function.id.as_str())
                && caller_line.is_some_and(|current_line| line <= current_line)
            {
                continue;
            }
            locations.insert((function.source_path.clone(), line));
        }
    }
    locations
        .into_iter()
        .enumerate()
        .map(|(index, (path, line))| DebugBreakpoint {
            id: u64::MAX.saturating_sub(1_000_000 + u64::try_from(index).unwrap_or(0)),
            path,
            line,
            trace_node: None,
            condition: None,
            hit_condition: None,
            log_message: None,
        })
        .collect()
}

fn first_function_statement_offset(source: &str, function: &TraceFunction) -> Option<usize> {
    use syn::{spanned::Spanned, visit::Visit};

    struct FirstStatement {
        function_name: String,
        function_range: std::ops::Range<usize>,
        offset: Option<usize>,
    }

    impl FirstStatement {
        fn record(&mut self, name: &str, range: std::ops::Range<usize>, block: &syn::Block) {
            if name == self.function_name
                && self.function_range.start < range.end
                && range.start < self.function_range.end
            {
                self.offset = block
                    .stmts
                    .first()
                    .map(|statement| statement.span().byte_range().start);
            }
        }
    }

    impl<'ast> Visit<'ast> for FirstStatement {
        fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
            self.record(
                &item.sig.ident.to_string(),
                item.span().byte_range(),
                &item.block,
            );
            syn::visit::visit_item_fn(self, item);
        }

        fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
            self.record(
                &item.sig.ident.to_string(),
                item.span().byte_range(),
                &item.block,
            );
            syn::visit::visit_impl_item_fn(self, item);
        }
    }

    let mut first_statement = FirstStatement {
        function_name: function.name.clone(),
        function_range: function.source_range.clone(),
        offset: None,
    };
    first_statement.visit_file(&syn::parse_file(source).ok()?);
    first_statement.offset
}

fn trace_entry_breakpoints(trace_map: &TraceMap) -> Vec<DebugBreakpoint> {
    let mut locations = BTreeSet::new();
    for function in &trace_map.functions {
        let Some(node) = function.nodes.first() else {
            continue;
        };
        let Ok(source) = std::fs::read_to_string(&function.source_path) else {
            continue;
        };
        let first_statement = first_function_statement_offset(&source, function);
        if node.source_range.start > source.len()
            || !source.is_char_boundary(node.source_range.start)
        {
            continue;
        }
        let offset = first_statement
            .filter(|offset| node.source_range.start <= *offset && *offset < node.source_range.end)
            .unwrap_or(node.source_range.start);
        let line = source_line_for_offset(&source, offset);
        locations.insert((function.source_path.clone(), line));
    }
    locations
        .into_iter()
        .enumerate()
        .map(|(index, (path, line))| DebugBreakpoint {
            id: u64::MAX - u64::try_from(index).unwrap_or(u64::MAX / 2),
            path,
            line,
            trace_node: None,
            condition: None,
            hit_condition: None,
            log_message: None,
        })
        .collect()
}

fn macro_call_fallback_line_at(path: &Path, line: usize) -> Option<usize> {
    use syn::{spanned::Spanned, visit::Visit};

    struct MacroLocations {
        line_range: std::ops::Range<usize>,
        invocation_end: Option<usize>,
    }

    impl<'ast> Visit<'ast> for MacroLocations {
        fn visit_expr_macro(&mut self, expression: &'ast syn::ExprMacro) {
            let range = expression.mac.span().byte_range();
            if range.start <= self.line_range.end && self.line_range.start <= range.end {
                self.invocation_end = Some(range.end);
            }
            syn::visit::visit_expr_macro(self, expression);
        }
    }

    let source = fs::read_to_string(path).ok()?;
    let line_start = source
        .split_inclusive('\n')
        .take(line)
        .map(str::len)
        .sum::<usize>();
    let line_len = source.split_inclusive('\n').nth(line).map_or(0, str::len);
    let line_range = line_start..line_start.saturating_add(line_len.max(1));
    let parsed = syn::parse_file(&source).ok()?;
    let mut locations = MacroLocations {
        line_range,
        invocation_end: None,
    };
    locations.visit_file(&parsed);
    let after_line = source_line_for_offset(&source, locations.invocation_end?) + 1;
    source
        .split_inclusive('\n')
        .enumerate()
        .skip(after_line)
        .find_map(|(line, text)| {
            let text = text.trim();
            (!text.is_empty() && !text.starts_with('}') && !text.starts_with("//")).then_some(line)
        })
}

fn source_line_for_offset(source: &str, offset: usize) -> usize {
    source[..offset.min(source.len())]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
}

fn update_runtime_debug_object(events_path: Option<&Path>, selected: Option<u64>) -> Result<()> {
    let Some(events_path) = events_path else {
        return Ok(());
    };
    let value = selected.map_or_else(String::new, |id| id.to_string());
    fs::write(events_path.with_extension("debug-object-filter"), value)
        .context("Could not update the active debug object")
}

fn update_runtime_graph_breakpoints(
    trace_events_path: Option<&Path>,
    breakpoints: &[DebugBreakpoint],
    scoped_call_ids: &BTreeMap<u64, BTreeSet<u64>>,
    scoped_task_ids: &BTreeMap<u64, u64>,
) -> Result<()> {
    let Some(trace_events_path) = trace_events_path else {
        return Ok(());
    };
    let path = trace_events_path.with_extension("graph-breakpoints");
    let contents = breakpoints
        .iter()
        .filter_map(|breakpoint| {
            let (function, node) = breakpoint.trace_node.as_ref()?;
            let task_id = scoped_task_ids.get(&breakpoint.id).copied();
            match (scoped_call_ids.get(&breakpoint.id), task_id) {
                (Some(call_ids), Some(task_id)) if !call_ids.is_empty() => Some(
                    call_ids
                        .iter()
                        .map(|call_id| format!("{function}\t{}\t{call_id}\t{task_id}\n", node.0))
                        .collect::<String>(),
                ),
                (Some(call_ids), None) if !call_ids.is_empty() => Some(
                    call_ids
                        .iter()
                        .map(|call_id| format!("{function}\t{}\t{call_id}\n", node.0))
                        .collect::<String>(),
                ),
                (_, Some(task_id)) => Some(format!("{function}\t{}\t0\t{task_id}\n", node.0)),
                _ => Some(format!("{function}\t{}\n", node.0)),
            }
        })
        .collect::<String>();
    let parent = path
        .parent()
        .context("Graph breakpoint file has no directory")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(contents.as_bytes())?;
    temporary.persist(path)?;
    Ok(())
}

fn resume_runtime_graph_pause(trace_events_path: Option<&Path>, gate_id: u64) -> Result<()> {
    let Some(trace_events_path) = trace_events_path else {
        return Ok(());
    };
    let mut resume = OpenOptions::new()
        .create(true)
        .append(true)
        .open(trace_events_path.with_extension("graph-resume"))?;
    writeln!(resume, "{gate_id}")?;
    Ok(())
}

fn runtime_graph_breakpoint_hits(
    events: &[TraceEvent],
    breakpoints: &[DebugBreakpoint],
    scoped_call_ids: &BTreeMap<u64, BTreeSet<u64>>,
    scoped_task_ids: &BTreeMap<u64, u64>,
) -> Vec<RuntimeGraphStop> {
    events
        .iter()
        .filter_map(|event| {
            if !matches!(event.kind, TraceEventKind::NodeEnter) {
                return None;
            }
            let node = event.node_id?;
            let ids = breakpoints
                .iter()
                .filter(|breakpoint| {
                    breakpoint
                        .trace_node
                        .as_ref()
                        .is_some_and(|(function, target_node)| {
                            function == &event.function_id
                                && *target_node == node
                                && scoped_call_ids
                                    .get(&breakpoint.id)
                                    .is_none_or(|call_ids| call_ids.contains(&event.call_id))
                                && scoped_task_ids
                                    .get(&breakpoint.id)
                                    .is_none_or(|task_id| *task_id == event.task_id)
                        })
                })
                .map(|breakpoint| breakpoint.id)
                .collect::<Vec<_>>();
            (!ids.is_empty()).then(|| RuntimeGraphStop {
                function_id: event.function_id.clone(),
                node_id: node,
                breakpoint_ids: ids,
                call_id: event.call_id,
                task_id: event.task_id,
                gate_id: event.sequence,
            })
        })
        .collect()
}

fn apply_dap_breakpoints(
    client: &mut DapClient,
    breakpoints: &[DebugBreakpoint],
    adapter_ids: &mut AdapterBreakpoints,
    source_breakpoint_ids: &mut BTreeMap<PathBuf, Vec<(u64, usize)>>,
    breakpoint_specs: &mut BTreeMap<u64, DebugBreakpoint>,
    output: &Reporter,
    runtime_graph_breakpoints_enabled: bool,
) {
    let mut grouped = BTreeMap::<PathBuf, Vec<&DebugBreakpoint>>::new();
    let active_ids = breakpoints
        .iter()
        .map(|breakpoint| breakpoint.id)
        .collect::<BTreeSet<_>>();
    breakpoint_specs.retain(|id, _| active_ids.contains(id));
    for breakpoint in breakpoints {
        if runtime_graph_breakpoints_enabled && let Some((_, _)) = &breakpoint.trace_node {
            breakpoint_specs.insert(breakpoint.id, breakpoint.clone());
            output.send(RunEvent::BreakpointResolution {
                id: breakpoint.id,
                line: Some(breakpoint.line),
                message: Some("Bound to runtime graph node entry".into()),
            });
            continue;
        }
        grouped
            .entry(breakpoint.path.clone())
            .or_default()
            .push(breakpoint);
    }
    let mut paths = source_breakpoint_ids
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    paths.extend(grouped.keys().cloned());
    for path in paths {
        let source_breakpoints = grouped.remove(&path).unwrap_or_default();
        let old_ids = source_breakpoint_ids
            .get(&path)
            .into_iter()
            .flatten()
            .map(|(id, _)| *id)
            .collect::<BTreeSet<_>>();
        adapter_ids.retain(|_, (breakpoint_id, _)| !old_ids.contains(breakpoint_id));
        breakpoint_specs.retain(|id, _| !old_ids.contains(id));
        for breakpoint in &source_breakpoints {
            breakpoint_specs.insert(breakpoint.id, (*breakpoint).clone());
        }
        let mut requested_breakpoints = source_breakpoints
            .iter()
            .map(|breakpoint| (*breakpoint, breakpoint.line, false))
            .collect::<Vec<_>>();
        let first_resolved = match set_dap_source_breakpoints(client, &path, &requested_breakpoints)
        {
            Ok(resolved) => resolved,
            Err(error) => {
                let message = format!("DAP rejected source breakpoints: {error:#}");
                for breakpoint in source_breakpoints {
                    output.send(RunEvent::BreakpointResolution {
                        id: breakpoint.id,
                        line: None,
                        message: Some(message.clone()),
                    });
                }
                continue;
            }
        };
        let mut resolved = first_resolved;
        let mut fallback_breakpoints = Vec::new();
        for (index, breakpoint) in source_breakpoints.iter().enumerate() {
            let verified = resolved
                .get(index)
                .and_then(|item| item.get("verified"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            if !verified
                && let Some(line) = macro_call_fallback_line_at(&breakpoint.path, breakpoint.line)
                && line != breakpoint.line
            {
                fallback_breakpoints.push((*breakpoint, line, true));
            }
        }
        if !fallback_breakpoints.is_empty() {
            requested_breakpoints.extend(fallback_breakpoints);
            match set_dap_source_breakpoints(client, &path, &requested_breakpoints) {
                Ok(replacement) => resolved = replacement,
                Err(error) => {
                    let message = format!("DAP rejected macro fallback breakpoints: {error:#}");
                    for breakpoint in source_breakpoints {
                        output.send(RunEvent::BreakpointResolution {
                            id: breakpoint.id,
                            line: None,
                            message: Some(message.clone()),
                        });
                    }
                    continue;
                }
            }
        }
        source_breakpoint_ids.insert(
            path.clone(),
            requested_breakpoints
                .iter()
                .map(|(breakpoint, line, _)| (breakpoint.id, *line))
                .collect(),
        );
        let mut resolutions = BTreeMap::<u64, (Option<usize>, Option<String>)>::new();
        for (index, (source_breakpoint, requested_line, macro_fallback)) in
            requested_breakpoints.iter().enumerate()
        {
            let item = resolved.get(index);
            let verified = item
                .and_then(|item| item.get("verified"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            if let Some(adapter_id) = item
                .and_then(|item| item.get("id"))
                .and_then(serde_json::Value::as_u64)
            {
                let resolved_line = item
                    .and_then(|bp| bp.get("line"))
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|line| line.checked_sub(1))
                    .map(|line| line as usize);
                let binding_line = if *macro_fallback {
                    Some(*requested_line)
                } else {
                    resolved_line.filter(|line| {
                        *line > *requested_line
                            && Some(*line) == macro_call_fallback_line_at(&path, *requested_line)
                    })
                };
                adapter_ids.insert(adapter_id, (source_breakpoint.id, binding_line));
            }
            let resolution = resolutions
                .entry(source_breakpoint.id)
                .or_insert((None, Some("DAP has not resolved this breakpoint".into())));
            if verified {
                resolution.0 = Some(source_breakpoint.line);
                resolution.1 = if *macro_fallback {
                    Some("Resolved through the next executable statement after a macro".into())
                } else {
                    item.and_then(|item| item.get("message"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                };
            } else if !*macro_fallback
                && let Some(message) = item
                    .and_then(|item| item.get("message"))
                    .and_then(serde_json::Value::as_str)
            {
                resolution.1 = Some(message.to_owned());
            }
        }
        for source_breakpoint in &source_breakpoints {
            let (line, message) = resolutions
                .remove(&source_breakpoint.id)
                .unwrap_or((None, Some("DAP has not resolved this breakpoint".into())));
            output.send(RunEvent::BreakpointResolution {
                id: source_breakpoint.id,
                line,
                message,
            });
        }
    }
}

fn set_dap_source_breakpoints(
    client: &mut DapClient,
    path: &Path,
    breakpoints: &[(&DebugBreakpoint, usize, bool)],
) -> Result<Vec<serde_json::Value>> {
    let requested = breakpoints
        .iter()
        .map(|(_, line, _)| serde_json::json!({ "line": line + 1 }))
        .collect::<Vec<_>>();
    let body = client.request(
        "setBreakpoints",
        serde_json::json!({
            "source": { "path": dap_source_path(path) },
            "breakpoints": requested,
            "sourceModified": false,
        }),
        Duration::from_secs(15),
    )?;
    Ok(body
        .get("breakpoints")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default())
}

fn cargo_artifact(path: &Path, target: &DebugTarget) -> Result<PathBuf> {
    let target_name = target.name.as_str();
    let file = File::open(path)
        .with_context(|| format!("Could not read Cargo build log {}", path.display()))?;
    let mut found = None;
    for line in BufReader::new(file).lines() {
        let line = line?;
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if message.get("reason").and_then(serde_json::Value::as_str) != Some("compiler-artifact")
            || message
                .get("target")
                .and_then(|target| target.get("name"))
                .and_then(serde_json::Value::as_str)
                != Some(target_name)
            || (!target.package_id.is_empty() && message["package_id"] != target.package_id)
            || (!target.kinds.is_empty()
                && message["target"]["kind"] != serde_json::json!(target.kinds))
            || message["profile"]["test"].as_bool().unwrap_or(false) != target.is_test
        {
            continue;
        }
        if let Some(executable) = message
            .get("executable")
            .and_then(serde_json::Value::as_str)
        {
            let path = PathBuf::from(executable);
            anyhow::ensure!(
                found.as_ref().is_none_or(|old| old == &path),
                "Multiple executables for {target_name}. Select one Cargo target"
            );
            found = Some(path);
        }
    }
    found.with_context(|| format!("Cargo did not report an executable for `{target_name}`"))
}

// Adapter ID -> editor breakpoint and optional post-macro statement.
type AdapterBreakpoints = BTreeMap<u64, (u64, Option<usize>)>;

fn dap_breakpoint_id(
    breakpoint: &serde_json::Value,
    adapter_ids: &AdapterBreakpoints,
    source_breakpoints: &BTreeMap<PathBuf, Vec<(u64, usize)>>,
) -> Option<u64> {
    if let Some(id) = breakpoint
        .get("id")
        .and_then(serde_json::Value::as_u64)
        .and_then(|id| adapter_ids.get(&id).map(|hit| hit.0))
    {
        return Some(id);
    }
    let path = breakpoint
        .get("source")
        .and_then(|source| source.get("path"))
        .and_then(serde_json::Value::as_str)?;
    let path = PathBuf::from(path)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(path));
    let candidates = source_breakpoints.get(&path)?;
    let line = breakpoint
        .get("line")
        .and_then(serde_json::Value::as_u64)
        .and_then(|line| usize::try_from(line).ok())
        .and_then(|line| line.checked_sub(1));
    if let Some(line) = line
        && let Some((id, _)) = candidates.iter().find(|(_, requested)| *requested == line)
    {
        return Some(*id);
    }
    (candidates.len() == 1).then(|| candidates[0].0)
}

fn dap_source_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(path) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{path}");
        }
        if let Some(path) = path.strip_prefix(r"\\?\") {
            return path.to_owned();
        }
    }
    path.into_owned()
}

fn write_trace_map(directory: &Path, trace_map: &TraceMap) -> Result<PathBuf> {
    let path = directory.join("trace-map.json");
    let bytes = serde_json::to_vec(trace_map).context("Could not serialize trace source map")?;
    fs::write(&path, bytes).with_context(|| format!("Could not write {}", path.display()))?;
    Ok(path)
}

fn set_trace_environment(
    command: &mut Command,
    trace_map: &TraceMap,
    path: &Path,
    events_path: &Path,
) {
    command
        .env(
            "RUST_BLUEPRINT_TRACE_BUILD_ID",
            trace_map.build_id.to_string(),
        )
        .env("RUST_BLUEPRINT_TRACE_MAP", path)
        .env("RUST_BLUEPRINT_TRACE_EVENTS", events_path);
}

/// Registry dependencies may be no_std and must never receive the trace runtime.
/// Cargo invokes the IDE binary as `RUSTC_WORKSPACE_WRAPPER` for trace builds. It runs
/// before the normal UI starts and instruments only mapped source files in a
/// temporary sibling file, leaving project sources unchanged.
pub fn run_trace_rustc_wrapper() -> Option<i32> {
    let mut arguments = std::env::args_os().skip(1);
    let compiler = arguments.next();
    let rustc_invocation = compiler.as_ref().is_some_and(|compiler| {
        Path::new(compiler)
            .file_stem()
            .is_some_and(|name| name == "rustc")
    });
    (std::env::var_os("RUST_BLUEPRINT_TRACE_WRAPPER").is_some() && rustc_invocation).then(|| {
        match trace_rustc_wrapper() {
            Ok(code) => code,
            Err(error) => {
                eprintln!("Rust Blueprint trace wrapper failed: {error:#}");
                1
            }
        }
    })
}

fn trace_rustc_wrapper() -> Result<i32> {
    use std::ffi::OsString;

    let mut arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    let rustc = arguments
        .first()
        .cloned()
        .context("Cargo did not provide the rustc executable")?;
    arguments.remove(0);
    let mut command = Command::new(rustc);
    // The GUI wrapper has no parent console. Without CREATE_NO_WINDOW each
    // compiler invocation can briefly open a terminal during Debug or Trace.
    hide_console(&mut command);
    let map_path = std::env::var_os("RUST_BLUEPRINT_TRACE_MAP").map(PathBuf::from);
    let mut temporary_sources = None;
    if let Some(map_path) = map_path.filter(|path| path.is_file()) {
        let map: TraceMap = serde_json::from_slice(&fs::read(map_path)?)?;
        let source = arguments
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, argument)| {
                let path = Path::new(argument);
                (path.extension().is_some_and(|extension| extension == "rs") && path.is_file())
                    .then(|| (index, path.to_owned()))
            });
        if let Some((index, source_path)) = source {
            let canonical_source = source_path.canonicalize()?;
            let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
                .map(PathBuf::from)
                .or_else(|| source_path.parent().map(Path::to_owned))
                .context("Cargo did not provide the package source directory")?;
            let temporary = prepare_trace_sources(&canonical_source, &manifest_dir, &map)?;
            if let Some(path) = temporary.files.get(&canonical_source) {
                arguments[index] = OsString::from(path);
                for (original, temporary) in &temporary.files {
                    arguments.push(OsString::from(format!(
                        "--remap-path-prefix={}={}",
                        temporary.display(),
                        original.display()
                    )));
                }
                temporary_sources = Some(temporary);
            }
        }
    }
    let status = command
        .args(arguments)
        .status()
        .context("Could not invoke rustc")?;
    drop(temporary_sources);
    Ok(status.code().unwrap_or(1))
}

struct TemporaryTraceSources {
    files: std::collections::BTreeMap<PathBuf, PathBuf>,
    runtime_file: Option<PathBuf>,
}

impl Drop for TemporaryTraceSources {
    fn drop(&mut self) {
        for path in self.files.values() {
            let _ = fs::remove_file(path);
        }
        if let Some(path) = &self.runtime_file {
            let _ = fs::remove_file(path);
        }
    }
}

fn external_snapshot_schemas(workspace: &Path, build: BuildId) -> BTreeMap<String, String> {
    let mut schemas = BTreeMap::new();
    let Some(manifest) = fs::read_to_string(workspace.join("Cargo.toml"))
        .ok()
        .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
    else {
        return schemas;
    };
    let Some(requested) = manifest
        .get("package")
        .and_then(|p| p.get("metadata"))
        .and_then(|m| m.get("rust-blueprint"))
        .and_then(|bp| bp.get("trace-structs"))
        .and_then(|types| types.as_array())
    else {
        return schemas;
    };
    for path in requested.iter().filter_map(|item| item.as_str()) {
        let Some((dependency, name)) = path.split_once("::") else {
            continue;
        };
        let Some(spec) = manifest
            .get("dependencies")
            .and_then(|deps| deps.get(dependency))
        else {
            continue;
        };
        if spec.get("optional").and_then(|flag| flag.as_bool()) == Some(true) {
            continue;
        }
        let Some(dir) = spec.get("path").and_then(|p| p.as_str()) else {
            continue;
        };
        let dir = workspace.join(dir);
        let Ok(dep_manifest) = fs::read_to_string(dir.join("Cargo.toml")) else {
            continue;
        };
        let Ok(dep_manifest) = dep_manifest.parse::<toml_edit::DocumentMut>() else {
            continue;
        };
        if dep_manifest.get("lib").is_some() {
            continue;
        }
        let Ok(source) = fs::read_to_string(dir.join("src/lib.rs")) else {
            continue;
        };
        if let Some(code) = super::tracing::external_snapshot_impl(build, dependency, name, &source)
        {
            schemas.insert(path.into(), code);
        }
    }
    schemas
}

fn prepare_trace_sources(
    root: &Path,
    workspace: &Path,
    trace_map: &TraceMap,
) -> Result<TemporaryTraceSources> {
    let tree = super::rust_modules::ModuleTree::read_with(&crate::storage::Disk, root, workspace);
    let mut source_files = tree
        .files()
        .filter_map(|(path, _)| path.canonicalize().ok())
        .collect::<std::collections::BTreeSet<_>>();
    source_files.insert(root.canonicalize()?);
    let mut temporary = TemporaryTraceSources {
        files: std::collections::BTreeMap::new(),
        runtime_file: None,
    };
    for (index, source) in source_files.iter().enumerate() {
        let parent = source.parent().context("Trace source has no parent")?;
        let mut reserved = None;
        for suffix in index..index + 1000 {
            let path = parent.join(format!(
                ".rust_blueprint_trace_{}_{}.rs",
                std::process::id(),
                suffix
            ));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => {
                    reserved = Some(path);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        temporary.files.insert(
            source.clone(),
            reserved.context("Could not reserve a temporary trace source")?,
        );
    }

    let root_parent = root.parent().context("Trace root has no parent")?;
    let mut runtime_file = None;
    for suffix in 0..1000 {
        let path = root_parent.join(format!(
            ".rust_blueprint_trace_{}_runtime_{suffix}.rs",
            std::process::id()
        ));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => {
                runtime_file = Some(path);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    let runtime_file = runtime_file.context("Could not reserve temporary trace runtime")?;
    temporary.runtime_file = Some(runtime_file.clone());
    fs::write(
        &runtime_file,
        super::tracing::runtime_module_source(trace_map.build_id),
    )?;

    let source_texts = source_files
        .iter()
        .map(|source| {
            fs::read_to_string(source)
                .with_context(|| format!("Could not read trace source {}", source.display()))
                .map(|text| (source.clone(), text))
        })
        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
    let parsed_sources = source_texts
        .iter()
        .map(|(source, text)| {
            syn::parse_file(text)
                .with_context(|| format!("Could not parse trace source {}", source.display()))
        })
        .collect::<Result<Vec<_>>>()?;
    let external = external_snapshot_schemas(workspace, trace_map.build_id);
    let mut workspace_trace_types = external.keys().cloned().collect::<BTreeSet<_>>();
    for parsed in &parsed_sources {
        workspace_trace_types.extend(super::tracing::generated_trace_snapshot_types(parsed));
    }
    loop {
        let previous_count = workspace_trace_types.len();
        for parsed in &parsed_sources {
            workspace_trace_types.extend(super::tracing::generated_trace_snapshot_aliases(
                parsed,
                &workspace_trace_types,
            ));
        }
        if workspace_trace_types.len() == previous_count {
            break;
        }
    }
    let stable_debug_object_types =
        super::tracing::stable_debug_object_types(&source_texts, trace_map, trace_path_identity);

    let manifest_dir = workspace.to_owned();
    let package_prefix = format!("{} (", manifest_dir.join("Cargo.toml").display());
    for (source, destination) in &temporary.files {
        let source_text = source_texts
            .get(source)
            .context("Trace source content is missing")?;
        let functions = trace_map
            .functions
            .iter()
            .filter(|function| {
                function
                    .source_path
                    .canonicalize()
                    .is_ok_and(|path| path == *source)
                    && (function.id.starts_with(&package_prefix)
                        || function.id.starts_with("active document::"))
            })
            .cloned()
            .collect();
        let scoped_map = TraceMap {
            build_id: trace_map.build_id,
            variable_reads: BTreeMap::new(),
            functions,
            watches: trace_map
                .watches
                .iter()
                .filter(|watch| {
                    trace_map.functions.iter().any(|function| {
                        function.id == watch.function_id
                            && function
                                .source_path
                                .canonicalize()
                                .is_ok_and(|path| path == *source)
                    })
                })
                .cloned()
                .collect(),
        };
        let references =
            super::rust_modules::trace_module_references(&crate::storage::Disk, source, source == root, &manifest_dir)?;
        let path_edits = references
            .into_iter()
            .filter_map(|reference| {
                let destination = temporary.files.get(&reference.source)?;
                let attribute = format!("#[path = {:?}]", destination.to_string_lossy());
                let (range, replacement) = if let Some(range) = reference.path_attribute {
                    (range, attribute)
                } else {
                    let offset = reference.declaration.start;
                    (offset..offset, format!("{attribute} "))
                };
                Some((range, replacement))
            })
            .collect::<Vec<_>>();
        let runtime_file = (source == root).then_some(runtime_file.as_path());
        let mut instrumented =
            super::tracing::instrument_code_with_paths_and_runtime_and_objects_and_trace_types(
                source_text,
                &scoped_map,
                source == root,
                &path_edits,
                runtime_file,
                &stable_debug_object_types,
                Some(&workspace_trace_types),
            )?;
        if source == root {
            // Record the build identity in rustc dep-info. A cached program must
            // always be instrumented again for the new session and source map.
            instrumented.push_str("\nconst _: ::std::option::Option<&str> = ::std::option_env!(\"RUST_BLUEPRINT_TRACE_BUILD_ID\");\n");
            for implementation in external.values() { instrumented.push_str(implementation); }
        }
        fs::write(destination, instrumented)?;
    }
    Ok(temporary)
}

struct DiagnosticSource<'a> {
    root: &'a Path,
    generated: Option<&'a Path>,
}

#[derive(Default)]
struct BuildDiagnostics {
    finished: Option<bool>,
    has_error: bool,
    tests: CargoTestSummary,
}

#[derive(Default)]
struct CargoTestSummary {
    result_seen: bool,
    passed: u64,
    failed: u64,
    ignored: u64,
    filtered_out: u64,
    failed_names: Vec<String>,
}

impl CargoTestSummary {
    fn observe_line(&mut self, line: &str) {
        let line = line.trim();
        if let Some(test) = line
            .strip_prefix("test ")
            .and_then(|line| line.strip_suffix(" ... FAILED"))
        {
            self.failed_names.push(test.to_owned());
        }
        let Some((_, summary)) = line.split_once("test result:") else {
            return;
        };
        self.result_seen = true;
        for pair in summary.split_whitespace().collect::<Vec<_>>().windows(2) {
            let Ok(count) = pair[0].parse::<u64>() else {
                continue;
            };
            match pair[1].trim_end_matches([';', ',']) {
                "passed" => self.passed += count,
                "failed" => self.failed += count,
                "ignored" => self.ignored += count,
                "filtered" => self.filtered_out += count,
                _ => {}
            }
        }
    }

    fn status(&self, status: ExitStatus, build_failed: bool) -> String {
        if !self.result_seen {
            return if build_failed || !status.success() {
                format!("Test build failed ({status}); full compiler output is in Console")
            } else if status.success() {
                "Cargo test finished; test result format was not recognized. Full output is in Console".into()
            } else {
                format!(
                    "Cargo test failed ({status}); result format was not recognized. Full output is in Console"
                )
            };
        }
        if build_failed {
            return format!(
                "Test build failed ({status}); compiler diagnostics are in Problems and Console"
            );
        }
        if self.failed > 0 || !status.success() {
            let names = if self.failed_names.is_empty() {
                String::new()
            } else {
                format!(" В· {}", self.failed_names.join(", "))
            };
            return format!(
                "Tests failed В· {} failed, {} passed, {} ignored{names}",
                self.failed, self.passed, self.ignored
            );
        }
        if self.passed == 0 && self.ignored > 0 {
            return format!("Tests skipped В· {} ignored", self.ignored);
        }
        if self.passed == 0 && self.ignored == 0 {
            return format!("No tests discovered В· {} filtered out", self.filtered_out);
        }
        format!(
            "Tests passed В· {} passed, {} ignored",
            self.passed, self.ignored
        )
    }
}

struct MonitoredResult {
    status: Option<ExitStatus>,
    build: BuildDiagnostics,
}

impl BuildDiagnostics {
    fn failure(&self, status: ExitStatus, stderr: &Path) -> Option<Problem> {
        if status.success() || self.finished == Some(true) || self.has_error {
            return None;
        }
        let message = File::open(stderr)
            .ok()
            .and_then(|file| {
                BufReader::new(file)
                    .lines()
                    .map_while(Result::ok)
                    .find_map(|line| line.strip_prefix("error: ").map(str::to_owned))
            })
            .unwrap_or_else(|| format!("Cargo build failed ({status}). See Console for details."));
        Some(Problem {
            explanation: String::new(),
            suggestions: vec![],
            moved_at: Vec::new(),
            related: Vec::new(),
            severity: Severity::Error,
            location: None,
            code: None,
            message,
        })
    }
}

#[expect(clippy::too_many_arguments, reason = "Keep process, output channels and cancellation handles separate")]
fn monitored(
    command: &mut Command,
    path: &Path,
    output: &Reporter,
    stop: &Receiver<()>,
    cargo_tree: bool,
    graceful_stop: bool,
    diagnostics: Option<DiagnosticSource<'_>>,
    trace_events: Option<&Path>,
) -> Result<MonitoredResult> {
    let file = File::create(path)?;
    let stderr = if diagnostics.is_some() {
        let path = path.with_extension("stderr");
        let file = File::create(&path)?;
        Some((file, File::open(&path)?))
    } else {
        None
    };
    let (stderr, mut stderr_log) = match stderr {
        Some((file, reader)) => (file, Some(reader)),
        None => (file.try_clone()?, None),
    };
    command
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(stderr))
        .stdin(if graceful_stop {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut log = BufReader::new(File::open(path)?);
    let mut child = command.spawn()?;
    let mut buffer = [0_u8; 8192];
    let mut partial_line = Vec::new();
    let mut build = BuildDiagnostics::default();
    let mut trace_reader = TraceEventReader::default();
    let mut stop_deadline = None;
    loop {
        if stop_deadline.is_none() {
            match stop.recv_timeout(Duration::from_millis(35)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                    if child.try_wait()?.is_some() {
                        return Ok(MonitoredResult {
                            status: None,
                            build,
                        });
                    }

                    if graceful_stop {
                        if let Some(mut stdin) = child.stdin.take() {
                            let _ = stdin.write_all(b"RUST_BLUEPRINT_STOP\n");
                        }
                        stop_deadline = Some(Instant::now() + Duration::from_secs(12));
                    } else {
                        if (!cargo_tree || !terminate_tree(child.id()).unwrap_or(false))
                            && let Err(error) = child.kill()
                            && child.try_wait()?.is_none()
                        {
                            return Err(error.into());
                        }
                        child.wait()?;
                        return Ok(MonitoredResult {
                            status: None,
                            build,
                        });
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        } else {
            thread::sleep(Duration::from_millis(35));
        }
        let status = child.try_wait()?;
        if let Some(path) = trace_events {
            let _ = trace_reader.read(path, output);
        }
        if let Some(deadline) = stop_deadline
            && status.is_none()
            && Instant::now() >= deadline
        {
            if (!cargo_tree || !terminate_tree(child.id()).unwrap_or(false))
                && let Err(error) = child.kill()
                && child.try_wait()?.is_none()
            {
                return Err(error.into());
            }
            child.wait()?;
            return Ok(MonitoredResult {
                status: None,
                build,
            });
        }
        if let Some(source) = &diagnostics {
            for _ in 0..if status.is_some() { usize::MAX } else { 128 } {
                let count = log.read_until(b'\n', &mut partial_line)?;
                if partial_line.ends_with(b"\n") || (status.is_some() && !partial_line.is_empty()) {
                    output.cargo_line(&partial_line, source, &mut build);
                    partial_line.clear();
                }
                if count == 0 {
                    break;
                }
            }
        }
        // Drain the file after exit, while checking cancellation between chunks of live output.
        if let Some(text_log) = stderr_log
            .as_mut()
            .map(|file| file as &mut dyn Read)
            .or_else(|| diagnostics.is_none().then_some(&mut log as &mut dyn Read))
        {
            loop {
                let len = text_log.read(&mut buffer)?;
                if len == 0 {
                    break;
                }
                output.send(RunEvent::Output(
                    String::from_utf8_lossy(&buffer[..len]).into_owned(),
                ));
                if status.is_none() {
                    break;
                }
            }
        }
        if let Some(status) = status {
            if stop_deadline.is_some() {
                return Ok(MonitoredResult {
                    status: None,
                    build,
                });
            }
            if diagnostics.is_some()
                && let Some(problem) = build.failure(status, &path.with_extension("stderr"))
            {
                output.send(RunEvent::Problem(Box::new(problem)));
            }
            if let Some(path) = trace_events {
                trace_reader.read(path, output);
            }
            return Ok(MonitoredResult {
                status: Some(status),
                build,
            });
        }
    }
}

fn record_drop(dropped: &mut Option<(u64, u64, u64)>, sequence: u64) {
    match dropped {
        Some((_, last, count)) if sequence == last.saturating_add(1) => {
            *last = sequence;
            *count = count.saturating_add(1);
        }
        Some((_, last, count)) => {
            *last = sequence;
            *count = count.saturating_add(1);
        }
        None => *dropped = Some((sequence, sequence, 1)),
    }
}

#[derive(Default)]
struct TraceEventReader {
    track_pauses: bool,
    paused: Duration,
    node_starts: BTreeMap<(u64, u64, crate::graph::NodeId), Vec<Duration>>,
    offset: u64,
    pending: Vec<u8>,
    last_sequence: u64,
}

impl TraceEventReader {
    fn discount_pauses(&mut self, event: &mut TraceEvent) {
        if matches!(event.kind, TraceEventKind::Gap { .. }) {
            self.node_starts.clear();
        }
        let Some(node) = event.node_id else { return };
        let key = (event.task_id, event.call_id, node);
        match &mut event.kind {
            TraceEventKind::NodeEnter => self.node_starts.entry(key).or_default().push(self.paused),
            TraceEventKind::NodeExit { duration_micros } => {
                if let Some(starts) = self.node_starts.get_mut(&key) {
                    if let (Some(start), Some(elapsed)) = (starts.pop(), duration_micros) {
                        let pause = self.paused.saturating_sub(start).as_micros();
                        *elapsed = elapsed.saturating_sub(pause.min(u64::MAX as u128) as u64);
                    }
                    if starts.is_empty() {
                        self.node_starts.remove(&key);
                    }
                }
            }
            _ => {}
        }
    }

    fn read(&mut self, path: &Path, output: &Reporter) -> Vec<TraceEvent> {
        let mut events = Vec::new();
        let Ok(metadata) = fs::metadata(path) else {
            return events;
        };
        if metadata.len() < self.offset {
            self.offset = 0;
            self.pending.clear();
        }
        let Ok(mut file) = File::open(path) else {
            return events;
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return events;
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return events;
        }
        self.offset = self.offset.saturating_add(bytes.len() as u64);
        self.pending.extend(bytes);
        while let Some(newline) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<_> = self.pending.drain(..=newline).collect();
            let Ok(mut event) = serde_json::from_slice::<TraceEvent>(&line[..line.len() - 1])
            else {
                continue;
            };
            if event.sequence > self.last_sequence.saturating_add(1) {
                self.node_starts.clear();
                output.trace(TraceEvent {
                    build_id: event.build_id,
                    sequence: event.sequence - 1,
                    function_id: String::new(),
                    node_id: None,
                    call_id: 0,
                    task_id: 0,
                    debug_object_id: None,
                    debug_object_name: None,
                    debug_object_key: None,
                    debug_object_snapshot: None,
                    kind: TraceEventKind::Gap {
                        first_sequence: self.last_sequence.saturating_add(1),
                        last_sequence: event.sequence - 1,
                        dropped: event.sequence - self.last_sequence - 1,
                    },
                });
            }
            self.last_sequence = event.sequence;
            if self.track_pauses {
                self.discount_pauses(&mut event);
            }
            output.trace(event.clone());
            events.push(event);
        }
        events
    }
}

fn supports_graceful_stop(root: &Path) -> bool {
    let Ok(source) = fs::read_to_string(root.join("Cargo.toml")) else {
        return false;
    };
    let Ok(document) = source.parse::<toml_edit::DocumentMut>() else {
        return false;
    };
    let is_http_template = document
        .get("package")
        .and_then(|item| item.get("metadata"))
        .and_then(|item| item.get("rust-blueprint"))
        .and_then(|item| item.get("template"))
        .and_then(toml_edit::Item::as_str)
        == Some("http-api");
    is_http_template
        && fs::read_to_string(root.join("src/main.rs"))
            .is_ok_and(|source| source.contains("RUST_BLUEPRINT_STOP"))
}

fn terminate_tree(pid: u32) -> Result<bool> {
    #[cfg(windows)]
    let mut command = Command::new("taskkill.exe");
    #[cfg(windows)]
    command.args(["/PID", &pid.to_string(), "/T", "/F"]);
    #[cfg(unix)]
    let mut command = Command::new("/bin/kill");
    #[cfg(unix)]
    command.args(["-KILL", "--", &format!("-{pid}")]);
    hide_console(&mut command);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    Ok(command
        .status()
        .context("Could not stop the Cargo process tree")?
        .success())
}

fn executable(target: &Path) -> Result<PathBuf> {
    let name = format!("blueprint-program{}", std::env::consts::EXE_SUFFIX);
    let default = target.join("debug").join(&name);
    if default.is_file() {
        return Ok(default);
    }
    for entry in fs::read_dir(target)? {
        let path = entry?.path().join("debug").join(&name);
        if path.is_file() {
            return Ok(path);
        }
    }
    anyhow::bail!("Cargo did not produce the generated program")
}

#[cfg(test)]
mod trace_tests {
    use super::*;

    #[test]
    fn recorded_pin_preview_never_fetches_missing_children() -> Result<()> {
        let scalar = |name: &str, value: &str| DebugVariable {
            next_page: None,
            name: name.into(),
            value: value.into(),
            type_name: Some("usize".into()),
            variables_reference: None,
            children: None,
            expanded: false,
        };
        let mut values = scalar("values", "Vec");
        values.variables_reference = Some(99);
        let mut locals = vec![
            scalar("width", "20"),
            scalar("y", "15"),
            scalar("x", "5"),
            values,
        ];
        assert_eq!(recorded_pin_value(&locals, "y * width + x")?.value, "305");
        assert!(recorded_pin_value(&locals, "values[0]").is_err());
        assert!(recorded_pin_value(&locals, "values.next()").is_err());
        locals[3].children = Some(vec![scalar("[0]", "42")]);
        assert_eq!(recorded_pin_value(&locals, "values[0]")?.value, "42");
        assert!(recorded_pin_value(&locals, "values[1]").is_err());
        Ok(())
    }

    #[test]
    fn hover_paths_only_allow_local_reads() {
        for expr in [
            "value",
            "(&data).items[2].name",
            "details.0.1",
            "items[1usize]",
            "items[i]",
            "items[((y) * width) + x]",
            "((y) * width) + x",
            "(x + y * ((&(self).dimensions).x))",
            "((&(self).values))[(x + y * ((&(self).dimensions).x))]",
        ] {
            assert!(safe_hover_expression(expr), "{expr}");
        }
        for expr in [
            "f()",
            "items[next()]",
            "items[i += 1]",
            "items[i.next()]",
            "&mut data",
            "data.take()",
            "*ptr",
            "a + b.next()",
            "1 + 2",
            "width / 0",
            "x * (y = 1)",
        ] {
            assert!(!safe_hover_expression(expr), "{expr}");
        }
    }

    #[test]
    fn pending_bindings_keep_arguments_and_previous_shadowed_values() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("locals.rs");
        let source = "// café\nfn demo(arg: u32) {\n    let before = 10;\n    let (left, right) = pair(); // not ready\n    let before = 20;\n    let arg = 7;\n    let later = 9;\n}";
        fs::write(&path, source)?;
        let function = TraceFunction {
            id: "fixture::demo".into(),
            name: "demo".into(),
            source_path: path,
            source_range: source.find("fn demo").context("Missing fixture source span")?..source.len(),
            nodes: vec![],
        };
        assert_eq!(
            pending_bindings(&function, 3),
            BTreeSet::from(["left".into(), "right".into(), "later".into()])
        );
        assert_eq!(
            pending_bindings(&function, 4),
            BTreeSet::from(["later".into()])
        );
        assert!(pending_bindings(&function, 7).is_empty());
        Ok(())
    }

    #[test]
    fn step_out_only_skips_the_original_source_hit_until_execution_moves_on() {
        let mut origin = StepOutOrigin {
            function: "recurse".into(),
            node: Some(crate::graph::NodeId(1)),
            thread: 1,
            frame_count: 0,
            call: Some(7),
            task: Some(2),
            source_ids: vec![5],
            attempts: 0,
        };
        let mut stop = DebugSnapshot {
            trace_sequence: None,
            stop_sequence: 1,
            reason: "breakpoint".into(),
            thread_id: 1,
            threads: vec![],
            frames: vec![],
            selected_frame_id: 0,
            locals: vec![],
            watches: vec![],
            runtime_call_id: Some(7),
            runtime_task_id: Some(2),
            executed_node: None,
            debuggee_process_id: None,
        };
        assert!(origin.repeated_source_hit(&stop, &[5]));
        assert!(!origin.repeated_source_hit(&stop, &[5, 6]));
        assert!(!origin.repeated_source_hit(&stop, &[]));
        stop.runtime_call_id = Some(8);
        assert!(!origin.repeated_source_hit(&stop, &[5]));
        stop.runtime_call_id = Some(7);
        stop.runtime_task_id = Some(3);
        assert!(!origin.repeated_source_hit(&stop, &[5]));
        stop.runtime_task_id = Some(2);
        let mut exit = TraceEvent {
            build_id: BuildId::fresh(),
            sequence: 1,
            function_id: "recurse".into(),
            node_id: origin.node,
            call_id: 8,
            task_id: 2,
            debug_object_id: None,
            debug_object_name: None,
            debug_object_key: None,
            debug_object_snapshot: None,
            kind: TraceEventKind::NodeExit {
                duration_micros: None,
            },
        };
        origin.observe_trace(std::slice::from_ref(&exit));
        assert!(origin.repeated_source_hit(&stop, &[5]));
        exit.call_id = 7;
        origin.observe_trace(&[exit]);
        assert!(!origin.repeated_source_hit(&stop, &[5]));
    }

    #[test]
    fn runtime_trace_identity_reads_hidden_call_and_task_locals() {
        let variables = vec![
            DebugVariable {
                next_page: None,
                name: "payload".into(),
                value: "i32 41".into(),
                type_name: Some("i32".into()),
                variables_reference: None,
                children: None,
                expanded: false,
            },
            DebugVariable {
                next_page: None,
                name: "_rbp_function_call_id_3".into(),
                value: "u64 7".into(),
                type_name: Some("u64".into()),
                variables_reference: None,
                children: None,
                expanded: false,
            },
            DebugVariable {
                next_page: None,
                name: "_rbp_function_task_id_3".into(),
                value: "u64 41".into(),
                type_name: Some("u64".into()),
                variables_reference: None,
                children: None,
                expanded: false,
            },
        ];

        assert_eq!(runtime_trace_identity(&variables), (Some(7), Some(41)));
        assert_eq!(runtime_trace_identity(&variables[..1]), (None, None));
    }

    #[test]
    fn source_breakpoints_skip_calls_from_unselected_debug_objects() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let events_path = directory.path().join("trace-events.jsonl");
        fs::write(events_path.with_extension("debug-object-filter"), "42")?;
        let mut call_stacks = TraceCallStacks::default();
        let event = |call_id, object_id| TraceEvent {
            build_id: crate::project::tracing::BuildId::fresh(),
            sequence: call_id,
            function_id: "fixture::Record::touch".into(),
            node_id: None,
            call_id,
            task_id: 1,
            debug_object_id: Some(object_id),
            debug_object_name: Some("Record".into()),
            debug_object_key: Some(format!("record-{object_id}")),
            debug_object_snapshot: None,
            kind: TraceEventKind::FunctionEnter,
        };
        call_stacks.record(&event(7, 42));
        call_stacks.record(&event(8, 99));
        let snapshot = |call_id| DebugSnapshot {
            trace_sequence: None,
            stop_sequence: 1,
            reason: "breakpoint".into(),
            thread_id: 1,
            threads: Vec::new(),
            frames: Vec::new(),
            selected_frame_id: 0,
            locals: Vec::new(),
            watches: Vec::new(),
            runtime_call_id: Some(call_id),
            runtime_task_id: Some(1),
            executed_node: None,
            debuggee_process_id: None,
        };

        assert!(!should_skip_object_scoped_breakpoint(
            "breakpoint",
            &[5],
            false,
            &snapshot(7),
            &call_stacks,
            Some(&events_path),
        ));
        assert!(should_skip_object_scoped_breakpoint(
            "breakpoint",
            &[5],
            false,
            &snapshot(8),
            &call_stacks,
            Some(&events_path),
        ));
        assert!(!should_skip_object_scoped_breakpoint(
            "pause",
            &[],
            false,
            &snapshot(8),
            &call_stacks,
            Some(&events_path),
        ));
        Ok(())
    }

    #[test]
    fn unentered_dap_frame_waits_for_runtime_trace_before_showing_locals() -> Result<()> {
        use crate::project::tracing::TraceFunction;

        let workspace = tempfile::tempdir()?;
        let source_path = workspace.path().join("main.rs");
        let source = "fn discount(amount: i32) -> i32 { amount }\nfn main() {}\n";
        fs::write(&source_path, source)?;
        let source_path = source_path.canonicalize()?;
        let discount_id = format!("{} (frame_fixture)::discount", workspace.path().display());
        let main_id = format!("{} (frame_fixture)::main", workspace.path().display());
        let mut trace_map = TraceMap::new();
        trace_map.add_function(TraceFunction {
            id: discount_id.clone(),
            name: "discount".into(),
            source_path: source_path.clone(),
            source_range: 0..source.len(),
            nodes: vec![],
        })?;
        trace_map.add_function(TraceFunction {
            id: main_id.clone(),
            name: "main".into(),
            source_path: source_path.clone(),
            source_range: 0..source.len(),
            nodes: vec![],
        })?;
        let snapshot = DebugSnapshot {
            trace_sequence: None,
            stop_sequence: 1,
            reason: "step".into(),
            thread_id: 1,
            threads: vec![DebugThread {
                id: 1,
                name: "main".into(),
            }],
            frames: vec![
                DebugFrame {
                    binding_line: None,
                    id: 10,
                    name: "static int frame_fixture::discount(int)".into(),
                    source: Some(source_path.clone()),
                    line: Some(0),
                },
                DebugFrame {
                    binding_line: None,
                    id: 11,
                    name: "void frame_fixture::main()".into(),
                    source: Some(source_path),
                    line: Some(1),
                },
            ],
            selected_frame_id: 10,
            locals: vec![DebugVariable {
                next_page: None,
                name: "amount".into(),
                value: "-953515936".into(),
                type_name: Some("i32".into()),
                variables_reference: None,
                children: None,
                expanded: false,
            }],
            watches: vec![DebugWatchValue {
                id: 1,
                name: "amount".into(),
                expression: "amount".into(),
                last_executed_value: Some("-953515936".into()),
                value: "-953515936".into(),
                type_name: Some("i32".into()),
                variables_reference: None,
                children: None,
                expanded: false,
                error: None,
            }],
            runtime_call_id: None,
            runtime_task_id: None,
            executed_node: None,
            debuggee_process_id: None,
        };
        let watches = vec![DebugWatch {
            inline_offset: None,
            id: 1,
            function_id: Some(discount_id.clone()),
            name: "amount".into(),
            expression: "amount".into(),
        }];
        let mut call_stacks = TraceCallStacks::default();
        call_stacks.by_task.insert(1, vec![(1, main_id)]);

        let mut waiting = snapshot.clone();
        mask_unentered_top_frame(&mut waiting, &trace_map, &call_stacks, &watches);
        assert!(waiting.locals.is_empty());
        assert_eq!(
            waiting.watches[0].error.as_deref(),
            Some("Waiting for the function body to execute")
        );
        assert!(waiting.watches[0].last_executed_value.is_none());

        call_stacks.record(&TraceEvent {
            build_id: trace_map.build_id,
            sequence: 2,
            function_id: discount_id,
            node_id: None,
            call_id: 2,
            task_id: 1,
            debug_object_id: None,
            debug_object_name: None,
            debug_object_key: None,
            debug_object_snapshot: None,
            kind: TraceEventKind::FunctionEnter,
        });
        let mut entered = snapshot;
        mask_unentered_top_frame(&mut entered, &trace_map, &call_stacks, &watches);
        assert_eq!(entered.locals.len(), 1);
        assert_eq!(entered.locals[0].value, "-953515936");
        let mut values = TraceWatchValues::new();
        for (task, call, value) in [(1, 2, "10"), (1, 3, "30"), (2, 2, "60")] {
            values.entry((task, call)).or_default().insert(
                (watches[0].function_id.clone().context("Missing watch function")?, "amount".into()),
                value.into(),
            );
        }
        for (task, call, expected) in [
            (1, 2, Some("10")),
            (1, 3, Some("30")),
            (2, 2, Some("60")),
            (2, 3, None),
        ] {
            entered.runtime_task_id = Some(task);
            entered.runtime_call_id = Some(call);
            apply_runtime_watch_values(&mut entered, &trace_map, &values);
            assert_eq!(entered.watches[0].last_executed_value.as_deref(), expected);
        }
        Ok(())
    }

    #[test]
    fn macro_call_line_falls_through_to_the_next_executable_statement() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("main.rs");
        fs::write(
            &source,
            "macro_rules! plus_one { ($value:expr) => { $value + 1 }; }\nfn main() {\n    let value = 1;\n    let expanded = plus_one!(value);\n    println!(\"{expanded}\");\n}\n",
        )?;
        assert_eq!(macro_call_fallback_line_at(&source, 3), Some(4));
        Ok(())
    }
    use crate::graph::NodeId;
    use crate::project::tracing::{TraceFunction, TraceNode};
    use std::ffi::OsStr;

    fn exit_status(code: i32) -> ExitStatus {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            ExitStatus::from_raw(code << 8)
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            ExitStatus::from_raw(code as u32)
        }
    }

    #[test]
    fn dap_hit_conditions_support_exact_counts_comparisons_and_modulus() -> Result<()> {
        assert!(hit_condition_matches(5, "5")?);
        assert!(!hit_condition_matches(4, "5")?);
        assert!(hit_condition_matches(5, ">= 5")?);
        assert!(hit_condition_matches(5, "% 5")?);
        assert!(!hit_condition_matches(4, "% 5")?);
        assert!(hit_condition_matches(5, "< 6")?);
        assert!(hit_condition_matches(5, "== 5")?);
        assert!(hit_condition_matches(5, "= 5")?);
        assert!(hit_condition_matches(5, "> 4")?);
        assert!(hit_condition_matches(5, "<= 5")?);
        assert!(hit_condition_matches(5, "five").is_err());
        assert!(hit_condition_matches(5, "% 0").is_err());
        Ok(())
    }

    #[test]
    fn dap_frame_without_source_maps_by_crate_qualified_function_name() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let source_path = workspace.path().join("src/lib.rs");
        fs::create_dir_all(source_path.parent().context("debug source directory")?)?;
        let source =
            "fn calculate(value: i32) -> i32 {\n    let result = value + 1;\n    result\n}\n";
        fs::write(&source_path, source)?;
        let node_start = source.find("let result").context("debug node")?;
        let node_end = source[node_start..]
            .find('\n')
            .map(|offset| node_start + offset + 1)
            .context("debug node line")?;
        let function_id = format!("{} (frame_fixture)::calculate", workspace.path().display());
        let mut trace_map = TraceMap::new();
        trace_map.add_function(TraceFunction {
            id: function_id.clone(),
            name: "calculate".into(),
            source_path: source_path.canonicalize()?,
            source_range: 0..source.len(),
            nodes: vec![TraceNode {
                id: NodeId(77),
                source_range: node_start..node_end,
            }],
        })?;
        let frame = DebugFrame {
            binding_line: None,
            id: 1,
            name: "static int frame_fixture::calculate(int)".into(),
            source: None,
            line: Some(1),
        };

        assert_eq!(
            trace_node_for_frame(&frame, &trace_map),
            Some((function_id, NodeId(77)))
        );
        Ok(())
    }

    #[test]
    fn cargo_test_summaries_distinguish_pass_failure_skips_build_errors_and_unknown_output() {
        let mut passed = CargoTestSummary::default();
        passed.observe_line("test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s");
        passed.observe_line("test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s");
        assert_eq!(
            passed.status(exit_status(0), false),
            "Tests passed В· 5 passed, 1 ignored"
        );

        let mut failed = CargoTestSummary::default();
        failed.observe_line("test billing::wrong_total ... FAILED");
        failed.observe_line("test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s");
        assert!(
            failed
                .status(exit_status(101), false)
                .contains("Tests failed")
        );
        assert!(
            failed
                .status(exit_status(101), false)
                .contains("billing::wrong_total")
        );

        let mut ignored = CargoTestSummary::default();
        ignored.observe_line("test result: ok. 0 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.00s");
        assert_eq!(
            ignored.status(exit_status(0), false),
            "Tests skipped В· 2 ignored"
        );

        let mut empty = CargoTestSummary::default();
        empty.observe_line("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s");
        assert!(
            empty
                .status(exit_status(0), false)
                .contains("No tests discovered")
        );
        assert!(
            empty
                .status(exit_status(101), true)
                .contains("Test build failed")
        );
        assert!(
            CargoTestSummary::default()
                .status(exit_status(0), false)
                .contains("not recognized")
        );
    }

    #[test]
    fn debug_queue_drops_stale_commands_and_coalesces_hover_in_order() -> Result<()> {
        let (tx, commands) = mpsc::channel();
        let mut queue = DebugQueue {
            commands,
            next: None,
            progress: Default::default(),
        };
        for command in [
            DebugCommand::HoverWatch(None),
            DebugCommand::HoverWatch(None),
            DebugCommand::Pause,
        ] {
            tx.send(DebugRequest {
                command,
                origin: None,
            })?;
        }
        tx.send(DebugRequest {
            command: DebugCommand::ToggleVariable(vec![0]),
            origin: Some((1, 1, 2)),
        })?;
        assert_eq!(
            queue.next_command(None),
            Some(DebugCommand::HoverWatch(None))
        );
        assert_eq!(queue.next_command(None), Some(DebugCommand::Pause));
        assert_eq!(queue.next_command(None), None);
        Ok(())
    }

    #[test]
    fn debug_artifact_distinguishes_packages_and_target_kinds() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let log = dir.path().join("artifacts");
        fs::write(
            &log,
            concat!(
                r#"{"reason":"compiler-artifact","package_id":"app","target":{"name":"same","kind":["bin"]},"executable":"correct"}"#,
                "\n",
                r#"{"reason":"compiler-artifact","package_id":"other","target":{"name":"same","kind":["bin"]},"executable":"other-package"}"#,
                "\n",
                r#"{"reason":"compiler-artifact","package_id":"app","target":{"name":"same","kind":["example"]},"executable":"wrong-kind"}"#,
                "\n"
            ),
        )?;
        let target = DebugTarget {
            package_id: "app".into(),
            name: "same".into(),
            kinds: vec!["bin".into()],
            ..Default::default()
        };
        assert_eq!(cargo_artifact(&log, &target)?, PathBuf::from("correct"));
        Ok(())
    }

    #[test]
    fn dap_configured_launch_preserves_args_features_directory_and_exact_test() -> Result<()> {
        use crate::project::{CargoAction, CargoConfiguration, CargoProject, CargoTestScope};
        let Some(adapter) = std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER") else {
            return Ok(());
        };
        let workspace = tempfile::tempdir()?;
        let root = workspace.path();
        let cwd = root.join("data folder");
        fs::create_dir_all(&cwd)?;
        fs::create_dir_all(root.join("src"))?;
        fs::create_dir_all(root.join("tests"))?;
        fs::create_dir_all(root.join("examples"))?;
        fs::write(cwd.join("input"), "42")?;
        fs::create_dir_all(root.join("metrics/src"))?;
        fs::write(
            root.join("metrics/Cargo.toml"),
            "[package]\nname='metrics'\nversion='0.1.0'\nedition='2024'\n",
        )?;
        fs::write(
            root.join("metrics/src/lib.rs"),
            // An external no_std dependency must compile without our std-based runtime.
            "#![no_std]\npub struct Sample { pub count: u32, pub token: u32, pub label: &'static str }",
        )?;
        let manifest = root.join("Cargo.toml");
        fs::write(
            &manifest,
            r#"[package]
    name = "debug_launch_case"
    edition = "2024"
    version = "0.1.0"
    [package.metadata.rust-blueprint]
    trace-structs = ["metrics::Sample"]
    [dependencies]
    metrics = { path = "metrics" }
    [features]
    base = []
    extra = []
    [[bin]]
    name = "debug_launch_case"
    required-features = ["base"]
    [workspace]
    exclude = ["metrics"]
    "#,
        )?;
        let source = r#"fn main() {
        assert_eq!(std::fs::read_to_string("input").unwrap(), "42");
        assert_eq!(std::env::args().skip(1).collect::<Vec<_>>(), ["a b", "", "тест"]);
        assert!(cfg!(feature = "extra"));
        std::fs::write("success", "run").unwrap();
    }
    // Instrumentation must work even when the standard prelude is shadowed.
    type Option = u8;
    const _: Option = 0;
    "#;
        fs::write(root.join("src/main.rs"), source)?;
        fs::write(root.join("examples/demo.rs"), source)?;
        fs::write(
            root.join("tests/check.rs"),
            r#"mod alpha {
        #[test] fn selected() {
            assert!(cfg!(feature = "extra"));
            std::fs::write("success", "test").unwrap();
            assert!(!std::path::Path::new("fail").exists());
        }
    }
    mod beta { #[test] fn selected() { std::fs::write("wrong", "no").unwrap(); } }
    "#,
        )?;
        fs::copy(root.join("tests/check.rs"), root.join("src/lib.rs"))?;
        let project = CargoProject::open(&manifest)?;
        let package = project
            .packages
            .iter()
            .find(|p| p.name == "debug_launch_case")
            .context("package")?;
        let schemas = external_snapshot_schemas(root, BuildId::fresh());
        assert_eq!(schemas.len(), 1);
        assert!(schemas["metrics::Sample"].contains("self.count"));
        for (index, kind) in ["bin", "bin", "example", "test", "lib", "lib"].into_iter().enumerate() {
            let expect_failure = index == 5;
            if expect_failure {
                fs::write(cwd.join("fail"), "")?;
            }
            let target = package
                .targets
                .iter()
                .find(|t| t.kind[0] == kind)
                .context("target")?;
            let testing = matches!(kind, "test" | "lib");
            let mut config = CargoConfiguration {
                name: kind.into(),
                manifest: project.workspace_root.join("Cargo.toml"),
                package_id: package.id().to_owned(),
                target_name: target.name.clone(),
                target_kind: target.kind.clone(),
                test_scope: CargoTestScope::Target,
                action: if testing {
                    CargoAction::Test
                } else {
                    CargoAction::Run
                },
                test_filter: if testing {
                    "alpha::selected".into()
                } else {
                    String::new()
                },
                features: vec!["extra".into()],
                cargo_arguments: vec!["--offline".into()],
                program_arguments: if testing {
                    vec![]
                } else {
                    vec!["a b".into(), "".into(), "тест".into()]
                },
                working_directory: cwd.clone(),
            };
            if index == 0 {
                for traced in [false, true] {
                    let invocation = project.configured_command(&config)?;
                    let command = crate::project::materialize_cargo(&invocation);
                    let run = if traced {
                        run_cargo_traced(command, root.to_owned(), root.join("target/traced"), TraceMap::new(), ())?
                    } else {
                        run_cargo(command, root.to_owned(), Some(root.join("target/normal")), ())?
                    };
                    loop {
                        if let RunEvent::Finished(outcome) = run.events.recv_timeout(Duration::from_secs(60))? {
                            let status = outcome?;
                            assert_eq!(fs::read_to_string(cwd.join("success")).with_context(|| status)?, "run");
                            fs::remove_file(cwd.join("success"))?;
                            break;
                        }
                    }
                }
            }
            let (command, mut program) = package.debug_launch(target, Some(&config))?;
            program.cache_root = Some(root.join("target/debug-cache"));
            config.cargo_arguments.push("--target-dir=wrong".into());
            assert!(package.debug_launch(target, Some(&config)).is_err());
            let start = Instant::now();
            let job = debug_cargo(
                crate::project::materialize_cargo(&command),
                root.to_owned(),
                program,
                PathBuf::from(&adapter),
                vec![DebugBreakpoint {
                    id: 1,
                    path: target.src_path.clone(),
                    line: if testing { 3 } else { 4 },
                    ..Default::default()
                }],
                TraceMap::new(),
                (),
            )?;
            let deadline = start + Duration::from_secs(90);
            let snapshot = next_debug_snapshot(&job, deadline)?;
            assert_eq!(snapshot.reason, "breakpoint");
            eprintln!(
                "debug-metric {kind} start-to-pause-ms={}",
                start.elapsed().as_millis()
            );
            job.debug_command(DebugCommand::Continue)?;
            loop {
                if let RunEvent::Finished(result) = job
                    .events
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))?
                {
                    if expect_failure {
                        let error = result.unwrap_err();
                        assert!(format!("{error:#}").contains("Tests failed under the debugger"), "{error:#}");
                    } else {
                        assert_eq!(result?, "Debugged process exited");
                    }
                    break;
                }
            }
            assert_eq!(
                fs::read_to_string(cwd.join("success"))?,
                if testing { "test" } else { "run" }
            );
            fs::remove_file(cwd.join("success"))?;
            assert!(!cwd.join("wrong").exists());
        }
        Ok(())
    }

    #[test]
    fn cargo_test_job_reports_command_and_classifies_real_results() -> Result<()> {
        use crate::project::{CargoAction, CargoConfiguration, CargoProject, CargoTestScope};

        let workspace = tempfile::tempdir()?;
        let manifest = workspace.path().join("Cargo.toml");
        crate::project::test_source_manifest(workspace.path(), "src/lib.rs")?;
        let source = workspace.path().join("src/lib.rs");
        fs::create_dir_all(source.parent().context("lib source parent")?)?;
        fs::write(
            &source,
            "#[cfg(test)] mod tests { #[test] fn passes() { assert_eq!(2 + 2, 4); } #[test] #[ignore] fn ignored_case() {} }\n",
        )?;

        let run = |filter: &str| -> Result<(String, String)> {
            let project = CargoProject::open(&manifest)?;
            let package = project.packages.first().context("package")?;
            let target = package
                .targets
                .iter()
                .find(|target| target.kind.iter().any(|kind| kind == "lib"))
                .context("library target")?;
            let mut command = project.configured_command(&CargoConfiguration {
                name: "BP17 runner fixture".into(),
                manifest: project.workspace_root.join("Cargo.toml"),
                package_id: package.id().to_owned(),
                target_name: target.name.clone(),
                target_kind: target.kind.clone(),
                action: CargoAction::Test,
                test_scope: CargoTestScope::Target,
                test_filter: filter.into(),
                features: Vec::new(),
                cargo_arguments: Vec::new(),
                program_arguments: Vec::new(),
                working_directory: workspace.path().to_owned(),
            })?;
            // The fixture rewrites src/lib.rs between runs. Coarse filesystem
            // timestamps can otherwise make Cargo reuse the previous test binary.
            let build = tempfile::tempdir()?;
            command.env("CARGO_TARGET_DIR", build.path());
            command.env("CARGO_NET_OFFLINE", "true");
            let job = run_cargo(crate::project::materialize_cargo(&command), project.workspace_root, None, ())?;
            let mut output = String::new();
            let outcome = loop {
                match job.events.recv_timeout(Duration::from_secs(60))? {
                    RunEvent::Output(text) => output.push_str(&text),
                    RunEvent::Problem(problem) => {
                        output.push_str(&format!("{}\n", problem.message));
                    }
                    RunEvent::Finished(result) => break result?,
                    RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
                }
            };
            Ok((output, outcome))
        };

        let (output, outcome) = run("")?;
        assert!(outcome.contains("Tests passed"), "{outcome}\n{output}");
        assert!(outcome.contains("1 ignored"), "{outcome}\n{output}");
        assert!(output.contains("Cargo command:"), "{output}");
        assert!(output.contains("--message-format=json"), "{output}");

        fs::write(
            &source,
            "#[cfg(test)] mod tests { #[test] fn wrong_total() { assert_eq!(2 + 2, 5); } }\n",
        )?;
        let (output, outcome) = run("")?;
        assert!(outcome.contains("Tests failed"), "{outcome}\n{output}");
        assert!(outcome.contains("wrong_total"), "{outcome}\n{output}");

        fs::write(&source, "pub fn broken() -> i32 { \"not an integer\" }\n")?;
        let (output, outcome) = run("")?;
        assert!(outcome.contains("Test build failed"), "{outcome}\n{output}");

        fs::write(
            &manifest,
            "[package]\nname='graph-fixture'\nversion='0.1.0'\nedition='2024'\nmetadata.rust-blueprint.format=1\n[lib]\npath='src/lib.rs'\n[dependencies]\nbp18-unavailable-fixture='0.0.1'\n",
        )?;
        fs::write(&source, "pub fn available() -> bool { true }\n")?;
        let (output, outcome) = run("")?;
        assert!(outcome.contains("Test build failed"), "{outcome}\n{output}");
        assert!(
            output.contains("bp18-unavailable-fixture"),
            "Expected Cargo dependency-resolution output, got:\n{output}"
        );
        Ok(())
    }

    #[test]
    fn cargo_options_are_inserted_before_program_arguments() {
        let mut command = Command::new("cargo");
        command.args(["run", "--bin", "app", "--", "--quiet", "two words"]);
        insert_command_args_before_separator(
            &mut command,
            &[
                OsString::from("--message-format=json"),
                OsString::from("--target-dir"),
            ],
        );
        let arguments: Vec<_> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        let separator = arguments
            .iter()
            .position(|argument| argument == "--")
            .unwrap_or(arguments.len());
        assert!(arguments[..separator].contains(&"--message-format=json".to_owned()));
        assert!(arguments[..separator].contains(&"--target-dir".to_owned()));
        assert_eq!(&arguments[separator + 1..], ["--quiet", "two words"]);
    }

    #[test]
    fn dap_debug_run_steps_stops_and_restarts_at_second_call() -> Result<()> {
        let Some(adapter) = std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER") else {
            return Ok(());
        };
        let adapter = PathBuf::from(adapter);
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("src/main.rs");
        fs::create_dir_all(source.parent().context("debug source directory")?)?;
        let target_name = format!("bpdbg{}", std::process::id());
        fs::write(
            workspace.path().join("Cargo.toml"),
            format!(
                "[package]\nname = \"{target_name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"
            ),
        )?;
        let source_text = "fn calculate(seed: i32) -> i32 {\n    let value = seed;\n    let next = value + 2;\n    next\n}\nmacro_rules! plus_one {\n    ($value:expr) => { $value + 1 };\n}\nfn main() {\n    let first = calculate(38);\n    let answer = calculate(40);\n    let recursive = recurse(2);\n    let expanded = plus_one!(recursive);\n    println!(\"{first} {answer} {expanded} {values:?} {custom:?} {} {} {}\", custom.value, generic.payload, choice_value);\n    let _logged = answer + expanded as i32;\n}\nfn recurse(depth: u32) -> u32 {\n    if depth == 0 {\n        0\n    } else {\n        recurse(depth - 1) + 1\n    }\n}\n";
        let source_text = source_text.replace(
            "let first = calculate(38);",
            "let first = calculate(38); let values = vec![first, 41]; let custom: Local = Local { value: first }; let generic: Boxed<i32> = Boxed { payload: first }; let choice: Choice<i32> = if first == 0 { Choice::Empty } else { Choice::Item(first) }; let choice_value = match choice { Choice::Item(value) => value, Choice::Empty => 0 };",
        );
        let source_text = format!(
            "{source_text}\n#[derive(Debug)]\nstruct Local {{ value: i32 }}\n#[derive(Debug)]\nstruct Boxed<T> {{ payload: T }}\n#[derive(Debug)]\nenum Choice<T> {{ Item(T), Empty }}\n"
        );
        fs::write(&source, &source_text)?;
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let main_start = source_text
            .find("fn main()")
            .context("debug main function")?;
        let main_end = source_text
            .find("\n}\nfn recurse")
            .context("debug main close")?
            + 2;
        let calculate_start = source_text
            .find("fn calculate(")
            .context("debug calculate function")?;
        let calculate_end = source_text
            .find("\nmacro_rules! plus_one")
            .context("debug calculate close")?;
        let calculate_node_start = source_text
            .find("    let value = seed;")
            .context("debug calculate node")?;
        let calculate_node_end = source_text[calculate_node_start..]
            .find('\n')
            .map(|offset| calculate_node_start + offset + 1)
            .context("debug calculate node end")?;
        let calculate_next_start = source_text
            .find("    let next = value + 2;")
            .context("debug calculate next node")?;
        let calculate_next_end = source_text[calculate_next_start..]
            .find('\n')
            .map(|offset| calculate_next_start + offset + 1)
            .context("debug calculate next node end")?;
        let mut calculate_nodes = vec![TraceNode {
            id: NodeId(502),
            source_range: calculate_node_start..calculate_node_end,
        }];
        if trace_wrapper_executable().is_some() {
            calculate_nodes.push(TraceNode {
                id: NodeId(503),
                source_range: calculate_next_start..calculate_next_end,
            });
        }
        let node_start = source_text
            .find("    let answer =")
            .context("debug node statement")?;
        let node_end = source_text[node_start..]
            .find('\n')
            .map(|offset| node_start + offset + 1)
            .context("debug node line")?;
        let package_id = format!(
            "{} ({target_name})",
            workspace.path().join("Cargo.toml").display()
        );
        let mut trace_map = TraceMap::new();
        trace_map.add_function(TraceFunction {
            id: format!("{package_id}::main"),
            name: "main".into(),
            source_path: source.canonicalize()?,
            source_range: main_start..main_end,
            nodes: vec![TraceNode {
                id: NodeId(501),
                source_range: node_start..node_end,
            }],
        })?;
        let source_path = source.canonicalize()?;
        trace_map.add_function(TraceFunction {
            id: format!("{package_id}::calculate"),
            name: "calculate".into(),
            source_path: source_path.clone(),
            source_range: calculate_start..calculate_end,
            nodes: calculate_nodes,
        })?;
        let recurse_start = source_text
            .find("fn recurse(")
            .context("debug recurse function")?;
        let condition_start = source_text
            .find("    if depth == 0 {")
            .context("debug recurse condition")?;
        let condition_end = source_text[condition_start..]
            .find('\n')
            .map(|offset| condition_start + offset + 1)
            .context("debug recurse condition end")?;
        let recursive_call_start = source_text
            .find("        recurse(depth - 1) + 1")
            .context("debug recursive call node")?;
        let recursive_call_end = source_text[recursive_call_start..]
            .find('\n')
            .map(|offset| recursive_call_start + offset + 1)
            .context("debug recursive call node end")?;
        trace_map.add_function(TraceFunction {
            id: format!("{package_id}::recurse"),
            name: "recurse".into(),
            source_path: source_path.clone(),
            source_range: recurse_start..source_text.len(),
            nodes: vec![
                TraceNode {
                    id: NodeId(504),
                    source_range: condition_start..condition_end,
                },
                TraceNode {
                    id: NodeId(505),
                    source_range: recursive_call_start..recursive_call_end,
                },
            ],
        })?;
        let breakpoints = vec![
            DebugBreakpoint {
                id: 71,
                path: source_path.clone(),
                line: 10,
                trace_node: Some((format!("{package_id}::main"), NodeId(501))),
                condition: Some("first == 40".into()),
                hit_condition: Some("1".into()),
                ..Default::default()
            },
            DebugBreakpoint {
                id: 72,
                path: source_path.clone(),
                line: 20,
                ..Default::default()
            },
            DebugBreakpoint {
                id: 73,
                path: source_path.clone(),
                line: 12,
                condition: Some("answer == 42".into()),
                hit_condition: Some("1".into()),
                log_message: None,
                ..Default::default()
            },
            DebugBreakpoint {
                id: 75,
                path: source_path.clone(),
                line: 14,
                log_message: Some("Debugged {answer} -> {expanded}".into()),
                ..Default::default()
            },
        ];
        let job = debug_cargo(
            command,
            workspace.path().to_owned(),
            DebugTarget { name: target_name.clone(), ..Default::default() },
            adapter.clone(),
            breakpoints.clone(),
            trace_map.clone(),
            (),
        )?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let first = wait_for_debug_breakpoint(&job, deadline, 71, 10)?;
        assert_eq!(first.stop_sequence, 1);
        let mut streamed_trace_events = Vec::new();
        assert!(
            first
                .frames
                .first()
                .is_some_and(|frame| frame.name.contains("main") && frame.line == Some(10)),
            "the breakpoint should stop on the second call: {first:#?}"
        );
        assert_eq!(
            first.executed_node,
            Some((format!("{package_id}::main"), NodeId(501)))
        );
        assert!(
            first
                .locals
                .iter()
                .any(|local| local.name == "first" && local.value.contains("40")),
            "the first call must finish before the breakpoint on the second call: {:?}",
            first
        );
        assert!(
            first
                .locals
                .iter()
                .all(|local| !local.name.starts_with("_rbp_")),
            "trace runtime implementation values should stay out of the user Locals view: {:?}",
            first.locals
        );
        assert!(
            first
                .threads
                .iter()
                .any(|thread| thread.id == first.thread_id)
        );
        let values_index = first
            .locals
            .iter()
            .position(|local| local.name == "values")
            .context("DAP did not publish the vector local")?;
        assert!(first.locals[values_index].variables_reference.is_some());
        for expression in ["custom", "custom.value", "generic.payload"] {
            job.debug_command(DebugCommand::HoverWatch(Some(DebugWatch {
                inline_offset: None,
                id: u64::MAX,
                function_id: Some(format!("{package_id}::main")),
                name: "field preview".into(),
                expression: expression.into(),
            })))?;
            let preview = next_debug_snapshot(&job, deadline)?;
            assert_eq!(preview.stop_sequence, first.stop_sequence);
            assert_eq!(preview.locals, first.locals);
            let hover = preview
                .watches
                .iter()
                .find(|w| w.id == u64::MAX)
                .context("missing struct preview")?;
            if expression == "custom" {
                assert!(
                    hover.children.as_ref().is_some_and(|fields| fields
                        .iter()
                        .any(|field| field.name == "value" && field.value == "40")),
                    "{hover:?}"
                );
            } else {
                assert_eq!(hover.value, "40", "{hover:?}");
            }
        }
        job.debug_command(DebugCommand::HoverWatch(None))?;
        let cleared = next_debug_snapshot(&job, deadline)?;
        assert_eq!(cleared.watches, first.watches);
        job.debug_command(DebugCommand::ToggleVariable(vec![values_index]))?;
        let expanded = next_debug_snapshot(&job, deadline)?;
        assert_eq!(expanded.stop_sequence, first.stop_sequence);
        let values = expanded
            .locals
            .iter()
            .find(|local| local.name == "values")
            .context("expanded local disappeared")?;
        assert!(values.expanded);
        assert!(
            values
                .children
                .as_ref()
                .is_some_and(|children| !children.is_empty()),
            "complex values should expose their DAP children: {values:#?}"
        );
        job.debug_command(DebugCommand::ReplaceWatches(vec![
            DebugWatch {
                inline_offset: None,
                id: 901,
                function_id: Some(format!("{package_id}::main")),
                name: "first pin".into(),
                expression: "first".into(),
            },
            DebugWatch {
                inline_offset: None,
                id: 902,
                function_id: None,
                name: "first".into(),
                expression: "first".into(),
            },
            DebugWatch {
                inline_offset: None,
                id: 903,
                function_id: Some(format!("{package_id}::calculate")),
                name: "seed pin".into(),
                expression: "seed".into(),
            },
        ]))?;
        let watched = next_debug_snapshot(&job, deadline)?;
        assert_eq!(watched.stop_sequence, first.stop_sequence);
        assert!(
            watched
                .watches
                .iter()
                .any(|watch| watch.id == 901 && watch.value.contains("40")),
            "DAP watches should evaluate expressions in the selected frame: {watched:#?}"
        );
        assert!(
            watched
                .watches
                .iter()
                .any(|watch| watch.id == 902 && watch.value.contains("40")),
            "Frame-scoped DAP expression watches should evaluate: {watched:#?}"
        );
        let mut live_breakpoints = breakpoints.clone();
        live_breakpoints.push(DebugBreakpoint {
            id: 74,
            path: source_path.clone(),
            line: 9,
            ..Default::default()
        });
        job.debug_command(DebugCommand::ReplaceBreakpoints(live_breakpoints))?;
        let mut macro_resolution = None;
        let live_resolution = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(!remaining.is_zero(), "Live DAP breakpoint did not resolve");
            match job
                .events
                .recv_timeout(remaining.min(Duration::from_secs(15)))?
            {
                RunEvent::BreakpointResolution {
                    id: 74,
                    line,
                    message,
                } => break (line, message),
                RunEvent::BreakpointResolution {
                    id: 73,
                    line,
                    message,
                } => macro_resolution = Some((line, message)),
                RunEvent::Problem(problem) => {
                    anyhow::bail!("DAP live breakpoint failed: {}", problem.message)
                }
                RunEvent::Finished(result) => {
                    anyhow::bail!(
                        "DAP fixture exited before live breakpoint resolution: {result:?}"
                    )
                }
                RunEvent::Output(_)
                | RunEvent::BreakpointResolution { .. }
                | RunEvent::DebugSnapshot(_) => {}
            }
        };
        assert_eq!(live_resolution.0, Some(9), "{live_resolution:?}");
        assert!(
            live_resolution
                .1
                .as_ref()
                .is_none_or(|message| message.contains("Resolved locations")),
            "{live_resolution:?}"
        );
        assert_eq!(
            macro_resolution.as_ref().and_then(|(line, _)| *line),
            Some(12),
            "macro breakpoint fallback should remain anchored to its source node: {macro_resolution:?}"
        );
        job.debug_command(DebugCommand::StepInto)?;
        let entered = next_debug_snapshot(&job, deadline)?;
        assert!(entered.stop_sequence > first.stop_sequence);
        assert!(
            entered
                .frames
                .first()
                .is_some_and(|frame| frame.name.contains("calculate")),
            "step into stopped at: {entered:#?}"
        );
        assert_eq!(
            entered.executed_node,
            Some((format!("{package_id}::calculate"), NodeId(502))),
            "stepping into a function should select its graph instead of the caller's node: {entered:#?}"
        );
        if trace_wrapper_executable().is_some() {
            streamed_trace_events.extend(job.trace_events.try_iter());
            assert!(
                entered.watches.iter().any(|watch| {
                    watch.id == 903
                        && (watch.last_executed_value.as_deref() == Some("40")
                            || watch.error.as_deref().is_some_and(|error| {
                                error.contains("Waiting for the function body")
                            }))
                }),
                "the trace watch should be populated or clearly pending before function entry: {entered:#?}; events: {streamed_trace_events:#?}"
            );
        }
        let caller = entered.frames.get(1).context("missing caller frame")?.id;
        job.debug_command(DebugCommand::SelectFrame(caller))?;
        let caller_selected = next_debug_snapshot(&job, deadline)?;
        assert_eq!(caller_selected.selected_frame_id, caller);
        if trace_wrapper_executable().is_some() {
            assert!(caller_selected.runtime_call_id.is_some());
            assert_ne!(caller_selected.runtime_call_id, entered.runtime_call_id);
        }
        let calculate = entered.frames[0].id;
        job.debug_command(DebugCommand::SelectFrame(calculate))?;
        let selected_calculate = next_debug_snapshot(&job, deadline)?;
        assert_eq!(selected_calculate.selected_frame_id, calculate);
        assert_eq!(selected_calculate.runtime_call_id, entered.runtime_call_id);

        job.debug_command(DebugCommand::StepOver)?;
        let stepped = next_debug_snapshot_after(&job, deadline, selected_calculate.stop_sequence)?;
        assert!(stepped.stop_sequence > entered.stop_sequence);
        assert!(
            stepped
                .locals
                .iter()
                .any(|local| { local.name == "value" && local.value.contains("40") }),
            "StepOver should expose the assigned local: {stepped:#?}"
        );
        if trace_wrapper_executable().is_some() {
            assert!(
                stepped
                    .watches
                    .iter()
                    .any(|watch| watch.id == 903 && watch.value.contains("40")),
                "after stepping over the assignment, the DAP watch should expose the live value: {stepped:#?}"
            );
        }

        job.debug_command(DebugCommand::StepOut)?;
        let returned = next_debug_snapshot_after(&job, deadline, stepped.stop_sequence)?;
        assert!(returned.stop_sequence > stepped.stop_sequence);
        assert!(
            returned
                .frames
                .first()
                .is_some_and(|frame| frame.name.contains("main")),
            "StepOut should return to the caller frame: {returned:#?}"
        );
        assert!(
            returned
                .locals
                .iter()
                .any(|local| { local.value.contains("42") }),
            "returned frame should expose the evaluated value: {:?}",
            returned.locals
        );

        job.debug_command(DebugCommand::Continue)?;
        let recursive_call = next_debug_snapshot_after(&job, deadline, returned.stop_sequence)?;
        assert!(
            recursive_call
                .frames
                .first()
                .is_some_and(|frame| frame.name.contains("recurse") && frame.line == Some(20)),
            "continue should stop inside the recursive call: {recursive_call:#?}"
        );
        job.debug_command(DebugCommand::StepInto)?;
        let recursive_child =
            next_debug_snapshot_after(&job, deadline, recursive_call.stop_sequence)?;
        assert!(
            recursive_child
                .frames
                .iter()
                .filter(|frame| frame.name.contains("recurse"))
                .count()
                >= 2,
            "step into should retain both recursive frames: {recursive_child:#?}"
        );
        job.debug_command(DebugCommand::Continue)?;
        let deeper_recursive_call = wait_for_debug_breakpoint(&job, deadline, 72, 20)?;
        assert!(
            deeper_recursive_call
                .frames
                .first()
                .is_some_and(|frame| frame.name.contains("recurse") && frame.line == Some(20)),
            "step over should stop at the next recursive call: {deeper_recursive_call:#?}"
        );
        job.debug_command(DebugCommand::StepInto)?;
        let deepest_recursive_call =
            next_debug_snapshot_after(&job, deadline, deeper_recursive_call.stop_sequence)?;
        assert!(
            deepest_recursive_call
                .frames
                .iter()
                .filter(|frame| frame.name.contains("recurse"))
                .count()
                >= 3,
            "recursive stepping should expose three nested frames: {deepest_recursive_call:#?}"
        );
        job.debug_command(DebugCommand::Continue)?;
        let macro_call = wait_for_debug_breakpoint(&job, deadline, 73, 12)?;
        assert!(
            macro_call
                .frames
                .first()
                .is_some_and(|frame| frame.name.contains("main")),
            "the macro invocation should map back to its Rust call site: {macro_call:#?}"
        );
        assert!(
            macro_call
                .locals
                .iter()
                .any(|local| local.name == "expanded" && local.value.contains('3')),
            "the macro expansion should compute the expected value at its resolved source location: {macro_call:#?}"
        );
        job.debug_command(DebugCommand::Continue)?;
        let mut saw_logpoint = false;
        let mut logpoint_output = String::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(
                !remaining.is_zero(),
                "DAP Continue did not finish the fixture"
            );
            match job
                .events
                .recv_timeout(remaining.min(Duration::from_secs(15)))
                .context("DAP Continue timed out waiting for process exit")?
            {
                RunEvent::Finished(result) => {
                    assert_eq!(result?, "Debugged process exited");
                    break;
                }
                RunEvent::Problem(problem) => {
                    anyhow::bail!("DAP fixture stop failed: {}", problem.message)
                }
                RunEvent::Output(text) => {
                    saw_logpoint |= text.contains("Debugged 42 -> 3");
                    logpoint_output.push_str(&text);
                }
                RunEvent::DebugSnapshot(Some(_)) => job.debug_command(DebugCommand::Continue)?,
                RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(None) => {}
            }
        }
        assert!(
            saw_logpoint,
            "DAP logpoint did not report its interpolated message: {logpoint_output:?}"
        );
        if trace_wrapper_executable().is_some() {
            streamed_trace_events.extend(job.trace_events.try_iter());
            assert!(
                streamed_trace_events.iter().any(|event| {
                    event.node_id == Some(NodeId(501)) && event.kind == TraceEventKind::NodeEnter
                }),
                "the DAP session should stream instrumented graph events into Trace: {streamed_trace_events:#?}"
            );
            assert!(
                streamed_trace_events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TraceEventKind::Watch { name, value, snapshot: Some(snapshot), .. }
                            if name == "custom" && value.contains("Local { value: 40 }")
                                && snapshot.children.iter().any(|field| field.name == "value" && field.value.display == "40")
                    )
                }),
                "derived user types should retain historical Trace values: {streamed_trace_events:#?}"
            );
            assert!(
                streamed_trace_events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TraceEventKind::Watch { name, snapshot: Some(snapshot), .. }
                            if name == "generic"
                                && snapshot.type_name.contains("Boxed")
                                && snapshot.children.iter().any(|field| field.name == "payload" && field.value.display == "40")
                    )
                }),
                "generic local types should retain typed historical fields: {:#?}",
                streamed_trace_events
                    .iter()
                    .filter(|event| matches!(event.kind, TraceEventKind::Watch { .. }))
                    .collect::<Vec<_>>()
            );
            assert!(
                streamed_trace_events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TraceEventKind::Watch { name, snapshot: Some(snapshot), .. }
                            if name == "choice"
                                && snapshot.type_name.contains("Choice<i32>")
                                && snapshot.display == "Item"
                                && snapshot.children.iter().any(|field| field.name == "0" && field.value.display == "40")
                    )
                }),
                "generic enums should retain their active variant and typed fields: {:#?}",
                streamed_trace_events
                    .iter()
                    .filter(|event| matches!(event.kind, TraceEventKind::Watch { .. }))
                    .collect::<Vec<_>>()
            );
        }
        let mut repeat_command =
            Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        repeat_command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let repeated = debug_cargo(
            repeat_command,
            workspace.path().to_owned(),
            DebugTarget { name: target_name.clone(), ..Default::default() },
            adapter.clone(),
            vec![DebugBreakpoint {
                id: 71,
                path: source.canonicalize()?,
                line: 10,
                ..Default::default()
            }],
            trace_map.clone(),
            (),
        )?;
        let repeated_snapshot =
            wait_for_debug_breakpoint(&repeated, Instant::now() + Duration::from_secs(90), 71, 10)?;
        assert!(
            repeated_snapshot
                .frames
                .first()
                .is_some_and(|frame| frame.name.contains("main") && frame.line == Some(10)),
            "the repeated run should expose its own stack at the second call: {repeated_snapshot:#?}"
        );
        assert_eq!(
            repeated_snapshot.executed_node,
            Some((format!("{package_id}::main"), NodeId(501)))
        );
        repeated.stop()?;
        loop {
            match repeated
                .events
                .recv_timeout(Duration::from_secs(15))
                .context("DAP Stop timed out while the process was paused")?
            {
                RunEvent::Finished(result) => {
                    assert_eq!(result?, "Stopped");
                    break;
                }
                RunEvent::Problem(problem) => {
                    anyhow::bail!("DAP Stop failed: {}", problem.message)
                }
                RunEvent::Output(_)
                | RunEvent::BreakpointResolution { .. }
                | RunEvent::DebugSnapshot(_) => {}
            }
        }

        let mut disconnected_command =
            Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        disconnected_command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let disconnected = debug_cargo(
            disconnected_command,
            workspace.path().to_owned(),
            DebugTarget { name: target_name.clone(), ..Default::default() },
            adapter,
            vec![DebugBreakpoint {
                id: 71,
                path: source.canonicalize()?,
                line: 10,
                ..Default::default()
            }],
            trace_map,
            (),
        )?;
        let _paused = wait_for_debug_breakpoint(
            &disconnected,
            Instant::now() + Duration::from_secs(90),
            71,
            10,
        )?;
        assert!(fixture_process_is_running(&target_name)?);
        disconnected.debug_command(DebugCommand::DisconnectAdapterForTest)?;
        loop {
            match disconnected
                .events
                .recv_timeout(Duration::from_secs(15))
                .context("DAP channel loss timed out before cleanup completed")?
            {
                RunEvent::Finished(result) => {
                    let error = result.err().context("an adapter disconnect while paused is an error")?;
                    anyhow::ensure!(
                        format!("{error:#}").contains("DAP adapter disconnected"),
                        "unexpected disconnect result: {error:#}"
                    );
                    break;
                }
                RunEvent::Problem(problem) => {
                    anyhow::bail!("DAP disconnect fixture failed: {}", problem.message)
                }
                RunEvent::Output(_)
                | RunEvent::BreakpointResolution { .. }
                | RunEvent::DebugSnapshot(_) => {}
            }
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while fixture_process_is_running(&target_name)? && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !fixture_process_is_running(&target_name)?,
            "debuggee process {target_name} survived a DAP channel loss"
        );
        Ok(())
    }

    #[test]
    #[ignore = "20 real CodeLLDB restarts and 100 graph steps"]
    fn dap_restart_stress() -> Result<()> {
        let adapter =
            PathBuf::from(std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER").context("adapter")?);
        let workspace = tempfile::tempdir()?;
        let root = workspace.path();
        let manifest = root.join("Cargo.toml");
        let source = root.join("src/main.rs");
        fs::create_dir(root.join("src"))?;
        fs::write(
            &manifest,
            "[package]\nname='restart_probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        )?;
        let mut code = String::from("fn main() {\n");
        let mut nodes = Vec::new();
        for index in 1..=6 {
            let start = code.len();
            code.push_str(&format!("std::hint::black_box({index});\n"));
            nodes.push(TraceNode {
                id: NodeId(index),
                source_range: start..code.len() - 2,
            });
        }
        code.push_str("}\n");
        fs::write(&source, &code)?;
        let source = source.canonicalize()?;
        let id = format!("{} (restart_probe)::main", manifest.display());
        let mut measurements = Vec::new();
        let mut stops = Vec::new();
        for _ in 0..20 {
            let mut map = TraceMap::new();
            map.add_function(TraceFunction {
                id: id.clone(),
                name: "main".into(),
                source_path: source.clone(),
                source_range: 0..code.len(),
                nodes: nodes.clone(),
            })?;
            let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
            command
                .current_dir(root)
                .args(["build", "--offline", "--message-format=json"]);
            let target = DebugTarget {
                name: "restart_probe".into(),
                cache_root: Some(root.join("target/slots")),
                ..Default::default()
            };
            let bp = DebugBreakpoint {
                id: 1,
                path: source.clone(),
                line: 1,
                trace_node: Some((id.clone(), NodeId(1))),
                ..Default::default()
            };
            let job = debug_cargo(
                command,
                root.to_owned(),
                target,
                adapter.clone(),
                vec![bp],
                map,
                (),
            )?;
            let deadline = Instant::now() + Duration::from_secs(60);
            let mut current = next_debug_snapshot(&job, deadline)?;
            assert_eq!(current.executed_node, Some((id.clone(), NodeId(1))));
            for index in 2..=6 {
                let now = Instant::now();
                job.debug_command(DebugCommand::StepOver)?;
                current = next_debug_snapshot_after(&job, deadline, current.stop_sequence)?;
                measurements.push(now.elapsed().as_millis());
                assert_eq!(current.executed_node, Some((id.clone(), NodeId(index))));
            }
            let now = Instant::now();
            job.stop()?;
            loop {
                if let RunEvent::Finished(result) = job.events.recv_timeout(Duration::from_secs(6))? {
                    assert_eq!(result?, "Stopped");
                    break;
                }
            }
            stops.push(now.elapsed().as_millis());
            assert!(!fixture_process_is_running("restart_probe")?);
        }
        measurements.sort();
        eprintln!(
            "debug-metric steps=100 median-ms={} p95-ms={} restarts=20 max-stop-ms={:?}",
            measurements[49],
            measurements[94],
            stops.iter().max()
        );
        Ok(())
    }

    #[test]
    fn dap_same_line_calls_step_over_into_and_out() -> Result<()> {
        let Some(adapter) = std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER") else {
            return Ok(());
        };
        if trace_wrapper_executable().is_none() {
            return Ok(());
        }
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("src/main.rs");
        fs::create_dir_all(workspace.path().join("src"))?;
        let target = format!("bpsameline{}", std::process::id());
        let manifest = workspace.path().join("Cargo.toml");
        fs::write(
            &manifest,
            format!("[package]\nname='{target}'\nversion='0.1.0'\nedition='2024'\n[workspace]\n"),
        )?;
        let code = "fn work(n: i32) {\n    std::hint::black_box(n);\n}\nfn main() {\n    work(1); work(2); work(3);\n}\n";
        fs::write(&source, code)?;
        let mut map = TraceMap::new();
        let main = code.find("fn main").context("Missing fixture source span")?;
        let id = |name: &str| format!("{} ({target})::{name}", manifest.display());
        let node = |index, text: &str| -> Result<TraceNode> {
            let start = code.find(text).context("Missing fixture source span")?;
            Ok(TraceNode {
                id: NodeId(index),
                source_range: start..start + text.len(),
            })
        };
        map.add_function(TraceFunction {
            id: id("work"),
            name: "work".into(),
            source_path: source.canonicalize()?,
            source_range: 0..main,
            nodes: vec![node(4, "std::hint::black_box(n)")?],
        })?;
        map.add_function(TraceFunction {
            id: id("main"),
            name: "main".into(),
            source_path: source.canonicalize()?,
            source_range: main..code.len(),
            nodes: vec![node(1, "work(1)")?, node(2, "work(2)")?, node(3, "work(3)")?],
        })?;
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let bp = DebugBreakpoint {
            id: 1,
            path: source.canonicalize()?,
            line: 4,
            trace_node: Some((id("main"), NodeId(1))),
            ..Default::default()
        };
        let job = debug_cargo(
            command,
            workspace.path().to_owned(),
            DebugTarget { name: target, ..Default::default() },
            adapter.into(),
            vec![bp],
            map,
            (),
        )?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut stop = next_debug_snapshot(&job, deadline)?;
        let caller = stop.runtime_call_id.context("missing caller identity")?;
        let check_timing = std::env::var_os("RUST_BLUEPRINT_TEST_PAUSE_TIMING").is_some();
        assert_eq!(stop.reason, "breakpoint");
        assert_eq!(stop.executed_node.as_ref().map(|x| x.1), Some(NodeId(1)));
        for (step, expected) in [
            (DebugCommand::StepOver, 2),
            (DebugCommand::StepInto, 4),
            (DebugCommand::StepOut, 3),
        ] {
            job.debug_command(step)?;
            stop = next_debug_snapshot_after(&job, deadline, stop.stop_sequence)?;
            assert_eq!(
                stop.executed_node.as_ref().map(|x| x.1),
                Some(NodeId(expected)),
                "{stop:?}"
            );
            assert_eq!(stop.reason, "step", "node {expected}");
            if expected == 4 {
                if check_timing {
                    std::thread::sleep(Duration::from_secs(2));
                }
                assert_ne!(stop.runtime_call_id.context("missing nested call")?, caller);
                assert!(
                    stop.locals.iter().any(|v| v.name == "n" && v.value == "2"),
                    "{:?}",
                    stop.locals
                );
            } else {
                assert_eq!(stop.runtime_call_id, Some(caller));
                assert_eq!(stop.frames[0].line, Some(4));
            }
        }
        if check_timing {
            let elapsed = job
                .trace_events
                .try_iter()
                .find_map(|event| match event.kind {
                    TraceEventKind::NodeExit { duration_micros }
                        if event.call_id == caller && event.node_id == Some(NodeId(2)) =>
                    {
                        duration_micros
                    }
                    _ => None,
                })
                .context("missing timing for work(2)")?;
            eprintln!("work(2) active time: {elapsed} us");
            assert!(
                elapsed < 2_000_000,
                "nested debugger pause included: {elapsed} us"
            );
        }
        job.stop()?;
        Ok(())
    }

    #[test]
    fn dap_manual_pause_returns_to_graph_frame() -> Result<()> {
        let Some(adapter) = std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER") else {
            return Ok(());
        };
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("src/main.rs");
        let marker = workspace.path().join("ready");
        fs::create_dir_all(source.parent().context("Missing fixture directory")?)?;
        let target = format!("bppause{}", std::process::id());
        let manifest = workspace.path().join("Cargo.toml");
        fs::write(
            &manifest,
            format!("[package]\nname='{target}'\nversion='0.1.0'\nedition='2024'\n[workspace]\n"),
        )?;
        let check_timing = trace_wrapper_executable().is_some()
            && std::env::var_os("RUST_BLUEPRINT_TEST_PAUSE_TIMING").is_some();
        let seconds = if check_timing { 1 } else { 60 };
        let code = format!(
            r#"fn work() {{
    let amount = std::hint::black_box(42);
    std::fs::write({marker:?}, "ready").unwrap();
    std::thread::sleep(std::time::Duration::from_secs({seconds}));
    std::hint::black_box(amount);
}}
fn outer() {{ let n = 1; work(); std::hint::black_box(n); }}
fn main() {{ outer(); }}
"#
        );
        fs::write(&source, &code)?;
        let mut map = TraceMap::new();
        map.add_function(TraceFunction {
            id: format!("{} ({target})::work", manifest.display()),
            name: "work".into(),
            source_path: source.canonicalize()?,
            source_range: 0..code.find("fn outer").context("Missing fixture source span")?,
            nodes: vec![TraceNode {
                id: NodeId(91),
                source_range: code.find("std::thread::sleep").context("Missing fixture source span")?
                    ..code.find("));").context("Missing fixture source span")? + 2,
            }],
        })?;
        let call = code.find("work();").context("Missing fixture source span")?;
        let literal = code.find("1; work").context("Missing fixture source span")?;
        map.add_function(TraceFunction {
            id: format!("{} ({target})::outer", manifest.display()),
            name: "outer".into(),
            source_path: source.canonicalize()?,
            source_range: code.find("fn outer").context("Missing fixture source span")?..code.find("fn main").context("Missing fixture source span")?,
            nodes: vec![
                TraceNode {
                    id: NodeId(92),
                    source_range: literal..literal + 1,
                },
                TraceNode {
                    id: NodeId(93),
                    source_range: call..call + 6,
                },
            ],
        })?;
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let job = debug_cargo(
            command,
            workspace.path().to_owned(),
            DebugTarget { name: target, ..Default::default() },
            adapter.into(),
            vec![DebugBreakpoint {
                id: 1,
                path: source.canonicalize()?,
                line: 2,
                ..Default::default()
            }],
            map,
            (),
        )?;
        let deadline = Instant::now() + Duration::from_secs(90);
        let first = next_debug_snapshot(&job, deadline)?;
        if check_timing {
            std::thread::sleep(Duration::from_secs(2));
        }
        job.debug_command(DebugCommand::Continue)?;
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(marker.exists());
        if check_timing {
            // A real program wait before F8 must remain in the measurement.
            std::thread::sleep(Duration::from_millis(250));
        }
        job.debug_command(DebugCommand::Pause)?;
        let paused = next_debug_snapshot_after(&job, deadline, first.stop_sequence)?;
        let caller = paused
            .frames
            .iter()
            .find(|frame| frame.name.contains("outer"))
            .context("missing outer")?
            .id;
        job.debug_command(DebugCommand::SelectFrame(caller))?;
        let outer = next_debug_snapshot(&job, deadline)?;
        job.debug_command(DebugCommand::SelectFrame(paused.selected_frame_id))?;
        let back = next_debug_snapshot(&job, deadline)?;
        if check_timing {
            std::thread::sleep(Duration::from_secs(2));
            job.debug_command(DebugCommand::Continue)?;
            let mut timings = BTreeMap::new();
            while let Ok(event) = job.trace_events.recv_timeout(Duration::from_secs(5)) {
                if let (
                    Some(node),
                    TraceEventKind::NodeExit {
                        duration_micros: Some(elapsed),
                    },
                ) = (event.node_id, event.kind)
                {
                    timings.insert(node, elapsed);
                    if node == NodeId(93) {
                        break;
                    }
                }
            }
            for node in [NodeId(91), NodeId(93)] {
                let elapsed = timings.get(&node).context("missing timing")?;
                eprintln!("timed node {node:?}: {elapsed} us");
                assert!(*elapsed >= 200_000, "lost program wait: {timings:?}");
                assert!(*elapsed < 2_000_000, "included pause: {timings:?}");
            }
        } else {
            job.stop()?;
        }
        assert_eq!(outer.selected_frame_id, caller);
        assert_eq!(back.selected_frame_id, paused.selected_frame_id);
        assert_eq!(back.executed_node, paused.executed_node);
        assert_eq!(back.runtime_call_id, paused.runtime_call_id);
        if trace_wrapper_executable().is_some() {
            assert_eq!(
                paused.executed_node.as_ref().map(|(_, id)| *id),
                Some(NodeId(91))
            );
            assert_eq!(paused.frames[0].line, Some(3));
            assert_eq!(
                outer.executed_node.as_ref().map(|(_, id)| *id),
                Some(NodeId(93)),
                "{outer:?}"
            );
        }
        assert_eq!(paused.reason, "pause", "{:?}", paused.frames);
        assert_eq!(
            paused.thread_id, first.thread_id,
            "{:?} {:?}",
            paused.threads, paused.frames
        );
        assert!(
            paused.frames[0].name.contains("work"),
            "{:?}",
            paused.frames
        );
        assert!(
            paused
                .locals
                .iter()
                .any(|v| v.name == "amount" && v.value == "42"),
            "{:?}",
            paused.locals
        );
        Ok(())
    }

    #[test]
    fn dap_receiver_keeps_mutated_fields_at_stop() -> Result<()> {
        let Some(adapter) = std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER") else {
            return Ok(());
        };
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("src/main.rs");
        fs::create_dir_all(workspace.path().join("src"))?;
        let target = format!("bpreceiver{}", std::process::id());
        fs::write(
            workspace.path().join("Cargo.toml"),
            format!("[package]\nname='{target}'\nversion='0.1.0'\nedition='2024'\n[workspace]\n"),
        )?;
        fs::write(
            &source,
            r#"struct Worker { amount: i32 }
impl Worker {
    fn update(&mut self, ready: Option<std::sync::mpsc::Sender<()>>) {
        if let Some(tx) = ready { tx.send(()).unwrap(); std::thread::park(); return; }
        self.amount += 32;
        std::hint::black_box(self.amount);
    }
}
fn main() {
    let mut first = Worker { amount: 10 };
    let mut second = Worker { amount: 100 };
    let (tx, rx) = std::sync::mpsc::channel();
    let parked = std::thread::spawn(move || Worker { amount: 200 }.update(Some(tx)));
    rx.recv().unwrap();
    first.update(None);
    second.update(None);
    first.update(None);
    second.update(None);
    parked.thread().unpark();
    parked.join().unwrap();
}
"#,
        )?;
        let code = fs::read_to_string(&source)?;
        let mut map = TraceMap::new();
        map.add_function(TraceFunction {
            id: format!(
                "{} ({target})::Worker::update",
                workspace.path().join("Cargo.toml").display()
            ),
            name: "update".into(),
            source_path: source.canonicalize()?,
            source_range: code.find("impl Worker").context("Missing fixture source span")?..code.find("fn main").context("Missing fixture source span")?,
            nodes: vec![],
        })?;
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let job = debug_cargo(
            command,
            workspace.path().to_owned(),
            DebugTarget { name: target, ..Default::default() },
            adapter.into(),
            vec![DebugBreakpoint {
                id: 1,
                path: source.canonicalize()?,
                line: 5,
                ..Default::default()
            }],
            map,
            (),
        )?;
        let deadline = Instant::now() + Duration::from_secs(90);
        let stop = next_debug_snapshot(&job, deadline)?;
        let amount = |stop: &DebugSnapshot| {
            stop.locals
                .iter()
                .find(|v| v.name == "self")
                .and_then(|v| v.children.as_ref())
                .and_then(|fields| fields.iter().find(|v| v.name == "amount"))
                .and_then(|field| field.value.parse::<i32>().ok())
        };
        assert_eq!(amount(&stop), Some(42), "{:?}", stop.locals);
        if trace_wrapper_executable().is_some() {
            let events = job.trace_events.try_iter().collect::<Vec<_>>();
            let mut stacks = TraceCallStacks::default();
            for event in &events {
                stacks.record(event);
            }
            let active = stacks
                .by_task
                .values()
                .filter_map(|stack| stack.last())
                .filter(|(_, name)| name.ends_with("::Worker::update"))
                .collect::<Vec<_>>();
            assert_eq!(active.len(), 2, "{active:?}");
            assert!(
                stop.locals
                    .iter()
                    .filter_map(|v| v.children.as_ref())
                    .flatten()
                    .all(|field| field.name != "__rbp_debug_identity")
            );
            let id = events
                .iter()
                .filter(|event| Some(event.call_id) == stop.runtime_call_id)
                .find_map(|event| event.debug_object_id)
                .with_context(|| {
                    format!(
                        "Missing instance identity at first stop {:?}, events {:?}",
                        stop.runtime_call_id,
                        events
                            .iter()
                            .map(|e| (e.call_id, e.debug_object_id))
                            .collect::<Vec<_>>()
                    )
                })?;
            job.debug_command(DebugCommand::SelectDebugObject(Some(id)))?;
            job.debug_command(DebugCommand::Continue)?;
            let filtered = next_debug_snapshot_after(&job, deadline, stop.stop_sequence)?;
            assert_eq!(amount(&filtered), Some(74));
            job.debug_command(DebugCommand::SelectDebugObject(None))?;
            job.debug_command(DebugCommand::Continue)?;
            let unfiltered = next_debug_snapshot_after(&job, deadline, filtered.stop_sequence)?;
            assert_eq!(amount(&unfiltered), Some(164));
        }
        job.stop()?;
        assert_eq!(amount(&stop), Some(42));
        Ok(())
    }

    #[test]
    fn dap_deep_recursion_selects_outer_frame_and_restores_leaf() -> Result<()> {
        let Some(adapter) = std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER") else {
            return Ok(());
        };
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("src/main.rs");
        fs::create_dir_all(workspace.path().join("src"))?;
        let target = format!("bpdeep{}", std::process::id());
        let manifest = workspace.path().join("Cargo.toml");
        fs::write(
            &manifest,
            format!("[package]\nname='{target}'\nversion='0.1.0'\nedition='2024'\n[workspace]\n"),
        )?;
        let code = r#"fn recurse(depth: u32) -> u32 {
    if depth == 0 {
        std::hint::black_box(depth)
    } else {
        let child = recurse(depth - 1);
        child + 1
    }
}
fn main() { println!("{}", recurse(79)); }
"#;
        fs::write(&source, code)?;
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let mut map = TraceMap::new();
        let function_id = format!("{} ({target})::recurse", manifest.display());
        let start = code.find("std::hint").context("Missing fixture source span")?;
        let after = code.find("child + 1").context("Missing fixture source span")?;
        map.add_function(TraceFunction {
            id: function_id.clone(),
            name: "recurse".into(),
            source_path: source.canonicalize()?,
            source_range: 0..code.find("\nfn main").context("Missing fixture source span")?,
            nodes: vec![
                TraceNode {
                    id: NodeId(1),
                    source_range: start..start + "std::hint::black_box(depth)".len(),
                },
                TraceNode {
                    id: NodeId(2),
                    source_range: after..after + "child + 1".len(),
                },
            ],
        })?;
        let job = debug_cargo(
            command,
            workspace.path().to_owned(),
            DebugTarget { name: target, ..Default::default() },
            adapter.into(),
            vec![DebugBreakpoint {
                id: 1,
                path: source.canonicalize()?,
                line: 2,
                ..Default::default()
            }],
            map,
            (),
        )?;
        let deadline = Instant::now() + Duration::from_secs(90);
        let leaf = next_debug_snapshot(&job, deadline)?;
        let frames = leaf
            .frames
            .iter()
            .filter(|frame| frame.name.contains("recurse"))
            .collect::<Vec<_>>();
        assert_eq!(frames.len(), 80, "truncated recursive stack");
        let depth = |snapshot: &DebugSnapshot| {
            snapshot
                .locals
                .iter()
                .find(|v| v.name == "depth")
                .map(|v| v.value.clone())
        };
        assert_eq!(depth(&leaf).as_deref(), Some("0"));
        job.debug_command(DebugCommand::SelectFrame(frames[79].id))?;
        let outer = next_debug_snapshot(&job, deadline)?;
        assert_eq!(outer.stop_sequence, leaf.stop_sequence);
        assert_eq!(outer.selected_frame_id, frames[79].id);
        assert_eq!(depth(&outer).as_deref(), Some("79"));
        if trace_wrapper_executable().is_some() {
            assert!(outer.runtime_call_id.is_some());
            assert_ne!(outer.runtime_call_id, leaf.runtime_call_id);
        }
        job.debug_command(DebugCommand::SelectFrame(frames[0].id))?;
        let restored = next_debug_snapshot(&job, deadline)?;
        assert_eq!(restored.selected_frame_id, leaf.selected_frame_id);
        assert_eq!(restored.runtime_call_id, leaf.runtime_call_id);
        assert_eq!(depth(&restored).as_deref(), Some("0"));
        job.debug_command(DebugCommand::StepOut)?;
        let caller = next_debug_snapshot_after(&job, deadline, restored.stop_sequence)?;
        assert_eq!(depth(&caller).as_deref(), Some("1"));
        assert_eq!(caller.executed_node, Some((function_id, NodeId(2))));
        assert_eq!(caller.reason, "step");
        assert_eq!(
            caller
                .frames
                .iter()
                .filter(|frame| frame.name.contains("recurse"))
                .count(),
            79
        );
        if trace_wrapper_executable().is_some() {
            assert_ne!(caller.runtime_call_id, leaf.runtime_call_id);
            assert_ne!(caller.runtime_call_id, outer.runtime_call_id);
        }
        job.stop()?;
        Ok(())
    }

    #[test]
    fn dap_watch_only_session_stops_on_entry_and_evaluates_after_step() -> Result<()> {
        run_watch_only_fixture(&format!("{:?}", (0..160).collect::<Vec<_>>()), "150")
    }

    #[test]
    fn dap_watch_only_session_steps_over_repeated_array_initializer() -> Result<()> {
        run_watch_only_fixture("[answer + 3; 160]", "45")
    }

    fn run_watch_only_fixture(elements: &str, expected_element: &str) -> Result<()> {
        let Some(adapter) = std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER") else {
            return Ok(());
        };
        let adapter = PathBuf::from(adapter);
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("src/main.rs");
        fs::create_dir_all(source.parent().context("watch fixture source directory")?)?;
        let target_name = format!("bpwatch{}", std::process::id());
        fs::write(
            workspace.path().join("Cargo.toml"),
            format!(
                "[package]\nname = \"{target_name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"
            ),
        )?;
        let fixture = format!(
            "fn main() {{\n    let answer: usize = 40 + 2;\n    let (details, position) = (((answer, answer + 1), [answer, answer + 2], {elements}), 42usize);\n    println!(\"{{answer}} {{details:?}} {{position}}\");\n}}\n"
        );
        let source_text = fixture.as_str();
        fs::write(&source, source_text)?;
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let source_path = source.canonicalize()?;
        let function_id = format!(
            "{} ({target_name})::main",
            workspace.path().join("Cargo.toml").display()
        );
        let main_end = source_text.rfind('}').context("watch fixture main close")? + 1;
        let node_start = source_text
            .find("    let answer")
            .context("watch fixture node")?;
        let node_end = source_text[node_start..]
            .find('\n')
            .map(|offset| node_start + offset + 1)
            .context("watch fixture node line")?;
        let mut trace_map = TraceMap::new();
        trace_map.add_function(TraceFunction {
            id: function_id.clone(),
            name: "main".into(),
            source_path,
            source_range: 0..main_end,
            nodes: vec![TraceNode {
                id: NodeId(701),
                source_range: node_start..node_end,
            }],
        })?;
        let job = debug_cargo(
            command,
            workspace.path().to_owned(),
            DebugTarget { name: target_name, ..Default::default() },
            adapter,
            Vec::new(),
            trace_map,
            (),
        )?;
        job.debug_command(DebugCommand::ReplaceWatches(vec![
            DebugWatch {
                inline_offset: Some("position * 3 + 24".into()),
                id: 3,
                function_id: Some(function_id.clone()),
                name: "Add result".into(),
                expression: "v987".into(),
            },
            DebugWatch {
                inline_offset: None,
                id: 1,
                function_id: Some(function_id.clone()),
                name: "answer".into(),
                expression: "answer".into(),
            },
            DebugWatch {
                inline_offset: None,
                id: 2,
                function_id: Some(function_id),
                name: "details".into(),
                expression: "details".into(),
            },
        ]))?;
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut snapshot = next_debug_snapshot(&job, deadline)
            .context("watch-only launch did not publish its entry stop")?;
        if snapshot.watches.is_empty() {
            snapshot = next_debug_snapshot(&job, deadline)
                .context("watch-only DAP session did not apply its pin watch")?;
        }
        assert!(
            snapshot
                .frames
                .first()
                .is_some_and(|frame| frame.name.contains("main")),
            "watch-only debugging should stop at process entry: {snapshot:#?}"
        );
        assert_eq!(
            snapshot.frames.first().and_then(|frame| frame.line),
            Some(1)
        );
        // Check each result at the first statement after its initialization.
        // CodeLLDB can omit answer from the next lexical scope on Windows.
        job.debug_command(DebugCommand::StepOver)?;
        snapshot = next_debug_snapshot_after(&job, deadline, snapshot.stop_sequence)?;
        assert_eq!(snapshot.frames.first().and_then(|f| f.line), Some(2));
        assert!(
            snapshot
                .watches
                .iter()
                .any(|watch| watch.id == 1 && watch.error.is_none() && watch.value == "42"),
            "{:?}",
            snapshot.watches
        );
        assert!(
            snapshot.watches.iter().any(|watch| watch.id == 2
                && watch.value.is_empty()
                && watch
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("initialized"))),
            "{:?}",
            snapshot.watches
        );
        job.debug_command(DebugCommand::StepOver)?;
        snapshot = next_debug_snapshot_after(&job, deadline, snapshot.stop_sequence)?;
        assert_eq!(snapshot.frames.first().and_then(|f| f.line), Some(3));
        assert!(
            snapshot
                .watches
                .iter()
                .any(|watch| watch.id == 2 && watch.variables_reference.is_some()),
            "{:?}",
            snapshot.watches
        );
        assert!(
            snapshot.watches.iter().any(|watch| watch.id == 3
                && watch.error.is_none()
                && watch.value == "150"
                && watch.expression == "v987"),
            "{:?}",
            snapshot.watches
        );
        job.debug_command(DebugCommand::ToggleWatchVariable {
            id: 2,
            path: Vec::new(),
        })?;
        snapshot = next_debug_snapshot(&job, deadline)
            .context("DAP watch did not expand its top-level tuple")?;
        let details = snapshot
            .watches
            .iter()
            .find(|watch| watch.id == 2)
            .context("DAP snapshot did not include the composite watch")?;
        let tuple = details
            .children
            .as_ref()
            .context("composite watch did not expose its child values")?;
        anyhow::ensure!(!tuple.is_empty(), "composite watch had no child values");
        job.debug_command(DebugCommand::HoverWatch(Some(DebugWatch {
            inline_offset: None,
            id: u64::MAX,
            name: "array preview".into(),
            expression: "details.2".into(),
            function_id: None,
        })))?;
        let preview = next_debug_snapshot(&job, deadline)?;
        let hovered = preview
            .watches
            .iter()
            .find(|v| v.id == u64::MAX)
            .context("array preview missing")?;
        assert_eq!(
            hovered.children.as_ref().map(Vec::len),
            Some(HOVER_PREVIEW_LIMIT)
        );
        job.debug_command(DebugCommand::ToggleWatchVariable {
            id: u64::MAX,
            path: vec![],
        })?;
        let expanded = next_debug_snapshot(&job, deadline)?;
        let hovered = expanded
            .watches
            .iter()
            .find(|v| v.id == u64::MAX)
            .context("expanded preview missing")?;
        assert!(
            hovered.expanded
                && hovered
                    .children
                    .as_ref()
                    .is_some_and(|fields| fields.len() == 128)
        );
        let token = hovered
            .children
            .as_ref()
            .and_then(|items| items.last())
            .and_then(|last| last.next_page)
            .context("missing continuation after element 127")?;
        job.debug_command(DebugCommand::LoadVariablePage(token))?;
        let mut paged = next_debug_snapshot(&job, deadline)?;
        assert_eq!(paged.stop_sequence, expanded.stop_sequence);
        assert!(find_variable_page(&mut paged, token).is_none());
        let items = paged
            .watches
            .iter()
            .find(|watch| watch.id == u64::MAX)
            .and_then(|watch| watch.children.as_deref())
            .context("missing paged array")?;
        assert_eq!(items.len(), 160);
        assert_eq!(items[150].value, expected_element);
        for (index, item) in items.iter().enumerate() {
            assert!(
                item.name == index.to_string() || item.name == format!("[{index}]"),
                "bad item {index}: {item:?}"
            );
            assert!(item.next_page.is_none());
        }
        job.debug_command(DebugCommand::HoverWatch(None))?;
        assert_eq!(
            next_debug_snapshot(&job, deadline)?.watches,
            snapshot.watches
        );
        job.debug_command(DebugCommand::ToggleWatchVariable {
            id: 2,
            path: vec![0],
        })?;
        snapshot = next_debug_snapshot(&job, deadline)
            .context("DAP watch did not expand its nested tuple")?;
        let nested = snapshot
            .watches
            .iter()
            .find(|watch| watch.id == 2)
            .and_then(|watch| watch.children.as_ref())
            .and_then(|children| children.first())
            .and_then(|value| value.children.as_ref())
            .context("nested composite watch did not expose its fields")?;
        anyhow::ensure!(
            nested.len() >= 2,
            "nested tuple watch did not expose both values"
        );
        assert_eq!((&*nested[0].value, &*nested[1].value), ("42", "43"));
        // Page the nested array in a saved watch and in the locals tree.
        // The tuple next to it must stay open across both requests.
        for is_watch in [true, false] {
            let root = snapshot
                .locals
                .iter()
                .position(|local| local.name == "details")
                .context("missing details local")?;
            if is_watch {
                job.debug_command(DebugCommand::ToggleWatchVariable {
                    id: 2,
                    path: vec![2],
                })?;
            } else {
                job.debug_command(DebugCommand::ToggleVariable(vec![root]))?;
                snapshot = next_debug_snapshot(&job, deadline)?;
                anyhow::ensure!(snapshot.locals[root].expanded, "details not expanded");
                job.debug_command(DebugCommand::ToggleVariable(vec![root, 2]))?;
            }
            snapshot = next_debug_snapshot(&job, deadline)?;
            let array = |stop: &DebugSnapshot| -> Option<Vec<DebugVariable>> {
                let parent = if is_watch {
                    stop.watches
                        .iter()
                        .find(|watch| watch.id == 2)?
                        .children
                        .as_ref()?
                } else {
                    stop.locals.get(root)?.children.as_ref()?
                };
                parent.get(2)?.children.clone()
            };
            let token = array(&snapshot)
                .and_then(|items| items.last()?.next_page)
                .context("missing nested array page")?;
            job.debug_command(DebugCommand::LoadVariablePage(token))?;
            snapshot = next_debug_snapshot(&job, deadline)?;
            let items = array(&snapshot).context("missing nested array")?;
            assert_eq!(items.len(), 160);
            assert_eq!(items[150].value, expected_element);
            let tuple = snapshot
                .watches
                .iter()
                .find(|watch| watch.id == 2)
                .and_then(|watch| watch.children.as_ref()?.first())
                .context("lost sibling")?;
            assert!(tuple.expanded);
            assert_eq!(tuple.children.as_ref().context("Missing tuple children")?[0].value, "42");
        }
        for (expression, expected) in [
            ("((position) * 3) + 24", Some("150")),
            ("3 * details.0.0 + 24", Some("150")),
            ("position - 43", None),
            ("position * 18446744073709551615usize", None),
            ("position + next()", None),
            ("details.0.1", Some("43")),
            ("(&details).1[1]", Some("44")),
            ("details.2[150]", Some(expected_element)),
            ("details.2[((position) * 3) + 24]", Some(expected_element)),
            ("details.1[position - 41]", Some("44")),
            ("details.2[3 * details.0.0 + 24]", Some(expected_element)),
            ("details.2[position * 18446744073709551615usize]", None),
            ("details.2[position - 43]", None),
            ("details.2[missing]", None),
            ("details.2[details]", None),
            ("details.2[160]", None),
            ("details.1[99]", None),
            ("details.1[next()]", None),
        ] {
            job.debug_command(DebugCommand::HoverWatch(Some(DebugWatch {
                inline_offset: None,
                id: u64::MAX,
                name: "hover".into(),
                expression: expression.into(),
                function_id: None,
            })))?;
            let preview = next_debug_snapshot(&job, deadline)?;
            assert_eq!(preview.stop_sequence, snapshot.stop_sequence);
            let value = preview
                .watches
                .iter()
                .find(|v| v.id == u64::MAX)
                .context("missing pin preview")?;
            assert_eq!(
                value.error.is_none().then_some(value.value.as_str()),
                expected,
                "{expression}: {value:?}"
            );
            assert_eq!(preview.locals, snapshot.locals);
        }
        job.stop()?;
        loop {
            match job.events.recv_timeout(Duration::from_secs(15))? {
                RunEvent::Finished(result) => {
                    assert_eq!(result?, "Stopped");
                    break;
                }
                RunEvent::Problem(problem) => {
                    anyhow::bail!("DAP watch-only stop failed: {}", problem.message)
                }
                RunEvent::Output(_)
                | RunEvent::BreakpointResolution { .. }
                | RunEvent::DebugSnapshot(_) => {}
            }
        }
        Ok(())
    }

    #[test]
    fn dap_runtime_graph_gates_are_isolated_across_threads() -> Result<()> {
        let Some(adapter) = std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER") else {
            return Ok(());
        };
        if trace_wrapper_executable().is_none() {
            return Ok(());
        }
        let adapter = PathBuf::from(adapter);
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("src/main.rs");
        fs::create_dir_all(source.parent().context("threaded debug source directory")?)?;
        let target_name = format!("bpthreads{}", std::process::id());
        fs::write(
            workspace.path().join("Cargo.toml"),
            format!(
                "[package]\nname = \"{target_name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"
            ),
        )?;
        let source_text = "fn work(payload: i32) -> i32 {\n    let answer = payload + 1;\n    answer\n}\nfn main() {\n    let left = std::thread::spawn(|| work(17));\n    let right = std::thread::spawn(|| work(29));\n    println!(\"{} {}\", left.join().unwrap(), right.join().unwrap());\n}\n";
        fs::write(&source, source_text)?;
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let function_start = source_text.find("fn work(").context("work function")?;
        let function_end = source_text
            .find("\nfn main()")
            .context("work function end")?;
        let node_start = source_text
            .find("    let answer = payload + 1;")
            .context("threaded breakpoint node")?;
        let node_end = source_text[node_start..]
            .find('\n')
            .map(|offset| node_start + offset + 1)
            .context("threaded breakpoint node end")?;
        let source_path = source.canonicalize()?;
        let function_id = format!(
            "{} ({target_name})::work",
            workspace.path().join("Cargo.toml").display()
        );
        let mut trace_map = TraceMap::new();
        trace_map.add_function(TraceFunction {
            id: function_id.clone(),
            name: "work".into(),
            source_path: source_path.clone(),
            source_range: function_start..function_end,
            nodes: vec![TraceNode {
                id: NodeId(810),
                source_range: node_start..node_end,
            }],
        })?;
        let node_line = source_text[..node_start]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
        let job = debug_cargo(
            command,
            workspace.path().to_owned(),
            DebugTarget { name: target_name, ..Default::default() },
            adapter,
            vec![DebugBreakpoint {
                id: 810,
                path: source_path,
                line: node_line,
                trace_node: Some((function_id.clone(), NodeId(810))),
                ..Default::default()
            }],
            trace_map,
            (),
        )?;
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut trace_events = Vec::new();
        let first = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(
                !remaining.is_zero(),
                "first concurrent graph stop timed out"
            );
            match job
                .events
                .recv_timeout(remaining.min(Duration::from_millis(200)))
            {
                Ok(RunEvent::DebugSnapshot(Some(snapshot)))
                    if snapshot.executed_node == Some((function_id.clone(), NodeId(810))) =>
                {
                    trace_events.extend(job.trace_events.try_iter());
                    break snapshot;
                }
                Ok(RunEvent::Problem(problem)) => {
                    anyhow::bail!("concurrent DAP fixture failed: {}", problem.message)
                }
                Ok(RunEvent::Finished(result)) => {
                    anyhow::bail!("concurrent fixture exited before stopping: {result:?}")
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(error) => return Err(error.into()),
            }
        };
        let first_enter = trace_events
            .iter()
            .filter(|event| {
                event.function_id == function_id
                    && event.node_id == Some(NodeId(810))
                    && event.kind == TraceEventKind::NodeEnter
            })
            .min_by_key(|event| event.sequence)
            .cloned()
            .context("first runtime gate event was not streamed")?;
        let first_payload = trace_events
            .iter()
            .find_map(|event| match &event.kind {
                TraceEventKind::Watch { name, value, .. }
                    if event.call_id == first_enter.call_id && name == "payload" =>
                {
                    Some(value.as_str())
                }
                _ => None,
            })
            .context("first runtime call did not capture its payload")?;
        let first_local = first
            .locals
            .iter()
            .find(|local| local.name == "payload")
            .context("first DAP thread has no payload local")?;
        assert_eq!(first_local.value, first_payload);
        assert_eq!(first.runtime_call_id, Some(first_enter.call_id));
        assert_eq!(first.runtime_task_id, Some(first_enter.task_id));

        job.debug_command(DebugCommand::SelectThread(first.thread_id))?;
        let selected_thread = loop {
            match job.events.recv_timeout(Duration::from_secs(15))? {
                RunEvent::DebugSnapshot(Some(snapshot))
                    if snapshot.thread_id == first.thread_id
                        && snapshot.stop_sequence == first.stop_sequence =>
                {
                    break snapshot;
                }
                RunEvent::Problem(problem) => {
                    anyhow::bail!("thread selection failed: {}", problem.message)
                }
                RunEvent::Finished(result) => {
                    anyhow::bail!("concurrent fixture exited during thread selection: {result:?}")
                }
                RunEvent::Output(_)
                | RunEvent::BreakpointResolution { .. }
                | RunEvent::DebugSnapshot(_) => {}
            }
        };
        assert_eq!(selected_thread.runtime_call_id, first.runtime_call_id);
        assert_eq!(selected_thread.runtime_task_id, first.runtime_task_id);

        job.debug_command(DebugCommand::Continue)?;
        let second = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(
                !remaining.is_zero(),
                "second concurrent graph stop timed out"
            );
            match job
                .events
                .recv_timeout(remaining.min(Duration::from_millis(200)))
            {
                Ok(RunEvent::DebugSnapshot(Some(snapshot)))
                    if snapshot.stop_sequence > first.stop_sequence
                        && snapshot.executed_node == Some((function_id.clone(), NodeId(810))) =>
                {
                    trace_events.extend(job.trace_events.try_iter());
                    break snapshot;
                }
                Ok(RunEvent::Problem(problem)) => {
                    anyhow::bail!("concurrent DAP fixture failed: {}", problem.message)
                }
                Ok(RunEvent::Finished(result)) => {
                    anyhow::bail!("concurrent fixture exited before second stop: {result:?}")
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(error) => return Err(error.into()),
            }
        };
        let second_enter = trace_events
            .iter()
            .filter(|event| {
                event.function_id == function_id
                    && event.node_id == Some(NodeId(810))
                    && event.kind == TraceEventKind::NodeEnter
                    && event.sequence > first_enter.sequence
            })
            .min_by_key(|event| event.sequence)
            .context("second runtime gate event was not streamed")?;
        anyhow::ensure!(
            second_enter.call_id != first_enter.call_id
                && second_enter.task_id != first_enter.task_id,
            "concurrent runtime calls did not keep distinct identities"
        );
        let second_payload = trace_events
            .iter()
            .find_map(|event| match &event.kind {
                TraceEventKind::Watch { name, value, .. }
                    if event.call_id == second_enter.call_id && name == "payload" =>
                {
                    Some(value.as_str())
                }
                _ => None,
            })
            .context("second runtime call did not capture its payload")?;
        let second_local = second
            .locals
            .iter()
            .find(|local| local.name == "payload")
            .context("second DAP thread has no payload local")?;
        assert_eq!(second_local.value, second_payload);
        assert_eq!(second.runtime_call_id, Some(second_enter.call_id));
        assert_eq!(second.runtime_task_id, Some(second_enter.task_id));
        assert_ne!(first.thread_id, second.thread_id);
        assert_ne!(first_local.value, second_local.value);

        job.debug_command(DebugCommand::Continue)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(!remaining.is_zero(), "concurrent DAP fixture did not exit");
            match job
                .events
                .recv_timeout(remaining.min(Duration::from_millis(200)))
            {
                Ok(RunEvent::Finished(result)) => {
                    assert_eq!(result?, "Debugged process exited");
                    break;
                }
                Ok(RunEvent::Problem(problem)) => {
                    anyhow::bail!("concurrent DAP fixture failed: {}", problem.message)
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    #[test]
    fn dap_graph_breakpoint_keeps_async_task_identity_after_await() -> Result<()> {
        let Some(adapter) = std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER") else {
            return Ok(());
        };
        if trace_wrapper_executable().is_none() {
            return Ok(());
        }
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("src/main.rs");
        fs::create_dir_all(source.parent().context("async debug source directory")?)?;
        let target_name = format!("bpasyncdbg{}", std::process::id());
        fs::write(
            workspace.path().join("Cargo.toml"),
            format!(
                "[package]\nname = \"{target_name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"
            ),
        )?;
        let source_text = r#"use std::{future::Future, pin::Pin, sync::Arc, task::{Context, Poll, Wake, Waker}};
struct YieldOnce(bool);
impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if self.0 { Poll::Ready(()) } else { self.0 = true; context.waker().wake_by_ref(); Poll::Pending }
    }
}
struct NoopWake;
impl Wake for NoopWake { fn wake(self: Arc<Self>) {} }
fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(NoopWake));
    let mut context = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop { match future.as_mut().poll(&mut context) { Poll::Ready(value) => return value, Poll::Pending => std::thread::yield_now() } }
}
async fn work(payload: i32) -> i32 {
    YieldOnce(false).await;
    let answer = payload + 1;
    answer
}
fn main() { println!("{}", block_on(work(41))); }
"#;
        fs::write(&source, source_text)?;
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.current_dir(workspace.path()).args([
            "build",
            "--message-format=json",
            "--color",
            "never",
        ]);
        let function_start = source_text
            .find("async fn work(")
            .context("async work function")?;
        let function_end = source_text[function_start..]
            .find("\n}")
            .map(|offset| function_start + offset + 2)
            .context("async work function end")?;
        let node_start = source_text
            .find("    let answer = payload + 1;")
            .context("async graph breakpoint node")?;
        let node_end = source_text[node_start..]
            .find('\n')
            .map(|offset| node_start + offset + 1)
            .context("async graph breakpoint node end")?;
        let source_path = source.canonicalize()?;
        let function_id = format!(
            "{} ({target_name})::work",
            workspace.path().join("Cargo.toml").display()
        );
        let mut trace_map = TraceMap::new();
        trace_map.add_function(TraceFunction {
            id: function_id.clone(),
            name: "work".into(),
            source_path: source_path.clone(),
            source_range: function_start..function_end,
            nodes: vec![TraceNode {
                id: NodeId(820),
                source_range: node_start..node_end,
            }],
        })?;
        let node_line = source_text[..node_start]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
        let job = debug_cargo(
            command,
            workspace.path().to_owned(),
            DebugTarget { name: target_name, ..Default::default() },
            PathBuf::from(adapter),
            vec![DebugBreakpoint {
                id: 820,
                path: source_path,
                line: node_line,
                trace_node: Some((function_id.clone(), NodeId(820))),
                ..Default::default()
            }],
            trace_map,
            (),
        )?;
        let deadline = Instant::now() + Duration::from_secs(45);
        let stop = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(!remaining.is_zero(), "async graph breakpoint timed out");
            match job
                .events
                .recv_timeout(remaining.min(Duration::from_millis(200)))
            {
                Ok(RunEvent::DebugSnapshot(Some(snapshot)))
                    if snapshot.executed_node == Some((function_id.clone(), NodeId(820))) =>
                {
                    break snapshot;
                }
                Ok(RunEvent::Problem(problem)) => {
                    anyhow::bail!("async DAP fixture failed: {}", problem.message)
                }
                Ok(RunEvent::Finished(result)) => {
                    anyhow::bail!("async fixture exited before stopping: {result:?}")
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(error) => return Err(error.into()),
            }
        };
        let trace_events = job.trace_events.try_iter().collect::<Vec<_>>();
        let node_enter = trace_events
            .iter()
            .find(|event| {
                event.function_id == function_id
                    && event.node_id == Some(NodeId(820))
                    && event.kind == TraceEventKind::NodeEnter
            })
            .context("async graph breakpoint has no runtime node event")?;
        let resume = trace_events
            .iter()
            .find(|event| {
                event.function_id == function_id
                    && event.kind == TraceEventKind::AwaitResume
                    && event.task_id == node_enter.task_id
            })
            .context("await resumed in a different task from the graph breakpoint")?;
        assert!(resume.sequence < node_enter.sequence, "{trace_events:#?}");
        assert_eq!(stop.runtime_call_id, Some(node_enter.call_id));
        assert_eq!(stop.runtime_task_id, Some(node_enter.task_id));
        let payload = trace_events
            .iter()
            .find_map(|event| match &event.kind {
                TraceEventKind::Watch { name, value, .. }
                    if event.call_id == node_enter.call_id && name == "payload" =>
                {
                    Some(value.as_str())
                }
                _ => None,
            })
            .context("async graph call did not capture its payload watch")?;
        assert_eq!(payload, "41");
        job.debug_command(DebugCommand::Continue)?;
        loop {
            match job.events.recv_timeout(Duration::from_secs(15))? {
                RunEvent::Finished(result) => {
                    assert_eq!(result?, "Debugged process exited");
                    break;
                }
                RunEvent::Problem(problem) => {
                    anyhow::bail!(
                        "async DAP fixture failed after continue: {}",
                        problem.message
                    )
                }
                RunEvent::Output(_)
                | RunEvent::BreakpointResolution { .. }
                | RunEvent::DebugSnapshot(_) => {}
            }
        }
        Ok(())
    }

    fn wait_for_debug_breakpoint(
        job: &RunJob,
        deadline: Instant,
        breakpoint_id: u64,
        expected_line: usize,
    ) -> Result<DebugSnapshot> {
        let mut resolved_line = None;
        let mut resolution_message = None;
        let mut snapshot = None;
        let mut output_tail = String::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(
                !remaining.is_zero(),
                "DAP debug fixture did not hit breakpoint {breakpoint_id} at line {expected_line}; adapter resolved it to {resolved_line:?} ({resolution_message:?}), last snapshot: {snapshot:#?}, output: {output_tail}"
            );
            match job
                .events
                .recv_timeout(remaining.min(Duration::from_millis(250)))
            {
                Ok(RunEvent::BreakpointResolution { id, line, message }) => {
                    if id == breakpoint_id {
                        resolved_line = line;
                        resolution_message = message;
                    }
                }
                Ok(RunEvent::Output(text)) => {
                    output_tail.push_str(&text);
                    if output_tail.len() > 4000 {
                        let remove = output_tail.len() - 4000;
                        let next_boundary = output_tail
                            .char_indices()
                            .find(|(index, _)| *index >= remove)
                            .map_or(output_tail.len(), |(index, _)| index);
                        output_tail.drain(..next_boundary);
                    }
                }
                Ok(RunEvent::DebugSnapshot(Some(current))) => snapshot = Some(current),
                Ok(RunEvent::DebugSnapshot(None)) => {}
                Ok(RunEvent::Problem(problem)) => {
                    anyhow::bail!("DAP fixture build failed: {}", problem.message)
                }
                Ok(RunEvent::Finished(result)) => {
                    anyhow::bail!("DAP fixture exited before stopping: {}", result?)
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(error) => return Err(error.into()),
            }
            if snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.frames.first())
                .is_some_and(|frame| frame.line == Some(expected_line))
            {
                break;
            }
        }
        if let Some(line) = resolved_line {
            assert_eq!(line, expected_line);
        }
        snapshot.context("DAP adapter did not publish a stopped stack")
    }

    fn fixture_process_is_running(name: &str) -> Result<bool> {
        #[cfg(windows)]
        {
            let image_name = format!("{name}.exe");
            let output = Command::new("tasklist.exe")
                .args([
                    "/FI",
                    &format!("IMAGENAME eq {image_name}"),
                    "/FO",
                    "CSV",
                    "/NH",
                ])
                .output()?;
            let output = String::from_utf8_lossy(&output.stdout);
            Ok(output.contains(&format!("\"{image_name}\"")))
        }
        #[cfg(unix)]
        {
            Ok(Command::new("pgrep").args(["-x", name]).status()?.success())
        }
    }

    fn next_debug_snapshot(job: &RunJob, deadline: Instant) -> Result<DebugSnapshot> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(
                !remaining.is_zero(),
                "DAP step did not produce a stopped stack"
            );
            match job
                .events
                .recv_timeout(remaining.min(Duration::from_secs(15)))
                .context("DAP step timed out waiting for the next stopped stack")?
            {
                RunEvent::DebugSnapshot(Some(snapshot)) => return Ok(snapshot),
                RunEvent::DebugSnapshot(None)
                | RunEvent::Output(_)
                | RunEvent::BreakpointResolution { .. } => {}
                RunEvent::Problem(problem) => {
                    anyhow::bail!("DAP fixture build failed: {}", problem.message)
                }
                RunEvent::Finished(result) => {
                    anyhow::bail!("DAP fixture ended before the next stop: {}", result?)
                }
            }
        }
    }

    fn next_debug_snapshot_after(
        job: &RunJob,
        deadline: Instant,
        previous_stop_sequence: u64,
    ) -> Result<DebugSnapshot> {
        loop {
            let snapshot = next_debug_snapshot(job, deadline)?;
            if snapshot.stop_sequence > previous_stop_sequence {
                return Ok(snapshot);
            }
        }
    }

    #[test]
    fn trace_map_is_staged_outside_source_and_passed_by_build_identity() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let source = workspace.path().join("src/main.rs");
        fs::create_dir_all(source.parent().context("source directory")?)?;
        fs::write(&source, "fn main() {}\n")?;
        let original = fs::read(&source)?;
        let mut trace = TraceMap::new();
        trace.add_function(super::super::tracing::TraceFunction {
            id: "demo::main".into(),
            name: "main".into(),
            source_path: source.clone(),
            source_range: 0..13,
            nodes: vec![super::super::tracing::TraceNode {
                id: NodeId(1),
                source_range: 0..12,
            }],
        })?;

        let run_directory = tempfile::tempdir()?;
        let map_path = write_trace_map(run_directory.path(), &trace)?;
        let mut command = Command::new("trace-test-host");
        let events_path = run_directory.path().join("trace-events.jsonl");
        set_trace_environment(&mut command, &trace, &map_path, &events_path);
        let variables: std::collections::BTreeMap<_, _> = command
            .get_envs()
            .map(|(key, value)| (key.to_owned(), value.map(OsStr::to_owned)))
            .collect();

        assert!(!map_path.starts_with(workspace.path()));
        assert_eq!(
            variables
                .get(OsStr::new("RUST_BLUEPRINT_TRACE_BUILD_ID"))
                .and_then(Option::as_deref),
            Some(OsStr::new(trace.build_id.to_string().as_str()))
        );
        assert_eq!(
            variables
                .get(OsStr::new("RUST_BLUEPRINT_TRACE_MAP"))
                .and_then(Option::as_deref),
            Some(map_path.as_os_str())
        );
        let decoded: TraceMap = serde_json::from_slice(&fs::read(map_path)?)?;
        assert_eq!(decoded, trace);
        assert_eq!(fs::read(source)?, original);
        Ok(())
    }

    #[test]
    fn traced_cargo_run_receives_the_matching_map_and_leaves_workspace_source_unchanged()
    -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let manifest = workspace.path().join("Cargo.toml");
        let source_dir = workspace.path().join("src");
        fs::create_dir_all(&source_dir)?;
        fs::write(
            &manifest,
            "[package]\nname = \"trace-run-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        let source = source_dir.join("main.rs");
        let original = r#"fn main() {
    let build_id = std::env::var("RUST_BLUEPRINT_TRACE_BUILD_ID").unwrap();
    let path = std::env::var("RUST_BLUEPRINT_TRACE_MAP").unwrap();
    let map = std::fs::read_to_string(path).unwrap();
    assert!(map.contains(&format!("\"build_id\":\"{build_id}\"")));
    assert!(map.contains("\"id\":\"trace-run-fixture::main\""));
    println!("trace-map-read");
}
"#;
        fs::write(&source, original)?;
        let original_bytes = fs::read(&source)?;
        let mut trace_map = TraceMap::new();
        trace_map.add_function(super::super::tracing::TraceFunction {
            id: "trace-run-fixture::main".into(),
            name: "main".into(),
            source_path: source.clone(),
            source_range: 0..original.len(),
            nodes: vec![super::super::tracing::TraceNode {
                id: NodeId(1),
                source_range: 0..1,
            }],
        })?;

        let mut command = Command::new("cargo");
        command
            .arg("run")
            .arg("--offline")
            .arg("--manifest-path")
            .arg(&manifest)
            .args(["--bin", "trace-run-fixture"]);
        let job = run_cargo_traced(
            command,
            workspace.path().to_owned(),
            workspace.path().join("trace-targets"),
            trace_map.clone(),
            (),
        )?;
        assert_eq!(job.trace_map.as_ref(), Some(&trace_map));

        let mut output = String::new();
        let outcome = loop {
            match job
                .events
                .recv_timeout(Duration::from_secs(60))
                .context("traced Cargo run timed out")?
            {
                RunEvent::Output(text) => output.push_str(&text),
                RunEvent::Problem(problem) => {
                    anyhow::bail!("unexpected traced build error: {}", problem.message)
                }
                RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
                RunEvent::Finished(result) => break result?,
            }
        };

        assert!(outcome.starts_with("Cargo exited with"), "{outcome}");
        assert!(outcome.ends_with('0'), "{outcome}");
        assert!(output.contains("trace-map-read"), "{output}");
        assert!(output.contains(&trace_map.build_id.to_string()), "{output}");
        assert_eq!(fs::read(source)?, original_bytes);
        Ok(())
    }

    #[test]
    fn traced_generated_program_receives_its_source_map() -> Result<()> {
        let mut trace_map = TraceMap::new();
        trace_map.add_function(super::super::tracing::TraceFunction {
            id: "standalone::main".into(),
            name: "main".into(),
            source_path: PathBuf::from("blueprint-graph://main"),
            source_range: 0..1,
            nodes: vec![super::super::tracing::TraceNode {
                id: NodeId(1),
                source_range: 0..1,
            }],
        })?;
        let code = r#"fn main() {
    let build_id = std::env::var("RUST_BLUEPRINT_TRACE_BUILD_ID").unwrap();
    let path = std::env::var("RUST_BLUEPRINT_TRACE_MAP").unwrap();
    let map = std::fs::read_to_string(path).unwrap();
    assert!(map.contains(&format!("\"build_id\":\"{build_id}\"")));
    assert!(map.contains("standalone::main"));
    println!("trace-map-read");
}
"#;
        let job = run_traced(code.into(), Default::default(), trace_map.clone(), ())?;
        assert_eq!(job.trace_map.as_ref(), Some(&trace_map));

        let mut output = String::new();
        let outcome = loop {
            match job
                .events
                .recv_timeout(Duration::from_secs(60))
                .context("traced generated run timed out")?
            {
                RunEvent::Output(text) => output.push_str(&text),
                RunEvent::Problem(problem) => {
                    anyhow::bail!("unexpected traced build error: {}", problem.message)
                }
                RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
                RunEvent::Finished(result) => break result?,
            }
        };

        assert!(outcome.starts_with("Process exited with"), "{outcome}");
        assert!(outcome.ends_with('0'), "{outcome}");
        assert!(output.contains("trace-map-read"), "{output}");
        assert!(output.contains(&trace_map.build_id.to_string()), "{output}");
        Ok(())
    }

    #[test]
    fn traced_pin_paths_capture_receiver_offsets() -> Result<()> {
        use crate::project::tracing::{TraceEventKind, TraceFunction, TraceNode, TraceWatch};
        let code = r#"
struct Dimensions { x: usize, api_key: usize, other: u32 }
struct Matrix<T, U: 'static, V> where V: 'static {
    typed: Vec<U>, labels: std::vec::Vec<V>, dimensions: Dimensions, values: Vec<i32>, extra: Vec<T>
}
impl<T, U: 'static, V: 'static> Matrix<T, U, V> {
    fn inspect(&self, x: usize, y: usize) {
        let _ = &self.extra;
        let actual: i32 = self.values[y * self.dimensions.x + x];
        assert_eq!(actual, 305);
    }
}
fn main() {
    let m = Matrix { labels: vec![String::from("sample")], typed: vec![17i64, 93], extra: vec![42u32], dimensions: Dimensions { x: 20, api_key: 1, other: 2 }, values: (0..320).collect() };
    assert_eq!(m.dimensions.api_key, 1);
    m.inspect(5, 15);
}
"#;
        let mut map = TraceMap::new();
        let line = "let actual: i32 = self.values[y * self.dimensions.x + x];";
        let start = code.find(line).context("Missing fixture source span")?;
        let id = "fixture::Matrix::inspect";
        map.add_function(TraceFunction {
            id: id.into(),
            name: "inspect".into(),
            source_path: PathBuf::from("fixture/src/main.rs"),
            source_range: code.find("fn inspect").context("Missing fixture source span")?..code.find("    }").context("Missing fixture source span")? + 5,
            nodes: vec![TraceNode {
                id: NodeId(51),
                source_range: start..start + line.len(),
            }],
        })?;
        for (name, expression) in [
            (
                "selected",
                "((&(self).values))[(x + y * ((&(self).dimensions).x))]",
            ),
            ("width", "self.dimensions.x"),
            ("label", "self.labels[0]"),
            ("typed", "self.typed[1]"),
            ("generic", "self.extra"),
            ("element", "self.extra[0]"),
            ("outside", "self.extra[1]"),
            ("hidden", "self.values[self.dimensions.api_key]"),
            ("wrong_type", "self.values[self.dimensions.other]"),
        ] {
            map.watches.push(TraceWatch {
                function_id: id.into(),
                node_id: NodeId(51),
                name: name.into(),
                expression: expression.into(),
                trace_only: false,
                output: true,
                type_name: None,
            });
        }
        let job = run_traced(code.into(), Default::default(), map, ())?;
        let mut captured = std::collections::BTreeMap::new();
        loop {
            let event = job.events.recv_timeout(Duration::from_secs(60))?;
            for item in job.trace_events.try_iter() {
                if let TraceEventKind::Watch {
                    name,
                    snapshot: Some(snapshot),
                    ..
                } = item.kind
                {
                    if name == "element" {
                        assert_eq!(snapshot.type_name, "u32");
                    }
                    captured.insert(name, snapshot.display);
                }
            }
            match event {
                RunEvent::Problem(problem) => anyhow::bail!("{}", problem.message),
                RunEvent::Finished(result) => {
                    assert!(result?.ends_with('0'));
                    break;
                }
                _ => {}
            }
        }
        for (key, expected) in [
            ("selected", "305"),
            ("width", "20"),
            ("label", "sample"),
            ("typed", "93"),
            ("generic", "1 items"),
            ("element", "<opaque>"),
            ("outside", "<field unavailable in snapshot>"),
            ("hidden", "<field unavailable in snapshot>"),
            ("wrong_type", "<field unavailable in snapshot>"),
        ] {
            assert_eq!(
                captured.get(key).map(String::as_str),
                Some(expected),
                "{key}: {captured:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn traced_pin_paths_capture_selected_element_before_and_after_mutation() -> Result<()> {
        use crate::project::tracing::{TraceEventKind, TraceFunction, TraceNode, TraceWatch};
        let code = r#"
struct Row { amount: i32, api_token: String }
struct Batch { rows: Vec<(Row, i32)> }
fn main() {
    let row: usize = 15;
    let width: usize = 19;
    let column: usize = 15;
    let api_key: usize = 300;
    assert_eq!(row * width + column, api_key);
    let mut batch: Batch = Batch { rows: (0..320).map(|i| (Row { amount: i, api_token: "private".into() }, i)).collect() };
    batch.rows[300].0.amount += 1;
    let mut reads = 0;
    let saved: i32 = batch.rows[{ reads += 1; row * width + column }].0.amount;
    batch.rows[300].0.amount += 8;
    assert_eq!((reads, saved), (1, 301));
    assert_eq!(batch.rows[300].0.amount, 309);
    assert_eq!(batch.rows[300].0.api_token, "private");
}
"#;
        let mut map = TraceMap::new();
        let expr = "batch.rows[{ reads += 1; row * width + column }].0.amount";
        let pos = code.find(expr).context("initializer")?;
        let mut nodes = vec![TraceNode {
            id: NodeId(43),
            source_range: pos..pos + expr.len(),
        }];
        map.watches.push(TraceWatch {
            function_id: "fixture::main".into(),
            node_id: NodeId(43),
            name: "inline".into(),
            expression: expr.into(),
            trace_only: false,
            output: true,
            type_name: None,
        });
        map.watches.push(TraceWatch {
            name: "input_only".into(),
            output: false,
            expression: "column".into(),
            ..map.watches[0].clone()
        });
        for (id, line) in [
            (41, "batch.rows[300].0.amount += 1;"),
            (42, "batch.rows[300].0.amount += 8;"),
        ] {
            let start = code.find(line).context("missing mutation")?;
            nodes.push(TraceNode {
                id: NodeId(id),
                source_range: start..start + line.len(),
            });
            for (name, expression) in [
                ("dynamic", "batch.rows[((row) * width) + column].0.amount"),
                ("overflow", "batch.rows[column - width].0.amount"),
                ("hidden_index", "batch.rows[api_key].0.amount"),
                ("amount", "(&batch).rows[300].0.amount"),
                ("secret", "batch.rows[300].0.api_token"),
                ("missing", "batch.rows[320].0.amount"),
                ("invalid", "batch.rows[panic!()].0.amount"),
                ("unrelated", "batch.rows[300].0.amount"),
            ] {
                map.watches.push(TraceWatch {
                    function_id: if name == "unrelated" {
                        "fixture::other"
                    } else {
                        "fixture::main"
                    }
                    .into(),
                    node_id: NodeId(id),
                    name: name.into(),
                    expression: expression.into(),
                    trace_only: false,
                    output: true,
                    type_name: None,
                });
            }
        }
        map.add_function(TraceFunction {
            id: "fixture::main".into(),
            name: "main".into(),
            source_path: PathBuf::from("fixture/src/main.rs"),
            source_range: code.find("fn main").context("Missing fixture source span")?..code.len(),
            nodes,
        })?;
        let job = run_traced(code.into(), Default::default(), map, ())?;
        let mut events = Vec::new();
        loop {
            let event = job.events.recv_timeout(Duration::from_secs(60))?;
            events.extend(job.trace_events.try_iter());
            match event {
                RunEvent::Problem(problem) => anyhow::bail!("{}", problem.message),
                RunEvent::Finished(result) => {
                    assert!(result?.ends_with('0'));
                    break;
                }
                _ => {}
            }
        }
        let mut amounts = Vec::new();
        let mut dynamic = Vec::new();
        let mut inline = Vec::new();
        let mut redacted = 0;
        let mut missing = 0;
        for event in events {
            if let TraceEventKind::Watch {
                name,
                value,
                snapshot,
                redacted: hidden,
            } = event.kind
            {
                assert!(!value.contains("private"));
                match name.as_str() {
                    "inline" => inline.push((
                        event.node_id,
                        snapshot.context("initializer value")?.display,
                    )),
                    "dynamic" => {
                        dynamic.push((event.node_id, snapshot.context("dynamic element")?.display))
                    }
                    "amount" => {
                        amounts.push((event.node_id, snapshot.context("selected field")?.display))
                    }
                    "secret" => {
                        assert!(hidden);
                        redacted += 1;
                    }
                    "missing" | "overflow" => {
                        assert!(value.contains("unavailable"));
                        missing += 1;
                    }
                    "input_only" | "hidden_index" | "invalid" | "unrelated" => {
                        anyhow::bail!("unexpected watch {name}")
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            amounts,
            [
                (Some(NodeId(41)), "301".into()),
                (Some(NodeId(42)), "309".into())
            ]
        );
        assert_eq!(dynamic, amounts);
        assert_eq!(inline, [(Some(NodeId(43)), "301".into())]);
        assert_eq!((redacted, missing), (2, 4));
        Ok(())
    }

    #[test]
    fn traced_generated_run_reports_node_branch_loop_and_panic_events() -> Result<()> {
        use crate::project::tracing::{TraceEventKind, TraceFunction, TraceNode};

        let code = r#"

struct Opaque;
#[derive(Clone, Eq, Hash, PartialEq)]
struct Record {
    marker: u32,
}

impl Record {
    fn touch(&self) {}
}

fn increment(mut value: i32) -> i32 {
    value += 1;
    value
}

fn main() {
    let mut first_storage = Vec::with_capacity(1);
    first_storage.push(Record { marker: 1 });
    first_storage[0].touch();
    let moved_record = first_storage.pop().unwrap();
    let mut second_storage = Vec::with_capacity(1);
    second_storage.push(moved_record);
    second_storage[0].touch();
    let second_record = Record { marker: 2 };
    second_record.touch();
    let cloned_record = second_record.clone();
    cloned_record.touch();
    let mut value: i32 = increment(0);
    value += 1;
    let api_token: Opaque = Opaque;
    let opaque: Opaque = Opaque;
    let _ = (&api_token, &opaque);
    let description: &str = "012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890";
    if value < 3 {
        value += 1;
    } else {
        value += 10;
    }
    while value < 4 {
        value += 1;
    }
    for item in [1, 2, 3] {
        match item {
            1 => continue,
            _ => break,
        }
    }
    for _empty in 0..0 {}
    let mut remaining = Some(1);
    while let Some(_) = remaining.take() {}
    loop { break; }
    if let Some(_) = remaining { unreachable!() } else { value += 1; }
    if let Some(unexpected) = remaining { value += unexpected; }
    let selected = if let Some(a) = remaining { a } else if let Some(b) = Some(value) { b } else { 0 };
    assert_eq!(selected, 5);
    if let Some(first) = remaining { value += first; } else if let Some(last) = remaining { value += last; }
    assert_eq!(value, 5);
    if let Some(5) = Some(value) {
        assert_eq!(value, 5);
    } else if value == 5 {
        unreachable!();
    }
    if let Some(6) = Some(value) {
        unreachable!();
    } else if value > 4 {
        assert_eq!(value, 5);
    }
    for candidate in [None, Some(5)] {
        let Some(bound) = candidate else { continue; };
        assert_eq!(bound, value);
    }
    let mut total = 0;
    for item in 0..3 {
        match item {
            0 => { total += 10; }
            1 => { total += 20; }
            _ => { total += 30; }
        }
    }
    println!("{total}");
    if let Some(mut total) = Some(String::from("local")) {
        total += " only";
        assert_eq!(total, "local only");
    }
    for mut total in [String::from("for")] {
        total += " only";
        assert_eq!(total, "for only");
    }
    match Some(String::from("arm")) {
        Some(mut total) => { total += " only"; assert_eq!(total, "arm only"); }
        None => unreachable!(),
    }
    assert_eq!(total, 60);
    panic!("trace payload must stay private");
}
"#;
        let range_for_line = |prefix: &str| -> Result<std::ops::Range<usize>> {
            let start = code
                .find(prefix)
                .with_context(|| format!("missing source line `{prefix}`"))?;
            let end = code[start..]
                .find('\n')
                .map(|offset| start + offset + 1)
                .context("source line has no newline")?;
            Ok(start..end)
        };
        let range_for_text = |text: &str| -> Result<std::ops::Range<usize>> {
            let start = code.find(text).context("fixture statement missing")?;
            Ok(start..start + text.len())
        };
        let mut trace_map = TraceMap::new();
        let function_id = "trace-fixture::main";
        let record_start = code.find("impl Record").context("Record impl")?;
        let increment_start = code.find("fn increment").context("increment function")?;
        let main_start = code.find("fn main").context("main function")?;
        trace_map.add_function(TraceFunction {
            id: "trace-fixture::Record::touch".into(),
            name: "touch".into(),
            source_path: PathBuf::from("trace-fixture/src/main.rs"),
            source_range: record_start..increment_start,
            nodes: vec![],
        })?;
        trace_map.add_function(TraceFunction {
            id: "trace-fixture::increment".into(),
            name: "increment".into(),
            source_path: PathBuf::from("trace-fixture/src/main.rs"),
            source_range: increment_start..main_start,
            nodes: vec![],
        })?;
        trace_map.add_function(TraceFunction {
            id: function_id.into(),
            name: "main".into(),
            source_path: PathBuf::from("trace-fixture/src/main.rs"),
            source_range: main_start..code.len(),
            nodes: vec![
                TraceNode {
                    id: NodeId(10),
                    source_range: range_for_line("    if value")?,
                },
                TraceNode {
                    id: NodeId(20),
                    source_range: range_for_line("    while value")?,
                },
                TraceNode {
                    id: NodeId(21),
                    source_range: code.find("    for item").context("for")?
                        ..code.find("    for _empty").context("empty")?,
                },
                TraceNode {
                    id: NodeId(22),
                    source_range: range_for_line("        match item")?,
                },
                TraceNode {
                    id: NodeId(23),
                    source_range: range_for_line("    for _empty")?,
                },
                TraceNode {
                    id: NodeId(24),
                    source_range: range_for_line("    while let")?,
                },
                TraceNode {
                    id: NodeId(25),
                    source_range: range_for_line("    loop {")?,
                },
                TraceNode {
                    id: NodeId(26),
                    source_range: range_for_line("    if let Some(_)")?,
                },
                TraceNode {
                    id: NodeId(27),
                    source_range: range_for_line("    if let Some(unexpected)")?,
                },
                TraceNode {
                    id: NodeId(28),
                    source_range: range_for_line("    let selected =")?,
                },
                TraceNode {
                    id: NodeId(29),
                    source_range: range_for_line("    if let Some(first)")?,
                },
                TraceNode {
                    id: NodeId(32),
                    source_range: range_for_line("    if let Some(5)")?,
                },
                TraceNode {
                    id: NodeId(33),
                    source_range: range_for_line("    } else if value == 5")?,
                },
                TraceNode {
                    id: NodeId(34),
                    source_range: range_for_line("    if let Some(6)")?,
                },
                TraceNode {
                    id: NodeId(35),
                    source_range: range_for_line("    } else if value > 4")?,
                },
                TraceNode {
                    id: NodeId(36),
                    source_range: range_for_text("total += 10;")?,
                },
                TraceNode {
                    id: NodeId(37),
                    source_range: range_for_text("total += 20;")?,
                },
                TraceNode {
                    id: NodeId(38),
                    source_range: range_for_text("total += 30;")?,
                },
                TraceNode {
                    id: NodeId(39),
                    source_range: range_for_line("    println!")?,
                },
                TraceNode {
                    id: NodeId(39),
                    source_range: range_for_text("println!")?,
                },
                TraceNode {
                    id: NodeId(31),
                    source_range: range_for_line("        let Some(bound)")?,
                },
                TraceNode {
                    id: NodeId(30),
                    source_range: range_for_line("    panic!")?,
                },
            ],
        })?;

        let job = run_traced(code.into(), Default::default(), trace_map.clone(), ())?;
        let mut output = String::new();
        let mut events = Vec::new();
        let outcome = loop {
            match job.events.recv_timeout(Duration::from_secs(60))? {
                RunEvent::Output(text) => output.push_str(&text),
                RunEvent::Problem(problem) => {
                    anyhow::bail!("unexpected traced build error: {}", problem.message)
                }
                RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
                RunEvent::Finished(result) => break result?,
            }
            while let Ok(event) = job.trace_events.try_recv() {
                events.push(event);
            }
        };
        while let Ok(event) = job.trace_events.try_recv() {
            events.push(event);
        }

        assert!(outcome.starts_with("Process exited with"), "{outcome}");
        assert!(
            !outcome.ends_with('0'),
            "panic unexpectedly succeeded: {outcome}"
        );
        assert!(output.contains("trace payload must stay private"));
        assert!(
            events
                .iter()
                .all(|event| event.build_id == trace_map.build_id)
        );
        assert!(
            events
                .windows(2)
                .all(|pair| pair[0].sequence < pair[1].sequence)
        );
        assert!(events.iter().all(|event| {
            event.task_id > 0
                && (event.call_id > 0
                    || matches!(
                        event.kind,
                        TraceEventKind::DebugObjectCreated | TraceEventKind::DebugObjectDestroyed
                    ))
        }));
        assert!(events.iter().any(|event| {
            event.function_id == function_id && event.kind == TraceEventKind::FunctionEnter
        }));
        let object_ids: BTreeSet<_> = events
            .iter()
            .filter(|event| {
                event.function_id == "trace-fixture::Record::touch"
                    && event.kind == TraceEventKind::FunctionEnter
            })
            .filter_map(|event| {
                assert!(
                    event
                        .debug_object_name
                        .as_deref()
                        .is_some_and(|name| name.starts_with("Record_"))
                );
                event.debug_object_id
            })
            .collect();
        assert_eq!(
            object_ids.len(),
            3,
            "moves preserve identity while new and cloned values get distinct identities"
        );
        assert!(events.iter().any(|event| {
            event.function_id == function_id && event.kind == TraceEventKind::FunctionExit
        }));
        assert!(
            events.iter().any(|event| {
                event.function_id == function_id
                    && event.kind
                        == (TraceEventKind::Error {
                            message: "panic".into(),
                        })
            }),
            "{events:#?}"
        );
        assert!(events.iter().any(|event| {
            event.node_id == Some(NodeId(10))
                && event.kind == (TraceEventKind::Branch { arm: "true".into() })
        }));
        assert!(events.iter().any(|event| {
            event.node_id == Some(NodeId(20))
                && event.kind
                    == (TraceEventKind::Branch {
                        arm: "false".into(),
                    })
        }));
        assert!(
            events
                .iter()
                .filter(|event| {
                    event.node_id == Some(NodeId(20)) && event.kind == TraceEventKind::NodeEnter
                })
                .count()
                == 1
        );
        let entered = events
            .iter()
            .filter_map(|event| match (event.node_id, &event.kind) {
                (Some(NodeId(id @ 32..=35)), TraceEventKind::NodeEnter) => Some(id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(entered, [32, 34, 35]);
        let mut totals = Vec::new();
        let mut steps = Vec::new();
        for event in &events {
            match (&event.kind, event.node_id) {
                (TraceEventKind::NodeEnter, Some(NodeId(id @ 36..=39))) => steps.push(id),
                (TraceEventKind::Watch { name, value, .. }, _) if name == "total" => {
                    totals.push(value.as_str())
                }
                _ => {}
            }
        }
        assert_eq!(steps, [36, 37, 38, 39]);
        assert_eq!(totals, ["0", "10", "30", "60"]);
        for (id, expected) in [
            (20, &["true", "false"][..]),
            (21, &["true", "true", "false"]),
            (22, &["arm:0", "arm:1"]),
            (23, &["false"]),
            (24, &["true", "false"]),
            (25, &["true", "false"]),
            (26, &["false"]),
            (27, &["false"]),
            (28, &["false", "true"]),
            (29, &["false", "false"]),
            (31, &["false", "true"]),
            (32, &["true"]),
            (33, &[]),
            (34, &["false"]),
            (35, &["true"]),
        ] {
            let decisions = events
                .iter()
                .filter_map(|event| match &event.kind {
                    TraceEventKind::Branch { arm } if event.node_id == Some(NodeId(id)) => {
                        Some(arm.as_str())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(decisions, expected, "branch events for node {id}");
        }
        let watched: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.kind {
                TraceEventKind::Watch {
                    name,
                    value,
                    redacted,
                    ..
                } => Some((name.as_str(), value.as_str(), *redacted)),
                _ => None,
            })
            .collect();
        assert!(watched.contains(&("value", "0", false)));
        assert!(watched.contains(&("value", "1", false)));
        assert!(events.iter().any(|event| {
            event.function_id == "trace-fixture::increment"
                && matches!(
                    &event.kind,
                    TraceEventKind::Watch {
                        name,
                        value,
                        snapshot: Some(_),
                        ..
                    } if name == "value" && value == "0"
                )
        }));
        assert!(watched.contains(&("api_token", "[redacted]", true)));
        assert!(events.iter().any(|event| {
            matches!(
                &event.kind,
                TraceEventKind::Watch {
                    name,
                    snapshot: Some(_),
                    ..
                } if name == "opaque"
            )
        }));
        let description = watched
            .iter()
            .find(|(name, _, _)| *name == "description")
            .context("typed string watch event")?;
        assert_eq!(description.1.chars().count(), 160);
        assert!(description.1.ends_with('…'));
        Ok(())
    }

    #[test]
    fn traced_async_runs_keep_task_identity_across_await_and_pending() -> Result<()> {
        use crate::project::tracing::{TraceEventKind, TraceFunction, TraceNode};

        let code = r#"use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
};

struct YieldOnce(bool);
impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            context.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

struct NoopWake;
impl Wake for NoopWake {
    fn wake(self: Arc<Self>) {}
}

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(NoopWake));
    let mut context = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

struct Join2<A: Future<Output = ()>, B: Future<Output = ()>> {
    a: Pin<Box<A>>,
    b: Pin<Box<B>>,
    a_done: bool,
    b_done: bool,
}

impl<A: Future<Output = ()>, B: Future<Output = ()>> Join2<A, B> {
    fn new(a: A, b: B) -> Self {
        Self {
            a: Box::pin(a),
            b: Box::pin(b),
            a_done: false,
            b_done: false,
        }
    }
}

impl<A: Future<Output = ()>, B: Future<Output = ()>> Future for Join2<A, B> {
    type Output = ();
    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        if !this.a_done && this.a.as_mut().poll(context).is_ready() {
            this.a_done = true;
        }
        if !this.b_done && this.b.as_mut().poll(context).is_ready() {
            this.b_done = true;
        }
        if this.a_done && this.b_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

async fn leaf(value: u32) {
    if value > 0 {
        println!("leaf-{value}");
    }
}

async fn worker(value: u32) {
    YieldOnce(false).await;
    leaf(value).await;
}

struct Service;

impl Service {
    async fn run(&self, value: u32) {
        let _ = self;
        worker(value).await;
    }
}

trait AsyncService {
    async fn run_default(&self, value: u32) {
        worker(value).await;
    }
}

impl AsyncService for Service {}

async fn sequence() {
    #![allow(unused_variables)]
    worker(1).await;
    worker(2).await;
    async { worker(4).await; }.await;
    let callback = async move |value: u32| {
        worker(value).await;
    };
    callback(5).await;
    Service.run(8).await;
    Service.run_default(9).await;
}

fn main() {
    block_on(sequence());
    block_on(worker(3));
    block_on(Join2::new(worker(6), worker(7)));
}
"#;
        let line_range = |prefix: &str| -> Result<std::ops::Range<usize>> {
            let start = code
                .find(prefix)
                .with_context(|| format!("missing source line {prefix}"))?;
            let end = code[start..]
                .find('\n')
                .map(|offset| start + offset + 1)
                .context("source line has no newline")?;
            Ok(start..end)
        };
        let function_range = |name: &str| -> Result<std::ops::Range<usize>> {
            let start = code
                .find(&format!("async fn {name}"))
                .with_context(|| format!("missing async function {name}"))?;
            let end = code[start..]
                .find("\n}")
                .map(|offset| start + offset + 2)
                .context("async function has no closing brace")?;
            Ok(start..end)
        };
        let source_path = PathBuf::from("trace-async-fixture/src/main.rs");
        let mut trace_map = TraceMap::new();
        let sequence_id = "trace-async-fixture::sequence";
        let worker_id = "trace-async-fixture::worker";
        let leaf_id = "trace-async-fixture::leaf";
        let method_id = "trace-async-fixture::run";
        let default_method_id = "trace-async-fixture::run_default";
        trace_map.add_function(TraceFunction {
            id: sequence_id.into(),
            name: "sequence".into(),
            source_path: source_path.clone(),
            source_range: function_range("sequence")?,
            nodes: vec![
                TraceNode {
                    id: NodeId(11),
                    source_range: line_range("    worker(1).await;")?,
                },
                TraceNode {
                    id: NodeId(12),
                    source_range: line_range("    worker(2).await;")?,
                },
            ],
        })?;
        trace_map.add_function(TraceFunction {
            id: worker_id.into(),
            name: "worker".into(),
            source_path: source_path.clone(),
            source_range: function_range("worker")?,
            nodes: vec![TraceNode {
                id: NodeId(21),
                source_range: line_range("    YieldOnce(false).await;")?,
            }],
        })?;
        trace_map.add_function(TraceFunction {
            id: leaf_id.into(),
            name: "leaf".into(),
            source_path: source_path.clone(),
            source_range: function_range("leaf")?,
            nodes: vec![TraceNode {
                id: NodeId(31),
                source_range: line_range("    if value > 0")?,
            }],
        })?;
        trace_map.add_function(TraceFunction {
            id: method_id.into(),
            name: "run".into(),
            source_path: source_path.clone(),
            source_range: function_range("run")?,
            nodes: vec![],
        })?;
        trace_map.add_function(TraceFunction {
            id: default_method_id.into(),
            name: "run_default".into(),
            source_path: source_path.clone(),
            source_range: function_range("run_default")?,
            nodes: vec![],
        })?;

        let job = run_traced(code.into(), Default::default(), trace_map.clone(), ())?;
        let mut output = String::new();
        let mut events = Vec::new();
        let outcome = loop {
            match job.events.recv_timeout(Duration::from_secs(60))? {
                RunEvent::Output(text) => output.push_str(&text),
                RunEvent::Problem(problem) => {
                    anyhow::bail!("unexpected traced async build error: {}", problem.message)
                }
                RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
                RunEvent::Finished(result) => break result?,
            }
            while let Ok(event) = job.trace_events.try_recv() {
                events.push(event);
            }
        };
        while let Ok(event) = job.trace_events.try_recv() {
            events.push(event);
        }

        assert!(outcome.ends_with('0'), "{outcome}");
        assert!(output.contains("leaf-1"));
        assert!(output.contains("leaf-2"));
        assert!(output.contains("leaf-3"));
        assert!(output.contains("leaf-8"));
        assert!(output.contains("leaf-9"));
        let task_ids = |function_id: &str| {
            events
                .iter()
                .filter(|event| {
                    event.function_id == function_id && event.kind == TraceEventKind::FunctionEnter
                })
                .map(|event| event.task_id)
                .collect::<Vec<_>>()
        };
        let sequence_tasks = task_ids(sequence_id);
        let worker_tasks = task_ids(worker_id);
        let leaf_tasks = task_ids(leaf_id);
        let method_tasks = task_ids(method_id);
        let default_method_tasks = task_ids(default_method_id);
        assert_eq!(sequence_tasks.len(), 1, "{events:#?}");
        assert_eq!(worker_tasks.len(), 9, "{events:#?}");
        assert_eq!(leaf_tasks.len(), 9, "{events:#?}");
        assert_eq!(method_tasks, vec![sequence_tasks[0]], "{events:#?}");
        assert_eq!(default_method_tasks, vec![sequence_tasks[0]], "{events:#?}");
        let awaited_task = sequence_tasks[0];
        assert!(
            worker_tasks[..6]
                .iter()
                .all(|task_id| *task_id == awaited_task),
            "{events:#?}"
        );
        assert!(
            leaf_tasks[..6]
                .iter()
                .all(|task_id| *task_id == awaited_task),
            "{events:#?}"
        );
        assert_ne!(worker_tasks[6], awaited_task, "{events:#?}");
        assert_eq!(leaf_tasks[6], worker_tasks[6], "{events:#?}");
        assert_ne!(worker_tasks[7], worker_tasks[8], "{events:#?}");
        assert_ne!(worker_tasks[7], awaited_task, "{events:#?}");
        assert_ne!(worker_tasks[8], awaited_task, "{events:#?}");
        assert_eq!(leaf_tasks[7], worker_tasks[7], "{events:#?}");
        assert_eq!(leaf_tasks[8], worker_tasks[8], "{events:#?}");
        assert!(events.iter().any(|event| {
            event.node_id == Some(NodeId(21))
                && matches!(
                    event.kind,
                    TraceEventKind::NodeExit {
                        duration_micros: Some(_)
                    }
                )
        }));
        assert!(events.iter().any(|event| {
            event.node_id == Some(NodeId(31))
                && event.kind == (TraceEventKind::Branch { arm: "true".into() })
                && event.task_id == awaited_task
        }));
        assert!(
            events.iter().any(|event| {
                event.kind == TraceEventKind::AwaitResume && event.task_id == awaited_task
            }),
            "await resumption should be visible in the active task: {events:#?}"
        );
        Ok(())
    }

    #[test]
    fn traced_async_task_identity_crosses_embedded_runtime_copies() -> Result<()> {
        use crate::project::tracing::{TraceEvent, TraceFunction};

        let workspace = tempfile::tempdir()?;
        let target = workspace.path().join("target");
        fs::create_dir_all(&target)?;
        let child_source = r#"pub async fn child() {
    println!("cross-crate-child");
}
"#;
        let main_source = r#"use std::{
    future::Future,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
};

extern crate trace_child;

struct NoopWake;
impl Wake for NoopWake {
    fn wake(self: Arc<Self>) {}
}

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(NoopWake));
    let mut context = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

async fn root() {
    trace_child::child().await;
}

fn main() {
    block_on(root());
}
"#;
        let function_range = |source: &str, name: &str| -> Result<std::ops::Range<usize>> {
            let start = source
                .find(&format!("async fn {name}"))
                .with_context(|| format!("missing async function {name}"))?;
            let end = source[start..]
                .find("\n}")
                .map(|offset| start + offset + 2)
                .context("async function has no closing brace")?;
            Ok(start..end)
        };
        let mut trace_map = TraceMap::new();
        let child_id = "trace-cross-crate::child";
        let root_id = "trace-cross-crate::root";
        trace_map.add_function(TraceFunction {
            id: child_id.into(),
            name: "child".into(),
            source_path: PathBuf::from("child/src/lib.rs"),
            source_range: function_range(child_source, "child")?,
            nodes: vec![],
        })?;
        trace_map.add_function(TraceFunction {
            id: root_id.into(),
            name: "root".into(),
            source_path: PathBuf::from("main/src/main.rs"),
            source_range: function_range(main_source, "root")?,
            nodes: vec![],
        })?;
        let staged_child = workspace.path().join("child.rs");
        let staged_main = workspace.path().join("main.rs");
        fs::write(
            &staged_child,
            super::super::tracing::instrument_code(child_source, &trace_map, trace_path_identity)?,
        )?;
        fs::write(
            &staged_main,
            super::super::tracing::instrument_code(main_source, &trace_map, trace_path_identity)?,
        )?;

        let child_compile = Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-name",
                "trace_child",
                "--crate-type=rlib",
                "--out-dir",
            ])
            .arg(&target)
            .arg(&staged_child)
            .status()?;
        anyhow::ensure!(
            child_compile.success(),
            "traced child crate did not compile"
        );
        let child_library = target.join("libtrace_child.rlib");
        let main_compile = Command::new("rustc")
            .args(["--edition=2024", "--crate-name", "trace_main", "--extern"])
            .arg(format!("trace_child={}", child_library.display()))
            .args(["--out-dir"])
            .arg(&target)
            .arg(&staged_main)
            .status()?;
        anyhow::ensure!(main_compile.success(), "traced main crate did not compile");

        let events_path = workspace.path().join("trace-events.jsonl");
        let process =
            Command::new(target.join(format!("trace_main{}", std::env::consts::EXE_SUFFIX)))
                .env("RUST_BLUEPRINT_TRACE_EVENTS", &events_path)
                .output()?;
        anyhow::ensure!(process.status.success(), "traced cross-crate run failed");
        let events = fs::read(&events_path)?
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(serde_json::from_slice::<TraceEvent>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let task_for = |function_id: &str| {
            events
                .iter()
                .find(|event| {
                    event.function_id == function_id
                        && event.kind == super::super::tracing::TraceEventKind::FunctionEnter
                })
                .map(|event| event.task_id)
        };
        let root_task = task_for(root_id).context("missing root function event")?;
        let child_task = task_for(child_id).context("missing child function event")?;
        assert_eq!(root_task, child_task);
        anyhow::ensure!(
            String::from_utf8_lossy(&process.stdout).contains("cross-crate-child"),
            "child future did not run"
        );
        Ok(())
    }

    #[test]
    fn full_trace_channel_reports_the_dropped_sequence_range() -> Result<()> {
        let build_id = super::super::tracing::BuildId::fresh();
        let (trace_tx, trace_rx) = mpsc::sync_channel(2);
        let (tx, _events) = mpsc::channel();
        let reporter = Reporter {
            tx,
            trace_tx,
            trace_build_id: Some(build_id),
            dropped_trace: Mutex::new(None),
            ctx: Box::new(()),
        };
        let event = |sequence| super::super::tracing::TraceEvent {
            build_id,
            sequence,
            function_id: "demo::main".into(),
            node_id: None,
            call_id: 1,
            task_id: 1,
            debug_object_id: None,
            debug_object_name: None,
            debug_object_key: None,
            debug_object_snapshot: None,
            kind: super::super::tracing::TraceEventKind::FunctionEnter,
        };
        for sequence in 1..=4 {
            reporter.trace(event(sequence));
        }
        assert_eq!(trace_rx.try_recv()?.sequence, 1);
        assert_eq!(trace_rx.try_recv()?.sequence, 2);
        reporter.trace(event(5));

        let gap = trace_rx.try_recv()?;
        assert_eq!(gap.build_id, build_id);
        assert_eq!(
            gap.kind,
            super::super::tracing::TraceEventKind::Gap {
                first_sequence: 3,
                last_sequence: 4,
                dropped: 2,
            }
        );
        assert_eq!(trace_rx.try_recv()?.sequence, 5);
        Ok(())
    }

    #[test]
    fn cargo_trace_stages_module_sources_without_editing_workspace_files() -> Result<()> {
        use crate::project::tracing::{TraceEvent, TraceFunction, TraceNode};

        let workspace = tempfile::tempdir()?;
        let source_dir = workspace.path().join("src");
        fs::create_dir_all(&source_dir)?;
        let root = source_dir.join("main.rs");
        let helper = source_dir.join("helper.rs");
        let root_source = r#"mod helper;
#[derive(Clone)]
struct Record { marker: u32 }
impl Record {
    fn touch(&self) { let _ = self.marker; }
}
fn main() {
    let mut first_record = Vec::with_capacity(1);
    first_record.push(Record { marker: 1 });
    first_record[0].touch();
    let moved_record = first_record.pop().unwrap();
    let mut second_record = Vec::with_capacity(1);
    second_record.push(moved_record);
    second_record[0].marker = 42;
    second_record[0].touch();
    if helper::value() == 7 {
        println!("trace-module-ok");
    }
}
"#;
        let helper_source = "pub fn value() -> u32 { 7 }\n";
        fs::write(&root, root_source)?;
        fs::write(&helper, helper_source)?;
        let original_root = fs::read(&root)?;
        let original_helper = fs::read(&helper)?;
        let canonical_root = root.canonicalize()?;
        let canonical_helper = helper.canonicalize()?;
        let main_start = root_source.find("fn main").context("main function")?;
        let main_end = root_source.rfind('}').context("main function close")? + 1;
        let branch_start = root_source.find("    if helper").context("branch line")?;
        let branch_end = root_source[branch_start..]
            .find('\n')
            .map(|offset| branch_start + offset + 1)
            .context("branch newline")?;
        let record_start = root_source.find("impl Record").context("Record impl")?;
        let record_end = root_source.find("fn main").context("main function")?;
        let package_id = format!(
            "{} (trace-run-fixture)",
            workspace.path().join("Cargo.toml").display()
        );
        let main_id = format!("{package_id}::main");
        let record_id = format!("{package_id}::Record::touch");
        let helper_id = format!("{package_id}::helper::value");
        let mut trace_map = TraceMap::new();
        trace_map.add_function(TraceFunction {
            id: record_id.clone(),
            name: "touch".into(),
            source_path: root.clone(),
            source_range: record_start..record_end,
            nodes: vec![],
        })?;
        trace_map.add_function(TraceFunction {
            id: main_id.clone(),
            name: "main".into(),
            source_path: root.clone(),
            source_range: main_start..main_end,
            nodes: vec![TraceNode {
                id: NodeId(5),
                source_range: branch_start..branch_end,
            }],
        })?;
        trace_map.add_function(TraceFunction {
            id: helper_id.clone(),
            name: "value".into(),
            source_path: helper.clone(),
            source_range: 0..helper_source.len() - 1,
            nodes: vec![],
        })?;
        let helper_map = TraceMap {
            build_id: trace_map.build_id,
            variable_reads: BTreeMap::new(),
            functions: vec![trace_map.functions[2].clone()],
            watches: Vec::new(),
        };
        let direct_helper = super::super::tracing::instrument_code(helper_source, &helper_map, trace_path_identity)?;
        assert!(direct_helper.contains("enter_function"), "{direct_helper}");
        let package_prefix = format!("{} (", workspace.path().join("Cargo.toml").display());
        assert!(
            helper_id.starts_with(&package_prefix),
            "{helper_id} / {package_prefix}"
        );
        assert_eq!(
            trace_map.functions[2].source_path.canonicalize()?,
            canonical_helper
        );
        assert!(
            super::super::rust_modules::ModuleTree::read_with(&crate::storage::Disk, &root, workspace.path())
                .files()
                .any(|(path, _)| path == canonical_helper)
        );

        let temporary = prepare_trace_sources(&canonical_root, workspace.path(), &trace_map)?;
        let temporary_root = temporary
            .files
            .get(&canonical_root)
            .context("staged root source")?
            .clone();
        let temporary_helper = temporary
            .files
            .get(&canonical_helper)
            .context("staged helper source")?
            .clone();
        let temporary_runtime = temporary
            .runtime_file
            .as_ref()
            .context("staged trace runtime")?
            .clone();
        let staged_root = fs::read_to_string(&temporary_root)?;
        let staged_helper = fs::read_to_string(&temporary_helper)?;
        let staged_runtime = fs::read_to_string(&temporary_runtime)?;
        assert!(staged_root.contains("#[path ="));
        assert!(staged_root.contains("mod __rust_blueprint_trace_"));
        assert!(!staged_root.contains("MAX_EVENT_FILE_BYTES"));
        assert!(staged_runtime.contains("const BUILD_ID: &str"));
        assert!(staged_runtime.contains("MAX_EVENT_FILE_BYTES"));
        assert!(staged_helper.contains("enter_function"), "{staged_helper}");
        let line_of = |source: &str, text: &str| -> Result<usize> {
            let offset = source
                .find(text)
                .with_context(|| format!("missing {text:?}"))?;
            Ok(source[..offset]
                .bytes()
                .filter(|byte| *byte == b'\n')
                .count())
        };
        for text in ["mod helper;", "fn main()", "helper::value()", "println!"] {
            assert_eq!(
                line_of(&staged_root, text)?,
                line_of(root_source, text)?,
                "debug line shifted for {text:?}"
            );
        }
        assert_eq!(fs::read(&root)?, original_root);
        assert_eq!(fs::read(&helper)?, original_helper);

        let target = workspace.path().join("target");
        fs::create_dir_all(&target)?;
        let compile = Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-name",
                "trace_fixture",
                "--out-dir",
            ])
            .arg(&target)
            .arg(&temporary_root)
            .status()?;
        anyhow::ensure!(compile.success(), "staged trace source did not compile");
        let events_path = workspace.path().join("trace-events.jsonl");
        let mut process =
            Command::new(target.join(format!("trace_fixture{}", std::env::consts::EXE_SUFFIX)))
                .env("RUST_BLUEPRINT_TRACE_EVENTS", &events_path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
        let status = process.wait()?;
        anyhow::ensure!(status.success(), "staged traced program failed: {status}");
        let events = fs::read(&events_path)?
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(serde_json::from_slice::<TraceEvent>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        assert!(events.iter().any(|event| event.function_id == main_id));
        assert!(events.iter().any(|event| event.function_id == helper_id));
        let record_object_ids = events
            .iter()
            .filter(|event| {
                event.function_id == record_id && event.kind == TraceEventKind::FunctionEnter
            })
            .filter_map(|event| event.debug_object_id)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            record_object_ids.len(),
            1,
            "moving the value must preserve its debug identity"
        );
        let record_object_id = *record_object_ids.iter().next().context("Record debug ID")?;
        let markers = events
            .iter()
            .filter(|event| {
                event.debug_object_id == Some(record_object_id)
                    && event.kind == TraceEventKind::DebugObjectSnapshot
            })
            .filter_map(|event| event.debug_object_snapshot.as_ref())
            .filter_map(|snapshot| {
                snapshot["children"]
                    .as_array()?
                    .iter()
                    .find(|field| field["name"] == "marker")?["value"]["display"]
                    .as_str()
            })
            .collect::<Vec<_>>();
        assert_eq!(markers, ["1", "42"]);
        assert!(events.iter().any(|event| {
            event.debug_object_id == Some(record_object_id)
                && event.kind == TraceEventKind::DebugObjectCreated
                && event
                    .debug_object_name
                    .as_deref()
                    .is_some_and(|name| name.starts_with("Record_"))
        }));
        assert!(events.iter().any(|event| {
            event.debug_object_id == Some(record_object_id)
                && event.kind == TraceEventKind::DebugObjectDestroyed
        }));
        let object_created = events
            .iter()
            .position(|event| {
                event.debug_object_id == Some(record_object_id)
                    && event.kind == TraceEventKind::DebugObjectCreated
            })
            .context("Debug object created event")?;
        let object_called = events
            .iter()
            .position(|event| {
                event.debug_object_id == Some(record_object_id)
                    && event.function_id == record_id
                    && event.kind == TraceEventKind::FunctionEnter
            })
            .context("Object function entry")?;
        let object_destroyed = events
            .iter()
            .position(|event| {
                event.debug_object_id == Some(record_object_id)
                    && event.kind == TraceEventKind::DebugObjectDestroyed
            })
            .context("Debug object destroyed event")?;
        assert!(
            object_created < object_called && object_called < object_destroyed,
            "Object lifecycle must bracket its traced calls"
        );
        assert!(events.iter().any(|event| {
            event.node_id == Some(NodeId(5))
                && event.kind
                    == (super::super::tracing::TraceEventKind::Branch { arm: "true".into() })
        }));
        drop(temporary);
        assert!(!temporary_root.exists());
        assert!(!temporary_helper.exists());
        assert_eq!(fs::read(&root)?, original_root);
        assert_eq!(fs::read(&helper)?, original_helper);
        Ok(())
    }
}
