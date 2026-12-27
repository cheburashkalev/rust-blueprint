use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use gpui::{AppContext, Entity};
pub(super) use blueprint_application::execution::preferences::{Breakpoint, GraphTarget, GraphWatch};
#[cfg(test)]
pub(super) use blueprint_application::execution::preferences::ExpressionWatch;

use super::input::TextInput;
use crate::graph::NodeId;

#[derive(Clone)]
pub(super) struct EditDraft {
    pub(super) id: u64,
    pub(super) condition: Entity<TextInput>,
    pub(super) hit_condition: Entity<TextInput>,
    pub(super) log_message: Entity<TextInput>,
}

impl super::Editor {
    pub(super) fn debugger_root(&self) -> Option<PathBuf> {
        // Breakpoints use canonical paths. Cargo metadata on Windows commonly
        // omits the verbatim prefix that canonicalize adds to the same path.
        self.session.project
            .as_ref()
            .map(|project| self.services.documents.canonicalize(&project.workspace_root).unwrap_or_else(|_| project.workspace_root.clone()))
    }

    pub(super) fn set_project_breakpoints_enabled(&mut self, enabled: bool) {
        let root = self.debugger_root();
        let ids = self
            .session.execution_preferences.breakpoints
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
            self.session.execution_preferences.breakpoints.set_enabled(*id, enabled);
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
            .session.execution_preferences.breakpoints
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
            self.session.execution_preferences.breakpoints.remove(id);
        }
        self.persist_breakpoint_change("All project breakpoints removed");
    }

    fn persist_breakpoint_change(&mut self, success: &'static str) {
        let result = self
            .save_settings()
            .and_then(|()| self.refresh_live_breakpoints());
        self.status = result.map_or_else(
            |error| format!("Breakpoint settings · {error:#}"),
            |()| success.into(),
        );
    }

    pub(super) fn edit_breakpoint(&mut self, id: u64, cx: &mut gpui::Context<Self>) {
        let Some(breakpoint) = self
            .session.execution_preferences.breakpoints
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
            .session.execution_preferences.breakpoints
            .set_details(
                draft.id,
                draft.condition.read(cx).value().to_owned(),
                draft.hit_condition.read(cx).value().to_owned(),
                draft.log_message.read(cx).value().to_owned(),
            )
            .and_then(|()| self.save_settings())
            .and_then(|()| self.refresh_live_breakpoints());
        self.status = result.map_or_else(
            |error| format!("Breakpoint · {error:#}"),
            |()| "Breakpoint conditions updated".into(),
        );
    }

    fn graph_target_for_node(&self, node: NodeId) -> Option<(PathBuf, GraphTarget)> {
        self.session.graph_target_for_node(node)
    }
    pub(super) fn graph_breakpoint(&self, node: NodeId) -> Option<&Breakpoint> {
        let (path, target) = self.graph_target_for_node(node)?;
        self.session.execution_preferences.breakpoints.graph_at(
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
        let added = self.session.execution_preferences.breakpoints.toggle_graph(&path, target);
        self.save_settings()?;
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
        self.session.execution_preferences.graph_watches.iter().find(|watch| {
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
        let function_id = blueprint_application::execution::preferences::graph_function_id(self.services.documents, trace_map, &path, &target)?;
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
                let function_id = blueprint_application::execution::preferences::graph_function_id(self.services.documents,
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
        if let Some(index) = self.session.execution_preferences.graph_watches.iter().position(|watch| {
            watch.path == path
                && watch.target == target
                && watch.slot == pin.slot
                && watch.output == output
        }) {
            self.session.execution_preferences.graph_watches.remove(index);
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
            let id = self.session.execution_preferences.allocate_watch_id();
            self.session.execution_preferences.graph_watches.push(GraphWatch {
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
        self.save_settings()?;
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
        self.session.pin_debug_watches(map, watches, self.services.documents, self.services.runner)
    }
    fn refresh_live_debug_watches(&mut self) -> Result<()> {
        if !self.session.job.as_ref().is_some_and(|job| job.is_debug_session()) {
            return Ok(());
        }
        let trace_map = self.session
            .trace_map
            .as_ref()
            .context("The active debugger has no source map")?;
        let mut watches = self.pin_debug_watches(trace_map, &self.session.execution_preferences.graph_watches);
        watches.extend(self.session.execution_preferences.expression_watches.iter().map(
            blueprint_application::execution::preferences::ExpressionWatch::as_debug_watch
        ));
        self.session.job
            .as_ref()
            .context("The debug session has ended")?
            .debug_command(crate::project::DebugCommand::ReplaceWatches(watches))
    }

    pub(super) fn add_expression_watch(&mut self, expression: &str) -> Result<()> {
        let expression = expression.trim();
        self.session.execution_preferences.add_expression_watch(expression)?;
        self.save_settings()?;
        self.refresh_live_debug_watches()?;
        self.status = format!("Watching {expression}");
        Ok(())
    }

    pub(super) fn remove_debug_watch(&mut self, id: u64) {
        if !self.session.execution_preferences.remove_watch(id) {
            return;
        }
        match self
            .save_settings()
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
        let saved: Vec<_> = self.session.execution_preferences.breakpoints.all().iter()
            .filter(|breakpoint| breakpoint.enabled
                && (breakpoint.graph_target.is_some() || breakpoint.unbound_reason.is_none())
                && breakpoint.path.starts_with(&root))
            .cloned().collect();
        let resolved = self.session.execution_preferences.resolve_breakpoints(
            self.services.documents, trace_map, &saved, false,
        );
        self.save_settings()?;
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
        self.session.execution_preferences.dap_adapter = Some(path.clone());
        self.status = match self.save_settings() {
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
        let added = self.session.execution_preferences.breakpoints.toggle(path, line, &source)?;
        self.save_settings()?;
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
        if !self.session.execution_preferences.breakpoints.set_enabled(id, enabled) {
            return;
        }
        self.session.execution_preferences.breakpoints
            .set_adapter_location(id, None, None);
        match self
            .save_settings()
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
        if !self.session.execution_preferences.breakpoints.remove(id) {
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
            .save_settings()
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
            self.session.execution_preferences.breakpoints
                .move_to(id, &path, line, &source)?;
            self.save_settings()?;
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
            .session.execution_preferences.graph_watches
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
            let document = super::document::Document::open_with(self.services.documents, path)?;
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
                .session.execution_preferences.breakpoints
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
                .session.execution_preferences.breakpoints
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
            let store = self.services.documents;
            let path = store.canonicalize(path)?;
            let root = store.canonicalize(&self.session.project.as_ref()
                .context("Open the Cargo project containing this frame")?.workspace_root)?;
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
