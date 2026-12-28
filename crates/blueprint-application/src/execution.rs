//! Translate the active target and configuration into host work.
pub mod preferences;
use crate::{
    ports::{Launch, ProjectRunner},
    project::{self, DebugBreakpoint, DebugWatch, RunJob, tracing::TraceMap},
    session::EditorSession,
};
use anyhow::{Context, Result, ensure};
use std::path::PathBuf;

impl EditorSession {
    pub fn start_job(
        &self,
        runner: &dyn ProjectRunner,
        check: bool,
        trace_map: Option<TraceMap>,
        adapter: Option<PathBuf>,
        breakpoints: Vec<DebugBreakpoint>,
        watches: Vec<DebugWatch>,
    ) -> Result<RunJob> {
        // Cargo Check may still explain diagnostics on unedited imported Rust.
        if !check || self.graph_needs_save() {
            self.check_break_targets()?;
        }
        let Some(project) = &self.project else {
            return runner.start(Launch::Source {
                code: self.plugins.compile(&self.graph)?,
                setup: self.plugins.setup(&self.graph)?,
                trace: trace_map,
            });
        };
        let (p, t) = self.target.context("No Cargo target")?;
        let root = project.workspace_root.clone();
        let configuration = self.active_cargo_configuration.as_ref().filter(|config| {
            config.manifest == root.join("Cargo.toml")
                && project.target_index(
                    &config.package_id,
                    &config.target_name,
                    &config.target_kind,
                ) == Some((p, t))
        });
        if check {
            let command =
                match configuration.filter(|config| config.action == project::CargoAction::Check) {
                    Some(config) => project.configured_command(config)?,
                    None => project.check_command(),
                };
            return runner.start(Launch::Check { command, root });
        }
        let package = &project.packages[p];
        let target = &package.targets[t];
        if let Some(adapter) = adapter {
            let (command, mut target) = package.debug_launch(target, configuration)?;
            target.cache_root = Some(project.target_directory.join("blueprint-debug"));
            let job = runner.start(Launch::Debug {
                command,
                root,
                target,
                adapter,
                breakpoints,
                map: trace_map.context("Debug trace map is missing")?,
            })?;
            job.debug_command(project::DebugCommand::ReplaceWatches(watches))?;
            return Ok(job);
        }
        let configuration = configuration.filter(|config| {
            matches!(
                config.action,
                project::CargoAction::Run | project::CargoAction::Test
            )
        });
        let command = match configuration {
            Some(config) => project.configured_command(config)?,
            None => package.command(target)?,
        };
        if let Some(map) = trace_map {
            runner.start(Launch::Trace {
                command,
                root,
                target: project.target_directory.join("blueprint-traces"),
                map,
            })
        } else {
            let isolated = configuration
                .filter(|config| config.action == project::CargoAction::Run)
                .and_then(|_| project.self_run_target(target));
            runner.start(Launch::Cargo {
                command,
                root,
                isolated,
            })
        }
    }
}

impl EditorSession {
    pub fn watch_expression(&self, pin: crate::graph::Pin, output: bool) -> Result<Option<String>> {
        if output {
            crate::compiler::debug_pin_expression(&self.graph, pin)
        } else {
            crate::compiler::debug_input_expression(&self.graph, pin)
        }
    }

    pub fn hover_offset(
        graph: &crate::graph::Graph,
        pin: crate::graph::Pin,
        output: bool,
        runner: &dyn ProjectRunner,
    ) -> Option<String> {
        crate::compiler::debug_inline_offset(graph, pin, output)
            .filter(|text| runner.safe_hover(text))
    }
}

use crate::project::{DebugSnapshot, RunEvent, tracing::TraceEvent};
use std::sync::mpsc::TryRecvError;

const TRACE_HISTORY_CAPACITY: usize = 512;

/// A check/run belongs to the source view from which it was launched. Debugging
/// is workspace-wide: opening another frame changes the view, not the debuggee.
pub(crate) struct ExecutionOrigin {
    workspace: Option<PathBuf>,
    document: Option<(PathBuf, String)>,
    function: usize,
    debugging: bool,
    obsolete: bool,
}

impl ExecutionOrigin {
    fn capture(session: &EditorSession, debugging: bool) -> Self {
        Self {
            workspace: session.project.as_ref().map(|p| p.workspace_root.clone()),
            document: session
                .document
                .as_ref()
                .map(|d| (d.identity.clone(), d.source.clone())),
            function: session.function,
            debugging,
            obsolete: false,
        }
    }

    fn matches(&self, session: &EditorSession) -> bool {
        let workspace = session.project.as_ref().map(|p| &p.workspace_root);
        if self.obsolete
            || self.workspace.as_ref() != workspace
            || !session.checks.accepts_results()
        {
            return false;
        }
        if self.debugging {
            return !session.trace_map_stale;
        }
        self.function == session.function
            && self
                .document
                .as_ref()
                .map(|(path, source)| (path, source.as_str()))
                == session
                    .document
                    .as_ref()
                    .map(|d| (&d.identity, d.source.as_str()))
    }
}

/// GPUI receives effects, not the worker channels. Terminal output remains
/// available even after the source view moves on.
pub struct ExecutionBatch {
    pub invalidated: bool,
    pub trace: Vec<TraceEvent>,
    pub event: ExecutionEvent,
}

pub enum ExecutionEvent {
    Idle,
    Discarded,
    Output(String),
    ProblemsChanged,
    BreakpointResolution {
        id: u64,
        line: Option<usize>,
        message: Option<String>,
    },
    Snapshot(Option<DebugSnapshot>),
    Finished {
        outcome: String,
        current: bool,
    },
    Disconnected {
        current: bool,
        debugging: bool,
    },
}

pub enum TraceUpdate {
    ForeignBuild,
    Recorded { expired: Option<u64> },
}

pub struct StopChange {
    pub new_stop: bool,
    pub focus_changed: bool,
    pub history_added: bool,
}

impl EditorSession {
    pub fn attach_execution(&mut self, job: RunJob, checking: bool) {
        self.checks.start(checking);
        self.execution_origin = Some(ExecutionOrigin::capture(self, job.is_debug_session()));
        self.problems.clear();
        self.diagnostic_nodes.clear();
        self.clear_execution_trace();
        self.trace_map = job.trace_map.clone();
        self.trace_from_debugger = job.is_debug_session();
        self.job = Some(job);
    }

    fn clear_execution_trace(&mut self) {
        self.trace_map = None;
        self.trace_from_debugger = false;
        self.trace_map_stale = false;
        self.trace_events.clear();
        self.last_node_execution.clear();
        self.debugger_stopped_nodes.clear();
        self.debug_snapshot = None;
        self.debug_stop_history.clear();
    }

    pub fn poll_execution(&mut self) -> Option<ExecutionBatch> {
        let job = self.job.as_ref()?;
        let debugging = job.is_debug_session();
        let stopping = debugging && job.debug_progress.phase() == project::DebugPhase::Stopping;
        let mut trace = job.trace_events.try_iter().collect::<Vec<_>>();
        let update = job.events.try_recv();
        if matches!(update, Ok(RunEvent::Finished(_))) {
            trace.extend(job.trace_events.try_iter());
        }
        let current = self
            .execution_origin
            .as_ref()
            .is_none_or(|origin| origin.matches(self));
        let invalidated = self.execution_origin.as_mut().is_some_and(|origin| {
            let old = origin.obsolete;
            origin.obsolete |= !current;
            origin.obsolete && !old
        });
        if invalidated {
            if self.checks.cargo == crate::checks::Phase::Checking {
                self.checks.invalidate();
            }
            self.clear_execution_trace();
        }
        if !current {
            trace.clear();
        }
        let event = match update {
            Ok(RunEvent::Output(text)) => ExecutionEvent::Output(text),
            Ok(RunEvent::Problem(problem)) if current && !self.problems.contains(&problem) => {
                self.problems.push(*problem);
                ExecutionEvent::ProblemsChanged
            }
            Ok(RunEvent::BreakpointResolution { id, line, message }) if current => {
                ExecutionEvent::BreakpointResolution { id, line, message }
            }
            Ok(RunEvent::DebugSnapshot(snapshot)) if current && !stopping => {
                ExecutionEvent::Snapshot(snapshot)
            }
            Ok(RunEvent::Finished(result)) => {
                self.job = None;
                self.execution_origin = None;
                self.clear_debug_stop();
                self.checks.finish(result.as_deref().ok());
                ExecutionEvent::Finished {
                    outcome: result.unwrap_or_else(|e| format!("{e:#}")),
                    current,
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.job = None;
                self.execution_origin = None;
                self.checks.finish(None);
                if current && debugging {
                    // A dead adapter no longer owns a live stop. Keep the
                    // readable snapshots and trace it already recorded.
                    self.clear_debug_stop();
                } else {
                    self.clear_execution_trace();
                    trace.clear();
                }
                ExecutionEvent::Disconnected { current, debugging }
            }
            Err(TryRecvError::Empty) => ExecutionEvent::Idle,
            // Drain rejected updates without blocking delivery of the eventual Finished.
            Ok(_) => {
                return Some(ExecutionBatch {
                    invalidated,
                    trace,
                    event: ExecutionEvent::Discarded,
                });
            }
        };
        Some(ExecutionBatch {
            invalidated,
            trace,
            event,
        })
    }

    pub fn record_execution_trace(&mut self, event: TraceEvent, now: u128) -> TraceUpdate {
        if self
            .trace_map
            .as_ref()
            .is_none_or(|map| map.build_id != event.build_id)
        {
            return TraceUpdate::ForeignBuild;
        }
        if let (crate::project::tracing::TraceEventKind::NodeEnter, Some(node)) =
            (&event.kind, event.node_id)
        {
            let key = (event.function_id.clone(), node);
            self.debugger_stopped_nodes.remove(&key);
            self.last_node_execution.insert(key, now);
        }
        self.trace_events.push_back(event);
        let expired = (self.trace_events.len() > TRACE_HISTORY_CAPACITY)
            .then(|| self.trace_events.pop_front().map(|event| event.sequence))
            .flatten();
        TraceUpdate::Recorded { expired }
    }

    pub fn apply_debug_snapshot(&mut self, snapshot: DebugSnapshot, now: u128) -> StopChange {
        let new_stop = self
            .debug_snapshot
            .as_ref()
            .is_none_or(|old| old.stop_sequence != snapshot.stop_sequence);
        let focus_changed = self.debug_snapshot.as_ref().is_none_or(|old| {
            new_stop
                || old.thread_id != snapshot.thread_id
                || old.selected_frame_id != snapshot.selected_frame_id
                || old.executed_node != snapshot.executed_node
        });
        if new_stop {
            if let Some(job) = &self.job {
                job.debug_progress.set(project::DebugPhase::Paused);
            }
            self.debugger_stopped_nodes.clear();
            if let Some((function, node)) = &snapshot.executed_node {
                let key = (function.clone(), *node);
                self.last_node_execution.insert(key.clone(), now);
                self.debugger_stopped_nodes.insert(key);
            }
        }
        let mut history_added = false;
        if snapshot.stop_sequence != 0 {
            let mut recorded = snapshot.clone();
            recorded.watches.retain(|watch| watch.id != u64::MAX);
            if let Some(entry) = self
                .debug_stop_history
                .back_mut()
                .filter(|entry| entry.snapshot.stop_sequence == recorded.stop_sequence)
            {
                if entry.snapshot.thread_id == recorded.thread_id
                    && entry.snapshot.selected_frame_id == recorded.selected_frame_id
                {
                    entry.snapshot = recorded;
                } else {
                    entry
                        .inspected_frames
                        .insert((recorded.thread_id, recorded.selected_frame_id), recorded);
                }
            } else {
                self.debug_stop_history.push_back(DebugStopHistoryEntry {
                    pin_previews: Default::default(),
                    snapshot: recorded,
                    inspected_frames: Default::default(),
                    trace_sequence: snapshot.trace_sequence,
                    timestamp_millis: now,
                });
                if self.debug_stop_history.len() > 64 {
                    self.debug_stop_history.pop_front();
                }
                history_added = true;
            }
            if let Some(entry) = self.debug_stop_history.back_mut() {
                entry.remember_pin_preview(&snapshot);
            }
        }
        self.debug_snapshot = Some(snapshot);
        StopChange {
            new_stop,
            focus_changed,
            history_added,
        }
    }

    /// Ordinary Trace keeps its final path as a report. A debugger's
    /// automatic path is live only; its recording can still be opened.
    pub fn shows_automatic_trace_overlay(&self) -> bool {
        !self.trace_from_debugger
            || self.debug_phase().is_some_and(|phase| phase != project::DebugPhase::Stopping)
    }

    pub fn debug_phase(&self) -> Option<project::DebugPhase> {
        self.job
            .as_ref()
            .filter(|job| job.is_debug_session())
            .map(|job| job.debug_progress.phase())
    }

    pub fn can_debug(&self, command: &project::DebugCommand) -> bool {
        use project::{DebugCommand as C, DebugPhase as P};
        match (self.debug_phase(), command) {
            (None | Some(P::Stopping | P::Waiting), _) => false,
            (phase, C::Pause) => phase == Some(P::Running),
            (phase, C::Continue) => phase == Some(P::Paused) && self.debug_snapshot.is_some(),
            (phase, C::StepInto | C::StepOver | C::StepOut) => {
                phase == Some(P::Paused)
                    && self
                        .debug_snapshot
                        .as_ref()
                        .is_some_and(DebugSnapshot::can_step)
            }
            _ => true,
        }
    }

    pub fn send_debug_control(&self, command: project::DebugCommand) -> Result<()> {
        use project::DebugCommand as C;
        if matches!(command, C::StepInto | C::StepOver | C::StepOut)
            && self
                .debug_snapshot
                .as_ref()
                .is_some_and(|stop| !stop.can_step())
        {
            anyhow::bail!("Select the top frame before stepping");
        }
        ensure!(
            self.can_debug(&command),
            "Command unavailable. Wait for the debugger or return to the paused frame"
        );
        let job = self
            .job
            .as_ref()
            .context("No DAP debug session is active")?;
        let movement = matches!(
            command,
            C::StepInto | C::StepOver | C::StepOut | C::Continue | C::Pause
        );
        let previous = job.debug_progress.phase();
        if movement {
            job.debug_progress.set(project::DebugPhase::Waiting);
        }
        let result = job.debug_command_at(command, self.debug_snapshot.as_ref());
        if result.is_err() && movement {
            job.debug_progress.set(previous);
        }
        result
    }

    pub fn stop_execution(&mut self) -> Result<()> {
        let job = self.job.as_ref().context("No active run or debug session")?;
        let debugging = job.is_debug_session();
        let result = job.stop();
        if debugging {
            self.clear_debug_stop();
        }
        result
    }

    pub fn clear_debug_stop(&mut self) {
        if let Some(job) = &self.job {
            job.debug_progress.set(project::DebugPhase::Running);
        }
        self.debug_snapshot = None;
        self.debugger_stopped_nodes.clear();
    }
}

#[derive(Clone)]
pub struct RecordedPinPreview {
    thread: i64,
    frame: i64,
    expression: String,
    value: crate::project::DebugVariable,
}

#[derive(Clone)]
pub struct DebugStopHistoryEntry {
    pub pin_previews: std::collections::VecDeque<RecordedPinPreview>,
    pub snapshot: crate::project::DebugSnapshot,
    pub inspected_frames: std::collections::BTreeMap<(i64, i64), crate::project::DebugSnapshot>,
    pub trace_sequence: Option<u64>,
    pub timestamp_millis: u128,
}

impl DebugStopHistoryEntry {
    pub fn recorded_pin_value(
        &self,
        stop: &DebugSnapshot,
        expression: &str,
    ) -> Option<&crate::project::DebugVariable> {
        (self.snapshot.stop_sequence == stop.stop_sequence).then_some(())?;
        self.pin_previews
            .iter()
            .find(|pin| {
                pin.thread == stop.thread_id
                    && pin.frame == stop.selected_frame_id
                    && pin.expression == expression
            })
            .map(|pin| &pin.value)
    }
    pub fn remember_pin_preview(&mut self, stop: &crate::project::DebugSnapshot) {
        if self.snapshot.stop_sequence != stop.stop_sequence {
            return;
        }
        let Some(watch) = stop
            .watches
            .iter()
            .find(|w| w.id == u64::MAX && w.error.is_none())
        else {
            return;
        };
        let mut value = crate::project::DebugVariable {
            next_page: None,
            name: watch.name.clone(),
            value: watch.value.clone(),
            type_name: watch.type_name.clone(),
            variables_reference: None,
            children: watch.children.clone(),
            expanded: watch.expanded,
        };
        // A new hover starts with a short preview. Retain previously opened
        // descendants of the same value, without retaining adapter handles.
        fn retain_fields(
            value: &mut crate::project::DebugVariable,
            previous: Option<&crate::project::DebugVariable>,
        ) {
            value.variables_reference = None;
            value.next_page = None;
            let old = previous
                .filter(|old| old.value == value.value && old.type_name == value.type_name)
                .and_then(|old| old.children.as_ref());
            if let Some(old) = old
                && value
                    .children
                    .as_ref()
                    .is_none_or(|fields| fields.len() < old.len())
            {
                value.children = Some(old.clone());
                return;
            }
            if let Some(children) = &mut value.children {
                for (index, child) in children.iter_mut().enumerate() {
                    let saved = old
                        .and_then(|fields| fields.get(index))
                        .filter(|field| field.name == child.name);
                    retain_fields(child, saved);
                }
            }
        }
        let old = self
            .pin_previews
            .iter()
            .position(|pin| {
                pin.thread == stop.thread_id
                    && pin.frame == stop.selected_frame_id
                    && pin.expression == watch.expression
            })
            .and_then(|index| self.pin_previews.remove(index));
        retain_fields(&mut value, old.as_ref().map(|pin| &pin.value));
        self.pin_previews.push_back(RecordedPinPreview {
            thread: stop.thread_id,
            frame: stop.selected_frame_id,
            expression: watch.expression.clone(),
            value,
        });
        if self.pin_previews.len() > 32 {
            self.pin_previews.pop_front();
        }
    }

    pub fn pin_value(
        &self,
        runner: &dyn crate::ports::ProjectRunner,
        stop: &crate::project::DebugSnapshot,
        expression: &str,
    ) -> Option<crate::project::DebugVariable> {
        if stop.stop_sequence != self.snapshot.stop_sequence {
            return None;
        }
        self.pin_previews
            .iter()
            .find(|pin| {
                pin.thread == stop.thread_id
                    && pin.frame == stop.selected_frame_id
                    && pin.expression == expression
            })
            .map(|pin| pin.value.clone())
            .or_else(|| runner.pin_value(&stop.locals, expression).ok())
    }
}

pub fn update_debug_object_registry(
    objects: &mut std::collections::BTreeMap<u64, String>,
    object_keys: &mut std::collections::BTreeMap<u64, String>,
    selected: &mut Option<u64>,
    event: &TraceEvent,
) {
    match &event.kind {
        crate::project::tracing::TraceEventKind::DebugObjectCreated => {
            if let (Some(id), Some(name)) =
                (event.debug_object_id, event.debug_object_name.as_ref())
            {
                objects.insert(id, name.clone());
                if let Some(key) = event.debug_object_key.as_ref() {
                    object_keys.insert(id, key.clone());
                }
            }
        }
        crate::project::tracing::TraceEventKind::DebugObjectDestroyed => {
            if let Some(id) = event.debug_object_id {
                objects.remove(&id);
                object_keys.remove(&id);
                if *selected == Some(id) {
                    *selected = None;
                }
            }
        }
        _ => {
            if let (Some(id), Some(name)) =
                (event.debug_object_id, event.debug_object_name.as_ref())
            {
                objects.insert(id, name.clone());
                if let Some(key) = event.debug_object_key.as_ref() {
                    object_keys.insert(id, key.clone());
                }
            }
        }
    }
}

pub fn clear_debug_object_registry(
    objects: &mut std::collections::BTreeMap<u64, String>,
    object_keys: &mut std::collections::BTreeMap<u64, String>,
    selected: &mut Option<u64>,
) {
    objects.clear();
    object_keys.clear();
    *selected = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis::Analyzer,
        graph::{Graph, NodeId},
        plugins::Plugins,
        project::tracing::{BuildId, TraceEventKind},
    };
    use std::sync::mpsc::{self, Sender};

    fn fake_job(
        map: Option<TraceMap>,
        debug: bool,
    ) -> (RunJob, Sender<RunEvent>, Sender<TraceEvent>) {
        let (events, event_rx) = mpsc::channel();
        let (trace, trace_rx) = mpsc::channel();
        (
            RunJob {
                events: event_rx,
                trace_events: trace_rx,
                trace_map: map,
                debug_progress: Default::default(),
                debug_controls: debug.then(|| mpsc::channel().0),
                input: None,
                stop: None,
                worker: None,
            },
            events,
            trace,
        )
    }

    fn session() -> EditorSession {
        EditorSession::new(Graph::empty(), Plugins::default(), Analyzer::default())
    }

    fn map() -> TraceMap {
        TraceMap {
            build_id: BuildId::fresh(),
            variable_reads: Default::default(),
            functions: vec![],
            watches: vec![],
        }
    }

    fn event(build_id: BuildId, sequence: u64) -> TraceEvent {
        TraceEvent {
            build_id,
            sequence,
            function_id: "main".into(),
            node_id: Some(NodeId(1)),
            call_id: 0,
            task_id: 0,
            debug_object_id: None,
            debug_object_name: None,
            debug_object_key: None,
            debug_object_snapshot: None,
            kind: TraceEventKind::NodeEnter,
        }
    }

    fn snapshot(sequence: u64, frame: i64) -> DebugSnapshot {
        DebugSnapshot {
            trace_sequence: None,
            stop_sequence: sequence,
            reason: "breakpoint".into(),
            thread_id: 1,
            threads: vec![],
            frames: vec![],
            selected_frame_id: frame,
            locals: vec![],
            watches: vec![],
            runtime_call_id: None,
            runtime_task_id: None,
            executed_node: Some(("main".into(), NodeId(1))),
            debuggee_process_id: None,
        }
    }

    #[test]
    fn debug_commands_wait_for_a_new_stop_and_history_evicts_the_oldest() -> Result<()> {
        use project::{DebugCommand as C, DebugPhase as P};
        let mut session = session();
        let (mut job, _worker, _) = fake_job(None, true);
        let (tx, commands) = mpsc::channel();
        job.debug_controls = Some(tx);
        let (stop, requests) = mpsc::channel();
        job.stop = Some(stop);
        session.attach_execution(job, false);
        assert_eq!(session.debug_phase(), Some(P::Building));
        assert!(!session.can_debug(&C::Pause));
        let mut first = snapshot(1, 1);
        first.frames.push(project::DebugFrame {
            id: 1,
            name: "main".into(),
            source: None,
            line: Some(1),
            binding_line: None,
        });
        first.trace_sequence = Some(7);
        session.trace_events.push_back(event(BuildId::fresh(), 8));
        session.apply_debug_snapshot(first.clone(), 1);
        assert_eq!(session.debug_stop_history[0].trace_sequence, Some(7));
        session.send_debug_control(C::StepOver)?;
        session.apply_debug_snapshot(first, 2);
        assert_eq!(session.debug_phase(), Some(P::Waiting));
        assert!(session.send_debug_control(C::StepOver).is_err());
        assert!(session.send_debug_control(C::Continue).is_err());
        assert_eq!(commands.try_iter().count(), 1);
        session.clear_debug_stop();
        assert!(session.can_debug(&C::Pause));
        for n in 2..=65 {
            session.apply_debug_snapshot(snapshot(n, 1), n as u128);
        }
        assert_eq!(session.debug_stop_history.len(), 64);
        assert_eq!(session.debug_stop_history[0].snapshot.stop_sequence, 2);
        session.stop_execution()?;
        session.stop_execution()?;
        assert_eq!(requests.try_iter().count(), 1);
        assert_eq!(session.debug_phase(), Some(P::Stopping));
        assert!(!session.can_debug(&C::Continue));
        Ok(())
    }

    #[test]
    fn routes_running_check_only_to_its_original_view_and_recovers_on_next_run() -> Result<()> {
        let mut session = session();
        let (job, worker, _) = fake_job(None, false);
        session.attach_execution(job, true);
        session.function = 1;
        worker.send(RunEvent::Output("still useful in console".into()))?;
        worker.send(RunEvent::Finished(Ok(project::CHECK_PASSED.into())))?;
        let update = session.poll_execution().context("worker output")?;
        assert!(update.invalidated);
        assert!(matches!(update.event, ExecutionEvent::Output(_)));
        session.function = 0;
        assert!(matches!(
            session.poll_execution().context("old completion")?.event,
            ExecutionEvent::Finished { current: false, .. }
        ));
        assert_eq!(session.checks.cargo, crate::checks::Phase::Stale);

        let (job, worker, _) = fake_job(None, false);
        session.attach_execution(job, true);
        worker.send(RunEvent::Finished(Ok(project::CHECK_PASSED.into())))?;
        assert!(matches!(
            session
                .poll_execution()
                .context("current completion")?
                .event,
            ExecutionEvent::Finished { current: true, .. }
        ));
        assert_eq!(session.checks.cargo, crate::checks::Phase::Passed);
        Ok(())
    }

    #[test]
    fn debug_follows_frames_but_ignores_old_snapshots_after_edit() -> Result<()> {
        let mut session = session();
        let map = map();
        let build = map.build_id;
        let (job, worker, trace) = fake_job(Some(map), true);
        session.attach_execution(job, false);
        session.function = 2;
        worker.send(RunEvent::DebugSnapshot(Some(snapshot(1, 1))))?;
        let ExecutionEvent::Snapshot(Some(stopped)) =
            session.poll_execution().context("first stop")?.event
        else {
            anyhow::bail!("same-workspace frame navigation rejected");
        };
        let stop = session.apply_debug_snapshot(stopped, 10);
        assert!(stop.new_stop && stop.focus_changed);
        let stop = session.apply_debug_snapshot(snapshot(1, 2), 11);
        assert!(!stop.new_stop && stop.focus_changed);
        let stop = session.apply_debug_snapshot(snapshot(1, 2), 12);
        assert!(!stop.new_stop && !stop.focus_changed);
        assert_eq!(
            session.last_node_execution.get(&("main".into(), NodeId(1))),
            Some(&10)
        );

        session.invalidate_checks();
        trace.send(event(build, 1))?;
        worker.send(RunEvent::DebugSnapshot(Some(snapshot(2, 2))))?;
        let stale = session.poll_execution().context("stale update")?;
        assert!(stale.invalidated && stale.trace.is_empty());
        assert!(matches!(stale.event, ExecutionEvent::Discarded));
        assert!(session.debug_snapshot.is_none());
        assert!(session.last_node_execution.is_empty());
        Ok(())
    }

    #[test]
    fn debugger_termination_disarms_live_overlay_but_keeps_history() -> Result<()> {
        for mode in ["exit", "stop", "adapter-error", "disconnect"] {
            let mut session = session();
            let map = map();
            let build = map.build_id;
            let (mut job, worker, trace) = fake_job(Some(map), true);
            let (control, stop) = mpsc::channel();
            job.stop = Some(control);
            session.attach_execution(job, false);
            session.apply_debug_snapshot(snapshot(3, 1), 10);
            session.record_execution_trace(event(build, 1), 11);
            assert!(session.shows_automatic_trace_overlay(), "{mode}: pause still paints");
            if mode == "stop" {
                session.stop_execution()?;
                stop.try_recv()?;
                assert!(!session.shows_automatic_trace_overlay());
                assert!(session.debug_snapshot.is_none());
                worker.send(RunEvent::DebugSnapshot(Some(snapshot(4, 1))))?;
                assert!(matches!(session.poll_execution().context("late stop")?.event, ExecutionEvent::Discarded));
            }

            trace.send(event(build, 2))?;
            if mode == "disconnect" {
                drop(worker);
            } else {
                let outcome = if mode == "adapter-error" {
                    Err(anyhow::anyhow!("DAP adapter closed its output channel"))
                } else {
                    Ok(mode.to_owned())
                };
                worker.send(RunEvent::Finished(outcome))?;
                worker.send(RunEvent::DebugSnapshot(Some(snapshot(5, 1))))?;
            }
            let batch = session.poll_execution().context("terminal batch")?;
            for trace in batch.trace {
                session.record_execution_trace(trace, 12);
            }
            assert!(!session.shows_automatic_trace_overlay(), "{mode}: stale overlay");
            assert!(session.job.is_none() && session.debug_snapshot.is_none());
            assert!(session.debugger_stopped_nodes.is_empty());
            assert_eq!(session.trace_events.len(), 2);
            assert_eq!(session.debug_stop_history.len(), 1);
            assert_eq!(session.debug_stop_history[0].snapshot.stop_sequence, 3);
            assert!(session.poll_execution().is_none(), "{mode}: late events reopened");
        }

        let mut session = session();
        let (job, worker, _) = fake_job(Some(map()), false);
        session.attach_execution(job, false);
        worker.send(RunEvent::Finished(Ok("Trace finished".into())))?;
        session.poll_execution().context("ordinary trace finished")?;
        assert!(session.shows_automatic_trace_overlay());
        Ok(())
    }

    #[test]
    fn foreign_trace_leaves_mapping_and_bounded_history_intact() {
        let mut session = session();
        let map = map();
        let build = map.build_id;
        let (job, _, _) = fake_job(Some(map), true);
        session.attach_execution(job, false);
        assert!(matches!(
            session.record_execution_trace(event(BuildId::fresh(), 1), 0),
            TraceUpdate::ForeignBuild
        ));
        assert!(session.trace_map.is_some());
        assert!(session.trace_events.is_empty());
        for sequence in 0..TRACE_HISTORY_CAPACITY as u64 {
            assert!(matches!(
                session.record_execution_trace(event(build, sequence), 1),
                TraceUpdate::Recorded { expired: None }
            ));
        }
        assert!(matches!(
            session.record_execution_trace(event(build, TRACE_HISTORY_CAPACITY as u64), 2),
            TraceUpdate::Recorded { expired: Some(0) }
        ));
        assert_eq!(session.trace_events.len(), TRACE_HISTORY_CAPACITY);
    }
}
