use super::*;
use crate::project::{RunEvent, rust_modules::ModuleTree};
use anyhow::{Context as _, bail, ensure};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
use std::sync::mpsc::TryRecvError;

fn same_file(left: &Path, right: &Path) -> bool {
    left.canonicalize()
        .ok()
        .zip(right.canonicalize().ok())
        .is_some_and(|(left, right)| left == right)
}

fn parse_json_arguments(value: &str, label: &str) -> Result<Vec<String>> {
    let arguments: Vec<String> = serde_json::from_str(value.trim())
        .with_context(|| format!("{label} must be a JSON array of strings"))?;
    ensure!(
        arguments.iter().all(|argument| !argument.contains('\0')),
        "{label} cannot contain a null byte"
    );
    Ok(arguments)
}

fn parse_features(value: &str) -> Vec<String> {
    let mut features = value
        .split(|character: char| character == ',' || character.is_whitespace())
        .filter(|feature| !feature.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    features.sort();
    features.dedup();
    features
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

fn add_document_to_trace_map(
    trace_map: &mut project::tracing::TraceMap,
    package: &str,
    module_prefix: &[String],
    document: &Document,
) -> Result<()> {
    for (index, function) in document.functions.items.iter().enumerate() {
        if !function.has_body() {
            continue;
        }
        let graph = document.select_graph(index)?;
        let spans = document.source_spans(index, &graph)?;
        let owner = function.owner.as_deref().unwrap_or("free");
        let trait_name = function
            .implementation_trait
            .as_deref()
            .unwrap_or("inherent");
        let module = module_prefix
            .iter()
            .chain(function.module_path())
            .cloned()
            .collect::<Vec<_>>()
            .join("::");
        let id = format!(
            "{package}::{}::{module}::{owner}::{trait_name}::{}@{}",
            document.identity.display(),
            function.name,
            function.item_range.start
        );
        let nodes = spans
            .entries()
            .map(|(source_range, id)| project::tracing::TraceNode {
                id,
                source_range: source_range.clone(),
            })
            .collect();
        record_variable_reads(trace_map, &id, &graph);
        trace_map.add_function(project::tracing::TraceFunction {
            id,
            name: function.name.clone(),
            source_path: document.identity.clone(),
            source_range: function.item_range.clone(),
            nodes,
        })?;
    }
    Ok(())
}

fn record_variable_reads(map: &mut project::tracing::TraceMap, function: &str, graph: &Graph) {
    for (&id, node) in &graph.nodes {
        if crate::compiler::is_variable_read(node) {
            map.variable_reads
                .entry(function.to_owned())
                .or_default()
                .insert(id);
        }
    }
}

fn project_trace_map(
    project: &CargoProject,
    active_document: Option<&Document>,
) -> Result<project::tracing::TraceMap> {
    let mut trace_map = project::tracing::TraceMap::new();
    let mut files = std::collections::BTreeSet::<(PathBuf, String, Vec<String>)>::new();
    for package in &project.packages {
        let package_id = format!("{} ({})", package.manifest_path.display(), package.name);
        for target in &package.targets {
            let tree = ModuleTree::read(&target.src_path, &project.workspace_root);
            for (path, module) in tree.files() {
                files.insert((path.to_owned(), package_id.clone(), module.to_vec()));
            }
        }
    }
    if let Some(document) = active_document {
        if !files.iter().any(|(path, _, _)| path == &document.identity) {
            files.insert((
                document.identity.clone(),
                "active document".into(),
                Vec::new(),
            ));
        }
    }
    for (path, package, module) in files {
        if active_document.is_some_and(|document| document.identity == path) {
            add_document_to_trace_map(
                &mut trace_map,
                &package,
                &module,
                active_document.context("Open document disappeared")?,
            )?;
        } else {
            let document = Document::open(&path)
                .with_context(|| format!("Could not map trace source {}", path.display()))?;
            add_document_to_trace_map(&mut trace_map, &package, &module, &document)?;
        }
    }
    ensure!(
        !trace_map.functions.is_empty(),
        "No Rust functions were available for the trace map"
    );
    Ok(trace_map)
}

pub(super) fn graph_breakpoint_line(
    trace_map: &project::tracing::TraceMap,
    path: &Path,
    target: &breakpoints::GraphTarget,
) -> Option<usize> {
    let function = graph_function(trace_map, path, target)?;
    let node = function.nodes.iter().find(|node| node.id == target.node)?;
    let source = std::fs::read_to_string(path).ok()?;
    let prefix = source.get(..node.source_range.start)?;
    Some(prefix.bytes().filter(|byte| *byte == b'\n').count())
}

pub(super) fn graph_function_id(
    trace_map: &project::tracing::TraceMap,
    path: &Path,
    target: &breakpoints::GraphTarget,
) -> Option<String> {
    Some(graph_function(trace_map, path, target)?.id.clone())
}

fn graph_function<'a>(
    trace_map: &'a project::tracing::TraceMap,
    path: &Path,
    target: &breakpoints::GraphTarget,
) -> Option<&'a project::tracing::TraceFunction> {
    let mut functions = trace_map
        .functions
        .iter()
        .filter(|function| {
            same_file(&function.source_path, path) && function.name == target.function_name
        })
        .collect::<Vec<_>>();
    functions.sort_by_key(|function| function.source_range.start);
    functions.dedup_by(|left, right| left.source_range.start == right.source_range.start);
    functions.get(target.occurrence).copied()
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
        if self.graph_needs_save() {
            match self.unsaved_dialog.clone()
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
            let mut candidates = fresh.functions.items.iter().enumerate().filter(|(_, f)| {
                f.name == current.name
                    && f.owner == current.owner
                    && f.module_path() == current.module_path()
            });
            let (index, _) = candidates.next()?;
            candidates.next().is_none().then_some(index)
        });
        self.trace_map_stale = self.trace_map.is_some();
        self.install_document(fresh, index)
    }

    pub(super) fn copy_conflict(&mut self) -> Result<()> {
        let doc = self.document.as_ref().context("No open document")?;
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Choose a parent folder for the Rust file and its graph copy")
            .pick_folder()
        {
            let path = doc.save_copy(
                &folder,
                self.function,
                &self.graph,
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
            self.active_cargo_configuration = None;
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
        self.active_cargo_configuration = None;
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

    fn save_cargo_configuration(&mut self, name: &str, cx: &mut Context<Self>) -> Result<()> {
        ensure!(!name.is_empty(), "Enter a configuration name");
        let project = self
            .project
            .as_ref()
            .context("Open a Cargo workspace first")?;
        let (package_index, target_index) = self.target.context("Select a Cargo target")?;
        let package = project
            .packages
            .get(package_index)
            .context("Selected Cargo package no longer exists")?;
        let target = package
            .targets
            .get(target_index)
            .context("Selected Cargo target no longer exists")?;
        let package_root = package
            .manifest_path
            .parent()
            .context("Missing Cargo package directory")?;
        let working_directory = self
            .cargo_config_working_directory
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let working_directory = if working_directory.is_empty() {
            package_root.to_owned()
        } else {
            let path = PathBuf::from(working_directory);
            if path.is_absolute() {
                path
            } else {
                package_root.join(path)
            }
        }
        .canonicalize()?;
        ensure!(
            working_directory.is_dir(),
            "Cargo working directory must be an existing folder"
        );
        let configuration = project::CargoConfiguration {
            name: name.to_owned(),
            manifest: project.workspace_root.join("Cargo.toml"),
            package_id: package.id().to_owned(),
            target_name: target.name.clone(),
            target_kind: target.kind.clone(),
            action: self.cargo_config_action,
            test_scope: self.cargo_config_test_scope,
            test_filter: self
                .cargo_config_test_filter
                .read(cx)
                .value()
                .trim()
                .to_owned(),
            features: parse_features(self.cargo_config_features.read(cx).value()),
            cargo_arguments: parse_json_arguments(
                self.cargo_config_cargo_arguments.read(cx).value(),
                "Cargo arguments",
            )?,
            program_arguments: parse_json_arguments(
                self.cargo_config_program_arguments.read(cx).value(),
                "Program/test arguments",
            )?,
            working_directory,
        };
        project.configured_command(&configuration)?;
        self.settings.cargo_configurations.retain(|existing| {
            existing.manifest != configuration.manifest || existing.name != configuration.name
        });
        self.settings
            .cargo_configurations
            .push(configuration.clone());
        self.settings.save()?;
        self.active_cargo_configuration = Some(configuration);
        self.set_status(format!(
            "Cargo configuration `{name}` saved in user settings"
        ));
        Ok(())
    }

    pub(super) fn activate_cargo_configuration(
        &mut self,
        configuration: project::CargoConfiguration,
    ) -> Result<()> {
        let project = self
            .project
            .as_ref()
            .context("Open a Cargo workspace first")?;
        ensure!(
            configuration.manifest == project.workspace_root.join("Cargo.toml"),
            "Configuration belongs to a different workspace"
        );
        let target = project
            .target_index(
                &configuration.package_id,
                &configuration.target_name,
                &configuration.target_kind,
            )
            .context("Configuration target no longer exists")?;
        // Resolve the configuration before changing the active target.
        project.configured_command(&configuration)?;
        self.target = Some(target);
        self.active_cargo_configuration = Some(configuration.clone());
        self.set_status(format!(
            "Cargo configuration `{}` selected",
            configuration.name
        ));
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
            if self.target != Some(target) {
                self.active_cargo_configuration = None;
            }
            self.target = Some(target);
        }
        self.install_document(Document::open(&path)?, index)
    }

    pub(super) fn focus_debug_node(
        &mut self,
        function_id: &str,
        node_id: crate::graph::NodeId,
    ) -> Result<()> {
        let trace_function = self
            .trace_map
            .as_ref()
            .filter(|_| !self.trace_map_stale)
            .and_then(|map| {
                map.functions
                    .iter()
                    .find(|function| function.id == function_id)
            })
            .cloned()
            .context("The stopped frame has no current graph source mapping")?;
        let source = Document::open(&trace_function.source_path)?;
        let function_index = source
            .functions
            .items
            .iter()
            .position(|function| function.item_range.start == trace_function.source_range.start)
            .context("The graph function no longer exists in its Rust source")?;
        let already_open = self.document.as_ref().is_some_and(|document| {
            same_file(&document.path, &trace_function.source_path)
                && self.function == function_index
        });
        if !already_open {
            self.open_source(&trace_function.source_path, Some(function_index))?;
        }
        ensure!(
            self.graph.nodes.contains_key(&node_id),
            "The stopped graph node is unavailable in the current document"
        );
        self.canvas_state.selection.clear();
        self.selected = Some(node_id);
        self.frame_selection();
        self.canvas_state.hovered_pin = None;
        Ok(())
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
        if !self.graph_needs_save()
            && let Some(current) = &self.document
        {
            self.graph_histories.park(
                current,
                self.function,
                std::mem::take(&mut self.edit_history),
            );
        }
        let history = self.graph_histories.resume(&doc, index);
        self.function = index;
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|tab| **tab == doc.path || same_file(tab, &doc.path))
        {
            tab.clone_from(&doc.path);
        } else {
            self.tabs.push(doc.path.clone());
        }
        self.status = match doc.read_only_reason() {
            Some(reason) => format!("Read only. {reason}"),
            None => format!(
                "Opened {}",
                doc.path.file_name().unwrap_or_default().to_string_lossy()
            ),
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
        if self.sidebar.event_graph {
            self.refresh_event_graph();
        }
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
        if self.sidebar.event_graph {
            self.refresh_event_graph();
        }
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
            self.moved_fields.extend(super::ownership::field_moves(
                problem,
                doc,
                &spans,
                &lines,
                &self.graph,
            ));
            if let Some(conflict) = super::ownership::Conflict::map(problem, doc, &spans, &lines) {
                for site in &conflict.sites {
                    self.node_issues
                        .entry(site.id)
                        .or_insert_with(|| format!("{} · {}", conflict.code, site.label));
                }
                self.ownership.push(conflict);
            }
            if let Some(loc) = &problem.location
                && loc.matches_file(&doc.path, &identity)
                && let Some(at) = loc.offset(&doc.source, &lines)
                && let Some(id) = spans.node_at(at)
            {
                // A valid Empty String operation is not itself unused: Rust
                // is warning about a local whose initial value is overwritten.
                let id = if problem.code.as_deref() == Some("unused_assignments")
                    && self.graph.nodes[&id].empty_string_card_source().is_some()
                {
                    let mut uses = self.graph.links.iter().filter(|link| link.from.node == id);
                    match (uses.next(), uses.next()) {
                        (Some(link), None)
                            if link.to.slot == 1
                                && self.graph.nodes[&link.to.node].kind == Kind::RustLet =>
                        {
                            link.to.node
                        }
                        _ => id,
                    }
                } else {
                    id
                };

                let mut message = format!("{}: {}", problem.severity.label(), problem.message);
                if let Some(location) = super::visual_macros::diagnostic_location(&self.graph, id) {
                    message.push_str(&format!(" · {location}"));
                }
                self.node_issues.entry(id).or_insert(message);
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
    fn trace_map(&self) -> Result<project::tracing::TraceMap> {
        let mut trace_map = if let Some(project) = &self.project {
            project_trace_map(project, self.document.as_ref())?
        } else if let Some(document) = &self.document {
            let mut trace_map = project::tracing::TraceMap::new();
            add_document_to_trace_map(&mut trace_map, "active document", &[], document)?;
            trace_map
        } else {
            let mut trace_map = project::tracing::TraceMap::new();
            let compilation = self.plugins.compile_mapped(&self.graph)?;
            let source_range = 0..compilation.code.len();
            let nodes = compilation
                .nodes
                .entries()
                .map(|(source_range, id)| project::tracing::TraceNode {
                    id,
                    source_range: source_range.clone(),
                })
                .collect();
            record_variable_reads(&mut trace_map, "standalone::main", &self.graph);
            trace_map.add_function(project::tracing::TraceFunction {
                id: "standalone::main".into(),
                name: "main".into(),
                source_path: PathBuf::from("blueprint-graph://main"),
                source_range,
                nodes,
            })?;
            trace_map
        };
        for watch in &self.settings.graph_watches {
            let Some(function_id) = graph_function_id(&trace_map, &watch.path, &watch.target)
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
                        let mut calls = self.calls.clone();
                        if let Some(document) = &self.document {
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
                                std::fs::read_to_string(&watch.path)
                                    .ok()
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
        if self.job.as_ref().is_some_and(|job| job.is_debug_session()) {
            if self.debug_snapshot.is_some() {
                self.send_debug_command(project::DebugCommand::Continue);
            }
        } else {
            self.execute_mode(false, false, true, false, cx);
        }
    }

    pub(super) fn open_test_failure(&mut self, index: usize, open_function: bool) -> Result<()> {
        let failure = self
            .test_failures
            .get(index)
            .context("Test result expired. Run the test again.")?
            .clone();
        let path = failure
            .source
            .as_ref()
            .context("Cargo did not report a source location for this test failure")?
            .clone();
        if open_function && let Some(function_name) = &failure.tested_function {
            let source = std::fs::read_to_string(&path)?;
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
        let test_name = self
            .test_failures
            .get(index)
            .context("Test result expired. Run the test again.")?
            .name
            .clone();
        let mut configuration = self
            .test_failures
            .get(index)
            .and_then(|failure| failure.configuration.clone())
            .or_else(|| self.active_cargo_configuration.clone())
            .filter(|configuration| configuration.action == project::CargoAction::Test)
            .context("Select a Cargo Test configuration before rerunning a failed test")?;
        let project = self
            .project
            .as_ref()
            .context("Open the test workspace first")?;
        project.configured_command(&configuration)?;
        self.target = Some(
            project
                .target_index(
                    &configuration.package_id,
                    &configuration.target_name,
                    &configuration.target_kind,
                )
                .context("The test target no longer exists")?,
        );
        configuration.test_filter = test_name;
        self.active_cargo_configuration = Some(configuration);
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
            self.apply_argument(cx)?;
            self.changed();
            // Rust files imported from disk may already contain a type error.
            // Allow Cargo to explain it without rewriting an invalid graph.
            let check_saved = check
                && self.project.is_some()
                && self.document.is_some()
                && !self.graph_needs_save();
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
            let debug_root = self.debugger_root();
            let running_test = self
                .active_cargo_configuration
                .as_ref()
                .is_some_and(|configuration| configuration.action == project::CargoAction::Test);
            ensure!(
                !force_debug || !running_test,
                "Select a Cargo Run target before starting a DAP debug session"
            );
            let debug_candidates: Vec<_> = self
                .settings
                .breakpoints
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
                .settings
                .graph_watches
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
                    self.settings.expression_watches.clone()
                };
            let needs_debug = force_debug
                || (!ignore_debug_settings
                    && (!debug_candidates.is_empty()
                        || !graph_watch_candidates.is_empty()
                        || !expression_watch_candidates.is_empty()));
            ensure!(
                !needs_debug || self.project.is_some(),
                "Source breakpoints and pin watches require an open Cargo project"
            );
            let debug_adapter = self.settings.dap_adapter.clone();
            let trace_map = (trace || needs_debug)
                .then(|| self.trace_map())
                .transpose()?;
            let mut debug_breakpoints = Vec::new();
            let mut debug_watches = Vec::new();
            if let Some(trace_map) = trace_map.as_ref() {
                for breakpoint in &debug_candidates {
                    let line = breakpoint.graph_target.as_ref().map_or_else(
                        || Some(breakpoint.line),
                        |target| graph_breakpoint_line(trace_map, &breakpoint.path, target),
                    );
                    let trace_node = breakpoint.graph_target.as_ref().and_then(|target| {
                        graph_function_id(trace_map, &breakpoint.path, target)
                            .map(|function_id| (function_id, target.node))
                    });
                    if let Some(line) = line {
                        self.settings
                            .breakpoints
                            .set_unbound_reason(breakpoint.id, None);
                        self.settings
                            .breakpoints
                            .set_adapter_location(breakpoint.id, None, None);
                        debug_breakpoints.push(project::DebugBreakpoint {
                            id: breakpoint.id,
                            path: breakpoint.path.clone(),
                            line,
                            trace_node,
                            condition: breakpoint.condition.clone(),
                            hit_condition: breakpoint.hit_condition.clone(),
                            log_message: breakpoint.log_message.clone(),
                        });
                    } else {
                        self.settings.breakpoints.set_unbound_reason(
                            breakpoint.id,
                            Some("Graph node has no executable Rust source range".into()),
                        );
                    }
                }
                debug_watches.extend(self.pin_debug_watches(trace_map, &graph_watch_candidates));
                debug_watches.extend(expression_watch_candidates.iter().map(|watch| {
                    project::DebugWatch {
                        inline_offset: None,
                        id: watch.id,
                        function_id: None,
                        name: watch.expression.clone(),
                        expression: watch.expression.clone(),
                    }
                }));
                if !debug_candidates.is_empty() {
                    self.settings.save()?;
                }
            }
            let debugging = force_debug
                || (!ignore_debug_settings
                    && (!debug_breakpoints.is_empty() || !debug_watches.is_empty()));
            if debugging {
                super::trace_view::clear_debug_object_registry(
                    &mut self.trace_debug_objects,
                    &mut self.trace_debug_object_keys,
                    &mut self.trace_debug_object_filter,
                );
            }
            ensure!(
                debug_candidates.is_empty() || !debug_breakpoints.is_empty(),
                "None of the enabled breakpoints maps to executable source"
            );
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
                    let configuration = self.active_cargo_configuration.as_ref().filter(|config| {
                        config.action == project::CargoAction::Check
                            && config.manifest == project.workspace_root.join("Cargo.toml")
                            && project.target_index(
                                &config.package_id,
                                &config.target_name,
                                &config.target_kind,
                            ) == Some((p, t))
                    });
                    project::check_cargo(
                        if let Some(configuration) = configuration {
                            project.configured_command(configuration)?
                        } else {
                            project.check_command()
                        },
                        project.workspace_root.clone(),
                        (),
                    )?
                } else if debugging {
                    let adapter = match debug_adapter
                        .clone()
                        .or(crate::project::dap_adapter::resolve_installed())
                    {
                        Some(adapter) => adapter,
                        None => {
                            self.set_status(format!(
                                "Downloading DAP adapter… {}",
                                crate::project::dap_adapter::missing_hint()
                            ));
                            cx.spawn(async move |editor, cx| {
                                let installed = crate::project::dap_adapter::install().await;
                                editor
                                    .update(cx, |editor, cx| {
                                        match installed {
                                            Ok(path) => editor.set_status(format!(
                                                "DAP adapter installed · {} · press Debug again",
                                                path.display()
                                            )),
                                            Err(_) => editor.set_status(
                                                "DAP adapter install failed · check connection and press Debug again".into(),
                                            ),
                                        }
                                        cx.notify();
                                    })
                                    .ok();
                            })
                            .detach();
                            return Ok(());
                        }
                    };
                    ensure!(
                        adapter.is_file(),
                        "DAP adapter does not exist: {}",
                        adapter.display()
                    );
                    for breakpoint in &debug_breakpoints {
                        self.settings
                            .breakpoints
                            .set_adapter_location(breakpoint.id, None, None);
                    }
                    let package = &project.packages[p];
                    let target = &package.targets[t];
                    ensure!(
                        target.run_flag().is_some(),
                        "Choose an executable Cargo target before debugging"
                    );
                    project::debug_cargo(
                        package.debug_command(target)?,
                        project.workspace_root.clone(),
                        target.name.clone(),
                        adapter.to_owned(),
                        debug_breakpoints,
                        trace_map.clone().context("Debug trace map is missing")?,
                        (),
                    )?
                } else if let Some(trace_map) = trace_map {
                    let pkg = &project.packages[p];
                    let target = &pkg.targets[t];
                    let configuration = self.active_cargo_configuration.as_ref().filter(|config| {
                        matches!(
                            config.action,
                            project::CargoAction::Run | project::CargoAction::Test
                        ) && config.manifest == project.workspace_root.join("Cargo.toml")
                            && project.target_index(
                                &config.package_id,
                                &config.target_name,
                                &config.target_kind,
                            ) == Some((p, t))
                    });
                    project::run_cargo_traced(
                        if let Some(configuration) = configuration {
                            project.configured_command(configuration)?
                        } else {
                            pkg.command(target)?
                        },
                        project.workspace_root.clone(),
                        project.target_directory.join("blueprint-traces"),
                        trace_map,
                        (),
                    )?
                } else {
                    let pkg = &project.packages[p];
                    let target = &pkg.targets[t];
                    let configuration = self.active_cargo_configuration.as_ref().filter(|config| {
                        matches!(
                            config.action,
                            project::CargoAction::Run | project::CargoAction::Test
                        ) && config.manifest == project.workspace_root.join("Cargo.toml")
                            && project.target_index(
                                &config.package_id,
                                &config.target_name,
                                &config.target_kind,
                            ) == Some((p, t))
                    });
                    project::run_cargo_interactive(
                        if let Some(configuration) = configuration {
                            project.configured_command(configuration)?
                        } else {
                            pkg.command(target)?
                        },
                        project.workspace_root.clone(),
                        configuration
                            .filter(|config| config.action == project::CargoAction::Run)
                            .and_then(|_| project.self_run_target(target)),
                        (),
                    )?
                }
            } else if let Some(trace_map) = trace_map {
                project::run_traced(
                    self.plugins.compile(&self.graph)?,
                    self.plugins.setup(&self.graph)?,
                    trace_map,
                    (),
                )?
            } else {
                project::run(
                    self.plugins.compile(&self.graph)?,
                    self.plugins.setup(&self.graph)?,
                    (),
                )?
            };
            if debugging {
                job.debug_command(project::DebugCommand::ReplaceWatches(debug_watches))?;
            }
            self.problems.clear();
            self.problem = Default::default();
            self.refresh_node_issues();
            self.console.clear();
            self.test_failures.clear();
            self.show_tab(if trace || debugging {
                Tab::Trace
            } else {
                Tab::Console
            });
            self.checks.start(check && self.project.is_some());
            self.trace_map = job.trace_map.clone();
            self.trace_events.clear();
            super::trace_view::clear_debug_object_registry(
                &mut self.trace_debug_objects,
                &mut self.trace_debug_object_keys,
                &mut self.trace_debug_object_filter,
            );
            self.trace_selection_sequence = None;
            self.last_node_execution.clear();
            self.debugger_stopped_nodes.clear();
            self.debug_snapshot = None;
            self.debug_hover_watch = None;
            self.debug_stop_history.clear();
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
            self.trace_paused_events.clear();
            self.trace_view_paused = false;
            self.trace_instance_filter = None;
            self.trace_task_filter = None;
            self.trace_await_resumes_only = false;
            self.trace_map_stale = false;
            self.trace_history_full_noted = false;
            self.job = Some(job);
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
        if check && self.project.is_some() && result.is_err() {
            self.checks.cargo = super::checks::Phase::Failed;
        }
        self.report(result);
        if !self.preflight.is_empty() || !self.graph.http_issues(&self.handlers).is_empty() {
            self.show_tab(Tab::Problems);
        }
    }
    fn receive_trace_event(&mut self, event: project::tracing::TraceEvent) -> bool {
        if self
            .trace_map
            .as_ref()
            .is_some_and(|map| map.build_id != event.build_id)
        {
            self.trace_map = None;
            self.trace_events.clear();
            super::trace_view::clear_debug_object_registry(
                &mut self.trace_debug_objects,
                &mut self.trace_debug_object_keys,
                &mut self.trace_debug_object_filter,
            );
            self.trace_selection_sequence = None;
            self.trace_paused_events.clear();
            self.trace_view_paused = false;
            self.trace_instance_filter = None;
            self.trace_task_filter = None;
            self.trace_await_resumes_only = false;
            self.trace_map_stale = false;
            self.console.push_str(
                "Trace event ignored · build identity does not match the active source map.\n",
            );
            return true;
        }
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
        super::trace_view::update_debug_object_registry(
            &mut self.trace_debug_objects,
            &mut self.trace_debug_object_keys,
            &mut self.trace_debug_object_filter,
            &event,
        );
        if previous_instance.is_some() && self.trace_debug_object_filter.is_none() {
            // Release the runtime breakpoint filter together with the UI selection.
            self.select_debug_object(None);
        }
        if let (project::tracing::TraceEventKind::NodeEnter, Some(node)) =
            (&event.kind, event.node_id)
        {
            let executed_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            self.last_node_execution
                .insert((event.function_id.clone(), node), executed_at);
            self.debugger_stopped_nodes
                .remove(&(event.function_id.clone(), node));
        }
        if self.trace_events.len() == 512 && !self.trace_history_full_noted {
            self.console.push_str(
                "Trace history buffer is full · older events are being discarded (512-event limit).\n",
            );
            self.trace_history_full_noted = true;
        }
        if let Some(entry) = self.debug_stop_history.back_mut()
            && self
                .debug_snapshot
                .as_ref()
                .is_some_and(|stop| stop.stop_sequence == entry.snapshot.stop_sequence)
        {
            entry.trace_sequence = Some(event.sequence);
        }
        self.trace_events.push_back(event);
        while self.trace_events.len() > 512 {
            if let Some(expired) = self.trace_events.pop_front()
                && !self.trace_view_paused
                && self.trace_selection_sequence == Some(expired.sequence)
            {
                self.trace_selection_sequence = None;
                self.status = "Selected event expired from Trace history".into();
            }
        }
        true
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
        while self.job.is_some() {
            let (pending_trace_events, run_event, final_trace_events) = {
                let job = self.job.as_ref().expect("checked above");
                let pending_trace_events = job.trace_events.try_iter().collect::<Vec<_>>();
                let run_event = job.events.try_recv();
                let final_trace_events = if matches!(&run_event, Ok(RunEvent::Finished(_))) {
                    job.trace_events.try_iter().collect()
                } else {
                    Vec::new()
                };
                (pending_trace_events, run_event, final_trace_events)
            };
            for event in pending_trace_events {
                dirty |= self.receive_trace_event(event);
            }
            match run_event {
                Ok(RunEvent::Output(text)) => {
                    self.console.push_str(&text);
                    self.console_scroll.scroll_to_bottom();
                }
                Ok(RunEvent::Problem(problem)) => {
                    if self.checks.accepts_results() && !self.problems.contains(&problem) {
                        self.problems.push(*problem);
                        self.refresh_node_issues();
                    }
                }
                Ok(RunEvent::BreakpointResolution { id, line, message }) => {
                    self.settings
                        .breakpoints
                        .set_adapter_location(id, line, message);
                }
                Ok(RunEvent::DebugSnapshot(Some(snapshot))) => {
                    if snapshot.stop_sequence != 0 {
                        let mut recorded = snapshot.clone();
                        recorded.watches.retain(|watch| watch.id != u64::MAX);
                        if let Some(entry) = self
                            .debug_stop_history
                            .back_mut()
                            .filter(|entry| entry.snapshot.stop_sequence == snapshot.stop_sequence)
                        {
                            // Trace events and lazy DAP variable expansion can refresh the
                            // snapshot after the stop was first recorded. Keep that data with
                            // the history row instead of freezing the initial, partial copy.
                            if entry.snapshot.thread_id == recorded.thread_id
                                && entry.snapshot.selected_frame_id == recorded.selected_frame_id
                            {
                                entry.snapshot = recorded;
                            } else {
                                entry.inspected_frames.insert((recorded.thread_id, recorded.selected_frame_id), recorded);
                            }
                        } else {
                            let timestamp_millis = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_millis();
                            self.debug_stop_history
                                .push_back(super::DebugStopHistoryEntry {
                                    pin_previews: Default::default(),
                                    snapshot: recorded,
                                    inspected_frames: Default::default(),
                                    trace_sequence: self
                                        .trace_events
                                        .back()
                                        .map(|event| event.sequence),
                                    timestamp_millis,
                                });
                            self.trace_selection_sequence = None;
                            self.selected_debug_stop_sequence = Some(snapshot.stop_sequence);
                            while self.debug_stop_history.len() > 64 {
                                self.debug_stop_history.pop_front();
                            }
                        }
                        if let Some(entry) = self.debug_stop_history.back_mut() {
                            entry.remember_pin_preview(&snapshot);
                        }
                    }
                    // Evaluations and lazy variable loads refresh the same stop. They
                    // must not reset the camera, selection or the active pin hover.
                    let new_stop = self
                        .debug_snapshot
                        .as_ref()
                        .is_none_or(|old| old.stop_sequence != snapshot.stop_sequence);
                    let focus_changed = self.debug_snapshot.as_ref().is_none_or(|old| {
                        new_stop
                            || old.thread_id != snapshot.thread_id
                            || old.selected_frame_id != snapshot.selected_frame_id
                            || old.executed_node != snapshot.executed_node
                    });
                    if new_stop {
                        self.debugger_stopped_nodes.clear();
                    }
                    if new_stop && let Some((function_id, node_id)) = &snapshot.executed_node {
                        let executed_at = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis();
                        self.last_node_execution
                            .insert((function_id.clone(), *node_id), executed_at);
                        self.debugger_stopped_nodes
                            .insert((function_id.clone(), *node_id));
                    }
                    if focus_changed && let Some((function_id, node_id)) = &snapshot.executed_node {
                        if let Err(error) = self.focus_debug_node(function_id, *node_id) {
                            if !self.trace_map_stale {
                                self.status = format!("Debugger graph · {error:#}");
                            }
                        }
                    } else if focus_changed
                        && !new_stop
                        && snapshot.executed_node.is_none()
                        && let Some(frame) = snapshot
                            .frames
                            .iter()
                            .find(|frame| frame.id == snapshot.selected_frame_id)
                        && let (Some(path), Some(line)) = (&frame.source, frame.line)
                    {
                        self.navigate_to_debug_frame(path, line);
                    }
                    self.debug_snapshot = Some(snapshot);
                    self.update_debug_hover_watch(self.canvas_state.hovered_pin);
                }
                Ok(RunEvent::DebugSnapshot(None)) => {
                    if self.debug_snapshot.as_ref().is_some_and(|stop| {
                        self.selected_debug_stop_sequence == Some(stop.stop_sequence)
                    }) {
                        self.selected_debug_stop_sequence = None;
                    }
                    self.debugger_stopped_nodes.clear();
                    self.debug_snapshot = None;
                    self.debug_hover_watch = None;
                }
                Ok(RunEvent::Finished(result)) => {
                    for event in final_trace_events {
                        self.receive_trace_event(event);
                    }
                    self.job = None;
                    self.debug_snapshot = None;
                    self.debug_hover_watch = None;
                    super::trace_view::clear_debug_object_registry(
                        &mut self.trace_debug_objects,
                        &mut self.trace_debug_object_keys,
                        &mut self.trace_debug_object_filter,
                    );
                    self.checks.finish(result.as_deref().ok());
                    let outcome = result.unwrap_or_else(|e| format!("{e:#}"));
                    if outcome.starts_with("Tests failed")
                        && self.checks.accepts_results()
                        && let Some(project) = &self.project
                    {
                        let configuration =
                            self.active_cargo_configuration
                                .as_ref()
                                .filter(|configuration| {
                                    configuration.action == project::CargoAction::Test
                                });
                        let mut failures = super::test_results::parse(
                            &self.console,
                            project,
                            configuration.map(|configuration| configuration.package_id.as_str()),
                            configuration
                                .map_or(project::CargoTestScope::Target, |configuration| {
                                    configuration.test_scope
                                }),
                        );
                        for failure in &mut failures {
                            failure.configuration = configuration.cloned();
                        }
                        self.test_failures = failures;
                    }
                    self.console.push_str(&format!("\n{outcome}\n"));
                    self.console_scroll.scroll_to_bottom();
                    if self.checks.accepts_results() {
                        self.status = outcome;
                        if !self.test_failures.is_empty() {
                            self.show_tab(Tab::Problems);
                        }
                    } else {
                        self.trace_map = None;
                        self.trace_events.clear();
                        self.trace_selection_sequence = None;
                        self.last_node_execution.clear();
                        self.debugger_stopped_nodes.clear();
                        self.trace_paused_events.clear();
                        self.trace_view_paused = false;
                        self.trace_instance_filter = None;
                        self.trace_task_filter = None;
                        self.trace_await_resumes_only = false;
                        self.trace_map_stale = false;
                        self.console
                            .push_str("Stale result · source changed during the job.\n");
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.job = None;
                    self.trace_map = None;
                    self.trace_events.clear();
                    super::trace_view::clear_debug_object_registry(
                        &mut self.trace_debug_objects,
                        &mut self.trace_debug_object_keys,
                        &mut self.trace_debug_object_filter,
                    );
                    self.trace_selection_sequence = None;
                    self.last_node_execution.clear();
                    self.debugger_stopped_nodes.clear();
                    self.debug_snapshot = None;
                    self.trace_paused_events.clear();
                    self.trace_view_paused = false;
                    self.trace_instance_filter = None;
                    self.trace_task_filter = None;
                    self.trace_await_resumes_only = false;
                    self.trace_map_stale = false;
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
            if let Err(error) = self.settings.save_action_preferences() {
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
                self.document
                    .as_ref()
                    .is_some_and(|document| document.path == path),
                "The source file changed while the test form was open"
            );
            let source = self.live_source()?;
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
            self.write_outline_source(updated, Document::save_source)?;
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
        let inspect_offset = interactive && std::env::var_os("RUST_BLUEPRINT_TEST_PIN_OFFSET").is_some();
        let code = if inspect_offset {
            code.replace("let mut total = 0;", "let mut total = 0; let y = 15usize; let width = 20usize; let x = 5usize;")
                .replace("total += 20;", "inspect_offset(y * width + x); total += 20;")
                + "\nfn inspect_offset(index: usize) { std::hint::black_box(index); }\n"
        } else { code };
        let inspect_fields = interactive && std::env::var_os("RUST_BLUEPRINT_TEST_PIN_FIELDS").is_some();
        let slow_flow = interactive && std::env::var_os("RUST_BLUEPRINT_TEST_SLOW_FLOW").is_some();
        let code = if slow_flow {
            code.replace("total += 20;", "total += 20; std::thread::sleep(std::time::Duration::from_secs(90));")
        } else { code };
        let code = if inspect_fields {
            code.replace("let mut total = 0;", "let mut total = 0; let details = ((10, 20), [1, 2, 3, 4]);")
                .replace("total += 20;", "inspect(details); total += 20;")
                + "\nfn inspect(pair: ((i32, i32), [i32; 4])) { std::hint::black_box(pair); }\n"
        } else { code };
        std::fs::write(&path, &code)?;
        std::fs::write(
            &manifest,
            "[package]\nname='flow-check'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        )?;
        let project = CargoProject::open(&manifest)?;
        let target = project
            .preferred_target(&manifest)
            .context("missing target")?;
        let document = Document::open(&path)?;
        let map = project_trace_map(&project, Some(&document))?;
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
        let expected_nodes = ["+= 20", "for item", "match item", "+= 30"].map(|text| {
            let offset = code.find(text).unwrap();
            function
                .nodes
                .iter()
                .filter(|n| n.source_range.contains(&offset))
                .min_by_key(|n| n.source_range.len())
                .unwrap()
                .id
        });
        let bp = project::DebugBreakpoint {
            id: 1,
            path: document.identity.clone(),
            line: 5,
            trace_node: Some(identity.clone()),
            ..Default::default()
        };
        let package = &project.packages[target.0];
        let binary = &package.targets[target.1];
        let job = project::debug_cargo(
            package.debug_command(binary)?,
            root.to_owned(),
            binary.name.clone(),
            adapter,
            vec![bp],
            map,
            (),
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
            editor.settings.breakpoints.toggle_graph(
                &document.identity,
                breakpoints::GraphTarget {
                    function_name: "work".into(),
                    occurrence: 0,
                    node,
                },
            );
            editor
                .settings
                .expression_watches
                .push(breakpoints::ExpressionWatch {
                    id: 42,
                    expression: "total".into(),
                });
            editor.project = Some(project);
            editor.target = Some(target);
            editor
                .settings
                .expression_watches
                .push(breakpoints::ExpressionWatch {
                    id: 43,
                    expression: "doubled".into(),
                });
            ensure!(
                editor.settings.breakpoints.all()[0]
                    .path
                    .starts_with(editor.debugger_root().context("debug root")?),
                "graph breakpoint excluded from the project"
            );
            editor.install_document(document, Some(0))?;
            editor.show_tab(Tab::Trace);
            editor.checks.start(false);
            editor.trace_map = job.trace_map.clone();
            editor.trace_map_stale = false;
            if inspect_offset && std::env::var_os("RUST_BLUEPRINT_TEST_OFFSET_WATCH").is_some() {
                let input = crate::graph::Pin { node, slot: 1 };
                let output = editor.graph.links.iter().find(|link| link.to == input)
                    .context("missing index wire")?.from;
                for (id, pin, is_output) in [(44, input, false), (45, output, true)] {
                    let source = &editor.graph.nodes[&pin.node];
                    let label = source.pin(pin.slot, is_output).context("index pin")?.0;
                    editor.settings.graph_watches.push(breakpoints::GraphWatch {
                        id, path: editor.source_identity(),
                        target: breakpoints::GraphTarget {
                            function_name: "work".into(), occurrence: 0, node: pin.node,
                        },
                        slot: pin.slot, output: is_output, trace_node: None, trace_only: false,
                        type_name: None, name: format!("{} · {label}", source.display_name()),
                        expression: crate::compiler::debug_pin_expression(&editor.graph, output)?.context("index source")?,
                    });
                }
                editor.settings.next_watch_id = 46;
                let watches = editor.pin_debug_watches(editor.trace_map.as_ref().context("map")?, &editor.settings.graph_watches);
                ensure!(watches.len() == 2 && watches.iter().all(|w| w.inline_offset.is_some()), "missing offset previews");
                let mut combined = initial_watches;
                combined.extend(watches);
                job.debug_command(project::DebugCommand::ReplaceWatches(combined))?;
            } else {
                job.debug_command(project::DebugCommand::ReplaceWatches(initial_watches))?;
            }
            editor.job = Some(job);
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
                            setup(&mut editor, cx).unwrap();
                            if std::env::var_os("RUST_BLUEPRINT_TEST_CALL_STACK").is_some() {
                                editor.debug_pane = crate::gpui_editor::trace_view::DebugPane::CallStack;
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
                }).detach();
                cx.activate(true);
            });
            return Ok(());
        }
        run_window_test(
            |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                picker::init(cx);
                cx.open_window(
                    WindowOptions {
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(1000.), px(800.)),
                        ))),
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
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
                        if editor.job.is_none() {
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
                                    && editor.debug_stop_history.len() == stops,
                                "unexpected history after {stops} stops: {}",
                                editor.console
                            );
                            for (entry, expected) in editor
                                .debug_stop_history
                                .iter()
                                .zip(["10", "30", "30", "30"])
                            {
                                ensure!(
                                    entry.snapshot.watches.iter().all(|w| w.id != u64::MAX),
                                    "hover leaked into history"
                                );
                                ensure!(entry.pin_previews.iter().any(|pin| pin.expression == "total"
                                    && pin.value.value == expected && pin.frame == entry.snapshot.selected_frame_id),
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
                                let saved = editor.debug_stop_history[index].snapshot.clone();
                                let frame = saved.frames.iter().find(|f| f.id == saved.selected_frame_id)
                                    .context("missing recorded frame")?;
                                editor.navigate_recorded_frame(saved.stop_sequence, saved.thread_id, frame);
                                let pin = editor.graph.links.iter().filter(|link| link.to.node == node)
                                    .map(|link| link.from).find(|pin|
                                        crate::compiler::debug_pin_expression(&editor.graph, *pin)
                                            .ok().flatten().as_deref() == Some("total"))
                                    .with_context(|| format!("missing recorded total pin: stop {index} function {} selected {:?} status {} target {node:?} frame {frame:?}", editor.function, editor.selected, editor.status))?;
                                let hint = editor.graph_pin_debug_value(pin, true)
                                    .context("missing historical pin preview")?;
                                ensure!(hint.starts_with(&format!("Stop #{} · ", saved.stop_sequence))
                                    && hint.contains(&format!("= {expected} ·")), "wrong recorded hover {hint}");
                            }
                            let first = editor.debug_stop_history[0].snapshot.clone();
                            let caller = first.frames.iter().find(|frame| frame.name.contains("::main("))
                                .context("recorded caller missing")?;
                            editor.navigate_recorded_frame(first.stop_sequence, first.thread_id, caller);
                            let saved = editor.recorded_values(&editor.debug_stop_history[0])
                                .context("inspected caller was not retained")?;
                            ensure!(saved.selected_frame_id == caller.id
                                && !saved.locals.iter().any(|v| v.name == "doubled")
                                && saved.watches.iter().any(|w| w.id == 43 && w.value.is_empty()
                                    && w.error.as_deref().is_some_and(|e| e.contains("initialized"))),
                                "recorded caller values disagree with the live inspection");
                            ensure!(editor.function == 1
                                && editor.recorded_frame_selection == Some((first.stop_sequence, first.thread_id, caller.id))
                                && editor.debug_stop_history[0].snapshot == first,
                                "recorded navigation changed the original stop or lost the caller");
                            let breakpoint = editor.settings.breakpoints.all()[0].id;
                            let point = &editor.settings.breakpoints.all()[0];
                            editor.settings.graph_watches.push(breakpoints::GraphWatch {
                                id: 45, path: point.path.clone(), target: point.graph_target.clone().unwrap(),
                                slot: 1, output: false, trace_node: None, trace_only: false,
                                type_name: None, name: "Value".into(), expression: "item".into(),
                            });
                            editor.navigate_to_graph_watch(45)?;
                            ensure!(editor.function == 0 && editor.selected == Some(node)
                                && editor.canvas_state.focused_watch == Some(45)
                                && editor.status.contains("input"), "watch navigation missed the input");
                            editor.edit_breakpoint(breakpoint, cx);
                            ensure!(editor.tab == Tab::Trace
                                && editor.debug_pane == crate::gpui_editor::trace_view::DebugPane::Breakpoints
                                && editor.breakpoint_edit.as_ref().is_some_and(|draft| draft.id == breakpoint),
                                "editing a breakpoint did not reveal its form");
                            editor.pan = [-9000., -9000.];
                            editor.navigate_to_breakpoint(breakpoint);
                            ensure!(editor.function == 0 && editor.selected == Some(node)
                                && editor.pan != [-9000., -9000.],
                                "Go to Breakpoint failed to frame the original node: {}", editor.status);
                            return Ok(true);
                        }
                        let Some(stop) = editor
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
                            let map = editor.trace_map.as_ref().context("lost map")?;
                            ensure!(stop.reason == "step" && editor.function == function_index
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
                                ensure!(!stop.can_step() && editor.tab == Tab::Trace && editor.function == 1,
                                    "selecting caller lost the debugger or selected the wrong graph: {}", editor.status);
                                ensure!(editor.tabs.len() == 1, "frame selection duplicated a file tab: {:?}", editor.tabs);
                                ensure!(!stop.locals.iter().any(|v| v.name == "doubled"),
                                    "caller exposes a variable before its declaration: {:?}", stop.locals);
                                ensure!(stop.watches.iter().any(|w| w.id == 43 && w.value.is_empty()
                                    && w.error.as_deref().is_some_and(|e| e.contains("initialized"))),
                                    "caller exposed the not-yet-initialized watch: {:?}", stop.watches);
                                ensure!(editor.paused_location().and_then(|s| s.executed_node.as_ref()) == Some(&identity),
                                    "caller replaced the actual pause location");
                                ensure!(editor.debug_stop_history.len() == 1
                                    && editor.debug_stop_history[0].snapshot.selected_frame_id == origin,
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
                            ensure!(stop.can_step() && editor.function == 0 && editor.tab == Tab::Trace,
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
                                editor.graph.nodes.get(&node).map(|n| n.kind)
                            );
                        }
                        let pin = editor
                            .graph
                            .links
                            .iter()
                            .filter(|link| link.to.node == node)
                            .map(|link| link.from)
                            .find(|pin| {
                                crate::compiler::debug_pin_expression(&editor.graph, *pin)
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
                            let original = editor.graph.nodes[&node].position;
                            editor.graph.nodes.get_mut(&node).unwrap().position[0] += 60.;
                            editor.changed();
                            ensure!(!editor.trace_map_stale && !trace_view::wire_highlights(editor).current.is_empty(),
                                "moving a node invalidated the current branch");
                            editor.history(false);
                            ensure!(!editor.trace_map_stale && editor.graph.nodes[&node].position == original,
                                "undoing the layout edit invalidated the current branch");
                        }
                        editor.pan = [-9000., -9000.];
                        editor.selected = None;
                        editor.focus_current_stop();
                        ensure!(editor.selected == paused_node && editor.pan != [-9000., -9000.]
                            && editor.debug_snapshot.as_ref().map(|stop| stop.stop_sequence) == Some(last),
                            "refocusing the current frame moved the debugger or lost the node");
                        stops += 1;
                        key = Some(if stops < expected_nodes.len() {
                            "f10"
                        } else {
                            "shift-f11"
                        });
                        Ok(false)
                    })??;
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
        let document = Document::open(&path)?;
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
        let job = project::run_traced(source.into(), Default::default(), map.clone(), ())?;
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
        let document = Document::open(&source_path)?;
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
            graph_function_id(&map, &source_path, &graph_target).as_deref(),
            Some(function.id.as_str())
        );
        assert!(graph_breakpoint_line(&map, &source_path, &graph_target).is_some());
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

        let map = project_trace_map(&project, None)?;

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

        let map = project_trace_map(&project, None)?;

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
