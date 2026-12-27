use super::{
    Problem,
    tracing::{TraceEvent, TraceMap},
};
use anyhow::{Context, Result};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, Sender, SyncSender, TrySendError},
    thread,
};

pub const CHECK_PASSED: &str = "Workspace check finished";

/// Cargo artifact identity and the arguments passed to the program, never to Cargo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DebugTarget {
    pub name: String,
    pub package_id: String,
    pub kinds: Vec<String>,
    pub arguments: Vec<String>,
    pub is_test: bool,
    /// Optional, workspace-local Cargo slots. Never contains trace or control files.
    pub cache_root: Option<PathBuf>,
}

pub enum RunEvent {
    Output(String),
    Problem(Box<Problem>),
    BreakpointResolution {
        id: u64,
        line: Option<usize>,
        message: Option<String>,
    },
    DebugSnapshot(Option<DebugSnapshot>),
    Finished(Result<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugFrame {
    pub id: i64,
    pub name: String,
    pub source: Option<PathBuf>,
    /// Actual statement used for local visibility when a macro maps to a later stop.
    pub binding_line: Option<usize>,
    /// Zero-based source line shown in the editor.
    pub line: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugThread {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugVariable {
    /// Only the final loaded sibling carries a continuation for its parent.
    pub next_page: Option<u64>,
    pub name: String,
    pub value: String,
    pub type_name: Option<String>,
    pub variables_reference: Option<i64>,
    pub children: Option<Vec<DebugVariable>>,
    pub expanded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugWatch {
    /// Checked arithmetic for a graph pin with no materialized local.
    pub inline_offset: Option<String>,
    pub id: u64,
    /// `None` means the expression is evaluated in every selected frame.
    pub function_id: Option<String>,
    pub name: String,
    pub expression: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugWatchValue {
    pub id: u64,
    pub name: String,
    pub expression: String,
    pub last_executed_value: Option<String>,
    pub value: String,
    pub type_name: Option<String>,
    pub variables_reference: Option<i64>,
    pub children: Option<Vec<DebugVariable>>,
    pub expanded: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugSnapshot {
    /// Increments once for each DAP `stopped` event that the editor surfaces.
    /// Later frame or variable refreshes retain the same value.
    pub stop_sequence: u64,
    /// Last event read by the runner at this stop, before UI queues are drained.
    pub trace_sequence: Option<u64>,
    pub reason: String,
    pub thread_id: i64,
    pub threads: Vec<DebugThread>,
    pub frames: Vec<DebugFrame>,
    pub selected_frame_id: i64,
    pub locals: Vec<DebugVariable>,
    pub watches: Vec<DebugWatchValue>,
    /// Runtime call represented by the selected DAP thread, when it is instrumented.
    pub runtime_call_id: Option<u64>,
    /// Runtime task represented by the selected DAP thread, when it is instrumented.
    pub runtime_task_id: Option<u64>,
    /// Exact runtime graph node for a node stop, or the node mapped from the stopped frame.
    pub executed_node: Option<(String, crate::graph::NodeId)>,
    pub debuggee_process_id: Option<u32>,
}

impl DebugSnapshot {
    pub fn can_step(&self) -> bool {
        self.frames
            .first()
            .is_some_and(|frame| frame.id == self.selected_frame_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugCommand {
    Pause,
    ReplaceBreakpoints(Vec<DebugBreakpoint>),
    ReplaceWatches(Vec<DebugWatch>),
    HoverWatch(Option<DebugWatch>),
    LoadVariablePage(u64),
    ToggleVariable(Vec<usize>),
    ToggleWatchVariable {
        id: u64,
        path: Vec<usize>,
    },
    Continue,
    StepInto,
    StepOver,
    StepOut,
    SelectFrame(i64),
    SelectThread(i64),
    SelectDebugObject(Option<u64>),
    #[doc(hidden)]
    DisconnectAdapterForTest,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DebugBreakpoint {
    pub id: u64,
    pub path: PathBuf,
    /// Zero-based Rust source line.
    pub line: usize,
    /// Exact graph node identity for runtime-level breakpoint handling.
    pub trace_node: Option<(String, crate::graph::NodeId)>,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    pub log_message: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DebugPhase {
    #[default]
    Building,
    Connecting,
    Running,
    Paused,
    Waiting,
    Stopping,
}

impl DebugPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Building => "Building",
            Self::Connecting => "Connecting",
            Self::Running => "Running",
            Self::Paused => "Paused",
            Self::Waiting => "Waiting for debugger",
            Self::Stopping => "Stopping",
        }
    }
}

#[derive(Clone, Default)]
pub struct DebugProgress(std::sync::Arc<std::sync::Mutex<DebugPhase>>);

impl DebugProgress {
    pub fn phase(&self) -> DebugPhase {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set(&self, next: DebugPhase) {
        let mut phase = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if *phase != DebugPhase::Stopping {
            *phase = next;
        }
    }
}

#[derive(Debug)]
pub struct DebugRequest {
    pub command: DebugCommand,
    pub origin: Option<(u64, i64, i64)>,
}

impl DebugSnapshot {
    pub fn location(&self) -> (u64, i64, i64) {
        (self.stop_sequence, self.thread_id, self.selected_frame_id)
    }
}

pub struct RunJob {
    pub events: Receiver<RunEvent>,
    /// Bounded runtime event stream. Missing sequence ranges arrive as `Gap` events.
    pub trace_events: Receiver<TraceEvent>,
    /// Source map for the trace build, retained for matching runtime events.
    pub trace_map: Option<TraceMap>,
    pub debug_controls: Option<Sender<DebugRequest>>,
    pub debug_progress: DebugProgress,
    pub input: Option<SyncSender<Vec<u8>>>,
    pub stop: Option<Sender<()>>,
    pub worker: Option<thread::JoinHandle<()>>,
}

impl RunJob {
    pub fn is_debug_session(&self) -> bool {
        self.debug_controls.is_some()
    }

    pub fn accepts_input(&self) -> bool {
        self.input.is_some()
    }

    pub fn send_input(&self, bytes: Vec<u8>) -> bool {
        self.input
            .as_ref()
            .is_some_and(|input| match input.try_send(bytes) {
                Ok(()) | Err(TrySendError::Full(_)) => true,
                Err(TrySendError::Disconnected(_)) => false,
            })
    }

    pub fn stop(&self) -> Result<()> {
        if self.is_debug_session() {
            if self.debug_progress.phase() == DebugPhase::Stopping {
                return Ok(());
            }
            self.debug_progress.set(DebugPhase::Stopping);
        }
        self.stop
            .as_ref()
            .context("Program has already exited")?
            .send(())
            .context("Program has already exited")
    }

    pub fn debug_command(&self, command: DebugCommand) -> Result<()> {
        self.debug_command_at(command, None)
    }

    pub fn debug_command_at(
        &self,
        command: DebugCommand,
        stop: Option<&DebugSnapshot>,
    ) -> Result<()> {
        self.debug_controls
            .as_ref()
            .context("No DAP debug session is active")?
            .send(DebugRequest {
                command,
                origin: stop.map(DebugSnapshot::location),
            })
            .context("DAP debug session has ended")
    }
}

impl Drop for RunJob {
    fn drop(&mut self) {
        drop(self.stop.take());
        // Never block GPUI while a debug adapter is shutting down. The worker
        // owns the process and temporary files until its cleanup completes.
        if let Some(worker) = self.worker.take()
            && (!self.is_debug_session() || worker.is_finished())
            && worker.join().is_err()
        {
            eprintln!("The program worker stopped unexpectedly");
        }
    }
}
