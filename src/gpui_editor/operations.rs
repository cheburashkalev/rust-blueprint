use super::*;
use crate::project::{RunEvent, rust_modules::ModuleTree};
use anyhow::{bail, ensure};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
use std::sync::mpsc::TryRecvError;

fn same_file(left: &Path, right: &Path) -> bool {
    left.canonicalize()
        .ok()
        .zip(right.canonicalize().ok())
        .is_some_and(|(left, right)| left == right)
}

fn entrypoint_index_for(
    target_path: &Path,
    document_path: &Path,
    runnable_target: bool,
    source: &str,
    functions: &project::reverse::Functions,
) -> Option<usize> {
    if !runnable_target || !same_file(target_path, document_path) {
        return None;
    }
    let file = syn::parse_file(source).ok()?;
    let offset = usize::from(source.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
        + file.shebang.as_ref().map_or(0, String::len);
    let name_offset = file.items.iter().find_map(|item| {
        let syn::Item::Fn(function) = item else {
            return None;
        };
        (function.sig.ident == "main")
            .then(|| function.sig.ident.span().byte_range().start + offset)
    })?;
    functions.items.iter().position(|function| {
        function.name == "main"
            && function.owner.is_none()
            && function.module_path().is_empty()
            && function.has_body()
            && function.name_offset == name_offset
    })
}

impl Editor {
    fn target_for_source(&self, path: &Path) -> Option<(usize, usize)> {
        let project = self.project.as_ref()?;
        let matches = |package: usize, target: usize| {
            let item = &project.packages[package].targets[target];
            item.run_flag().is_some() && same_file(&item.src_path, path)
        };
        self.target
            .filter(|(package, target)| matches(*package, *target))
            .or_else(|| {
                project
                    .packages
                    .iter()
                    .enumerate()
                    .flat_map(|(package, item)| {
                        item.targets
                            .iter()
                            .enumerate()
                            .map(move |(target, _)| (package, target))
                    })
                    .find(|(package, target)| matches(*package, *target))
            })
    }

    fn entrypoint_index_for(
        &self,
        path: &Path,
        source: &str,
        functions: &project::reverse::Functions,
    ) -> Option<usize> {
        let (package, target) = self.target?;
        let target = &self.project.as_ref()?.packages[package].targets[target];
        entrypoint_index_for(
            &target.src_path,
            path,
            target.run_flag().is_some(),
            source,
            functions,
        )
    }

    pub(super) fn is_active_entrypoint(&self, index: usize) -> bool {
        self.document.as_ref().is_some_and(|document| {
            self.entrypoint_index_for(&document.path, &document.source, &document.functions)
                == Some(index)
        })
    }

    pub(super) fn leave_document(&mut self) -> bool {
        if !self.graph_needs_save() {
            return true;
        }
        match MessageDialog::new()
            .set_title("Unsaved graph")
            .set_description("Save your changes before leaving this graph?")
            .set_buttons(MessageButtons::YesNoCancel)
            .show()
        {
            MessageDialogResult::Yes => {
                let result = self.save();
                let ok = result.is_ok();
                self.report(result);
                ok
            }
            MessageDialogResult::No => true,
            _ => false,
        }
    }
    pub(super) fn ensure_json_library(&mut self) -> Result<()> {
        let (Some(project), Some(doc)) = (&self.project, &self.document) else {
            return Ok(());
        };
        if !self.graph.uses_json_values() {
            return Ok(());
        }
        let source = doc.path.canonicalize()?;
        let owner = project
            .packages
            .iter()
            .filter_map(|pkg| {
                let manifest = pkg.manifest_path.canonicalize().ok()?;
                let directory = manifest.parent()?;
                source
                    .starts_with(directory)
                    .then_some((directory.components().count(), pkg))
            })
            .max_by_key(|(depth, _)| *depth)
            .context("Cannot locate the package for the JSON graph")?
            .1;
        if project::cargo_dependencies::ensure_json_library(owner)? {
            self.project = Some(CargoProject::open(&owner.manifest_path)?);
        }
        Ok(())
    }

    pub(super) fn save(&mut self) -> Result<()> {
        if let Some(doc) = &self.document {
            doc.check_snapshot()?;
        }
        self.ensure_json_library()?;
        let signature_changed = self.document.as_ref().is_some_and(|doc| {
            doc.pending_http_output(self.function, &self.graph)
                .is_some()
        });
        if let Some(doc) = &mut self.document {
            if doc
                .functions
                .items
                .get(self.function)
                .is_some_and(|f| f.has_body())
            {
                let before = doc.snapshot();
                doc.save_view(
                    self.function,
                    &self.graph,
                    (self.pan, self.zoom, self.selected),
                )?;
                self.edit_history.attach_save(doc.edits_since(before)?);
            }
        } else {
            let path = self
                .standalone
                .clone()
                .or_else(|| {
                    rfd::FileDialog::new()
                        .set_title("Save blueprint graph")
                        .add_filter("Blueprint", &["blueprint"])
                        .set_file_name("graph.blueprint")
                        .save_file()
                })
                .context("Save cancelled")?;
            project::save(&self.graph, &path)?;
            self.standalone = Some(path);
        }
        self.baseline = self.graph.clone();
        if signature_changed {
            self.refresh_project_symbols();
        }
        // Keep the analyzer on the exact revision that was just written so a
        // later rename/hover cannot analyze a stale buffer.
        if let Some(doc) = &self.document {
            let _ = self
                .analyzer
                .sync(&doc.path, &doc.source, doc.revision().value());
        }
        self.status = "Saved".into();
        Ok(())
    }
    pub(super) fn save_current(&mut self) {
        let result = self.save();
        self.report(result);
    }

    pub(super) fn reload_conflict(&mut self) -> Result<()> {
        let doc = self.document.as_ref().context("No open document")?;
        ensure!(doc.has_conflict(), "No pending disk conflict");
        if MessageDialog::new()
            .set_title("Reload file from disk?")
            .set_description("Discard unsaved graph edits and undo history for this document? Use Save copy first to keep the current version.")
            .set_buttons(MessageButtons::YesNo)
            .show() != MessageDialogResult::Yes {
            return Ok(());
        }
        let fresh = Document::open(&doc.path)?;
        let index = doc.functions.items.get(self.function).and_then(|current| {
            let mut candidates = fresh.functions.items.iter().enumerate().filter(|(_, f)|
                f.name == current.name && f.owner == current.owner && f.module_path() == current.module_path()
            );
            let (index, _) = candidates.next()?;
            candidates.next().is_none().then_some(index)
        });
        self.install_document(fresh, index)
    }

    pub(super) fn copy_conflict(&mut self) -> Result<()> {
        let doc = self.document.as_ref().context("No open document")?;
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Choose a parent folder for the Rust file and its graph copy")
            .pick_folder()
        {
            let path = doc.save_copy(&folder, self.function, &self.graph, (self.pan, self.zoom, self.selected))?;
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
        ensure!(self.job.is_none(), "Stop Cargo before switching projects");
        if path.extension().is_some_and(|e| e == "blueprint") {
            let graph = project::open_with(path, &self.plugins)?;
            if !self.leave_document() {
                return Ok(());
            }
            if crate::http_api::graph::needs_server(&graph) {
                let manifest = project::migrate_http_project(
                    path,
                    path.parent().context("Missing folder")?,
                    &self.plugins,
                )?;
                return self.open_manifest(&manifest, cx);
            }
            self.dismiss_welcome();
            self.project = None;
            self.document = None;
            self.standalone = Some(path.into());
            self.files.clear();
            self.tabs.clear();
            self.problems.clear();
            self.checks = Default::default();
            self.preflight.clear();
            self.analyzer.restart();
            self.calls.clear();
            self.handlers.clear();
            self.target = None;
            self.libs = Default::default();
            self.set_graph(graph);
            return Ok(());
        }
        self.open_manifest(path, cx)
    }
    fn open_manifest(&mut self, manifest: &Path, cx: &mut Context<Self>) -> Result<()> {
        let p = CargoProject::open_blueprint(manifest)?;
        let target = p
            .preferred_target(manifest)
            .context("Project has no Cargo target")?;
        let source = p.packages[target.0].targets[target.1]
            .src_path
            .canonicalize()?;
        let doc = Document::open(&source)?;
        if !self.leave_document() {
            return Ok(());
        }
        let manifest = p.workspace_root.join("Cargo.toml");
        self.dismiss_welcome();
        self.sidebar = Default::default();
        self.file_actions.dismiss();
        self.project = Some(p);
        self.target = Some(target);
        self.standalone = None;
        self.tabs.clear();
        self.last_functions.clear();
        self.navigation.clear();
        self.problems.clear();
        self.checks = Default::default();
        self.preflight.clear();
        self.libs = Default::default();
        self.console.clear();
        self.install_document(doc, None)?;
        self.settings.recent.retain(|p| p != &manifest);
        self.settings.recent.insert(0, manifest);
        self.settings.recent.truncate(12);
        self.settings.save()?;
        self.refresh_libraries(cx);
        Ok(())
    }
    pub(super) fn open_source(&mut self, path: &Path, index: Option<usize>) -> Result<()> {
        let path = path.canonicalize()?;
        let matching_target = self.target_for_source(&path);
        let root = self
            .project
            .as_ref()
            .context("Open a Rust Blueprint project first")?
            .workspace_root
            .canonicalize()?;
        ensure!(
            path.starts_with(&root),
            "Source is outside the current project"
        );
        let manifest = path
            .ancestors()
            .skip(1)
            .map(|d| d.join("Cargo.toml"))
            .find(|p| p.is_file())
            .context("Missing project manifest")?;
        ensure!(
            self.project
                .as_ref()
                .is_some_and(|p| p.packages.iter().any(|pkg| pkg
                    .manifest_path
                    .canonicalize()
                    .ok()
                    .as_ref()
                    == Some(&manifest))),
            "Source belongs to a different project"
        );
        if !self.leave_document() {
            return Ok(());
        }
        if let Some(target) = matching_target {
            self.target = Some(target);
        }
        self.install_document(Document::open(&path)?, index)
    }
    pub(super) fn install_document(&mut self, doc: Document, index: Option<usize>) -> Result<()> {
        let entrypoint = self.entrypoint_index_for(&doc.path, &doc.source, &doc.functions);
        let index = index
            .or_else(|| {
                self.last_functions
                    .get(&doc.path)
                    .and_then(|name| doc.functions.items.iter().position(|f| &f.name == name))
            })
            .or(entrypoint)
            .or_else(|| doc.functions.items.iter().position(|f| f.has_body()))
            .unwrap_or(0);
        let graph = if doc.functions.items.get(index).is_some_and(|f| f.has_body()) {
            doc.select_graph(index)?
        } else {
            Graph::empty()
        };
        let module = doc
            .functions
            .items
            .get(index)
            .map(|function| function.module_path());
        let constructors: Vec<_> = doc
            .functions
            .types
            .iter()
            .filter(|definition| Some(definition.scope.as_slice()) == module)
            .flat_map(|definition| {
                let derive_default = definition.settings().ok().is_some_and(|settings| {
                    matches!(
                        settings.body,
                        crate::project::custom_types::TypeBody::Structure {
                            derive_default: true,
                            ..
                        }
                    )
                });
                definition
                    .constructors()
                    .into_iter()
                    .map(move |constructor| (constructor, derive_default))
            })
            .collect();
        if let Some(f) = doc.functions.items.get(index) {
            self.last_functions.insert(doc.path.clone(), f.name.clone());
        }
        let camera = doc.select_camera(index);
        if !self.graph_needs_save() && let Some(current) = &self.document {
            self.graph_histories.park(current, self.function, std::mem::take(&mut self.edit_history));
        }
        let history = self.graph_histories.resume(&doc, index);
        self.function = index;
        if !self.tabs.contains(&doc.path) {
            self.tabs.push(doc.path.clone());
        }
        self.status = match doc.read_only_reason() {
            Some(reason) => format!("Read only. {reason}"),
            None => format!("Opened {}", doc.path.file_name().unwrap_or_default().to_string_lossy()),
        };
        let _ = self
            .analyzer
            .sync(&doc.path, &doc.source, doc.revision().value());
        if self.analyzer.busy() {
            self.analyzer.invalidate();
        }
        self.file_actions.dismiss();
        self.sidebar.outline_menu = None;
        self.sidebar.selected_folder = None;
        for parent in doc.path.ancestors().skip(1) {
            self.sidebar.closed_folders.remove(parent);
        }
        self.document = Some(doc);
        self.refresh_project_symbols();
        self.set_graph(graph);
        if let Some(history) = history {
            self.edit_history = history;
        }
        if super::outline::sync_constructor_nodes(&mut self.graph, &constructors)? {
            self.changed();
        }
        if let Some((pan, zoom, selected)) = camera
            && pan.iter().all(|v| v.is_finite())
            && zoom.is_finite()
        {
            self.pan = pan;
            self.zoom = zoom.clamp(0.1, 2.5);
            self.selected = selected.filter(|id| self.graph.nodes.contains_key(id));
        }
        Ok(())
    }
    fn refresh_files(&mut self) {
        self.files.clear();
        self.handlers.clear();
        let Some(project) = &self.project else { return };
        for pkg in &project.packages {
            for target in &pkg.targets {
                let tree = ModuleTree::read(&target.src_path, &project.workspace_root);
                for (path, module) in tree.files() {
                    if self.files.iter().any(|p| p == path) {
                        continue;
                    }
                    self.files.push(path.to_owned());
                    if pkg.is_http_api()
                        && let Ok(src) = std::fs::read_to_string(path)
                        && let Ok(functions) = project::reverse::Functions::parse(&src)
                    {
                        for f in functions.items.iter().filter(|f| {
                            f.owner.is_none()
                                && f.name != "main"
                                && f.local_call().is_some_and(|f| {
                                    f.returns.starts_with("impl std::future::Future")
                                })
                        }) {
                            self.handlers.push(
                                module
                                    .iter()
                                    .map(String::as_str)
                                    .chain([f.name.as_str()])
                                    .collect::<Vec<_>>()
                                    .join("::"),
                            );
                        }
                    }
                }
            }
        }
        self.sidebar.files = Default::default();
        let root = project
            .workspace_root
            .canonicalize()
            .unwrap_or_else(|_| project.workspace_root.clone());
        let mut visited = std::collections::BTreeSet::new();
        for pkg in &project.packages {
            for target in &pkg.targets {
                if let Ok(path) = target.src_path.canonicalize()
                    && let Some(dir) = path.parent()
                {
                    self.sidebar.files.scan(&root, dir, &mut visited);
                }
            }
        }
        for path in &self.files {
            self.sidebar.files.insert(&root, path, false);
        }
        self.files.sort();
        self.handlers.sort();
        self.handlers.dedup();
    }
    pub(super) fn refresh_project_symbols(&mut self) {
        self.refresh_files();
        self.refresh_calls();
    }
    pub(super) fn refresh_calls(&mut self) {
        self.calls.clear();
        if let Some(doc) = &self.document
            && let Some(f) = doc.functions.items.get(self.function)
        {
            self.calls.extend(
                doc.functions
                    .items
                    .iter()
                    .filter_map(|callee| callee.call_from(f)),
            );
            if let Some(project) = &self.project
                && let Some((p, t)) = self.target
            {
                let tree = ModuleTree::read(
                    &project.packages[p].targets[t].src_path,
                    &project.workspace_root,
                );
                if let Some(calls) = tree.calls_from(&doc.path, f.module_path()) {
                    self.calls.extend(calls);
                }
            }
            if let Some(entrypoint_path) = self
                .entrypoint_index_for(&doc.path, &doc.source, &doc.functions)
                .and_then(|index| doc.functions.items[index].local_call())
                .map(|function| function.path.clone())
            {
                self.calls.retain(|call| call.path != entrypoint_path);
            }
        }
        self.calls.sort_by(|a, b| a.path.cmp(&b.path));
        self.calls.dedup_by(|a, b| a.path == b.path);
        self.reload_actions();
    }
    pub(super) fn enter_definition(&mut self, id: NodeId) -> bool {
        let result = (|| {
            let node = self
                .graph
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
            let doc = self.document.as_ref().context("Open a project first")?;
            let bookmark = (doc.path.clone(), self.function, id);
            let project = self.project.as_ref().context("Missing project")?;
            let (p, t) = self.target.context("Select a target")?;
            let tree = ModuleTree::read(
                &project.packages[p].targets[t].src_path,
                &project.workspace_root,
            );
            let path = tree
                .function_file(&name)
                .map(Path::to_path_buf)
                .unwrap_or_else(|| doc.path.clone());
            let dest = Document::open(&path)?;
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
            self.navigation.push(bookmark);
            Ok(())
        })();
        let found = result.is_ok();
        self.report(result);
        found
    }
    pub(super) fn back(&mut self) {
        if let Some((path, idx, id)) = self.navigation.last().cloned()
            && self.leave_document()
        {
            let result =
                Document::open(&path).and_then(|doc| self.install_document(doc, Some(idx)));
            if result.is_ok() {
                self.navigation.pop();
                self.selected = self.graph.nodes.contains_key(&id).then_some(id);
                self.frame_selection();
            }
            self.report(result);
        }
    }
    pub(super) fn refresh_node_issues(&mut self) {
        self.ownership.clear();
        self.moved_fields.clear();
        self.node_issues = self.graph.http_issues(&self.handlers).into_iter().collect();
        self.checks.has_node_errors = !self.node_issues.is_empty();
        let Some(doc) = &self.document else { return };
        if self.problems.is_empty() || self.graph != self.baseline {
            return;
        }
        let Ok(spans) = doc.source_spans(self.function, &self.graph) else {
            return;
        };
        let lines = project::SourceLocation::line_starts(&doc.source);
        let identity = doc.path.canonicalize().unwrap_or_else(|_| doc.path.clone());
        for problem in &self.problems {
            self.moved_fields.extend(super::ownership::field_moves(problem,doc,&spans,&lines,&self.graph));
            if let Some(conflict)=super::ownership::Conflict::map(problem,doc,&spans,&lines){
                for site in &conflict.sites {
                    self.node_issues.entry(site.id).or_insert_with(||format!("{} · {}",conflict.code,site.label));
                }
                self.ownership.push(conflict);
            }
            if let Some(loc) = &problem.location
                && loc.matches_file(&doc.path, &identity)
                && let Some(at) = loc.offset(&doc.source, &lines)
                && let Some(id) = spans.node_at(at)
            {
                self.node_issues.entry(id).or_insert_with(|| {
                    format!("{}: {}", problem.severity.label(), problem.message)
                });
            }
        }
    }
    fn validate_http_workspace(&mut self) -> Result<()> {
        self.preflight.clear();
        let Some((p, _)) = self.target else {
            return Ok(());
        };
        if !self
            .project
            .as_ref()
            .is_some_and(|project| project.packages[p].is_http_api())
        {
            return Ok(());
        }
        for path in &self.files {
            let opened;
            let doc = if let Some(doc) = self.document.as_ref().filter(|d| &d.path == path) {
                doc
            } else {
                opened = Document::open(path)?;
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
                let graph = if index == self.function
                    && self.document.as_ref().is_some_and(|d| &d.path == path)
                {
                    &self.graph
                } else {
                    saved = doc.select_graph(index)?;
                    &saved
                };
                self.preflight
                    .extend(
                        graph
                            .http_issues(&self.handlers)
                            .into_iter()
                            .map(|(id, message)| {
                                (path.clone(), index, id, format!("{} · {message}", f.name))
                            }),
                    );
            }
        }
        Ok(())
    }
    pub(super) fn execute(&mut self, check: bool, cx: &mut Context<Self>) {
        if let Some(job) = &self.job {
            if check {
                self.set_status("Wait for Cargo or use Stop before checking again.".into());
                return;
            }
            let result = job.stop();
            self.report(result);
            return;
        }
        let result = (|| {
            self.changed();
            // Rust files imported from disk may already contain a type error.
            // Allow Cargo to explain it without rewriting an invalid graph.
            let check_saved = check && self.project.is_some()
                && self.document.is_some() && !self.graph_needs_save();
            if !check_saved && let Some(error) = self.checks.local_error.clone() {
                self.show_tab(Tab::Problems);
                self.set_status(format!("Graph · {error}"));
                return Ok(());
            }
            self.validate_http_workspace()?;
            if !self.preflight.is_empty() {
                self.show_tab(Tab::Problems);
                self.set_status(format!(
                    "HTTP API · {} graph errors. Resolve them in Problems before building.",
                    self.preflight.len()
                ));
                return Ok(());
            }
            ensure!(
                check_saved || self.graph.http_issues(&self.handlers).is_empty(),
                "Resolve graph issues in Problems before building"
            );
            if check && self.project.is_none() {
                self.show_tab(Tab::Problems);
                self.set_status("Graph checked. Open a Cargo project for workspace checks.".into());
                return Ok(());
            }
            if self.document.is_some() && self.graph_needs_save() {
                self.save()?;
            }
            // Guarantee the analyzer reflects the saved state before Run/Check,
            // so subsequent analysis is not stale relative to what Cargo builds.
            if let Some(doc) = &self.document {
                let _ = self
                    .analyzer
                    .sync(&doc.path, &doc.source, doc.revision().value());
            }
            let job = if let Some(project) = &self.project {
                let (p, t) = self.target.context("No Cargo target")?;
                if check {
                    project::check_cargo(
                        project.check_command(),
                        project.workspace_root.clone(),
                        (),
                    )?
                } else {
                    let pkg = &project.packages[p];
                    let target = &pkg.targets[t];
                    project::run_cargo(
                        pkg.command(target)?,
                        project.workspace_root.clone(),
                        project.self_run_target(target),
                        (),
                    )?
                }
            } else {
                project::run(
                    self.plugins.compile(&self.graph)?,
                    self.plugins.setup(&self.graph)?,
                    (),
                )?
            };
            self.problems.clear();
            self.problem = Default::default();
            self.refresh_node_issues();
            self.console.clear();
            self.show_tab(Tab::Console);
            self.checks.start(check && self.project.is_some());
            self.job = Some(job);
            self.status = if check {
                "Checking workspace…"
            } else {
                "Running Cargo…"
            }
            .into();
            self.watch_jobs(cx);
            Ok(())
        })();
        if check && self.project.is_some() && result.is_err() {
            self.checks.cargo = super::checks::Phase::Failed;
        }
        self.report(result);
        if !self.preflight.is_empty() || !self.graph.http_issues(&self.handlers).is_empty() {
            self.show_tab(Tab::Problems);
        }
    }
    pub(super) fn poll_jobs(&mut self, cx: &mut Context<Self>) -> bool {
        let mut dirty = self.extract.poll() | self.find.poll() | self.poll_actions() | self.poll_libraries() | self.poll_file_actions(cx) | self.poll_analyzer();
        if let Some(received) = self.standard_loader.as_ref().map(|rx| rx.try_recv()) {
            match received {
                Ok(result) => {
                    self.standard_loader = None;
                    match result {
                        Ok(std) => {
                            self.standard = Some(std);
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
        if let Some(received) = self.clone_loader.as_ref().map(|rx| rx.try_recv()) {
            match received {
                Ok(result) => {
                    self.clone_loader = None;
                    match result {
                        Ok(manifest) => {
                            let opened = self.open_manifest(&manifest, cx);
                            self.report(opened);
                        }
                        Err(error) => {
                            self.status = format!("Clone failed: {error:#}");
                            self.show_tab(Tab::Console);
                            self.console.push_str(&format!("{}\n", self.status));
                        }
                    }
                    dirty = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.clone_loader = None,
            }
        }
        while let Some(job) = &self.job {
            match job.events.try_recv() {
                Ok(RunEvent::Output(text)) => self.console.push_str(&text),
                Ok(RunEvent::Problem(problem)) => {
                    if self.checks.accepts_results() && !self.problems.contains(&problem) {
                        self.problems.push(*problem);
                        self.refresh_node_issues();
                    }
                }
                Ok(RunEvent::Finished(result)) => {
                    self.job = None;
                    self.checks.finish(result.as_deref().ok());
                    let outcome = result.unwrap_or_else(|e| format!("{e:#}"));
                    self.console.push_str(&format!("\n{outcome}\n"));
                    if self.checks.accepts_results() {
                        self.status = outcome;
                    } else {
                        self.console.push_str("Stale result · source changed during the job.\n");
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.job = None;
                    self.checks.finish(None);
                    if self.checks.accepts_results() {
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
                if let Err(error) = self.begin_extraction(&name,cx) {
                    self.extract.error = Some(format!("{error:#}"));
                }
            }
            return Ok(());
        }
        ensure!(!name.is_empty(), "Enter a name");
        if let Form::Project(kind) = form {
            if let Some(parent) = rfd::FileDialog::new()
                .set_title("Choose parent folder")
                .pick_folder()
            {
                let manifest = project::create_cargo_project(&parent, &name, kind)?;
                self.open_manifest(&manifest, cx)?;
            } else {
                return Ok(());
            }
        } else if form == Form::Clone {
            ensure!(
                name.starts_with("http://")
                    || name.starts_with("https://")
                    || name.contains('@') && name.contains(':'),
                "Enter a repository URL"
            );
            if let Some(parent) = rfd::FileDialog::new()
                .set_title("Choose where to clone")
                .pick_folder()
            {
                let (tx, rx) = std::sync::mpsc::channel();
                let status = format!("Cloning {name}…");
                std::thread::spawn(move || {
                    let _ = tx.send(clone_repo(&parent, &name));
                });
                self.clone_loader = Some(rx);
                self.status = status;
            } else {
                return Ok(());
            }
        } else if form == Form::Find {
            let path = self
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
            if self.graph_needs_save() {
                self.save()?
            }
            let doc = self.document.as_mut().context("Open a project first")?;
            match form {
                Form::Handler(body) => {
                    let stem = name.strip_suffix(".rs").unwrap_or(&name);
                    syn::parse_str::<syn::Ident>(stem).context("Enter a Rust module name")?;
                    let (p, t) = self.target.context("Select a Cargo target")?;
                    let target_root = self.project.as_ref().context("No project")?.packages[p]
                        .targets[t]
                        .src_path
                        .clone();
                    let mut root_doc;
                    let parent = if doc.path != target_root.canonicalize()? {
                        root_doc = Document::open(&target_root)?;
                        &mut root_doc
                    } else {
                        doc
                    };
                    let path = parent.path.with_file_name(format!("{stem}.rs"));
                    let opened = symbols::create_module(parent, &path, Some(body))?;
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
            entrypoint_index_for(&target_path, &target_path, true, &source, &functions),
            Some(0)
        );
        assert_eq!(
            entrypoint_index_for(&target_path, &other_path, true, &source, &functions),
            None
        );
        assert_eq!(
            entrypoint_index_for(&target_path, &target_path, false, &source, &functions),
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
            entrypoint_index_for(&target_path, &target_path, true, source, &functions),
            None
        );
        Ok(())
    }
}

fn clone_repo(parent: &Path, url: &str) -> Result<PathBuf> {
    let stem = url
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .and_then(|s| s.rsplit(':').next())
        .map(|s| s.trim_end_matches(".git").to_owned())
        .context("Bad repository URL")?;
    ensure!(
        !stem.is_empty() && stem != "." && stem != "..",
        "Bad repository URL"
    );
    let target = parent.join(&stem);
    ensure!(
        !target.exists(),
        "Folder already exists: {}",
        target.display()
    );
    let status = std::process::Command::new("git")
        .args(["clone", url])
        .current_dir(parent)
        .status()
        .context("git is not installed")?;
    ensure!(status.success(), "git clone failed");
    let manifest = target.join("Cargo.toml");
    ensure!(
        manifest.is_file(),
        "The cloned repository has no Cargo.toml"
    );
    Ok(manifest)
}
