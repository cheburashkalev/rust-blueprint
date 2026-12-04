use super::{Editor, Pane, problems::CompiledProblems};
use crate::project;
use eframe::egui;
use std::sync::mpsc::TryRecvError;

impl Editor {
    pub(super) fn check_workspace(&mut self, ctx: &egui::Context) {
        if self.job.is_some() || self.cargo_dependencies_updating() {
            return;
        }
        if !self.http_preflight() {
            return;
        }
        let Some(cargo) = &self.cargo_project else {
            return;
        };
        if self.rust_changes_pending() {
            self.report(Err(anyhow::anyhow!(
                "Save the open Rust files (Ctrl+Shift+S) before checking the workspace"
            )));
            return;
        }
        match cargo.check(ctx) {
            Ok(job) => {
                self.problems = Some(Default::default());
                self.problem_source = None;
                self.compiled_problems = None;
                self.start_job(job, Pane::Problems, "Checking workspace…");
            }
            Err(error) => self.report(Err(error)),
        }
    }

    pub(super) fn run(&mut self, ctx: &egui::Context) {
        if self.job.is_some() || self.cargo_dependencies_updating() {
            return;
        }
        if !self.http_preflight() {
            return;
        }
        if self.rust_files.has_file() && self.cargo_project.is_none() {
            self.report(Err(anyhow::anyhow!(
                "Open a Cargo project to run a Rust file"
            )));
            return;
        }
        if self.cargo_project.is_some() && self.rust_changes_pending() {
            self.report(Err(anyhow::anyhow!(
                "Save the open Rust files (Ctrl+Shift+S) before running Cargo"
            )));
            return;
        }
        self.problems = Some(Default::default());
        self.problem_source = None;
        self.compiled_problems = None;
        let result = match &self.cargo_project {
            Some(cargo) => cargo.run(ctx),
            None => (|| {
                let compiled = self.plugins.compile_mapped(&self.graph)?;
                let job = project::run(
                    compiled.code.clone(),
                    self.plugins.setup(&self.graph)?,
                    ctx.clone(),
                )?;
                self.compiled_problems = Some(CompiledProblems::new(compiled, self.graph.clone()));
                Ok(job)
            })(),
        };
        match result {
            Ok(job) => self.start_job(job, Pane::Console, "Running Cargo…"),
            Err(error) => {
                let message = format!("{error:#}");
                self.report(Err(error));
                self.add_problem(project::Problem {
                    severity: project::Severity::Error,
                    location: None,
                    code: None,
                    message,
                });
            }
        }
    }

    fn add_problem(&mut self, problem: project::Problem) {
        let problems = self.problems.get_or_insert_with(Default::default);
        let first = problems.is_empty();
        problems.insert(problem);
        if first {
            self.workspace.open(Pane::Problems);
        }
    }

    fn start_job(&mut self, job: project::RunJob, pane: Pane, status: &str) {
        self.job = Some(job);
        self.workspace.open(pane);
        self.status = status.into();
        self.console = format!("{status}\n");
    }

    pub(super) fn poll_run(&mut self) {
        while let Some(job) = &self.job {
            match job.events.try_recv() {
                Ok(project::RunEvent::Problem(problem)) => self.add_problem(problem),
                Ok(project::RunEvent::Output(output)) => {
                    self.console.push_str(&output);
                    let keep = 64 * 1024;
                    if self.console.len() > keep {
                        let start = self.console.ceil_char_boundary(self.console.len() - keep);
                        self.console.drain(..start);
                    }
                }
                Ok(project::RunEvent::Finished(result)) => {
                    self.job = None;
                    match result {
                        Ok(status) => {
                            self.console.push('\n');
                            self.console.push_str(&status);
                            self.status = status;
                        }
                        Err(error) => self.report(Err(error)),
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.job = None;
                    self.report(Err(anyhow::anyhow!("Cargo worker disconnected")));
                }
            }
        }
    }

    pub(super) fn stop(&mut self) {
        if let Some(job) = &self.job
            && job.stop().is_ok()
        {
            self.status = "Stopping…".into();
        }
    }
}
