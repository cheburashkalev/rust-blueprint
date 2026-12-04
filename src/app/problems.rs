use std::fs;

use anyhow::{Context, Result};
use eframe::egui::{self, RichText};

use super::{Editor, Pane};
use crate::{
    canvas::{NodeProblems, severity_color},
    compiler::Compilation,
    graph::{Graph, NodeId},
    project::{Severity, SourceLocation},
};

pub(super) struct CompiledProblems {
    compiled: Compilation,
    graph: Graph,
    lines: Vec<usize>,
}

impl CompiledProblems {
    pub fn new(compiled: Compilation, graph: Graph) -> Self {
        let lines = SourceLocation::line_starts(&compiled.code);
        Self {
            compiled,
            graph,
            lines,
        }
    }
}

pub(super) struct ProblemSource {
    location: SourceLocation,
    source: String,
    line_starts: Vec<usize>,
    scroll_to_line: bool,
    graph_status: Option<String>,
}

impl Editor {
    fn compiled_problem_node(&self, location: &SourceLocation) -> Option<NodeId> {
        let build = self.compiled_problems.as_ref()?;
        if !location.generated
            || !super::rust_files::matches_compiled_graph(&self.graph, &build.graph)
        {
            return None;
        }
        let offset = location.offset(&build.compiled.code, &build.lines)?;
        build.compiled.nodes.node_at(offset)
    }

    pub(super) fn problem_counts(&self) -> (usize, usize) {
        self.problems.as_ref().map_or((0, 0), |problems| {
            let errors = problems
                .iter()
                .filter(|problem| problem.severity == Severity::Error)
                .count();
            (
                errors + self.rust_files.http_problems.len(),
                problems.len() - errors,
            )
        })
    }

    pub(super) fn node_problems(&self) -> NodeProblems {
        let mut result = NodeProblems::new();
        if self.problems.is_some() {
            for issue in &self.rust_files.http_problems {
                if self.rust_files.function_name() == Some(&issue.function)
                    && self.rust_files.current_identity() == Some(&issue.path)
                    && self.graph.nodes.contains_key(&issue.node)
                {
                    result
                        .entry(issue.node)
                        .or_default()
                        .push((Severity::Error, issue.message.clone()));
                }
            }
        }
        for problem in self.problems.iter().flatten() {
            if let Some(location) = &problem.location
                && let Some(id) = if location.generated {
                    self.compiled_problem_node(location)
                } else {
                    self.active_problem_node(location)
                }
            {
                result
                    .entry(id)
                    .or_default()
                    .push((problem.severity, problem.message.clone()));
            }
        }
        result
    }

    pub(super) fn problems_panel(&mut self, ui: &mut egui::Ui) {
        let Some(problems) = &self.problems else {
            ui.weak("Run or check the workspace to see errors and warnings.");
            return;
        };
        let (errors, warnings) = self.problem_counts();
        ui.horizontal(|ui| {
            ui.strong(format!("Errors {errors} · Warnings {warnings}"));
            if ui.button("Console").clicked() {
                self.workspace.open(Pane::Console);
            }
        });
        ui.separator();
        if problems.is_empty() && self.rust_files.http_problems.is_empty() {
            ui.weak(&self.status);
            return;
        }
        let root = self.cargo_project.as_ref().map(|cargo| cargo.root());
        let mut jump = None;
        let mut graph_jump = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                for issue in &self.rust_files.http_problems {
                    ui.colored_label(
                        severity_color(Severity::Error),
                        format!("{} · node #{}", issue.function, issue.node.0),
                    );
                    if ui.link(&issue.message).clicked() {
                        graph_jump = Some(issue.clone());
                    }
                    ui.separator();
                }
                for problem in problems {
                    let severity = problem.severity.label();
                    let color = severity_color(problem.severity);
                    let code = problem
                        .code
                        .as_deref()
                        .map_or_else(|| severity.to_owned(), |code| format!("{severity} {code}"));
                    ui.label(RichText::new(code).color(color).strong());
                    if let Some(location) = &problem.location {
                        if ui
                            .link(&problem.message)
                            .on_hover_text("Go to diagnostic")
                            .clicked()
                        {
                            jump = Some((location.clone(), false));
                        }
                        let path = root
                            .and_then(|root| location.path.strip_prefix(root).ok())
                            .unwrap_or(&location.path);
                        ui.horizontal_wrapped(|ui| {
                            let label = if location.generated {
                                "Generated Rust".into()
                            } else {
                                path.display().to_string()
                            };
                            if ui
                                .link(format!("{}:{}:{}", label, location.line, location.column))
                                .on_hover_text("Go to diagnostic")
                                .clicked()
                            {
                                jump = Some((location.clone(), false));
                            }
                            if ui.small_button("View source").clicked() {
                                jump = Some((location.clone(), true));
                            }
                        });
                    } else {
                        ui.label(&problem.message);
                    }
                    ui.separator();
                }
            });
        if let Some(issue) = graph_jump {
            let result = self.jump_http_problem(&issue);
            self.report(result);
        }
        if let Some((location, source_only)) = jump {
            let result = if source_only {
                self.show_problem_source(location, true)
            } else {
                self.jump_to_problem(location)
            };
            self.report(result);
        }
    }

    pub(super) fn jump_to_problem(&mut self, location: SourceLocation) -> Result<()> {
        self.show_problem_source(location, false)
    }

    fn show_problem_source(&mut self, location: SourceLocation, source_only: bool) -> Result<()> {
        let source = if location.generated {
            self.compiled_problems
                .as_ref()
                .context("Generated Rust is no longer available")?
                .compiled
                .code
                .clone()
        } else {
            fs::read_to_string(&location.path)
                .with_context(|| format!("Could not read {}", location.path.display()))?
        };
        let line_starts = SourceLocation::line_starts(&source);
        let mut show_source = source_only;
        let graph_status = if let Some(offset) = location.offset(&source, &line_starts) {
            if source_only {
                None
            } else if location.generated {
                if let Some(id) = self.compiled_problem_node(&location) {
                    self.canvas.focus_node(id);
                    self.workspace.open(Pane::Graph);
                    None
                } else {
                    Some("No node is available for this location in the current graph.".into())
                }
            } else {
                match self.open_problem_graph(&location, &source, offset) {
                    Ok(true) => None,
                    Ok(false) => Some("This location is outside a function.".into()),
                    Err(error) => Some(format!("Graph unavailable: {error:#}")),
                }
            }
        } else {
            Some("This location changed after compilation. Run or check again.".into())
        };
        show_source |= graph_status.is_some();
        self.problem_source = Some(ProblemSource {
            location,
            source,
            line_starts,
            scroll_to_line: true,
            graph_status,
        });
        if show_source {
            self.workspace.open(Pane::Source);
        }
        Ok(())
    }

    pub(super) fn problem_source_panel(&mut self, ui: &mut egui::Ui) {
        let jump = self
            .problem_source
            .as_mut()
            .is_some_and(|source| std::mem::take(&mut source.scroll_to_line));
        let Some(source) = &self.problem_source else {
            return;
        };
        let path = format!(
            "{}:{}:{}",
            if source.location.generated {
                "Generated Rust".into()
            } else {
                source.location.path.display().to_string()
            },
            source.location.line,
            source.location.column
        );
        ui.add(egui::Label::new(&path).truncate())
            .on_hover_text(&path);
        let mut show_live_source = false;
        ui.horizontal(|ui| {
            ui.weak(if source.location.generated {
                "Compiled source"
            } else {
                "Saved source"
            });
            show_live_source = ui.button("Live source").clicked();
        });
        if let Some(status) = &source.graph_status {
            ui.weak(status);
        }
        ui.separator();
        let line = source.location.line.saturating_sub(1);
        let start = source
            .line_starts
            .get(line)
            .copied()
            .unwrap_or(source.source.len());
        let end = source
            .line_starts
            .get(line + 1)
            .copied()
            .unwrap_or(source.source.len());
        let selected = self.canvas.selection().collect();
        let same_file = self.rust_files.shows_location(&source.location);
        let preview = if same_file {
            self.rust_source_preview().and_then(|(_, preview)| {
                let preview = preview.ok()?;
                (preview.code == source.source).then_some(preview)
            })
        } else {
            None
        };
        let spans = preview.as_ref().map(|p| &p.spans).or_else(|| {
            self.compiled_problems
                .as_ref()
                .filter(|p| {
                    source.location.generated
                        && super::rust_files::matches_compiled_graph(&self.graph, &p.graph)
                })
                .map(|p| &p.compiled.nodes)
        });
        let marks = spans
            .map(|s| super::source::highlights(s, &selected))
            .unwrap_or_default();
        let range = super::source::code_view(
            ui,
            ui.id().with(("diagnostic", &source.location.path)),
            &source.source,
            &marks,
            Some((start..end, jump)),
        );
        if let Some(range) = range {
            if let Some(preview) = preview {
                self.apply_source_selection(ui, preview.selection(range));
            } else if let Some(spans) = spans {
                self.apply_source_selection(
                    ui,
                    super::source::Selection::Nodes(spans.nodes_in(range)),
                );
            } else if !source.location.generated && !same_file {
                let (location, code) = (source.location.clone(), source.source.clone());
                match self.open_problem_graph(&location, &code, range.start) {
                    Ok(true) => {
                        if let Some((_, Ok(preview))) = self.rust_source_preview()
                            && preview.code == code
                        {
                            self.apply_source_selection(ui, preview.selection(range));
                        }
                    }
                    Ok(false) => {}
                    Err(error) => self.report(Err(error)),
                }
            }
        }
        if show_live_source {
            self.problem_source = None;
        }
    }
}
