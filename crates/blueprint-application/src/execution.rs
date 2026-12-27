//! Translate the active target and configuration into host work.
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
            ensure!(
                target.run_flag().is_some(),
                "Choose an executable Cargo target before debugging"
            );
            let job = runner.start(Launch::Debug {
                command: package.debug_command(target)?,
                root,
                target: target.name.clone(),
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
