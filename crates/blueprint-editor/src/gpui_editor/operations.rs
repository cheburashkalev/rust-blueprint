use super::*;
use crate::project::rust_modules::ModuleTree;
#[cfg(test)]
use crate::project::RunEvent;
use blueprint_application::execution::{ExecutionEvent, TraceUpdate};
use anyhow::{Context as _, bail, ensure};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
use std::sync::mpsc::TryRecvError;

use blueprint_application::workspace::*;

use blueprint_application::execution::preferences::graph_function_id;

impl Editor {
    pub(super) fn leave_document(&mut self) -> bool {
        if self.session.graph_needs_save() {
            match self
                .unsaved_dialog
                .clone()
                .set_title("Unsaved graph")
                .set_description("Save your changes before leaving this graph?")
                .set_buttons(MessageButtons::YesNoCancel)
                .show()
            {
                MessageDialogResult::Yes => {
                    let result = self.save();
                    let ok = result.is_ok();
                    self.report(result);
                    if !ok {
                        return false;
                    }
                }
                MessageDialogResult::No => {}
                _ => return false,
            }
        }
        true
    }
    pub(super) fn save(&mut self) -> Result<()> {
        let destination = if self.session.document.is_none() {
            Some(
                self.session
                    .standalone
                    .clone()
                    .or_else(|| {
                        rfd::FileDialog::new()
                            .set_title("Save blueprint graph")
                            .add_filter("Blueprint", &["blueprint"])
                            .set_file_name("graph.blueprint")
                            .save_file()
                    })
                    .context("Save cancelled")?,
            )
        } else {
            None
        };
        let signature_changed = self.session.save(
            self.services,
            (self.pan, self.zoom, self.selected),
            destination,
        )?;
        if signature_changed {
            self.refresh_project_symbols();
        }
        self.status = "Saved".into();
        Ok(())
    }
    pub(super) fn save_current(&mut self) {
        let result = self.save();
        self.report(result);
    }

    pub(super) fn reload_conflict(&mut self) -> Result<()> {
        let doc = self.session.document.as_ref().context("No open document")?;
        ensure!(doc.has_conflict(), "No pending disk conflict");
        if MessageDialog::new()
            .set_title("Reload file from disk?")
            .set_description("Discard unsaved graph edits and undo history for this document? Use Save copy first to keep the current version.")
            .set_buttons(MessageButtons::YesNo)
            .show() != MessageDialogResult::Yes {
            return Ok(());
        }
        let fresh = Document::open_with(self.services.documents, &doc.path)?;
        let index = doc
            .functions
            .items
            .get(self.session.function)
            .and_then(|current| {
                let mut candidates = fresh.functions.items.iter().enumerate().filter(|(_, f)| {
                    f.name == current.name
                        && f.owner == current.owner
                        && f.module_path() == current.module_path()
                });
                let (index, _) = candidates.next()?;
                candidates.next().is_none().then_some(index)
            });
        self.session.trace_map_stale = self.session.trace_map.is_some();
        self.install_document(fresh, index)
    }

    pub(super) fn copy_conflict(&mut self) -> Result<()> {
        let doc = self.session.document.as_ref().context("No open document")?;
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Choose a parent folder for the Rust file and its graph copy")
            .pick_folder()
        {
            let path = doc.save_copy_with(
                self.services.documents,
                &folder,
                self.session.function,
                self.session.graph(),
                (self.pan, self.zoom, self.selected),
            )?;
            self.status = format!("Saved a separate copy at {}", path.display());
            self.console.push_str(&format!("\n{}\n", self.status));
            self.show_tab(Tab::Console);
        }
        Ok(())
    }
    pub(super) fn browse(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Open Rust Blueprint project or graph")
            .add_filter("Blueprint project or graph", &["toml", "blueprint"])
            .pick_file()
        {
            let result = self.open_path(&path, cx);
            self.report(result);
        }
    }
    pub(super) fn open_path(&mut self, path: &Path, cx: &mut Context<Self>) -> Result<()> {
        self.session.ensure_switch_allowed()?;
        if !self.leave_document() {
            return Ok(());
        }
        let opened = self.session.open_workspace(self.services, path)?;
        self.show_workspace(opened, cx)
    }

    pub(super) fn show_workspace(&mut self, workspace: OpenedWorkspace, cx: &mut Context<Self>) -> Result<()> {
        self.show_workspace_inner(workspace, true, cx)
    }

    // On a fresh clone, let the user explicitly request dependency indexing.
    // The normal indexer invokes rustdoc/Cargo, which can run build scripts.
    pub(super) fn show_workspace_without_auto_index(
        &mut self,
        workspace: OpenedWorkspace,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.show_workspace_inner(workspace, false, cx)
    }

    fn show_workspace_inner(&mut self, workspace: OpenedWorkspace, auto_index: bool, cx: &mut Context<Self>) -> Result<()> {
        self.dismiss_welcome();
        self.references = Default::default();
        self.sidebar = Default::default();
        self.file_actions.dismiss();
        self.libs = Default::default();
        self.console.clear();
        self.console_panel.reset();
        self.clear_execution_view();
        match workspace {
            OpenedWorkspace::Standalone => self.reset_graph_view(),
            OpenedWorkspace::Cargo { manifest, opened } => {
                self.show_installed_document(opened);
                self.settings.record_open(manifest);
                self.save_settings()?;
                if auto_index {
                    self.refresh_libraries(cx);
                }
            }
        }
        Ok(())
    }

    fn save_cargo_configuration(&mut self, name: &str, cx: &mut Context<Self>) -> Result<()> {
        use blueprint_application::execution::preferences::CargoConfigurationDraft;
        let configuration = self.session.prepare_cargo_configuration(
            self.services.documents,
            CargoConfigurationDraft {
                name,
                action: self.cargo_config_action,
                test_scope: self.cargo_config_test_scope,
                test_filter: self.cargo_config_test_filter.read(cx).value(),
                features: self.cargo_config_features.read(cx).value(),
                cargo_arguments: self.cargo_config_cargo_arguments.read(cx).value(),
                program_arguments: self.cargo_config_program_arguments.read(cx).value(),
                working_directory: self.cargo_config_working_directory.read(cx).value(),
            },
        )?;
        self.session.execution_preferences.remember_cargo_configuration(configuration.clone());
        self.save_settings()?;
        self.session.active_cargo_configuration = Some(configuration);
        self.set_status(format!(
            "Cargo configuration `{name}` saved in user settings"
        ));
        Ok(())
    }

    pub(super) fn activate_cargo_configuration(
        &mut self,
        configuration: project::CargoConfiguration,
    ) -> Result<()> {
        let name = configuration.name.clone();
        self.session.activate_cargo_configuration(configuration)?;
        self.set_status(format!("Cargo configuration `{name}` selected"));
        Ok(())
    }

    pub(super) fn open_source(&mut self, path: &Path, index: Option<usize>) -> Result<()> {
        if !self.leave_document() {
            return Ok(());
        }
        let opened = self.session.open_source(self.services.documents, path, index)?;
        self.show_installed_document(opened);
        Ok(())
    }

    pub(super) fn focus_debug_node(
        &mut self,
        function_id: &str,
        node_id: crate::graph::NodeId,
    ) -> Result<()> {
        let trace_function = self
            .session
            .trace_map
            .as_ref()
            .filter(|_| !self.session.trace_map_stale)
            .and_then(|map| {
                map.functions
                    .iter()
                    .find(|function| function.id == function_id)
            })
            .cloned()
            .context("The stopped frame has no current graph source mapping")?;
        let source = Document::open_with(self.services.documents, &trace_function.source_path)?;
        let function_index = source
            .functions
            .items
            .iter()
            .position(|function| function.item_range.start == trace_function.source_range.start)
            .context("The graph function no longer exists in its Rust source")?;
        let already_open = self.session.document.as_ref().is_some_and(|document| {
            same_file(self.services.documents, &document.path, &trace_function.source_path)
                && self.session.function == function_index
        });
        if !already_open {
            self.open_source(&trace_function.source_path, Some(function_index))?;
        }
        ensure!(
            self.session.graph().nodes.contains_key(&node_id),
            "The stopped graph node is unavailable in the current document"
        );
        self.canvas_state.selection.clear();
        self.selected = Some(node_id);
        self.frame_selection();
        self.canvas_state.hovered_pin = None;
        Ok(())
    }

    pub(super) fn install_document(&mut self, doc: Document, index: Option<usize>) -> Result<()> {
        let opened = self.session.install_document(self.services.documents, doc, index)?;
        self.show_installed_document(opened);
        Ok(())
    }

    pub(super) fn show_installed_document(&mut self, opened: blueprint_application::workspace::OpenedDocument) {
        self.status = opened.status;
        self.file_actions.dismiss();
        self.sidebar.outline_menu = None;
        self.sidebar.selected_folder = None;
        if let Some(doc) = &self.session.document {
            for parent in doc.path.ancestors().skip(1) {
                self.sidebar.closed_folders.remove(parent);
            }
        }
        self.refresh_project_symbols();
        self.reset_graph_view();
        if self.sidebar.event_graph {
            self.refresh_event_graph();
        }
        if opened.constructors_changed {
            self.changed();
        }
        let camera = opened.camera;
        if let Some((pan, zoom, selected)) = camera
            && pan.iter().all(|v| v.is_finite())
            && zoom.is_finite()
        {
            self.pan = pan;
            self.zoom = zoom.clamp(0.1, 2.5);
            self.selected = selected.filter(|id| self.session.graph().nodes.contains_key(id));
        }
    }
    fn refresh_files(&mut self) {
        self.session.refresh_files(self.services.documents);
        let Some(project) = &self.session.project else {
            return;
        };
        self.sidebar.files = Default::default();
        let root = self.services.documents.canonicalize(&project.workspace_root)
            .unwrap_or_else(|_| project.workspace_root.clone());
        let mut visited = std::collections::BTreeSet::new();
        for pkg in &project.packages {
            for target in &pkg.targets {
                if let Ok(path) = self.services.documents.canonicalize(&target.src_path)
                    && let Some(dir) = path.parent()
                {
                    self.sidebar.files.scan(self.services.documents, &root, dir, &mut visited);
                }
            }
        }
        for path in &self.session.files {
            self.sidebar.files.insert(&root, path, false);
        }
    }
    pub(super) fn refresh_project_symbols(&mut self) {
        self.refresh_files();
        self.refresh_calls();
        if self.sidebar.event_graph {
            self.refresh_event_graph();
        }
    }
    pub(super) fn refresh_calls(&mut self) {
        self.session.refresh_calls(self.services.documents);
        self.reload_actions();
    }
    pub(super) fn enter_definition(&mut self, id: NodeId) -> bool {
        let result = (|| {
            let node = self
                .session.graph()
                .nodes
                .get(&id)
                .context("Select a call or route")?;
            let name = if !node.http_handler.is_empty() {
                node.http_handler.as_str()
            } else if let Some(f) = &node.function {
                &f.path
            } else {
                node.call_name()
                    .context("This node has no function definition")?
            }
            .to_owned();
            let doc = self
                .session
                .document
                .as_ref()
                .context("Open a project first")?;
            let bookmark = (doc.path.clone(), self.session.function, id);
            let project = self.session.project.as_ref().context("Missing project")?;
            let (p, t) = self.session.target.context("Select a target")?;
            let tree = ModuleTree::read_with(
                self.services.documents,
                &project.packages[p].targets[t].src_path,
                &project.workspace_root,
            );
            let path = tree
                .function_file(&name)
                .map(Path::to_path_buf)
                .unwrap_or_else(|| doc.path.clone());
            let dest = Document::open_with(self.services.documents, &path)?;
            let short = name.rsplit("::").next().unwrap_or(&name);
            let index = dest
                .functions
                .items
                .iter()
                .position(|f| {
                    f.name == name.trim_start_matches("self::")
                        || f.name == name.trim_start_matches("crate::")
                })
                .or_else(|| dest.functions.items.iter().position(|f| f.name == short))
                .context("Definition not found in project modules")?;
            if !self.leave_document() {
                return Ok(());
            }
            self.install_document(dest, Some(index))?;
            self.session.navigation.push(bookmark);
            Ok(())
        })();
        let found = result.is_ok();
        self.report(result);
        found
    }
    pub(super) fn back(&mut self) {
        if let Some((path, idx, id)) = self.session.navigation.last().cloned()
            && self.leave_document()
        {
            let result =
                Document::open_with(self.services.documents, &path).and_then(|doc| self.install_document(doc, Some(idx)));
            if result.is_ok() {
                self.session.navigation.pop();
                self.selected = self.session.graph().nodes.contains_key(&id).then_some(id);
                self.frame_selection();
            }
            self.report(result);
        }
    }
    pub(super) fn refresh_node_issues(&mut self) {
        self.ownership = self.session.refresh_node_issues();
    }
    fn validate_http_workspace(&mut self) -> Result<()> {
        self.session.preflight.clear();
        let Some((p, _)) = self.session.target else {
            return Ok(());
        };
        if !self
            .session
            .project
            .as_ref()
            .is_some_and(|project| project.packages[p].is_http_api())
        {
            return Ok(());
        }
        for path in &self.session.files {
            let opened;
            let doc = if let Some(doc) = self.session.document.as_ref().filter(|d| &d.path == path)
            {
                doc
            } else {
                opened = Document::open_with(self.services.documents, path)?;
                &opened
            };
            for (index, f) in doc
                .functions
                .items
                .iter()
                .enumerate()
                .filter(|(_, f)| f.has_body())
            {
                let saved;
                let graph = if index == self.session.function
                    && self
                        .session
                        .document
                        .as_ref()
                        .is_some_and(|d| &d.path == path)
                {
                    self.session.graph()
                } else {
                    saved = doc.select_graph(index)?;
                    &saved
                };
                self.session.preflight.extend(
                    graph
                        .http_issues(&self.session.handlers)
                        .into_iter()
                        .map(|(id, message)| {
                            (path.clone(), index, id, format!("{} · {message}", f.name))
                        }),
                );
            }
        }
        Ok(())
    }
    fn trace_map(&self) -> Result<project::tracing::TraceMap> {
        let mut trace_map = if let Some(project) = &self.session.project {
            project_trace_map(self.services.documents, project, self.session.document.as_ref())?
        } else if let Some(document) = &self.session.document {
            let mut trace_map = project::tracing::TraceMap::new();
            add_document_to_trace_map(&mut trace_map, "active document", &[], document)?;
            trace_map
        } else {
            let mut trace_map = project::tracing::TraceMap::new();
            let compilation = self.session.plugins.compile_mapped(self.session.graph())?;
            let source_range = 0..compilation.code.len();
            let nodes = compilation
                .nodes
                .entries()
                .map(|(source_range, id)| project::tracing::TraceNode {
                    id,
                    source_range: source_range.clone(),
                })
                .collect();
            record_variable_reads(&mut trace_map, "standalone::main", self.session.graph());
            trace_map.add_function(project::tracing::TraceFunction {
                id: "standalone::main".into(),
                name: "main".into(),
                source_path: PathBuf::from("blueprint-graph://main"),
                source_range,
                nodes,
            })?;
            trace_map
        };
        for watch in &self.session.execution_preferences.graph_watches {
            let Some(function_id) = graph_function_id(self.services.documents, &trace_map, &watch.path, &watch.target)
            else {
                continue;
            };
            if trace_map
                .functions
                .iter()
                .find(|function| function.id == function_id)
                .is_some_and(|function| {
                    function
                        .nodes
                        .iter()
                        .any(|node| node.id == watch.target.node)
                })
            {
                trace_map.watches.push(project::tracing::TraceWatch {
                    function_id,
                    node_id: watch.trace_node.unwrap_or(watch.target.node),
                    name: watch.name.clone(),
                    expression: watch.expression.clone(),
                    trace_only: watch.trace_only,
                    output: watch.output,
                    type_name: watch.type_name.clone().or_else(|| {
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
                        super::breakpoints::graph_call_return_type(&watch.expression, &calls)
                            .or_else(|| {
                                self.services.documents.read(&watch.path)
                                    .ok().and_then(|bytes| String::from_utf8(bytes).ok())
                                    .and_then(|source| {
                                        super::breakpoints::graph_call_return_type_from_source(
                                            &watch.expression,
                                            &source,
                                        )
                                    })
                            })
                    }),
                });
            }
        }
        Ok(trace_map)
    }

    pub(super) fn execute_trace(&mut self, cx: &mut Context<Self>) {
        self.execute_mode(false, true, false, true, cx);
    }

    pub(super) fn execute(&mut self, check: bool, cx: &mut Context<Self>) {
        self.execute_mode(check, false, false, true, cx);
    }

    pub(super) fn execute_debug(&mut self, cx: &mut Context<Self>) {
        if self
            .session
            .job
            .as_ref()
            .is_some_and(|job| job.is_debug_session())
        {
            if self.session.debug_snapshot.is_some() {
                self.send_debug_command(project::DebugCommand::Continue);
            }
        } else {
            self.execute_mode(false, false, true, false, cx);
        }
    }

    pub(super) fn open_test_failure(&mut self, index: usize, open_function: bool) -> Result<()> {
        let failure = self
            .session.test_failures
            .get(index)
            .context("Test result expired. Run the test again.")?
            .clone();
        let path = failure
            .source
            .as_ref()
            .context("Cargo did not report a source location for this test failure")?
            .clone();
        if open_function && let Some(function_name) = &failure.tested_function {
            let source = String::from_utf8(self.services.documents.read(&path)?)?;
            let functions = project::reverse::Functions::parse(&source)?;
            if let Some(function_index) = functions
                .items
                .iter()
                .position(|function| function.name == *function_name && function.has_body())
            {
                self.open_source(&path, Some(function_index))?;
                return Ok(());
            }
        }

        self.open_source(&path, None)?;
        self.source_view = None;
        self.prepare_source_view();
        self.source_cursor_line = failure.line.map(|line| line.saturating_sub(1));
        self.show_tab(Tab::Source);
        Ok(())
    }

    pub(super) fn rerun_failed_test(&mut self, index: usize, cx: &mut Context<Self>) -> Result<()> {
        self.session.select_failed_test(index)?;
        self.execute(false, cx);
        Ok(())
    }

    fn execute_mode(
        &mut self,
        check: bool,
        trace: bool,
        force_debug: bool,
        ignore_debug_settings: bool,
        cx: &mut Context<Self>,
    ) {
        if self.adapter_install.is_some() {
            self.set_status("Installing CodeLLDB… Shift+F5 cancels the pending launch.".into());
            return;
        }
        if self.session.job.is_some() {
            if check {
                self.set_status("Wait for Cargo or use Stop before checking again.".into());
                return;
            }
            let result = self.session.stop_execution();
            self.report(result);
            return;
        }
        let result = (|| {
            self.apply_argument(cx)?;
            self.changed();
            // Rust files imported from disk may already contain a type error.
            // Allow Cargo to explain it without rewriting an invalid graph.
            let check_saved = check
                && self.session.project.is_some()
                && self.session.document.is_some()
                && !self.session.graph_needs_save();
            if !check_saved && let Err(error) = self.session.check_break_targets() {
                self.show_tab(Tab::Problems);
                self.set_status(error.to_string());
                return Ok(());
            }
            if !check_saved && let Some(error) = self.session.checks.local_error.clone() {
                self.show_tab(Tab::Problems);
                self.set_status(format!("Graph · {error}"));
                return Ok(());
            }
            self.validate_http_workspace()?;
            if !self.session.preflight.is_empty() {
                self.show_tab(Tab::Problems);
                self.set_status(format!(
                    "HTTP API · {} graph errors. Resolve them in Problems before building.",
                    self.session.preflight.len()
                ));
                return Ok(());
            }
            ensure!(
                check_saved
                    || self
                        .session.graph()
                        .http_issues(&self.session.handlers)
                        .is_empty(),
                "Resolve graph issues in Problems before building"
            );
            if check && self.session.project.is_none() {
                self.show_tab(Tab::Problems);
                self.set_status("Graph checked. Open a Cargo project for workspace checks.".into());
                return Ok(());
            }
            if self.session.document.is_some() && self.session.graph_needs_save() {
                self.save()?;
            }
            let debug_root = self.debugger_root();
            let running_test = self
                .session
                .active_cargo_configuration
                .as_ref()
                .is_some_and(|configuration| configuration.action == project::CargoAction::Test)
                && !force_debug;
            if force_debug {
                let project = self.session.project.as_ref().context("Open a Cargo project to debug")?;
                let (p, t) = self.session.target.context("Select a target to debug")?;
                let package = &project.packages[p];
                let config = self.session.active_cargo_configuration.as_ref().filter(|c|
                    c.manifest == project.workspace_root.join("Cargo.toml")
                    && project.target_index(&c.package_id, &c.target_name, &c.target_kind) == Some((p, t)));
                package.debug_launch(&package.targets[t], config)?;
            }
            let debug_candidates: Vec<_> = self
                .session.execution_preferences.breakpoints
                .all()
                .iter()
                .filter(|breakpoint| {
                    !check
                        && !ignore_debug_settings
                        && !running_test
                        && breakpoint.enabled
                        && (breakpoint.graph_target.is_some()
                            || breakpoint.unbound_reason.is_none())
                        && debug_root.as_ref().map_or_else(
                            || breakpoint.path == self.source_identity(),
                            |root| breakpoint.path.starts_with(root),
                        )
                })
                .cloned()
                .collect();
            let graph_watch_candidates: Vec<_> = self
                .session.execution_preferences.graph_watches
                .iter()
                .filter(|watch| {
                    !check
                        && !ignore_debug_settings
                        && !running_test
                        && debug_root.as_ref().map_or_else(
                            || watch.path == self.source_identity(),
                            |root| watch.path.starts_with(root),
                        )
                })
                .cloned()
                .collect();
            let expression_watch_candidates: Vec<_> =
                if check || ignore_debug_settings || running_test {
                    Vec::new()
                } else {
                    self.session.execution_preferences.expression_watches.clone()
                };
            let needs_debug = force_debug
                || (!ignore_debug_settings
                    && (!debug_candidates.is_empty()
                        || !graph_watch_candidates.is_empty()
                        || !expression_watch_candidates.is_empty()));
            ensure!(
                !needs_debug || self.session.project.is_some(),
                "Source breakpoints and pin watches require an open Cargo project"
            );
            let debug_adapter = self.session.execution_preferences.dap_adapter.clone();
            let trace_map = (trace || needs_debug)
                .then(|| self.trace_map())
                .transpose()?;
            let mut debug_breakpoints = Vec::new();
            let mut debug_watches = Vec::new();
            if let Some(trace_map) = trace_map.as_ref() {
                debug_breakpoints = self.session.execution_preferences.resolve_breakpoints(
                    self.services.documents, trace_map, &debug_candidates, true,
                );
                debug_watches.extend(self.pin_debug_watches(trace_map, &graph_watch_candidates));
                debug_watches.extend(expression_watch_candidates.iter().map(
                    blueprint_application::execution::preferences::ExpressionWatch::as_debug_watch
                ));
                if !debug_candidates.is_empty() {
                    self.save_settings()?;
                }
            }
            let debugging = force_debug
                || (!ignore_debug_settings
                    && (!debug_breakpoints.is_empty() || !debug_watches.is_empty()));
            if debugging {
                blueprint_application::execution::clear_debug_object_registry(
                    &mut self.session.trace_debug_objects,
                    &mut self.session.trace_debug_object_keys,
                    &mut self.trace_debug_object_filter,
                );
            }
            ensure!(
                debug_candidates.is_empty() || !debug_breakpoints.is_empty(),
                "None of the enabled breakpoints maps to executable source"
            );
            // Guarantee the analyzer reflects the saved state before Run/Check,
            // so subsequent analysis is not stale relative to what Cargo builds.
            if let Some(doc) = &self.session.document {
                let _ = self
                    .session
                    .analyzer
                    .sync(&doc.path, &doc.source, doc.revision().value());
            }
            let adapter = if !check && debugging && self.session.project.is_some() {
                let adapter = match debug_adapter.clone().or(self.services.runner.adapter()) {
                    Some(adapter) => adapter,
                    None => {
                        self.set_status(format!(
                            "Downloading DAP adapter… {}",
                            self.services.runner.adapter_hint()
                        ));
                        let runner = self.services.runner;
                        let identity = |editor: &Editor| (
                            editor.session.project.as_ref().map(|p| p.workspace_root.clone()),
                            editor.session.target,
                            editor.session.active_cargo_configuration.clone(),
                            editor.session.document.as_ref().map(|d| (d.identity.clone(), d.revision())),
                            editor.session.execution_preferences.dap_adapter.clone(),
                        );
                        let origin = identity(self);
                        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                        let flag = cancel.clone();
                        let (tx, rx) = std::sync::mpsc::channel();
                        std::thread::Builder::new().name("install-codelldb".into()).spawn(move || {
                            let _ = tx.send(runner.install_adapter(&flag));
                        })?;
                        self.adapter_install = Some(cancel.clone());
                        cx.spawn(async move |editor, cx| {
                            let installed = loop {
                                if cancel.load(std::sync::atomic::Ordering::Relaxed) { return; }
                                match rx.try_recv() {
                                    Ok(result) => break result,
                                    Err(TryRecvError::Disconnected) => break Err(anyhow::anyhow!("Installer exited")),
                                    Err(TryRecvError::Empty) => cx.background_executor()
                                        .timer(std::time::Duration::from_millis(100)).await,
                                }
                            };
                            let _ = editor.update(cx, |editor, cx| {
                                editor.adapter_install = None;
                                match installed {
                                    Ok(_) if editor.session.job.is_none() && identity(editor) == origin
                                        && !editor.session.has_pending_edit() && !editor.session.graph_needs_save() => {
                                        editor.execute_debug(cx);
                                    }
                                    Ok(_) => editor.set_status("CodeLLDB installed. Project changed. Press Debug to start.".into()),
                                    Err(error) => editor.set_status(format!(
                                        "CodeLLDB installation failed: {error:#}. Choose a local adapter in Debugger or retry."
                                    )),
                                }
                                cx.notify();
                            });
                        }).detach();
                        return Ok(());
                    }
                };
                ensure!(
                    self.services.documents.is_file(&adapter),
                    "DAP adapter does not exist: {}",
                    adapter.display()
                );
                for breakpoint in &debug_breakpoints {
                    self.session.execution_preferences.breakpoints
                        .set_adapter_location(breakpoint.id, None, None);
                }
                Some(adapter)
            } else {
                None
            };
            let job = self.session.start_job(
                self.services.runner,
                check,
                trace_map,
                adapter,
                debug_breakpoints,
                debug_watches,
            )?;
            self.session.attach_execution(job, check && self.session.project.is_some());
            self.problem = Default::default();
            self.refresh_node_issues();
            self.console.clear();
            self.console_panel.start(check, trace, debugging);
            self.session.test_failures.clear();
            self.show_tab(if trace || debugging {
                Tab::Trace
            } else {
                Tab::Console
            });

            blueprint_application::execution::clear_debug_object_registry(
                &mut self.session.trace_debug_objects,
                &mut self.session.trace_debug_object_keys,
                &mut self.trace_debug_object_filter,
            );
            self.trace_selection_sequence = None;

            self.debug_hover_watch = None;
            self.session.debug_stop_history.clear();
            self.recorded_frame_selection = None;
            self.debug_pane = if trace && !debugging {
                super::trace_view::DebugPane::ExecutionTrace
            } else {
                Default::default()
            };
            self.history_scroll.reset();
            self.call_stack_scroll.set_offset(Default::default());
            self.execution_trace_scroll.set_offset(Default::default());
            self.data_flow_trace_scroll.set_offset(Default::default());
            self.data_flow_scroll.set_offset(Default::default());
            self.selected_debug_stop_sequence = None;
            self.explicit_debug_overlay_stop = None;
            self.trace_paused_events.clear();
            self.trace_view_paused = false;
            self.trace_instance_filter = None;
            self.trace_task_filter = None;
            self.trace_await_resumes_only = false;
            self.trace_workbench = Default::default();
            self.trace_history_full_noted = false;
            self.status = if check {
                "Checking workspace…"
            } else if trace {
                "Building traced program…"
            } else if debugging {
                "Building debug target…"
            } else {
                "Running Cargo…"
            }
            .into();
            self.watch_jobs(cx);
            Ok(())
        })();
        if check && self.session.project.is_some() && result.is_err() {
            self.session.checks.cargo = super::checks::Phase::Failed;
        }
        self.report(result);
        if !self.session.preflight.is_empty()
            || !self
                .session.graph()
                .http_issues(&self.session.handlers)
                .is_empty()
        {
            self.show_tab(Tab::Problems);
        }
    }
    fn receive_trace_event(&mut self, event: project::tracing::TraceEvent) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let TraceUpdate::Recorded { expired } = self.session.record_execution_trace(event.clone(), now) else {
            self.console.push_str("Trace event ignored: build identity does not match the active source map.\n");
            return true;
        };
        if let project::tracing::TraceEventKind::Gap {
            first_sequence,
            last_sequence,
            dropped,
        } = &event.kind
        {
            self.console.push_str(&format!(
                "Trace gap · dropped {dropped} events (sequence {first_sequence}–{last_sequence}).\n"
            ));
        }
        let previous_instance = self.trace_debug_object_filter;
        blueprint_application::execution::update_debug_object_registry(
            &mut self.session.trace_debug_objects,
            &mut self.session.trace_debug_object_keys,
            &mut self.trace_debug_object_filter,
            &event,
        );
        if previous_instance.is_some() && self.trace_debug_object_filter.is_none() {
            // Release the runtime breakpoint filter together with the UI selection.
            self.select_debug_object(None);
        }
        if expired.is_some() && !self.trace_history_full_noted {
            self.console.push_str(
                "Trace history buffer is full · older events are being discarded (512-event limit).\n",
            );
            self.trace_history_full_noted = true;
        }
        if let Some(expired) = expired
            && !self.trace_view_paused
            && self.trace_selection_sequence == Some(expired)
        {
            self.trace_selection_sequence = None;
            self.status = "Selected event expired from Trace history".into();
        }
        true
    }

    fn clear_live_debug_view(&mut self) {
        self.debug_hover_watch = None;
        blueprint_application::execution::clear_debug_object_registry(
            &mut self.session.trace_debug_objects,
            &mut self.session.trace_debug_object_keys,
            &mut self.trace_debug_object_filter,
        );
    }

    fn clear_execution_view(&mut self) {
        self.clear_live_debug_view();
        self.session.debug_stop_history.clear();
        self.selected_debug_stop_sequence = None;
        self.explicit_debug_overlay_stop = None;
        self.recorded_frame_selection = None;
        self.trace_selection_sequence = None;
        self.trace_paused_events.clear();
        self.trace_view_paused = false;
        self.trace_instance_filter = None;
        self.trace_task_filter = None;
        self.trace_workbench = Default::default();
        self.trace_await_resumes_only = false;
    }

    pub(super) fn poll_jobs(&mut self, cx: &mut Context<Self>) -> bool {
        let mut dirty = self.extract.poll()
            | self.find.poll()
            | self.poll_actions()
            | self.poll_libraries()
            | self.poll_file_actions(cx)
            | self.poll_analyzer()
            | self.poll_pin_analysis();
        if let Some(received) = self.standard_loader.as_ref().map(|rx| rx.try_recv()) {
            match received {
                Ok(result) => {
                    self.standard_loader = None;
                    match result {
                        Ok(std) => {
                            self.session.standard = Some(std);
                            self.refresh_calls();
                        }
                        Err(error) => self.status = format!("Rust catalog: {error:#}"),
                    };
                    dirty = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.standard_loader = None,
            }
        }
        while let Some(batch) = self.session.poll_execution() {
            if batch.invalidated {
                self.clear_execution_view();
                dirty = true;
            }
            for event in batch.trace {
                dirty |= self.receive_trace_event(event);
            }
            match batch.event {
                ExecutionEvent::Idle => break,
                ExecutionEvent::Discarded => continue,
                ExecutionEvent::Output(text) => {
                    self.console_panel.output(self.console.len(), &text);
                    self.console.push_str(&text);
                }
                ExecutionEvent::ProblemsChanged => {
                    self.console_panel.diagnostic(&self.session.problems);
                    self.refresh_node_issues();
                }
                ExecutionEvent::BreakpointResolution { id, line, message } => {
                    self.session.execution_preferences.breakpoints.set_adapter_location(id, line, message);
                }
                ExecutionEvent::Snapshot(Some(snapshot)) => {
                    // Evaluations and lazy variable loads refresh the same stop. They
                    // must not reset the camera, selection or the active pin hover.
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis();
                    let blueprint_application::execution::StopChange { focus_changed, history_added, .. } =
                        self.session.apply_debug_snapshot(snapshot.clone(), now);
                    if history_added {
                        self.trace_selection_sequence = None;
                        self.selected_debug_stop_sequence = Some(snapshot.stop_sequence);
                        self.explicit_debug_overlay_stop = None;
                    }
                    if focus_changed && let Some((function_id, node_id)) = &snapshot.executed_node {
                        if let Err(error) = self.focus_debug_node(function_id, *node_id)
                            && !self.session.trace_map_stale {
                                self.status = format!("Debugger graph · {error:#}");
                            }
                    } else if focus_changed
                        && snapshot.executed_node.is_none()
                        && let Some(frame) = snapshot
                            .frames
                            .iter()
                            .find(|frame| frame.id == snapshot.selected_frame_id)
                        && let (Some(path), Some(line)) = (&frame.source, frame.line)
                    {
                        self.navigate_to_debug_frame(path, line);
                    }
                    self.update_debug_hover_watch(self.canvas_state.hovered_pin);
                }
                ExecutionEvent::Snapshot(None) => {
                    if self.session.debug_snapshot.as_ref().is_some_and(|stop| {
                        self.selected_debug_stop_sequence == Some(stop.stop_sequence)
                            && self.explicit_debug_overlay_stop != Some(stop.stop_sequence)
                    }) {
                        self.selected_debug_stop_sequence = None;
                    }
                    self.session.clear_debug_stop();
                    self.debug_hover_watch = None;
                }
                ExecutionEvent::Finished { outcome, current } => {
                    self.clear_live_debug_view();
                    if current && outcome.starts_with("Tests failed") {
                        self.session.record_failed_tests(self.services.documents, &self.console);
                    }
                    if current && !self.session.trace_events.is_empty() {
                        self.trace_workbench.outcome = Some(outcome.clone());
                    }
                    self.console.push_str(&format!("\n{outcome}\n"));
                    self.console_panel.finish(self.console.len(), &outcome, current);
                    if current {
                        self.status = outcome;
                        if !self.session.test_failures.is_empty() {
                            self.show_tab(Tab::Problems);
                        }
                    } else {
                        self.clear_execution_view();
                        self.console.push_str("Stale result: source changed during the job.\n");
                    }
                }
                ExecutionEvent::Disconnected { current, debugging } => {
                    self.console_panel.finish(self.console.len(), "Cargo worker stopped", current);
                    if current && debugging {
                        self.clear_live_debug_view();
                    } else {
                        self.clear_execution_view();
                    }
                    if current {
                        self.status = "Cargo worker stopped".into();
                    }
                }
            }
            dirty = true;
        }
        dirty
    }
    pub(super) fn finish_form(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let form = self.form.context("No command selected")?;
        let name = self.field.read(cx).value().trim().to_owned();
        if form == Form::Extract {
            if !self.extract.busy() {
                self.extract = Default::default();
                if let Err(error) = self.begin_extraction(&name, cx) {
                    self.extract.error = Some(format!("{error:#}"));
                }
            }
            return Ok(());
        }
        if form == Form::InstantiateVisualMacro {
            let (definition, position, key) = self
                .pending_visual_macro
                .clone()
                .context("No visual macro is waiting to expand")?;
            let arguments =
                super::visual_macros::parse_type_arguments(&definition.type_parameters, &name)?;
            self.expand_visual_macro(definition, position, &arguments)?;
            self.settings.note_action(key);
            if let Err(error) = self.save_action_preferences() {
                self.report(Err(error));
            }
            self.pending_visual_macro = None;
            self.form = None;
            return Ok(());
        }
        if form == Form::GenerateTest {
            let (path, function_index, function_name) = self
                .test_target
                .clone()
                .context("The selected test target is no longer available")?;
            ensure!(
                self.session
                    .document
                    .as_ref()
                    .is_some_and(|document| document.path == path),
                "The source file changed while the test form was open"
            );
            let source = self.session.live_source()?;
            let template = project::test_generation::template(&source, function_index)?;
            ensure!(
                template.function_name == function_name,
                "The selected function changed while the test form was open"
            );
            let arguments = self
                .test_arguments
                .iter()
                .map(|argument| argument.field.read(cx).value().trim().to_owned())
                .collect::<Vec<_>>();
            let expected = self
                .test_expected
                .as_ref()
                .map(|field| field.read(cx).value().trim().to_owned());
            let updated = project::test_generation::insert_test(
                &source,
                function_index,
                &name,
                &arguments,
                expected.as_deref(),
            )?;
            let store = self.services.documents;
            self.write_outline_source(updated, |doc, source| doc.save_source_with(store, source))?;
            self.form = None;
            return Ok(());
        }
        if form == Form::CargoConfiguration {
            self.save_cargo_configuration(&name, cx)?;
            self.form = None;
            return Ok(());
        }
        ensure!(!name.is_empty(), "Enter a name");
        if form == Form::VisualMacro {
            let type_parameters = self.macro_type_parameters.read(cx).value().to_owned();
            self.save_visual_macro(&name, &type_parameters)?;
            self.form = None;
            return Ok(());
        }
        if form == Form::Find {
            let path = self
                .session
                .files
                .iter()
                .find(|p| {
                    p.to_string_lossy()
                        .to_lowercase()
                        .contains(&name.to_lowercase())
                })
                .context("No matching file")?
                .clone();
            self.open_source(&path, None)?;
        } else {
            if self.session.graph_needs_save() {
                self.save()?
            }
            let doc = self
                .session
                .document
                .as_mut()
                .context("Open a project first")?;
            match form {
                Form::Handler(body) => {
                    let stem = name.strip_suffix(".rs").unwrap_or(&name);
                    syn::parse_str::<syn::Ident>(stem).context("Enter a Rust module name")?;
                    let (p, t) = self.session.target.context("Select a Cargo target")?;
                    let target_root = self
                        .session
                        .project
                        .as_ref()
                        .context("No project")?
                        .packages[p]
                        .targets[t]
                        .src_path
                        .clone();
                    let mut root_doc;
                    let parent = if doc.path != self.services.documents.canonicalize(&target_root)? {
                        root_doc = Document::open_with(self.services.documents, &target_root)?;
                        &mut root_doc
                    } else {
                        doc
                    };
                    let path = parent.path.with_file_name(format!("{stem}.rs"));
                    let opened = symbols::create_module(self.services.documents, parent, &path, Some(body))?;
                    self.install_document(opened, None)?;
                }
                _ => bail!("Unsupported command"),
            }
        }
        self.form = None;
        Ok(())
    }
}

#[cfg(test)]
mod entrypoint_tests {
    use super::*;

    #[test]
    fn only_top_level_main_in_runnable_target_file_is_entrypoint() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let target_path = directory.path().join("main.rs");
        let other_path = directory.path().join("other.rs");
        std::fs::write(&target_path, "fn main() {}\nfn helper() { fn main() {} }\n")?;
        std::fs::write(&other_path, "fn main() {}\n")?;
        let source = std::fs::read_to_string(&target_path)?;
        let functions = project::reverse::Functions::parse(&source)?;

        assert_eq!(
            entrypoint_index_for(&blueprint_infrastructure::storage::Disk, &target_path, &target_path, true, &source, &functions),
            Some(0)
        );
        assert_eq!(
            entrypoint_index_for(&blueprint_infrastructure::storage::Disk, &target_path, &other_path, true, &source, &functions),
            None
        );
        assert_eq!(
            entrypoint_index_for(&blueprint_infrastructure::storage::Disk, &target_path, &target_path, false, &source, &functions),
            None
        );
        Ok(())
    }

    #[test]
    fn nested_main_is_not_an_entrypoint() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let target_path = directory.path().join("main.rs");
        let source = "fn outer() { fn main() {} }\n";
        std::fs::write(&target_path, source)?;
        let functions = project::reverse::Functions::parse(source)?;

        assert_eq!(
            entrypoint_index_for(&blueprint_infrastructure::storage::Disk, &target_path, &target_path, true, source, &functions),
            None
        );
        Ok(())
    }
}

#[cfg(test)]
mod trace_map_tests {
    use super::*;

    const MATCH_SOURCE: &str = r#"fn main() {
    let mut total = 0;
    for item in 0..3 {
        match item {
            0 => { total += 10; }
            1 => { total += 20; }
            _ => { total += 30; }
        }
    }
    println!("{total}");
}
"#;

    #[test]
    #[cfg(windows)]
    #[ignore = "requires the native GPUI renderer, DAP adapter and trace wrapper"]
    fn live_match_breakpoint_steps_and_retains_history() -> Result<()> {
        run_match_debugger(false)
    }

    #[test]
    #[ignore = "interactive GPUI debugger preview with CodeLLDB, close the window to finish"]
    fn interactive_match_debugger() -> Result<()> {
        run_match_debugger(true)
    }

    fn run_match_debugger(interactive: bool) -> Result<()> {
        use gpui::{AnyWindowHandle, Bounds, WindowBounds, WindowOptions, point, px, size};
        use std::time::{Duration, Instant};
        let adapter = PathBuf::from(
            std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER").context("missing DAP adapter")?,
        );
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        std::fs::create_dir(root.join("src"))?;
        let path = root.join("src/main.rs");
        let manifest = root.join("Cargo.toml");
        let code = MATCH_SOURCE.replacen("fn main()", "fn work()", 1)
            + r#"
fn main() {
    work();
    let previous = twice(5); let doubled = twice(21);
    println!("{doubled}");
}
fn twice(input: i32) -> i32 {
    let result = input + input;
    result
}
"#;
        let inspect_offset =
            interactive && std::env::var_os("RUST_BLUEPRINT_TEST_PIN_OFFSET").is_some();
        let code = if inspect_offset {
            code.replace(
                "let mut total = 0;",
                "let mut total = 0; let y = 15usize; let width = 20usize; let x = 5usize;",
            )
            .replace(
                "total += 20;",
                "inspect_offset(y * width + x); total += 20;",
            ) + "\nfn inspect_offset(index: usize) { std::hint::black_box(index); }\n"
        } else {
            code
        };
        let inspect_fields =
            interactive && std::env::var_os("RUST_BLUEPRINT_TEST_PIN_FIELDS").is_some();
        let slow_flow = interactive && std::env::var_os("RUST_BLUEPRINT_TEST_SLOW_FLOW").is_some();
        let code = if slow_flow {
            code.replace(
                "total += 20;",
                "total += 20; std::thread::sleep(std::time::Duration::from_secs(90));",
            )
        } else {
            code
        };
        let code = if inspect_fields {
            code.replace(
                "let mut total = 0;",
                "let mut total = 0; let details = ((10, 20), [1, 2, 3, 4]);",
            )
            .replace("total += 20;", "inspect(details); total += 20;")
                + "\nfn inspect(pair: ((i32, i32), [i32; 4])) { std::hint::black_box(pair); }\n"
        } else {
            code
        };
        std::fs::write(&path, &code)?;
        std::fs::write(
            &manifest,
            "[package]\nname='flow-check'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        )?;
        let project = CargoProject::open(&manifest)?;
        let target = project
            .preferred_target(&manifest)
            .context("missing target")?;
        let document = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        let map = project_trace_map(&blueprint_infrastructure::storage::Disk, &project, Some(&document))?;
        let function = map
            .functions
            .iter()
            .find(|f| f.name == "work")
            .context("work")?;
        // The identifier also belongs to the data getter. Target the assignment operator.
        let marker = if inspect_offset {
            "inspect_offset(y"
        } else if inspect_fields {
            "inspect(details)"
        } else {
            "+= 20"
        };
        let offset = code.find(marker).context("second arm")?;
        let node = function
            .nodes
            .iter()
            .filter(|n| n.source_range.contains(&offset))
            .min_by_key(|n| n.source_range.len())
            .context("assignment node")?
            .id;
        let identity = (function.id.clone(), node);
        let caller_id = map
            .functions
            .iter()
            .find(|f| f.name == "main")
            .context("main")?
            .id
            .clone();
        let expected_nodes = ["+= 20", "for item", "match item", "+= 30"].into_iter().map(|text| {
            let offset = code.find(text).context("Missing breakpoint text")?;
            function
                .nodes
                .iter()
                .filter(|n| n.source_range.contains(&offset))
                .min_by_key(|n| n.source_range.len())
                .map(|node| node.id).context("Missing expected breakpoint node")
        }).collect::<Result<Vec<_>>>()?;
        let bp = project::DebugBreakpoint {
            id: 1,
            path: document.identity.clone(),
            line: 5,
            trace_node: Some(identity.clone()),
            ..Default::default()
        };
        let package = &project.packages[target.0];
        let binary = &package.targets[target.1];
        let (command, program) = package.debug_launch(binary, None)?;
        let job = blueprint_infrastructure::services().runner.start(
            blueprint_application::ports::Launch::Debug {
                command,
                root: root.to_owned(),
                target: program,
                adapter,
                breakpoints: vec![bp],
                map,
            },
        )?;
        let initial_watches = vec![
            project::DebugWatch {
                inline_offset: None,
                id: 42,
                name: "total".into(),
                expression: "total".into(),
                function_id: Some(identity.0.clone()),
            },
            project::DebugWatch {
                inline_offset: None,
                id: 43,
                name: "doubled".into(),
                expression: "doubled".into(),
                function_id: Some(caller_id),
            },
        ];
        let setup = move |editor: &mut Editor, cx: &mut Context<Editor>| -> Result<()> {
            editor.welcome = false;
            editor.settings = Default::default();
            editor.settings.left = true;
            editor.settings.right = true;
            editor.settings.bottom_height = 300.;
            editor.session.execution_preferences.breakpoints.toggle_graph(
                &document.identity,
                breakpoints::GraphTarget {
                    function_name: "work".into(),
                    occurrence: 0,
                    node,
                },
            );
            editor
                .session.execution_preferences.expression_watches
                .push(breakpoints::ExpressionWatch {
                    id: 42,
                    expression: "total".into(),
                });
            editor.session.project = Some(project);
            editor.session.target = Some(target);
            editor
                .session.execution_preferences.expression_watches
                .push(breakpoints::ExpressionWatch {
                    id: 43,
                    expression: "doubled".into(),
                });
            ensure!(
                editor.session.execution_preferences.breakpoints.all()[0]
                    .path
                    .starts_with(editor.debugger_root().context("debug root")?),
                "graph breakpoint excluded from the project"
            );
            editor.install_document(document, Some(0))?;
            editor.show_tab(Tab::Trace);
            editor.session.checks.start(false);
            editor.session.trace_map = job.trace_map.clone();
            editor.session.trace_map_stale = false;
            if inspect_offset && std::env::var_os("RUST_BLUEPRINT_TEST_OFFSET_WATCH").is_some() {
                let input = crate::graph::Pin { node, slot: 1 };
                let output = editor
                    .session.graph()
                    .links
                    .iter()
                    .find(|link| link.to == input)
                    .context("missing index wire")?
                    .from;
                for (id, pin, is_output) in [(44, input, false), (45, output, true)] {
                    let source = &editor.session.graph().nodes[&pin.node];
                    let label = source.pin(pin.slot, is_output).context("index pin")?.0;
                    editor.session.execution_preferences.graph_watches.push(breakpoints::GraphWatch {
                        id,
                        path: editor.source_identity(),
                        target: breakpoints::GraphTarget {
                            function_name: "work".into(),
                            occurrence: 0,
                            node: pin.node,
                        },
                        slot: pin.slot,
                        output: is_output,
                        trace_node: None,
                        trace_only: false,
                        type_name: None,
                        name: format!("{} · {label}", source.display_name()),
                        expression: crate::compiler::debug_pin_expression(
                            editor.session.graph(),
                            output,
                        )?
                        .context("index source")?,
                    });
                }
                editor.session.execution_preferences.next_watch_id = 46;
                let watches = editor.pin_debug_watches(
                    editor.session.trace_map.as_ref().context("map")?,
                    &editor.session.execution_preferences.graph_watches,
                );
                ensure!(
                    watches.len() == 2 && watches.iter().all(|w| w.inline_offset.is_some()),
                    "missing offset previews"
                );
                let mut combined = initial_watches;
                combined.extend(watches);
                job.debug_command(project::DebugCommand::ReplaceWatches(combined))?;
            } else {
                job.debug_command(project::DebugCommand::ReplaceWatches(initial_watches))?;
            }
            editor.session.attach_execution(job, false);
            cx.notify();
            Ok(())
        };
        if interactive {
            let width = std::env::var("RUST_BLUEPRINT_TEST_DEBUG_WIDTH")
                .ok()
                .and_then(|value| value.parse::<u16>().ok())
                .unwrap_or(1200);
            gpui_platform::application().run(move |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                picker::init(cx);
                cx.open_window(
                    WindowOptions {
                        titlebar: Some(TitlebarOptions {
                            title: Some("Rust Blueprint · Match debugger".into()),
                            ..Default::default()
                        }),
                        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                            None,
                            size(px(f32::from(width)), px(860.)),
                            cx,
                        ))),
                        ..Default::default()
                    },
                    |w, cx| {
                        cx.new(|cx| {
                            let mut editor = Editor::new(w, cx);
                            if let Err(error) = setup(&mut editor, cx) { panic!("Debugger setup failed: {error:#}"); }
                            if std::env::var_os("RUST_BLUEPRINT_TEST_CALL_STACK").is_some() {
                                editor.debug_pane =
                                    crate::gpui_editor::trace_view::DebugPane::CallStack;
                            }
                            editor.watch_jobs(cx);
                            editor
                        })
                    },
                )
                .detach_and_log_err(cx);
                cx.on_window_closed(|cx, _| {
                    if cx.windows().is_empty() {
                        cx.quit();
                    }
                })
                .detach();
                cx.activate(true);
            });
            return Ok(());
        }
        let drawer_width = std::env::var("RUST_BLUEPRINT_TEST_DEBUG_WIDTH")
            .ok().and_then(|s| s.parse::<u16>().ok()).filter(|w| *w >= 1160);
        run_window_test(
            move |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                picker::init(cx);
                cx.open_window(
                    WindowOptions {
                        // A hidden Windows viewport has no measurable client area.
                        show: drawer_width.is_some(),
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(f32::from(drawer_width.unwrap_or(1000))), px(800.)),
                        ))),
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| {
                        let mut services = blueprint_infrastructure::services();
                        services.settings = Box::leak(Box::<crate::gpui_editor::graphite_tests::TestSettings>::default());
                        Editor::with_services(w, cx, services)
                    }),
                )
            },
            move |cx, handle| {
                let window = AnyWindowHandle::from(handle);
                let focus = handle.update(cx, |editor, _, cx| {
                    setup(editor, cx)?;
                    Ok::<_, anyhow::Error>(editor.focus.clone())
                })??;
                window.update(cx, |_, w, cx| {
                    w.focus(&focus, cx);
                    w.draw(cx).clear(cx);
                })?;
                let deadline = Instant::now() + Duration::from_secs(60);
                let mut stops = 0;
                let mut last = 0;
                let mut pending_hover_pan = None;
                let mut inspect_caller = None;
                let mut returning = false;
                loop {
                    ensure!(
                        Instant::now() < deadline,
                        "DAP timed out after {stops} stops"
                    );
                    let mut key = None;
                    let done = handle.update(cx, |editor, _, cx| -> Result<bool> {
                        if editor.poll_jobs(cx) {
                            cx.notify();
                        }
                        if editor.session.job.is_none() {
                            ensure!(
                                editor
                                    .console
                                    .matches("Paused by DAP · breakpoint ·")
                                    .count()
                                    == 1
                                    && editor.console.matches("Paused by DAP · step ·").count()
                                        + 1 == stops,
                                "stop reasons in console diverged from history: {}",
                                editor.console
                            );
                            ensure!(
                                stops == expected_nodes.len() + 4
                                    && editor.session.debug_stop_history.len() == stops,
                                "unexpected history after {stops} stops: {}",
                                editor.console
                            );
                            for (entry, expected) in editor
                                .session.debug_stop_history
                                .iter()
                                .zip(["10", "30", "30", "30"])
                            {
                                ensure!(
                                    entry.snapshot.watches.iter().all(|w| w.id != u64::MAX),
                                    "hover leaked into history"
                                );
                                ensure!(entry.recorded_pin_value(&entry.snapshot, "total").is_some_and(|pin| pin.value == expected),
                                    "missing recorded pin value {expected}");
                                ensure!(
                                    entry
                                        .snapshot
                                        .watches
                                        .iter()
                                        .any(|w| w.id == 42 && w.value == expected),
                                    "lost historical value {expected}"
                                );
                            }
                            for (index, expected) in [(0, "10"), (1, "30")] {
                                let saved = editor.session.debug_stop_history[index].snapshot.clone();
                                let frame = saved.frames.iter().find(|f| f.id == saved.selected_frame_id)
                                    .context("missing recorded frame")?;
                                editor.navigate_recorded_frame(saved.stop_sequence, saved.thread_id, frame);
                                let pin = editor.session.graph().links.iter().filter(|link| link.to.node == node)
                                    .map(|link| link.from).find(|pin|
                                        crate::compiler::debug_pin_expression(editor.session.graph(), *pin)
                                            .ok().flatten().as_deref() == Some("total"))
                                    .with_context(|| format!("missing recorded total pin: stop {index} function {} selected {:?} status {} target {node:?} frame {frame:?}", editor.session.function, editor.selected, editor.status))?;
                                let hint = editor.graph_pin_debug_value(pin, true)
                                    .context("missing historical pin preview")?;
                                ensure!(hint.starts_with(&format!("Stop #{} · ", saved.stop_sequence))
                                    && hint.contains(&format!("= {expected} ·")), "wrong recorded hover {hint}");
                            }
                            let first = editor.session.debug_stop_history[0].snapshot.clone();
                            let caller = first.frames.iter().find(|frame| frame.name.contains("::main("))
                                .context("recorded caller missing")?;
                            editor.navigate_recorded_frame(first.stop_sequence, first.thread_id, caller);
                            let saved = editor.recorded_values(&editor.session.debug_stop_history[0])
                                .context("inspected caller was not retained")?;
                            ensure!(saved.selected_frame_id == caller.id
                                && !saved.locals.iter().any(|v| v.name == "doubled")
                                && saved.watches.iter().any(|w| w.id == 43 && w.value.is_empty()
                                    && w.error.as_deref().is_some_and(|e| e.contains("initialized"))),
                                "recorded caller values disagree with the live inspection");
                            ensure!(editor.session.function == 1
                                && editor.recorded_frame_selection == Some((first.stop_sequence, first.thread_id, caller.id))
                                && editor.session.debug_stop_history[0].snapshot == first,
                                "recorded navigation changed the original stop or lost the caller");
                            let breakpoint = editor.session.execution_preferences.breakpoints.all()[0].id;
                            let point = &editor.session.execution_preferences.breakpoints.all()[0];
                            editor.session.execution_preferences.graph_watches.push(breakpoints::GraphWatch {
                                id: 45, path: point.path.clone(), target: point.graph_target.clone().ok_or_else(|| anyhow::anyhow!("Missing debug target"))?,
                                slot: 1, output: false, trace_node: None, trace_only: false,
                                type_name: None, name: "Value".into(), expression: "item".into(),
                            });
                            editor.navigate_to_graph_watch(45)?;
                            ensure!(editor.session.function == 0 && editor.selected == Some(node)
                                && editor.canvas_state.focused_watch == Some(45)
                                && editor.status.contains("input"), "watch navigation missed the input");
                            editor.edit_breakpoint(breakpoint, cx);
                            ensure!(editor.tab == Tab::Trace
                                && editor.debug_pane == crate::gpui_editor::trace_view::DebugPane::Breakpoints
                                && editor.breakpoint_edit.as_ref().is_some_and(|draft| draft.id == breakpoint),
                                "editing a breakpoint did not reveal its form");
                            editor.pan = [-9000., -9000.];
                            editor.navigate_to_breakpoint(breakpoint);
                            ensure!(editor.session.function == 0 && editor.selected == Some(node)
                                && editor.pan != [-9000., -9000.],
                                "Go to Breakpoint failed to frame the original node: {}", editor.status);
                            return Ok(true);
                        }
                        let Some(stop) = editor.session
                            .debug_snapshot
                            .as_ref()
                            .filter(|s| s.stop_sequence > last)
                        else {
                            return Ok(false);
                        };
                        let expected_reason = if stops == 0 { "breakpoint" } else { "step" };
                        if stops >= expected_nodes.len() {
                            let (function_index, line_text, next_key) = match stops - expected_nodes.len() {
                                0 => (1, "let previous", "f10"),
                                1 => (1, "let doubled", "f11"),
                                2 => (2, "let result", "shift-f11"),
                                3 => (1, "println!(\"{doubled}", "f5"),
                                _ => anyhow::bail!("unexpected stop after F5"),
                            };
                            let (function_id, selected) = stop.executed_node.as_ref().context("missing graph location")?;
                            let offset = code.find(line_text).context("fixture location")?;
                            let map = editor.session.trace_map.as_ref().context("lost map")?;
                            ensure!(stop.reason == "step" && editor.session.function == function_index
                                && editor.selected == Some(*selected)
                                && map.node(function_id, *selected).any(|node| node.source_range.contains(&offset)),
                                "step {stops} expected {line_text}, got {function_id} {selected:?} {:?}, reason {}, locals {:?}",
                                map.node(function_id, *selected).map(|n| &code[n.source_range.clone()]).collect::<Vec<_>>(), stop.reason, stop.locals);
                            if function_index == 2 {
                                ensure!(stop.locals.iter().any(|v| v.name == "input" && v.value == "21"), "missing argument");
                                ensure!(!stop.locals.iter().any(|v| v.name == "result"), "result visible before initialization");
                            } else if next_key == "f11" {
                                ensure!(stop.locals.iter().any(|v| v.name == "previous" && v.value == "10"),
                                    "missing earlier result on the same line: {:?}", stop.locals);
                                ensure!(!stop.locals.iter().any(|v| v.name == "doubled"), "doubled visible before call");
                                ensure!(stop.watches.iter().any(|w| w.id == 43 && w.value.is_empty()
                                    && w.error.as_deref().is_some_and(|e| e.contains("initialized"))),
                                    "watch exposed an uninitialized result: {:?}", stop.watches);
                            } else if next_key == "f5" {
                                ensure!(stop.locals.iter().any(|v| v.name == "doubled" && v.value == "42"), "missing result");
                                ensure!(stop.watches.iter().any(|w| w.id == 43 && w.value == "42" && w.error.is_none()), "missing result watch");
                            }
                            last = stop.stop_sequence;
                            stops += 1;
                            key = Some(next_key);
                            return Ok(false);
                        }
                        if stops == 0 {
                            let Some((origin, caller)) = inspect_caller else {
                                let caller = stop.frames.iter()
                                    .find(|frame| frame.name.contains("::main("))
                                    .context("missing caller frame")?.id;
                                inspect_caller = Some((stop.selected_frame_id, caller));
                                editor.send_debug_command(project::DebugCommand::SelectFrame(caller));
                                return Ok(false);
                            };
                            if !returning {
                                if stop.selected_frame_id != caller {
                                    return Ok(false);
                                }
                                ensure!(!stop.can_step() && editor.tab == Tab::Trace && editor.session.function == 1,
                                    "selecting caller lost the debugger or selected the wrong graph: {}", editor.status);
                                ensure!(editor.session.tabs.len() == 1, "frame selection duplicated a file tab: {:?}", editor.session.tabs);
                                ensure!(!stop.locals.iter().any(|v| v.name == "doubled"),
                                    "caller exposes a variable before its declaration: {:?}", stop.locals);
                                ensure!(stop.watches.iter().any(|w| w.id == 43 && w.value.is_empty()
                                    && w.error.as_deref().is_some_and(|e| e.contains("initialized"))),
                                    "caller exposed the not-yet-initialized watch: {:?}", stop.watches);
                                ensure!(editor.paused_location().and_then(|s| s.executed_node.as_ref()) == Some(&identity),
                                    "caller replaced the actual pause location");
                                ensure!(editor.session.debug_stop_history.len() == 1
                                    && editor.session.debug_stop_history[0].snapshot.selected_frame_id == origin,
                                    "caller overwrote the recorded stop");
                                returning = true;
                                key = Some("f10");
                                return Ok(false);
                            }
                            if stop.selected_frame_id != origin {
                                if editor.status.contains("Select the top frame") {
                                    editor.status.clear();
                                    editor.pan = [-9000., -9000.];
                                    editor.trace_selection_sequence = Some(1);
                                    editor.focus_current_stop();
                                    ensure!(editor.pan != [-9000., -9000.] && editor.selected == Some(node)
                                        && editor.trace_selection_sequence.is_none(),
                                        "focus did not restore the paused node");
                                }
                                return Ok(false);
                            }
                            ensure!(stop.can_step() && editor.session.function == 0 && editor.tab == Tab::Trace,
                                "return to stop did not restore the active frame");
                        }
                        ensure!(
                            stop.executed_node
                                .as_ref()
                                .is_some_and(|(id, node)| id == &identity.0
                                    && Some(node) == expected_nodes.get(stops)),
                            "stop {stops}: expected {:?}, got {:?}",
                            expected_nodes.get(stops),
                            stop.executed_node
                        );
                        ensure!(
                            stop.reason == expected_reason,
                            "unexpected stop reason {}",
                            stop.reason
                        );
                        let expected = if stops == 0 { "10" } else { "30" };
                        ensure!(
                            stop.watches
                                .iter()
                                .any(|w| w.id == 42 && w.value == expected),
                            "expected {expected}, got {:?} at {:?}",
                            stop.watches,
                            stop.executed_node
                        );
                        if stops == 0 {
                            ensure!(
                                stop.executed_node.as_ref() == Some(&identity)
                                    && editor.selected == Some(node),
                                "incorrect graph focus"
                            );
                            let highlights = trace_view::wire_highlights(editor);
                            ensure!(
                                highlights
                                    .current
                                    .iter()
                                    .any(|(from, to)| from.slot == 2 && to.node == node),
                                "expected second arm to {node:?}, got {:?} at {:?}",
                                highlights.current,
                                editor.session.graph().nodes.get(&node).map(|n| n.kind)
                            );
                        }
                        let pin = editor.session.graph()
                            .links
                            .iter()
                            .filter(|link| link.to.node == node)
                            .map(|link| link.from)
                            .find(|pin| {
                                crate::compiler::debug_pin_expression(editor.session.graph(), *pin)
                                    .ok()
                                    .flatten()
                                    .as_deref()
                                    == Some("total")
                            })
                            .context("no total getter feeding the assignment")?;
                        if editor.canvas_state.hovered_pin.is_none() {
                            ensure!(
                                pending_hover_pan.is_none(),
                                "evaluation reset the hovered pin"
                            );
                            editor.pan[0] += 24.;
                            pending_hover_pan = Some(editor.pan);
                            editor.canvas_state.hovered_pin = Some((true, pin));
                            editor.update_debug_hover_watch(Some((true, pin)));
                            ensure!(
                                editor.debug_hover_watch.is_some(),
                                "no safe hover expression"
                            );
                            return Ok(false);
                        }
                        if !stop.watches.iter().any(|w| w.id == u64::MAX) {
                            return Ok(false);
                        }
                        ensure!(
                            pending_hover_pan.take() == Some(editor.pan),
                            "evaluation recentered the graph"
                        );
                        let hint = editor
                            .graph_pin_debug_value(pin, true)
                            .context("missing pin hint")?;
                        ensure!(
                            hint.contains(&format!("= {expected}")),
                            "unexpected pin value {hint}"
                        );
                        last = stop.stop_sequence;
                        let paused_node = stop.executed_node.as_ref().map(|(_, id)| *id);
                        if stops == 0 {
                            let original = editor.session.graph().nodes[&node].position;
                            editor.session.fixture_graph_mut().nodes.get_mut(&node).ok_or_else(|| anyhow::anyhow!("Missing debug target"))?.position[0] += 60.;
                            editor.changed();
                            ensure!(!editor.session.trace_map_stale && !trace_view::wire_highlights(editor).current.is_empty(),
                                "moving a node invalidated the current branch");
                            editor.history(false);
                            ensure!(!editor.session.trace_map_stale && editor.session.graph().nodes[&node].position == original,
                                "undoing the layout edit invalidated the current branch");
                        }
                        editor.pan = [-9000., -9000.];
                        editor.selected = None;
                        editor.focus_current_stop();
                        ensure!(editor.selected == paused_node && editor.pan != [-9000., -9000.]
                            && editor.session.debug_snapshot.as_ref().map(|stop| stop.stop_sequence) == Some(last),
                            "refocusing the current frame moved the debugger or lost the node");
                        stops += 1;
                        key = Some(if stops < expected_nodes.len() {
                            "f10"
                        } else {
                            "shift-f11"
                        });
                        Ok(false)
                    })??;
                    if drawer_width.is_some() && stops == 1 && key.is_some() {
                        use super::trace_view::DebugPane;
                        let stop = handle.read(cx)?.session.debug_snapshot.clone().context("paused debugger")?;
                        for pane in [DebugPane::ExecutionTrace, DebugPane::Breakpoints, DebugPane::CallStack, DebugPane::DataFlow] {
                            handle.update(cx, |e, _, cx| { e.debug_pane = pane; cx.notify(); })?;
                            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                            let e = handle.read(cx)?;
                            ensure!(e.use_trace_workbench(), "expected wide {pane:?}");
                            ensure!(e.session.debug_snapshot.as_ref() == Some(&stop), "changed stop on {pane:?}");
                            match pane {
                                DebugPane::CallStack => {
                                    let frames = e.call_stack_scroll.bounds();
                                    ensure!(frames.size.height > px(50.), "missing stack");
                                    // Sort the display by function; debugger frame identity must not change.
                                    crate::gpui_editor::graphite_tests::click_after_draw(
                                        cx, window, f32::from(frames.origin.x) + 135.,
                                        f32::from(frames.origin.y) - 14.,
                                    )?;
                                    window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                                }
                                DebugPane::Breakpoints => ensure!(e.breakpoint_scroll.bounds().size.height > px(50.), "missing points"),
                                _ => {}
                            }
                        }
                    }
                    if let Some(key) = key {
                        window.update(cx, |_, w, cx| -> Result<()> {
                            w.dispatch_keystroke(gpui::Keystroke::parse(key)?, cx);
                            Ok(())
                        })??;
                    }
                    window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                    if done {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(())
            },
        )
    }

    #[test]
    fn imported_match_tracks_each_assignment_and_runs_macro_once() -> Result<()> {
        use project::tracing::TraceEventKind;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("main.rs");
        let source = MATCH_SOURCE;
        std::fs::write(&path, source)?;
        let document = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        let graph = document.select_graph(0)?;
        let getters = graph
            .links
            .iter()
            .filter(|link| graph.nodes[&link.from.node].display_name() == "Get · total")
            .collect::<Vec<_>>();
        assert_eq!(getters.len(), 3);
        for link in getters {
            assert_eq!(
                crate::compiler::debug_pin_expression(&graph, link.from)?.as_deref(),
                Some("total")
            );
            assert_eq!(
                crate::compiler::debug_input_expression(&graph, link.to)?.as_deref(),
                Some("total")
            );
        }
        let mut map = project::tracing::TraceMap::new();
        add_document_to_trace_map(&mut map, "flow-check", &[], &document)?;
        let job = blueprint_infrastructure::project::run_traced(
            source.into(),
            Default::default(),
            map.clone(),
            (),
        )?;
        loop {
            match job
                .events
                .recv_timeout(std::time::Duration::from_secs(60))?
            {
                RunEvent::Problem(problem) => anyhow::bail!("{}", problem.message),
                RunEvent::Finished(result) => {
                    let status = result?;
                    assert!(status.ends_with('0'), "{status}");
                    break;
                }
                _ => {}
            }
        }
        let mut entries = Vec::new();
        let mut totals = Vec::new();
        for event in job.trace_events.try_iter() {
            match event.kind {
                TraceEventKind::NodeEnter => entries.push(event.node_id),
                TraceEventKind::Watch { name, value, .. } if name == "total" => totals.push(value),
                _ => {}
            }
        }
        assert_eq!(totals, ["0", "10", "30", "60"]);
        for text in ["total += 10", "total += 20", "total += 30", "println!"] {
            let start = source.find(text).context("missing fixture expression")?;
            let node = map.functions[0]
                .nodes
                .iter()
                .filter(|node| node.source_range.contains(&start))
                .min_by_key(|node| node.source_range.len())
                .with_context(|| format!("missing node for {text}"))?;
            assert_eq!(
                entries.iter().filter(|id| **id == Some(node.id)).count(),
                1,
                "{text}: {entries:?}, {:?}",
                map.functions[0].nodes
            );
        }
        assert_eq!(std::fs::read_to_string(path)?, source);
        Ok(())
    }

    #[test]
    fn trace_map_uses_function_and_node_ranges_without_rewriting_rust_source() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source_path = directory.path().join("lib.rs");
        let source = "pub fn calculate(left: i64, right: i64) -> i64 {\n    left + right\n}\n";
        std::fs::write(&source_path, source)?;
        let document = Document::open_with(&blueprint_infrastructure::storage::Disk, &source_path)?;
        let mut map = project::tracing::TraceMap::new();

        add_document_to_trace_map(&mut map, "demo-package", &[], &document)?;

        let function = map
            .functions
            .iter()
            .find(|function| function.name == "calculate")
            .context("missing function map")?;
        assert!(function.id.starts_with("demo-package::"));
        assert_eq!(
            &source[function.source_range.clone()][..13],
            "pub fn calcul"
        );
        assert!(!function.nodes.is_empty(), "expected mapped graph nodes");
        let graph_target = breakpoints::GraphTarget {
            function_name: function.name.clone(),
            occurrence: 0,
            node: function.nodes[0].id,
        };
        assert_eq!(
            graph_function_id(blueprint_infrastructure::services().documents, &map, &source_path, &graph_target).as_deref(),
            Some(function.id.as_str())
        );
        assert!(blueprint_application::execution::preferences::graph_breakpoint_location(
            blueprint_infrastructure::services().documents, &map, &source_path, &graph_target,
        ).is_some());
        for node in &function.nodes {
            assert!(function.source_range.start <= node.source_range.start);
            assert!(node.source_range.end <= function.source_range.end);
            assert!(source.is_char_boundary(node.source_range.start));
            assert!(source.is_char_boundary(node.source_range.end));
        }
        assert_eq!(std::fs::read_to_string(source_path)?, source);
        Ok(())
    }

    #[test]
    fn project_trace_map_follows_private_modules_and_maps_every_function() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let manifest = directory.path().join("Cargo.toml");
        let source_dir = directory.path().join("src");
        std::fs::create_dir_all(&source_dir)?;
        std::fs::write(
            &manifest,
            "[package]\nname = \"trace-map-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        let main = source_dir.join("main.rs");
        let helper = source_dir.join("helper.rs");
        let main_source = "mod helper;\nfn main() { let _ = helper::calculate(4); }\n";
        let helper_source = "pub fn calculate(value: i64) -> i64 { value + 1 }\n";
        std::fs::write(&main, main_source)?;
        std::fs::write(&helper, helper_source)?;
        let project = CargoProject::open(&manifest)?;
        let main_path = main.canonicalize()?;
        let helper_path = helper.canonicalize()?;

        let map = project_trace_map(&blueprint_infrastructure::storage::Disk, &project, None)?;

        assert!(
            map.functions
                .iter()
                .any(|function| { function.name == "main" && function.source_path == main_path })
        );
        assert!(
            map.functions.iter().any(|function| {
                function.name == "calculate"
                    && function.source_path == helper_path
                    && function.id.contains("::helper::")
            }),
            "mapped functions: {:#?}",
            map.functions
        );
        assert_eq!(std::fs::read_to_string(main)?, main_source);
        assert_eq!(std::fs::read_to_string(helper)?, helper_source);
        Ok(())
    }

    #[test]
    fn workspace_trace_map_keeps_shared_source_identity_per_package() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"first\", \"second\"]\nresolver = \"3\"\n",
        )?;
        let shared = "pub fn calculate(value: i64) -> i64 { value + 1 }\n";
        std::fs::write(root.join("shared.rs"), shared)?;
        for package in ["first", "second"] {
            let source_dir = root.join(package).join("src");
            std::fs::create_dir_all(&source_dir)?;
            std::fs::write(
                root.join(package).join("Cargo.toml"),
                format!(
                    "[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"
                ),
            )?;
            std::fs::write(
                source_dir.join("main.rs"),
                "#[path = \"../../shared.rs\"] mod shared;\nfn main() { let _ = shared::calculate(1); }\n",
            )?;
        }
        let manifest = root.join("Cargo.toml");
        let project = CargoProject::open(&manifest)?;

        let map = project_trace_map(&blueprint_infrastructure::storage::Disk, &project, None)?;

        let shared_functions = map
            .functions
            .iter()
            .filter(|function| function.name == "calculate")
            .collect::<Vec<_>>();
        assert_eq!(shared_functions.len(), 2, "{:#?}", map.functions);
        assert_ne!(shared_functions[0].id, shared_functions[1].id);
        assert!(shared_functions[0].id.contains("first"));
        assert!(shared_functions[1].id.contains("second"));
        assert_eq!(std::fs::read_to_string(root.join("shared.rs"))?, shared);
        Ok(())
    }
}

#[cfg(test)]
mod cargo_configuration_input_tests {
    use super::*;

    #[test]
    fn cargo_config_inputs_normalize_features_and_preserve_argument_boundaries() -> Result<()> {
        assert_eq!(parse_features("serde, anyhow serde"), ["anyhow", "serde"]);
        assert_eq!(
            parse_json_arguments(r#"["--locked", "two words"]"#, "arguments")?,
            ["--locked", "two words"]
        );
        assert!(parse_json_arguments(r#"["\u0000"]"#, "arguments").is_err());
        assert!(parse_json_arguments("--locked", "arguments").is_err());
        Ok(())
    }
}
