use crate::project::{tracing::TraceMap, *};
use anyhow::Result;
use blueprint_application::ports::{Launch, ProjectRunner, Services};
use blueprint_domain::graph::NodeId;
use std::{path::PathBuf, pin::Pin};

pub struct NativeRunner;
impl ProjectRunner for NativeRunner {
    fn start(&self, request: Launch) -> Result<RunJob> {
        match request {
            Launch::Source {
                code,
                setup,
                trace: None,
            } => run(code, setup, ()),
            Launch::Source {
                code,
                setup,
                trace: Some(map),
            } => run_traced(code, setup, map, ()),
            Launch::Check { command, root } => check_cargo(materialize_cargo(&command), root, ()),
            Launch::Cargo {
                command,
                root,
                isolated,
            } => run_cargo_interactive(materialize_cargo(&command), root, isolated, ()),
            Launch::Trace {
                command,
                root,
                target,
                map,
            } => run_cargo_traced(materialize_cargo(&command), root, target, map, ()),
            Launch::Debug {
                command,
                root,
                target,
                adapter,
                breakpoints,
                map,
            } => debug_cargo(materialize_cargo(&command), root, target, adapter, breakpoints, map, ()),
        }
    }
    fn trace_node(&self, frame: &DebugFrame, map: &TraceMap) -> Option<(String, NodeId)> {
        trace_node_for_frame(frame, map)
    }
    fn safe_hover(&self, expression: &str) -> bool {
        safe_hover_expression(expression)
    }
    fn pin_value(&self, locals: &[DebugVariable], expression: &str) -> Result<DebugVariable> {
        recorded_pin_value(locals, expression)
    }
    fn adapter(&self) -> Option<PathBuf> {
        dap_adapter::resolve_installed()
    }
    fn adapter_hint(&self) -> String {
        dap_adapter::missing_hint()
    }
    fn install_adapter(&self) -> Pin<Box<dyn Future<Output = Result<PathBuf>>>> {
        Box::pin(dap_adapter::install())
    }
}
pub fn services() -> Services {
    Services {
        command_output,
        analyzer: crate::analyzer::connect,
        std_source_path: crate::analyzer::std_source_path,
        runner: &NativeRunner,
        clone_repo: crate::network::clone_repo,
        fetch_crates: crate::network::fetch,
        documents: &crate::storage::Disk,
        manifests: &crate::storage::Disk,
        project_artifacts: &crate::project::artifacts::DiskArtifacts,
        settings: &crate::storage::Disk,
        standard_library: crate::standard::load,
        load_library_docs: crate::standard::workspace_docs,
        load_plugins: crate::plugins::load,
    }
}
