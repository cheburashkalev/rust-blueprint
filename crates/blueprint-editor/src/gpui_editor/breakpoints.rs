use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use gpui::{AppContext, Entity};
use serde::{Deserialize, Serialize};

use super::input::TextInput;
use crate::graph::NodeId;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct GraphTarget {
    pub(super) function_name: String,
    pub(super) occurrence: usize,
    pub(super) node: NodeId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct GraphWatch {
    pub(super) id: u64,
    pub(super) path: PathBuf,
    pub(super) target: GraphTarget,
    pub(super) slot: usize,
    #[serde(default)]
    pub(super) output: bool,
    #[serde(default)]
    pub(super) trace_node: Option<NodeId>,
    #[serde(default)]
    pub(super) trace_only: bool,
    #[serde(default)]
    pub(super) type_name: Option<String>,
    pub(super) name: String,
    pub(super) expression: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ExpressionWatch {
    pub(super) id: u64,
    pub(super) expression: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Breakpoint {
    pub(super) id: u64,
    pub(super) path: PathBuf,
    /// Zero-based source line.
    pub(super) line: usize,
    pub(super) enabled: bool,
    anchor: LineAnchor,
    #[serde(default)]
    pub(super) unbound_reason: Option<String>,
    #[serde(skip)]
    pub(super) resolved_line: Option<usize>,
    #[serde(skip)]
    pub(super) adapter_message: Option<String>,
    #[serde(default)]
    pub(super) graph_target: Option<GraphTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) hit_condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) log_message: Option<String>,
}

impl Breakpoint {
    pub(super) fn warning(&self) -> Option<&str> {
        self.unbound_reason.as_deref().or_else(|| {
            if self.enabled && self.resolved_line.is_none() {
                self.adapter_message.as_deref()
            } else {
                None
            }
        })
    }
}

#[derive(Clone)]
pub(super) struct EditDraft {
    pub(super) id: u64,
    pub(super) condition: Entity<TextInput>,
    pub(super) hit_condition: Entity<TextInput>,
    pub(super) log_message: Entity<TextInput>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(super) struct Store {
    next_id: u64,
    breakpoints: Vec<Breakpoint>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
struct LineAnchor {
    line: String,
    before: String,
    after: String,
}

impl Store {
    pub(super) fn all(&self) -> &[Breakpoint] {
        &self.breakpoints
    }

    pub(super) fn at(&self, path: &Path, line: usize) -> Option<&Breakpoint> {
        let path = path_key(path);
        self.breakpoints.iter().find(|breakpoint| {
            breakpoint.path == path
                && breakpoint.line == line
                && breakpoint.graph_target.is_none()
                && breakpoint.unbound_reason.is_none()
        })
    }

    pub(super) fn graph_at(
        &self,
        path: &Path,
        function_name: &str,
        occurrence: usize,
        node: NodeId,
    ) -> Option<&Breakpoint> {
        let path = path_key(path);
        self.breakpoints.iter().find(|breakpoint| {
            breakpoint.path == path
                && breakpoint.graph_target.as_ref().is_some_and(|target| {
                    target.function_name == function_name
                        && target.occurrence == occurrence
                        && target.node == node
                })
        })
    }

    /// Toggle a source breakpoint at a zero-based line. Returns `true` when a
    /// breakpoint was added and `false` when an existing one was removed.
    pub(super) fn toggle(&mut self, path: &Path, line: usize, source: &str) -> Result<bool> {
        let path = path_key(path);
        if let Some(index) = self.breakpoints.iter().position(|breakpoint| {
            breakpoint.path == path && breakpoint.line == line && breakpoint.graph_target.is_none()
        }) {
            if self.breakpoints[index].unbound_reason.is_some() {
                let anchor = LineAnchor::capture(source, line)
                    .with_context(|| format!("Source line {} no longer exists", line + 1))?;
                let breakpoint = &mut self.breakpoints[index];
                breakpoint.anchor = anchor;
                breakpoint.unbound_reason = None;
                breakpoint.resolved_line = None;
                breakpoint.adapter_message = None;
                return Ok(true);
            }
            self.breakpoints.remove(index);
            return Ok(false);
        }

        let anchor = LineAnchor::capture(source, line)
            .with_context(|| format!("Source line {} no longer exists", line + 1))?;
        let id = self.allocate_id();
        self.breakpoints.push(Breakpoint {
            id,
            path,
            line,
            enabled: true,
            anchor,
            unbound_reason: None,
            resolved_line: None,
            adapter_message: None,
            graph_target: None,
            condition: None,
            hit_condition: None,
            log_message: None,
        });
        Ok(true)
    }

    /// Toggle a breakpoint attached to a visual graph node. The node identity
    /// is persisted separately from its generated Rust line so edits to other
    /// nodes do not silently move the breakpoint.
    pub(super) fn toggle_graph(&mut self, path: &Path, target: GraphTarget) -> bool {
        let path = path_key(path);
        if let Some(index) = self.breakpoints.iter().position(|breakpoint| {
            breakpoint.path == path && breakpoint.graph_target.as_ref() == Some(&target)
        }) {
            self.breakpoints.remove(index);
            return false;
        }
        let id = self.allocate_id();
        self.breakpoints.push(Breakpoint {
            id,
            path,
            // Graph targets resolve this to an executable line when a debug
            // build starts. This placeholder is never shown in the gutter.
            line: 0,
            enabled: true,
            anchor: LineAnchor::default(),
            unbound_reason: None,
            resolved_line: None,
            adapter_message: None,
            graph_target: Some(target),
            condition: None,
            hit_condition: None,
            log_message: None,
        });
        true
    }

    pub(super) fn set_enabled(&mut self, id: u64, enabled: bool) -> bool {
        let Some(breakpoint) = self.breakpoints.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        breakpoint.enabled = enabled;
        true
    }

    pub(super) fn set_details(
        &mut self,
        id: u64,
        condition: String,
        hit_condition: String,
        log_message: String,
    ) -> Result<()> {
        let breakpoint = self
            .breakpoints
            .iter_mut()
            .find(|item| item.id == id)
            .context("Breakpoint no longer exists")?;
        breakpoint.condition = nonempty(condition);
        breakpoint.hit_condition = nonempty(hit_condition);
        breakpoint.log_message = nonempty(log_message);
        breakpoint.resolved_line = None;
        breakpoint.adapter_message = None;
        Ok(())
    }

    pub(super) fn remove(&mut self, id: u64) -> bool {
        let before = self.breakpoints.len();
        self.breakpoints.retain(|breakpoint| breakpoint.id != id);
        self.breakpoints.len() != before
    }

    pub(super) fn move_to(
        &mut self,
        id: u64,
        path: &Path,
        line: usize,
        source: &str,
    ) -> Result<()> {
        let path = path_key(path);
        ensure!(
            !self.breakpoints.iter().any(|item| {
                item.id != id
                    && item.path == path
                    && item.line == line
                    && item.graph_target.is_none()
                    && item.unbound_reason.is_none()
            }),
            "A breakpoint already exists at line {}",
            line + 1
        );
        let anchor = LineAnchor::capture(source, line)
            .with_context(|| format!("Source line {} no longer exists", line + 1))?;
        let breakpoint = self
            .breakpoints
            .iter_mut()
            .find(|item| item.id == id)
            .context("Breakpoint no longer exists")?;
        breakpoint.path = path;
        breakpoint.line = line;
        breakpoint.anchor = anchor;
        breakpoint.graph_target = None;
        breakpoint.unbound_reason = None;
        breakpoint.resolved_line = None;
        breakpoint.adapter_message = None;
        Ok(())
    }

    /// Reattach saved source breakpoints after the file has changed. A unique
    /// matching line is moved; a deleted or ambiguous line remains visible as
    /// unbound until the user moves or removes it.
    pub(super) fn reconcile(&mut self, path: &Path, source: &str) {
        let path = path_key(path);
        for breakpoint in self
            .breakpoints
            .iter_mut()
            .filter(|item| item.path == path && item.graph_target.is_none())
        {
            match breakpoint.anchor.resolve(source, breakpoint.line) {
                Some(line) => {
                    if line != breakpoint.line {
                        breakpoint.line = line;
                        breakpoint.resolved_line = None;
                        breakpoint.adapter_message = None;
                    }
                    breakpoint.anchor = LineAnchor::capture(source, line).unwrap_or_default();
                    breakpoint.unbound_reason = None;
                }
                None => {
                    breakpoint.resolved_line = None;
                    breakpoint.adapter_message = None;
                    breakpoint.unbound_reason =
                        Some("The source line was removed or is ambiguous after the edit".into());
                }
            }
        }
    }

    pub(super) fn set_adapter_location(
        &mut self,
        id: u64,
        resolved_line: Option<usize>,
        message: Option<String>,
    ) -> bool {
        let Some(breakpoint) = self.breakpoints.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        breakpoint.resolved_line = resolved_line;
        breakpoint.adapter_message = message;
        true
    }

    pub(super) fn set_unbound_reason(&mut self, id: u64, reason: Option<String>) {
        if let Some(breakpoint) = self.breakpoints.iter_mut().find(|item| item.id == id) {
            breakpoint.unbound_reason = reason;
            if breakpoint.unbound_reason.is_some() {
                breakpoint.resolved_line = None;
                breakpoint.adapter_message = None;
            }
        }
    }

    fn allocate_id(&mut self) -> u64 {
        let minimum = self
            .breakpoints
            .iter()
            .map(|item| item.id)
            .max()
            .unwrap_or_default()
            .saturating_add(1);
        self.next_id = self.next_id.max(minimum).max(1);
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }
}

fn nonempty(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

impl LineAnchor {
    fn capture(source: &str, line: usize) -> Option<Self> {
        let lines = source_lines(source);
        let text = lines.get(line)?;
        let before = (0..line)
            .rev()
            .find_map(|index| {
                let line = normalize(&lines[index]);
                (!line.is_empty()).then_some(line)
            })
            .unwrap_or_default();
        let after = (line + 1..lines.len())
            .find_map(|index| {
                let line = normalize(&lines[index]);
                (!line.is_empty()).then_some(line)
            })
            .unwrap_or_default();
        Some(Self {
            line: normalize(text),
            before,
            after,
        })
    }

    fn resolve(&self, source: &str, old_line: usize) -> Option<usize> {
        let lines = source_lines(source);
        let old_line_matches = lines
            .get(old_line)
            .is_some_and(|line| normalize(line) == self.line);

        let candidates: Vec<_> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| normalize(line) == self.line)
            .map(|(line, _)| line)
            .collect();
        match candidates.as_slice() {
            [] => None,
            [line] => Some(*line),
            _ => {
                let ranked: Vec<_> = candidates
                    .iter()
                    .map(|line| (*line, self.context_score(&lines, *line)))
                    .collect();
                let best_score = ranked.iter().map(|(_, score)| *score).max()?;
                if best_score == 0 {
                    return old_line_matches.then_some(old_line);
                }
                let mut best = ranked
                    .iter()
                    .filter(|(_, score)| *score == best_score)
                    .map(|(line, _)| *line);
                let line = best.next()?;
                best.next().is_none().then_some(line)
            }
        }
    }

    fn context_score(&self, lines: &[String], line: usize) -> u8 {
        let before = (0..line)
            .rev()
            .find_map(|index| {
                let value = normalize(&lines[index]);
                (!value.is_empty()).then_some(value)
            })
            .unwrap_or_default();
        let after = (line + 1..lines.len())
            .find_map(|index| {
                let value = normalize(&lines[index]);
                (!value.is_empty()).then_some(value)
            })
            .unwrap_or_default();
        u8::from(before == self.before && !self.before.is_empty())
            + u8::from(after == self.after && !self.after.is_empty())
    }
}

fn source_lines(source: &str) -> Vec<String> {
    let starts = crate::project::SourceLocation::line_starts(source);
    starts
        .iter()
        .enumerate()
        .map(|(line, start)| {
            let end = starts.get(line + 1).copied().unwrap_or(source.len());
            source[*start..end]
                .trim_end_matches(['\r', '\n'])
                .to_owned()
        })
        .collect()
}

fn normalize(line: &str) -> String {
    line.trim()
        .strip_prefix('\u{feff}')
        .unwrap_or(line.trim())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn path_key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

impl super::Editor {
    pub(super) fn debugger_root(&self) -> Option<PathBuf> {
        // Breakpoints use canonical paths. Cargo metadata on Windows commonly
        // omits the verbatim prefix that canonicalize adds to the same path.
        self.session.project
            .as_ref()
            .map(|project| path_key(&project.workspace_root))
    }

    pub(super) fn set_project_breakpoints_enabled(&mut self, enabled: bool) {
        let root = self.debugger_root();
        let ids = self
            .settings
            .breakpoints
            .all()
            .iter()
            .filter(|breakpoint| {
                root.as_ref().map_or_else(
                    || breakpoint.path == self.source_identity(),
                    |root| breakpoint.path.starts_with(root),
                )
            })
            .map(|breakpoint| breakpoint.id)
            .collect::<Vec<_>>();
        for id in &ids {
            self.settings.breakpoints.set_enabled(*id, enabled);
        }
        self.persist_breakpoint_change(if enabled {
            "Breakpoints enabled"
        } else {
            "Breakpoints disabled"
        });
    }

    pub(super) fn remove_project_breakpoints(&mut self) {
        let root = self.debugger_root();
        let ids = self
            .settings
            .breakpoints
            .all()
            .iter()
            .filter(|breakpoint| {
                root.as_ref().map_or_else(
                    || breakpoint.path == self.source_identity(),
                    |root| breakpoint.path.starts_with(root),
                )
            })
            .map(|breakpoint| breakpoint.id)
            .collect::<Vec<_>>();
        if ids.is_empty() || self.session.job.as_ref().is_some_and(|job| !job.is_debug_session()) {
            return;
        }
        self.breakpoint_menu = None;
        if self
            .breakpoint_edit
            .as_ref()
            .is_some_and(|draft| ids.contains(&draft.id))
        {
            self.breakpoint_edit = None;
        }
        for id in ids {
            self.settings.breakpoints.remove(id);
        }
        self.persist_breakpoint_change("All project breakpoints removed");
    }

    fn persist_breakpoint_change(&mut self, success: &'static str) {
        let result = self
            .settings
            .save(self.services.settings)
            .and_then(|()| self.refresh_live_breakpoints());
        self.status = result.map_or_else(
            |error| format!("Breakpoint settings · {error:#}"),
            |()| success.into(),
        );
    }

    pub(super) fn edit_breakpoint(&mut self, id: u64, cx: &mut gpui::Context<Self>) {
        let Some(breakpoint) = self
            .settings
            .breakpoints
            .all()
            .iter()
            .find(|breakpoint| breakpoint.id == id)
        else {
            self.status = "Breakpoint no longer exists".into();
            return;
        };
        self.breakpoint_edit = Some(EditDraft {
            id,
            condition: cx.new(|cx| {
                TextInput::new(breakpoint.condition.clone().unwrap_or_default(), cx)
                    .with_placeholder("Rust expression, e.g. count > 3")
            }),
            hit_condition: cx.new(|cx| {
                TextInput::new(breakpoint.hit_condition.clone().unwrap_or_default(), cx)
                    .with_placeholder("Hit count, e.g. >= 5")
            }),
            log_message: cx.new(|cx| {
                TextInput::new(breakpoint.log_message.clone().unwrap_or_default(), cx)
                    .with_placeholder("Log message; {expression} inserts a value")
            }),
        });
        self.debug_pane = super::trace_view::DebugPane::Breakpoints;
        self.show_tab(super::Tab::Trace);
    }

    pub(super) fn finish_breakpoint_edit(&mut self, cx: &mut gpui::Context<Self>) {
        let Some(draft) = self.breakpoint_edit.take() else {
            return;
        };
        let result = self
            .settings
            .breakpoints
            .set_details(
                draft.id,
                draft.condition.read(cx).value().to_owned(),
                draft.hit_condition.read(cx).value().to_owned(),
                draft.log_message.read(cx).value().to_owned(),
            )
            .and_then(|()| self.settings.save(self.services.settings))
            .and_then(|()| self.refresh_live_breakpoints());
        self.status = result.map_or_else(
            |error| format!("Breakpoint · {error:#}"),
            |()| "Breakpoint conditions updated".into(),
        );
    }

    fn graph_target_for_node(&self, node: NodeId) -> Option<(PathBuf, GraphTarget)> {
        let document = self.session.document.as_ref()?;
        let function = document.functions.items.get(self.session.function)?;
        let occurrence = document
            .functions
            .items
            .iter()
            .take(self.session.function)
            .filter(|candidate| candidate.name == function.name && candidate.has_body())
            .count();
        Some((
            document.identity.clone(),
            GraphTarget {
                function_name: function.name.clone(),
                occurrence,
                node,
            },
        ))
    }

    pub(super) fn graph_breakpoint(&self, node: NodeId) -> Option<&Breakpoint> {
        let (path, target) = self.graph_target_for_node(node)?;
        self.settings.breakpoints.graph_at(
            &path,
            &target.function_name,
            target.occurrence,
            target.node,
        )
    }

    pub(super) fn toggle_graph_breakpoint(&mut self, node: NodeId) -> Result<()> {
        ensure!(
            self.session.job.as_ref().is_none_or(|job| job.is_debug_session()),
            "Stop the active run before changing breakpoints"
        );
        let (path, target) = self
            .graph_target_for_node(node)
            .context("Graph breakpoints require a function in a Cargo project")?;
        let added = self.settings.breakpoints.toggle_graph(&path, target);
        self.settings.save(self.services.settings)?;
        self.refresh_live_breakpoints()?;
        self.status = if added {
            "Breakpoint added to graph node".into()
        } else {
            "Graph node breakpoint removed".into()
        };
        Ok(())
    }

    pub(super) fn graph_watch_for_pin(
        &self,
        pin: crate::graph::Pin,
        output: bool,
    ) -> Option<&GraphWatch> {
        let (path, target) = self.graph_target_for_node(pin.node)?;
        self.settings.graph_watches.iter().find(|watch| {
            watch.path == path
                && watch.target == target
                && watch.slot == pin.slot
                && watch.output == output
        })
    }

    pub(super) fn snapshot_pin_watch(
        &self,
        snapshot: &crate::project::DebugSnapshot,
        output: bool,
        pin: crate::graph::Pin,
    ) -> Option<GraphWatch> {
        let trace_map = self.session.trace_map.as_ref()?;
        let (path, target) = self.graph_target_for_node(pin.node)?;
        let function_id = super::operations::graph_function_id(trace_map, &path, &target)?;
        if snapshot
            .executed_node
            .as_ref()
            .is_none_or(|(current_function, _)| current_function != &function_id)
        {
            return None;
        }
        let expression = self.session.watch_expression(pin, output)
        .ok()
        .flatten()?;
        let expression = if snapshot.locals.iter().any(|local| local.name == expression) {
            expression
        } else {
            blueprint_application::session::EditorSession::hover_offset(&self.session.graph, pin, output, self.services.runner)
                .unwrap_or(expression)
        };
        if !self.services.runner.safe_hover(&expression) {
            return None;
        }
        let node = self.session.graph.nodes.get(&pin.node)?;
        let (label, _) = node.pin(pin.slot, output)?;
        Some(GraphWatch {
            id: u64::MAX,
            path,
            target,
            slot: pin.slot,
            output,
            trace_node: None,
            trace_only: false,
            type_name: None,
            name: format!("{} · {label}", node.display_name()),
            expression,
        })
    }

    pub(super) fn update_debug_hover_watch(&mut self, hovered: Option<(bool, crate::graph::Pin)>) {
        let next = hovered.and_then(|(output, pin)| {
            if self.graph_watch_for_pin(pin, output).is_some()
                || self.viewing_recorded_stop()
                || !self.session.job.as_ref().is_some_and(|job| job.is_debug_session())
            {
                return None;
            }
            let snapshot = self.session.debug_snapshot.as_ref()?;
            self.snapshot_pin_watch(snapshot, output, pin)
        });
        if next == self.debug_hover_watch {
            let already_captured = next.is_none()
                || self.session.debug_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.watches.iter().any(|watch| watch.id == u64::MAX)
                });
            if already_captured {
                return;
            }
        }
        self.debug_hover_watch = next;
        if let Some(job) = self.session.job.as_ref().filter(|job| job.is_debug_session()) {
            let watch = self.debug_hover_watch.as_ref().and_then(|watch| {
                let function_id = super::operations::graph_function_id(
                    self.session.trace_map.as_ref()?,
                    &watch.path,
                    &watch.target,
                )?;
                Some(crate::project::DebugWatch {
                    inline_offset: None,
                    id: watch.id,
                    function_id: Some(function_id),
                    name: watch.name.clone(),
                    expression: watch.expression.clone(),
                })
            });
            if let Err(error) = job.debug_command(crate::project::DebugCommand::HoverWatch(watch)) {
                self.status = format!("Pin value · {error:#}");
            }
        }
    }

    pub(super) fn toggle_graph_watch(
        &mut self,
        pin: crate::graph::Pin,
        output: bool,
    ) -> Result<()> {
        let node = self.session
            .graph
            .nodes
            .get(&pin.node)
            .context("The watched pin no longer exists")?;
        let (name, signal) = node
            .pin(pin.slot, output)
            .context("The selected pin no longer exists")?;
        ensure!(
            signal != crate::graph::Signal::Flow,
            "Execution pins have no value to watch"
        );
        let (path, target) = self
            .graph_target_for_node(pin.node)
            .context("Pin watches require a function in a Cargo project")?;
        if let Some(index) = self.settings.graph_watches.iter().position(|watch| {
            watch.path == path
                && watch.target == target
                && watch.slot == pin.slot
                && watch.output == output
        }) {
            self.settings.graph_watches.remove(index);
        } else {
            let watched_source = if output {
                Some(pin)
            } else {
                self.session.graph
                    .links
                    .iter()
                    .find(|link| link.to == pin)
                    .map(|link| link.from)
            };
            let source_node = watched_source.and_then(|source| {
                self.session.graph
                    .nodes
                    .get(&source.node)
                    .map(|node| (source, node))
            });
            let trace_only = source_node.is_some_and(|(_, source)| {
                source.call_evaluation() == Some(crate::graph::CallEvaluation::PerUse)
            });
            let trace_node = trace_only.then(|| source_node.expect("source exists").0.node);
            let expression = self.session.watch_expression(pin, output)?
            .context("This pin cannot be watched without evaluating a function again")?;
            let type_name = trace_only
                .then(|| {
                    let source = source_node.expect("source exists").1;
                    if !source.return_type.trim().is_empty() {
                        Some(source.return_type.clone())
                    } else if let Some(ty) = source
                        .syntax
                        .as_ref()
                        .and_then(|syntax| syntax.rust_type.clone())
                    {
                        Some(ty)
                    } else if let Some(ty) = source
                        .function
                        .as_ref()
                        .map(|function| function.returns.clone())
                        .filter(|ty| !ty.trim().is_empty())
                    {
                        Some(ty)
                    } else {
                        let mut calls = self.session.calls.clone();
                        if let Some(document) = &self.session.document {
                            calls.extend(
                                document
                                    .functions
                                    .items
                                    .iter()
                                    .filter_map(|function| function.local_call().cloned()),
                            );
                        }
                        graph_call_return_type(&expression, &calls)
                    }
                })
                .flatten();
            let id = self.settings.next_watch_id.max(1);
            self.settings.next_watch_id = id.saturating_add(1);
            self.settings.graph_watches.push(GraphWatch {
                id,
                path,
                target,
                slot: pin.slot,
                output,
                trace_node,
                trace_only,
                type_name,
                name: format!("{} · {}", node.display_name(), name),
                expression,
            });
        }
        self.settings.save(self.services.settings)?;
        self.refresh_live_debug_watches()?;
        self.status = self.graph_watch_for_pin(pin, output).map_or_else(
            || "Graph pin removed from Watches".to_owned(),
            |watch| {
                if watch.trace_only && self.session.job.as_ref().is_some_and(|job| job.is_debug_session()) {
                    "Trace-only Watch saved; restart Debug to capture it".to_owned()
                } else {
                    "Graph pin added to Watches".to_owned()
                }
            },
        );
        Ok(())
    }

    pub(super) fn pin_debug_watches(
        &self,
        map: &crate::project::tracing::TraceMap,
        watches: &[GraphWatch],
    ) -> Vec<crate::project::DebugWatch> {
        let mut graphs = std::collections::BTreeMap::new();
        watches
            .iter()
            .filter(|watch| !watch.trace_only)
            .filter_map(|watch| {
                let function_id =
                    super::operations::graph_function_id(map, &watch.path, &watch.target)?;
                let pin = crate::graph::Pin {
                    node: watch.target.node,
                    slot: watch.slot,
                };
                let current = self
                    .graph_target_for_node(pin.node)
                    .is_some_and(|(path, target)| path == watch.path && target == watch.target);
                let graph = if current {
                    Some(&self.session.graph)
                } else {
                    graphs
                        .entry(function_id.clone())
                        .or_insert_with(|| {
                            let other;
                            let doc = match self.session
                                .document
                                .as_ref()
                                .filter(|doc| doc.identity == watch.path)
                            {
                                Some(doc) => doc,
                                None => {
                                    other = super::document::Document::open(&watch.path).ok()?;
                                    &other
                                }
                            };
                            let (index, _) = doc
                                .functions
                                .items
                                .iter()
                                .enumerate()
                                .filter(|(_, f)| {
                                    f.name == watch.target.function_name && f.has_body()
                                })
                                .nth(watch.target.occurrence)?;
                            doc.select_graph(index).ok()
                        })
                        .as_ref()
                };
                let inline_offset = graph
                    .and_then(|graph| {
                        blueprint_application::session::EditorSession::hover_offset(graph, pin, watch.output, self.services.runner)
                    });
                Some(crate::project::DebugWatch {
                    inline_offset,
                    id: watch.id,
                    function_id: Some(function_id),
                    name: watch.name.clone(),
                    expression: watch.expression.clone(),
                })
            })
            .collect()
    }

    fn refresh_live_debug_watches(&mut self) -> Result<()> {
        if !self.session.job.as_ref().is_some_and(|job| job.is_debug_session()) {
            return Ok(());
        }
        let trace_map = self.session
            .trace_map
            .as_ref()
            .context("The active debugger has no source map")?;
        let mut watches = self.pin_debug_watches(trace_map, &self.settings.graph_watches);
        watches.extend(self.settings.expression_watches.iter().map(|watch| {
            crate::project::DebugWatch {
                inline_offset: None,
                id: watch.id,
                function_id: None,
                name: watch.expression.clone(),
                expression: watch.expression.clone(),
            }
        }));
        self.session.job
            .as_ref()
            .context("The debug session has ended")?
            .debug_command(crate::project::DebugCommand::ReplaceWatches(watches))
    }

    pub(super) fn add_expression_watch(&mut self, expression: &str) -> Result<()> {
        let expression = expression.trim();
        ensure!(!expression.is_empty(), "Enter a Rust expression to watch");
        ensure!(
            !expression
                .chars()
                .any(|character| matches!(character, '\n' | '\r')),
            "A watch must be a single Rust expression"
        );
        ensure!(
            !self
                .settings
                .expression_watches
                .iter()
                .any(|watch| watch.expression == expression),
            "This expression is already in Watches"
        );
        let id = self.settings.next_watch_id.max(1);
        self.settings.next_watch_id = id.saturating_add(1);
        self.settings.expression_watches.push(ExpressionWatch {
            id,
            expression: expression.to_owned(),
        });
        self.settings.save(self.services.settings)?;
        self.refresh_live_debug_watches()?;
        self.status = format!("Watching {expression}");
        Ok(())
    }

    pub(super) fn remove_debug_watch(&mut self, id: u64) {
        let graph_count = self.settings.graph_watches.len();
        self.settings.graph_watches.retain(|watch| watch.id != id);
        let expression_count = self.settings.expression_watches.len();
        self.settings
            .expression_watches
            .retain(|watch| watch.id != id);
        if graph_count == self.settings.graph_watches.len()
            && expression_count == self.settings.expression_watches.len()
        {
            return;
        }
        match self
            .settings
            .save(self.services.settings)
            .and_then(|()| self.refresh_live_debug_watches())
        {
            Ok(()) => self.status = "Watch removed".into(),
            Err(error) => self.status = format!("Watch · {error:#}"),
        }
    }

    fn refresh_live_breakpoints(&mut self) -> Result<()> {
        if !self.session.job.as_ref().is_some_and(|job| job.is_debug_session()) {
            return Ok(());
        }
        let root = self
            .debugger_root()
            .context("The debug project is no longer open")?;
        let trace_map = self.session
            .trace_map
            .as_ref()
            .context("The active debugger has no source map")?;
        let saved = self.settings.breakpoints.all().to_vec();
        let mut resolved = Vec::new();
        for breakpoint in saved {
            if !breakpoint.enabled
                || (breakpoint.graph_target.is_none() && breakpoint.unbound_reason.is_some())
                || !breakpoint.path.starts_with(&root)
            {
                continue;
            }
            let line = breakpoint.graph_target.as_ref().map_or_else(
                || Some(breakpoint.line),
                |target| {
                    super::operations::graph_breakpoint_line(trace_map, &breakpoint.path, target)
                },
            );
            let trace_node = breakpoint.graph_target.as_ref().and_then(|target| {
                super::operations::graph_function_id(trace_map, &breakpoint.path, target)
                    .map(|function_id| (function_id, target.node))
            });
            if let Some(line) = line {
                self.settings
                    .breakpoints
                    .set_unbound_reason(breakpoint.id, None);
                resolved.push(crate::project::DebugBreakpoint {
                    id: breakpoint.id,
                    path: breakpoint.path,
                    line,
                    trace_node,
                    condition: breakpoint.condition,
                    hit_condition: breakpoint.hit_condition,
                    log_message: breakpoint.log_message,
                });
            } else {
                self.settings.breakpoints.set_unbound_reason(
                    breakpoint.id,
                    Some("Graph node has no executable Rust source range".into()),
                );
            }
        }
        self.settings.save(self.services.settings)?;
        self.session.job
            .as_ref()
            .context("The debug session has ended")?
            .debug_command(crate::project::DebugCommand::ReplaceBreakpoints(resolved))
    }

    pub(super) fn choose_debug_adapter(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Choose a DAP debug adapter")
            .pick_file()
        else {
            return;
        };
        self.settings.dap_adapter = Some(path.clone());
        self.status = match self.settings.save(self.services.settings) {
            Ok(()) => format!("DAP adapter saved · {}", path.display()),
            Err(error) => format!("DAP adapter settings · {error:#}"),
        };
    }

    pub(super) fn toggle_source_breakpoint(&mut self, path: &Path, line: usize) -> Result<()> {
        ensure!(
            self.session.job.as_ref().is_none_or(|job| job.is_debug_session()),
            "Stop the active run before changing breakpoints"
        );
        ensure!(
            !self.problem.showing,
            "Switch back to Source before editing breakpoints"
        );
        let source = self
            .source_view
            .as_ref()
            .context("Source view is not available")?
            .text
            .clone();
        let added = self.settings.breakpoints.toggle(path, line, &source)?;
        self.settings.save(self.services.settings)?;
        self.refresh_live_breakpoints()?;
        self.status = if added {
            format!("Breakpoint saved at line {}", line + 1)
        } else {
            format!("Breakpoint removed from line {}", line + 1)
        };
        Ok(())
    }

    pub(super) fn set_breakpoint_enabled(&mut self, id: u64, enabled: bool) {
        if self.session.job.as_ref().is_some_and(|job| !job.is_debug_session()) {
            self.status = "Stop the active run before changing breakpoints".into();
            return;
        }
        if !self.settings.breakpoints.set_enabled(id, enabled) {
            return;
        }
        self.settings
            .breakpoints
            .set_adapter_location(id, None, None);
        match self
            .settings
            .save(self.services.settings)
            .and_then(|()| self.refresh_live_breakpoints())
        {
            Ok(()) => {
                self.status = if enabled {
                    "Breakpoint enabled".into()
                } else {
                    "Breakpoint disabled".into()
                };
            }
            Err(error) => self.status = format!("Breakpoint settings · {error:#}"),
        }
    }

    pub(super) fn remove_source_breakpoint(&mut self, id: u64) {
        if self.session.job.as_ref().is_some_and(|job| !job.is_debug_session()) {
            self.status = "Stop the active run before changing breakpoints".into();
            return;
        }
        if !self.settings.breakpoints.remove(id) {
            return;
        }
        if self
            .breakpoint_edit
            .as_ref()
            .is_some_and(|draft| draft.id == id)
        {
            self.breakpoint_edit = None;
        }
        match self
            .settings
            .save(self.services.settings)
            .and_then(|()| self.refresh_live_breakpoints())
        {
            Ok(()) => self.status = "Breakpoint removed".into(),
            Err(error) => self.status = format!("Breakpoint settings · {error:#}"),
        }
    }

    pub(super) fn move_breakpoint_to_cursor(&mut self, id: u64) {
        let result = (|| {
            ensure!(
                self.session.job.as_ref().is_none_or(|job| job.is_debug_session()),
                "Stop the active run before changing breakpoints"
            );
            self.prepare_source_view();
            let line = self
                .source_cursor_line
                .context("Select a source line before moving a breakpoint")?;
            let path = self.source_identity();
            let source = self
                .source_view
                .as_ref()
                .context("Source view is not available")?
                .text
                .clone();
            self.settings
                .breakpoints
                .move_to(id, &path, line, &source)?;
            self.settings.save(self.services.settings)?;
            self.refresh_live_breakpoints()?;
            Ok::<_, anyhow::Error>(line)
        })();
        self.status = match result {
            Ok(line) => format!("Breakpoint moved to line {}", line + 1),
            Err(error) => format!("Breakpoint · {error:#}"),
        };
    }

    pub(super) fn navigate_to_graph_watch(&mut self, id: u64) -> Result<()> {
        let watch = self
            .settings
            .graph_watches
            .iter()
            .find(|watch| watch.id == id)
            .cloned()
            .context("This pin is no longer watched")?;
        self.focus_saved_graph_target(&watch.path, &watch.target)?;
        let (name, signal) = self.session.graph.nodes[&watch.target.node]
            .pin(watch.slot, watch.output)
            .context("The watched pin no longer exists")?;
        ensure!(
            signal != crate::graph::Signal::Flow,
            "The watched pin no longer carries a value"
        );
        let direction = if watch.output { "output" } else { "input" };
        self.canvas_state.focused_watch = Some(id);
        self.status = format!(
            "Watch · {} · {direction} {name}",
            watch.target.function_name
        );
        Ok(())
    }

    fn focus_saved_graph_target(&mut self, path: &Path, target: &GraphTarget) -> Result<()> {
        ensure!(
            self.session.project.is_some(),
            "Open the Cargo project that contains this graph"
        );
        let document = if self.session
            .document
            .as_ref()
            .is_some_and(|document| document.identity == path)
        {
            self.session.document
                .as_ref()
                .context("Open document disappeared")?
                .functions
                .items
                .iter()
                .enumerate()
                .filter(|(_, function)| {
                    function.name == target.function_name && function.has_body()
                })
                .nth(target.occurrence)
                .map(|(index, _)| index)
        } else {
            let document = super::document::Document::open(path)?;
            document
                .functions
                .items
                .iter()
                .enumerate()
                .filter(|(_, function)| {
                    function.name == target.function_name && function.has_body()
                })
                .nth(target.occurrence)
                .map(|(index, _)| index)
        }
        .context("The graph function for this target no longer exists")?;
        if self.source_identity() != path || self.session.function != document {
            self.open_source(path, Some(document))?;
        }
        ensure!(
            self.session.graph.nodes.contains_key(&target.node),
            "The graph node for this target no longer exists"
        );
        self.canvas_state.selection.clear();
        self.canvas_state.focused_watch = None;
        self.selected = Some(target.node);
        self.frame_selection();
        let zone = self.settings.dock.zone(super::dock::Pane::Blueprint);
        self.active_panes[zone.index()] = super::dock::Pane::Blueprint;
        Ok(())
    }

    pub(super) fn navigate_to_breakpoint(&mut self, id: u64) {
        let result = (|| {
            let breakpoint = self
                .settings
                .breakpoints
                .all()
                .iter()
                .find(|breakpoint| breakpoint.id == id)
                .cloned()
                .context("Breakpoint no longer exists")?;
            if let Some(target) = breakpoint.graph_target {
                self.focus_saved_graph_target(&breakpoint.path, &target)?;
                return Ok::<_, anyhow::Error>(());
            }
            if self.source_identity() != breakpoint.path {
                self.open_source(&breakpoint.path, None)?;
            }
            ensure!(
                self.source_identity() == breakpoint.path,
                "Source switch was cancelled"
            );
            self.source_view = None;
            self.prepare_source_view();
            let line = self
                .settings
                .breakpoints
                .all()
                .iter()
                .find(|current| current.id == id)
                .context("Breakpoint no longer exists")?
                .line;
            let view = self
                .source_view
                .as_mut()
                .context("Source view is not available")?;
            let line = line.min(view.lines.len().saturating_sub(1));
            let start = view.lines.get(line).copied().unwrap_or_default();
            let end = view.lines.get(line + 1).copied().unwrap_or(view.text.len());
            view.navigate(start..end);
            self.source_cursor_line = Some(line);
            self.show_tab(super::Tab::Source);
            Ok::<_, anyhow::Error>(())
        })();
        if let Err(error) = result {
            self.status = format!("Breakpoint · {error:#}");
        }
    }

    pub(super) fn navigate_to_debug_frame(&mut self, path: &Path, line: usize) {
        let result = (|| {
            let path = path.canonicalize()?;
            let root = self.session
                .project
                .as_ref()
                .context("Open the Cargo project containing this frame")?
                .workspace_root
                .canonicalize()?;
            ensure!(
                path.starts_with(root),
                "Frame source is outside the current project"
            );
            if self.source_identity() != path {
                self.open_source(&path, None)?;
            }
            self.source_view = None;
            self.prepare_source_view();
            let view = self
                .source_view
                .as_mut()
                .context("Source view is not available")?;
            let line = line.min(view.lines.len().saturating_sub(1));
            let start = view.lines.get(line).copied().unwrap_or_default();
            let end = view.lines.get(line + 1).copied().unwrap_or(view.text.len());
            view.navigate(start..end);
            self.source_cursor_line = Some(line);
            self.show_tab(super::Tab::Source);
            Ok::<_, anyhow::Error>(())
        })();
        if let Err(error) = result {
            self.status = format!("Debugger frame · {error:#}");
        }
    }
}

pub(super) fn graph_call_return_type(
    expression: &str,
    calls: &[crate::rust_nodes::RustFunction],
) -> Option<String> {
    let syn::Expr::Call(call) = syn::parse_str::<syn::Expr>(expression).ok()? else {
        return None;
    };
    let syn::Expr::Path(path) = call.func.as_ref() else {
        return None;
    };
    let name = path.path.segments.last()?.ident.to_string();
    let mut matching_types = calls
        .iter()
        .filter(|function| {
            function.path.rsplit("::").next() == Some(name.as_str())
                && !function.returns.trim().is_empty()
        })
        .map(|function| function.returns.clone());
    let result = matching_types.next()?;
    matching_types
        .all(|candidate| candidate == result)
        .then_some(result)
}

pub(super) fn graph_call_return_type_from_source(expression: &str, source: &str) -> Option<String> {
    let syn::Expr::Call(call) = syn::parse_str::<syn::Expr>(expression).ok()? else {
        return None;
    };
    let syn::Expr::Path(path) = call.func.as_ref() else {
        return None;
    };
    let name = path.path.segments.last()?.ident.to_string();

    struct FunctionReturns<'a> {
        name: &'a str,
        returns: Vec<String>,
    }

    impl<'ast> syn::visit::Visit<'ast> for FunctionReturns<'_> {
        fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
            if function.sig.ident == self.name {
                let returns = match &function.sig.output {
                    syn::ReturnType::Default => "()".to_owned(),
                    syn::ReturnType::Type(_, ty) => {
                        quote::ToTokens::to_token_stream(ty).to_string()
                    }
                };
                self.returns.push(returns);
            }
            syn::visit::visit_item_fn(self, function);
        }
    }

    let file = syn::parse_file(source).ok()?;
    let mut functions = FunctionReturns {
        name: &name,
        returns: Vec::new(),
    };
    syn::visit::Visit::visit_file(&mut functions, &file);
    let mut returns = functions.returns.into_iter();
    let result = returns.next()?;
    returns
        .all(|candidate| candidate == result)
        .then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breakpoint_relocates_when_lines_are_inserted_before_it() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        let original = "fn main() {\n    first();\n    target();\n}\n";
        store.toggle(path, 2, original)?;
        store.reconcile(
            path,
            "fn main() {\n    inserted();\n    first();\n    target();\n}\n",
        );

        assert_eq!(store.all()[0].line, 3);
        assert!(store.all()[0].unbound_reason.is_none());
        Ok(())
    }

    #[test]
    fn breakpoint_becomes_unbound_when_its_source_line_is_removed() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        store.toggle(path, 1, "fn main() {\n    target();\n}\n")?;
        store.reconcile(path, "fn main() {\n    replacement();\n}\n");

        assert!(store.all()[0].unbound_reason.is_some());
        assert_eq!(store.all()[0].line, 1);
        Ok(())
    }

    #[test]
    fn repeated_lines_relocate_with_context_or_remain_unbound_if_ambiguous() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        let original = "fn main() {\n    left();\n    target();\n    right();\n}\n";
        store.toggle(path, 2, original)?;
        store.reconcile(
            path,
            "fn main() {\n    left();\n    target();\n    right();\n    target();\n}\n",
        );
        assert_eq!(store.all()[0].line, 2);

        let mut ambiguous = Store::default();
        ambiguous.toggle(
            path,
            2,
            "fn main() {\n    head();\n    target();\n    tail();\n}\n",
        )?;
        ambiguous.reconcile(
            path,
            "fn main() {\n    inserted();\n    head();\n    target();\n    tail();\n    head();\n    target();\n    tail();\n}\n",
        );
        assert!(ambiguous.all()[0].unbound_reason.is_some());
        Ok(())
    }

    #[test]
    fn enable_move_remove_and_adapter_resolution_are_tracked_by_stable_id() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        store.toggle(path, 1, "fn main() {\n    first();\n    second();\n}\n")?;
        let id = store.all()[0].id;
        assert!(store.set_enabled(id, false));
        assert!(!store.all()[0].enabled);
        store.move_to(id, path, 2, "fn main() {\n    first();\n    second();\n}\n")?;
        assert_eq!(store.all()[0].line, 2);
        assert!(store.set_adapter_location(
            id,
            Some(3),
            Some("The line is shared with the containing statement".into())
        ));
        assert_eq!(store.all()[0].resolved_line, Some(3));
        assert!(store.remove(id));
        assert!(store.all().is_empty());
        Ok(())
    }

    #[test]
    fn settings_round_trip_saved_breakpoints_but_drop_transient_adapter_locations() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        store.toggle(path, 1, "fn main() {\n    target();\n}\n")?;
        let id = store.all()[0].id;
        store.set_enabled(id, false);
        store.set_adapter_location(id, Some(2), Some("resolved".into()));

        let encoded = serde_json::to_vec(&store)?;
        let restored: Store = serde_json::from_slice(&encoded)?;
        assert_eq!(restored.all()[0].id, id);
        assert_eq!(restored.all()[0].path, path);
        assert_eq!(restored.all()[0].line, 1);
        assert!(!restored.all()[0].enabled);
        assert!(restored.all()[0].resolved_line.is_none());
        assert!(restored.all()[0].adapter_message.is_none());
        Ok(())
    }

    #[test]
    fn conditional_hit_and_logpoint_details_round_trip() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        store.toggle(path, 1, "fn main() {\n    target();\n}\n")?;
        let id = store.all()[0].id;
        store.set_details(
            id,
            " value > 2 ".into(),
            ">= 5".into(),
            "value = {value}".into(),
        )?;

        let encoded = serde_json::to_vec(&store)?;
        let restored: Store = serde_json::from_slice(&encoded)?;
        assert_eq!(restored.all()[0].condition.as_deref(), Some("value > 2"));
        assert_eq!(restored.all()[0].hit_condition.as_deref(), Some(">= 5"));
        assert_eq!(
            restored.all()[0].log_message.as_deref(),
            Some("value = {value}")
        );
        Ok(())
    }
}
