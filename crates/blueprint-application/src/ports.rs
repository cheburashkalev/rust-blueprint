//! Services supplied by the host. Sessions borrow stateless adapters and own their jobs.
use crate::{
    graph::NodeId,
    plugins::Plugins,
    project::{tracing::TraceMap, *},
};
use anyhow::Result;
use blueprint_domain::{dependencies::CargoSetup, rust_nodes::standard::StandardLibrary};
use std::{path::PathBuf, pin::Pin, process::Command};

pub enum Launch {
    Source {
        code: String,
        setup: CargoSetup,
        trace: Option<TraceMap>,
    },
    Check {
        command: Command,
        root: PathBuf,
    },
    Cargo {
        command: Command,
        root: PathBuf,
        isolated: Option<PathBuf>,
    },
    Trace {
        command: Command,
        root: PathBuf,
        target: PathBuf,
        map: TraceMap,
    },
    Debug {
        command: Command,
        root: PathBuf,
        target: String,
        adapter: PathBuf,
        breakpoints: Vec<DebugBreakpoint>,
        map: TraceMap,
    },
}

pub trait ProjectRunner: Sync {
    fn start(&self, request: Launch) -> Result<RunJob>;
    fn trace_node(&self, frame: &DebugFrame, map: &TraceMap) -> Option<(String, NodeId)>;
    fn safe_hover(&self, expression: &str) -> bool;
    fn pin_value(&self, locals: &[DebugVariable], expression: &str) -> Result<DebugVariable>;
    fn adapter(&self) -> Option<PathBuf>;
    fn adapter_hint(&self) -> String;
    fn install_adapter(&self) -> Pin<Box<dyn Future<Output = Result<PathBuf>>>>;
}

/// Runs a prepared Cargo invocation and captures both output streams.
pub type CommandOutput = fn(&mut Command) -> std::io::Result<std::process::Output>;

#[derive(Clone, Copy)]
pub struct Services {
    pub command_output: CommandOutput,
    pub clone_repo: fn(&std::path::Path, &str) -> Result<PathBuf>,
    pub fetch_crates: fn(crate::registry::Request) -> Result<crate::registry::Reply>,
    pub settings: &'static dyn SettingsStore,
    pub documents: &'static dyn DocumentStore,
    pub analyzer: crate::analyzer::session::Connect,
    pub runner: &'static dyn ProjectRunner,
    pub standard_library: fn() -> Result<StandardLibrary>,
    pub load_plugins: fn() -> Plugins,
}

/// Check the entire batch before writing. Each write must recheck for conflicts.
pub trait DocumentStore: Sync {
    fn check(&self, edit: &crate::history::FileEdit, redo: bool) -> Result<()>;
    fn write(&self, edit: &crate::history::FileEdit, redo: bool) -> Result<()>;
}

/// The editor owns the JSON schema. The platform resolves paths and writes atomically.
pub trait SettingsStore: Sync {
    fn load(&self) -> Result<Vec<u8>>;
    fn legacy_recent(&self) -> Option<Vec<PathBuf>>;
    fn save(&self, bytes: &[u8]) -> Result<()>;
}
