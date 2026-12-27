//! Project navigation, document activation and source mapping.
use crate::{
    Document,
    graph::{Graph, NodeId},
    project::{self, CargoProject, rust_modules::ModuleTree},
    session::EditorSession,
};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};

pub struct OpenedDocument {
    pub camera: Option<([f32; 2], f32, Option<NodeId>)>,
    pub status: String,
    pub constructors_changed: bool,
}

pub enum OpenedWorkspace {
    Standalone,
    Cargo {
        manifest: PathBuf,
        opened: OpenedDocument,
    },
}

impl EditorSession {
    pub fn ensure_switch_allowed(&self) -> Result<()> {
        ensure!(self.job.is_none(), "Stop Cargo before switching projects");
        Ok(())
    }

    // Prepare everything off to the side. A failed load must leave the current
    // graph, analyzer, histories and debugger intact.
    fn new_workspace(services: crate::ports::Services, graph: Graph) -> Self {
        Self::new(
            graph,
            Default::default(),
            crate::analysis::Analyzer::new(
                services.analyzer,
                services.documents,
                services.std_source_path,
            ),
        )
    }

    fn activate_workspace(&mut self, mut next: Self) {
        next.plugins = std::mem::take(&mut self.plugins);
        next.standard = self.standard.take();
        next.execution_preferences = std::mem::take(&mut self.execution_preferences);
        *self = next;
    }

    pub fn open_plugin_sample(
        &mut self,
        services: crate::ports::Services,
        index: usize,
    ) -> Result<()> {
        self.ensure_switch_allowed()?;
        let graph = self
            .plugins
            .items
            .get(index)
            .context("Missing plugin")?
            .sample()?;
        self.activate_workspace(Self::new_workspace(services, graph));
        Ok(())
    }

    pub fn open_workspace(
        &mut self,
        services: crate::ports::Services,
        path: &Path,
    ) -> Result<OpenedWorkspace> {
        self.ensure_switch_allowed()?;
        let migrated;
        let manifest = if path.extension().is_some_and(|e| e == "blueprint") {
            let graph = project::open_using(services.documents, path, &self.plugins)?;
            if !crate::http_api::graph::needs_server(&graph) {
                let mut next = Self::new_workspace(services, graph);
                next.standalone = Some(path.into());
                self.activate_workspace(next);
                return Ok(OpenedWorkspace::Standalone);
            }
            migrated = project::migrate_http_project_using(
                path,
                path.parent().context("Missing folder")?,
                &self.plugins,
                services.documents,
                services.project_artifacts,
            )?;
            migrated.as_path()
        } else {
            path
        };
        let project = CargoProject::open_blueprint_using(
            manifest,
            services.command_output,
            services.manifests,
        )?;
        let target = project
            .preferred_target(manifest)
            .context("Project has no Cargo target")?;
        let source = services
            .documents
            .canonicalize(&project.packages[target.0].targets[target.1].src_path)?;
        let doc = Document::open_with(services.documents, &source)?;
        let manifest = project.workspace_root.join("Cargo.toml");
        let mut next = Self::new_workspace(services, Graph::empty());
        next.project = Some(project);
        next.target = Some(target);
        let opened = next.install_document(services.documents, doc, None)?;
        self.activate_workspace(next);
        Ok(OpenedWorkspace::Cargo { manifest, opened })
    }

    pub fn open_target(
        &mut self,
        store: &dyn crate::ports::DocumentStore,
        target: (usize, usize),
    ) -> Result<OpenedDocument> {
        let source = &self
            .project
            .as_ref()
            .context("Open a project")?
            .packages
            .get(target.0)
            .and_then(|package| package.targets.get(target.1))
            .context("Target no longer exists")?
            .src_path;
        let path = self.source_in_workspace(store, source)?;
        let opened = self.install_source(store, &path, None, Some(target))?;
        self.active_cargo_configuration = None;
        Ok(opened)
    }

    pub fn open_source(
        &mut self,
        store: &dyn crate::ports::DocumentStore,
        path: &Path,
        index: Option<usize>,
    ) -> Result<OpenedDocument> {
        let path = self.source_in_workspace(store, path)?;
        let target = self.target_for_source(store, &path);
        self.install_source(store, &path, index, target)
    }

    fn install_source(
        &mut self,
        store: &dyn crate::ports::DocumentStore,
        path: &Path,
        index: Option<usize>,
        target: Option<(usize, usize)>,
    ) -> Result<OpenedDocument> {
        let doc = Document::open_with(store, path)?;
        let previous = self.target;
        self.target = target.or(previous);
        match self.install_document(store, doc, index) {
            Ok(opened) => {
                if self.target != previous {
                    self.active_cargo_configuration = None;
                }
                Ok(opened)
            }
            Err(error) => {
                self.target = previous;
                Err(error)
            }
        }
    }

    pub fn select_failed_test(&mut self, index: usize) -> Result<()> {
        let failure = self
            .test_failures
            .get(index)
            .context("Test result expired. Run the test again.")?;
        let mut configuration = failure
            .configuration
            .clone()
            .or_else(|| self.active_cargo_configuration.clone())
            .filter(|configuration| configuration.action == project::CargoAction::Test)
            .context("Select a Cargo Test configuration before rerunning a failed test")?;
        configuration.test_filter.clone_from(&failure.name);
        self.activate_cargo_configuration(configuration)
    }

    pub fn close_tab(
        &mut self,
        store: &dyn crate::ports::DocumentStore,
        path: &Path,
    ) -> Result<Option<OpenedDocument>> {
        let mut opened = None;
        if self.document.as_ref().is_some_and(|doc| doc.path == path) {
            if let Some(other) = self.tabs.iter().rev().find(|p| *p != path) {
                opened =
                    Some(self.install_document(store, Document::open_with(store, other)?, None)?);
            } else {
                self.document = None;
                self.function = 0;
                self.set_graph(Graph::empty());
            }
        }
        self.tabs.retain(|p| p != path);
        Ok(opened)
    }
}

pub fn same_file(store: &dyn crate::ports::DocumentStore, left: &Path, right: &Path) -> bool {
    store.canonicalize(left)
        .ok()
        .zip(store.canonicalize(right).ok())
        .is_some_and(|(left, right)| left == right)
}

pub fn parse_json_arguments(value: &str, label: &str) -> Result<Vec<String>> {
    let arguments: Vec<String> = serde_json::from_str(value.trim())
        .with_context(|| format!("{label} must be a JSON array of strings"))?;
    ensure!(
        arguments.iter().all(|argument| !argument.contains('\0')),
        "{label} cannot contain a null byte"
    );
    Ok(arguments)
}

pub fn parse_features(value: &str) -> Vec<String> {
    let mut features = value
        .split(|character: char| character == ',' || character.is_whitespace())
        .filter(|feature| !feature.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    features.sort();
    features.dedup();
    features
}

pub fn entrypoint_index_for(
    store: &dyn crate::ports::DocumentStore,
    target_path: &Path,
    document_path: &Path,
    runnable_target: bool,
    source: &str,
    functions: &project::reverse::Functions,
) -> Option<usize> {
    if !runnable_target || !same_file(store, target_path, document_path) {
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

pub fn add_document_to_trace_map(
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

pub fn record_variable_reads(map: &mut project::tracing::TraceMap, function: &str, graph: &Graph) {
    for (&id, node) in &graph.nodes {
        if crate::compiler::is_variable_read(node) {
            map.variable_reads
                .entry(function.to_owned())
                .or_default()
                .insert(id);
        }
    }
}

pub fn project_trace_map(
    store: &dyn crate::ports::DocumentStore,
    project: &CargoProject,
    active_document: Option<&Document>,
) -> Result<project::tracing::TraceMap> {
    let mut trace_map = project::tracing::TraceMap::new();
    let mut files = std::collections::BTreeSet::<(PathBuf, String, Vec<String>)>::new();
    for package in &project.packages {
        let package_id = format!("{} ({})", package.manifest_path.display(), package.name);
        for target in &package.targets {
            let tree = ModuleTree::read_with(store, &target.src_path, &project.workspace_root);
            for (path, module) in tree.files() {
                files.insert((path.to_owned(), package_id.clone(), module.to_vec()));
            }
        }
    }
    if let Some(document) = active_document
        && !files.iter().any(|(path, _, _)| path == &document.identity) {
            files.insert((
                document.identity.clone(),
                "active document".into(),
                Vec::new(),
            ));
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
            let document = Document::open_with(store, &path)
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

/// Refresh existing Make nodes from the constructors parsed from the open
/// Rust file, preserving their graph identity and connections.
fn sync_constructor_nodes(
    graph: &mut crate::graph::Graph,
    constructors: &[(crate::graph::RustSyntax, bool)],
) -> bool {
    let mut changed = false;
    for node in graph.nodes.values_mut() {
        if node.struct_type.is_empty() || node.kind != crate::graph::Kind::RustSyntax {
            continue;
        }
        let Some(current) = node.syntax.as_ref() else {
            continue;
        };
        let Some(updated) = constructors.iter().find_map(|(candidate, _)| {
            (candidate.title == current.title && candidate.rust_type == current.rust_type)
                .then_some(candidate)
        }) else {
            continue;
        };
        if current != updated {
            node.syntax = Some(updated.clone());
            changed = true;
        }
    }
    changed
}

impl EditorSession {
    /// Resolve a selected source to a member of this workspace before the UI
    /// asks whether to discard unsaved work or changes the active target.
    pub fn source_in_workspace(&self, store: &dyn crate::ports::DocumentStore, path: &Path) -> Result<PathBuf> {
        let path = store.canonicalize(path)?;
        let project = self.project.as_ref().context("Open a Rust Blueprint project first")?;
        let root = store.canonicalize(&project.workspace_root)?;
        ensure!(path.starts_with(&root), "Source is outside the current project");
        let manifest = path.ancestors().skip(1).map(|dir| dir.join("Cargo.toml"))
            .find(|manifest| store.is_file(manifest)).context("Missing project manifest")?;
        ensure!(project.packages.iter().any(|package| store.canonicalize(&package.manifest_path)
            .is_ok_and(|identity| identity == manifest)), "Source belongs to a different project");
        Ok(path)
    }

    pub fn target_for_source(&self, store: &dyn crate::ports::DocumentStore, path: &Path) -> Option<(usize, usize)> {
        let project = self.project.as_ref()?;
        let matches = |package: usize, target: usize| {
            let item = &project.packages[package].targets[target];
            item.run_flag().is_some() && same_file(store, &item.src_path, path)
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

    pub fn entrypoint_index_for(
        &self,
        store: &dyn crate::ports::DocumentStore,
        path: &Path,
        source: &str,
        functions: &project::reverse::Functions,
    ) -> Option<usize> {
        let (package, target) = self.target?;
        let target = &self.project.as_ref()?.packages[package].targets[target];
        entrypoint_index_for(
            store,
            &target.src_path,
            path,
            target.run_flag().is_some(),
            source,
            functions,
        )
    }

    pub fn is_active_entrypoint(&self, store: &dyn crate::ports::DocumentStore, index: usize) -> bool {
        self.document.as_ref().is_some_and(|document| {
            self.entrypoint_index_for(store, &document.path, &document.source, &document.functions)
                == Some(index)
        })
    }

    pub fn refresh_files(&mut self, store: &dyn crate::ports::DocumentStore) {
        self.files.clear();
        self.handlers.clear();
        let Some(project) = &self.project else { return };
        for pkg in &project.packages {
            for target in &pkg.targets {
                let tree = ModuleTree::read_with(store, &target.src_path, &project.workspace_root);
                for (path, module) in tree.files() {
                    if self.files.iter().any(|p| p == path) {
                        continue;
                    }
                    self.files.push(path.to_owned());
                    if pkg.is_http_api()
                        && let Ok(bytes) = store.read(path)
                        && let Ok(src) = String::from_utf8(bytes)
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
        self.files.sort();
        self.handlers.sort();
        self.handlers.dedup();
    }
    pub fn refresh_calls(&mut self, store: &dyn crate::ports::DocumentStore) {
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
                let tree = ModuleTree::read_with(
                    store,
                    &project.packages[p].targets[t].src_path,
                    &project.workspace_root,
                );
                if let Some(calls) = tree.calls_from(&doc.path, f.module_path()) {
                    self.calls.extend(calls);
                }
            }
            if let Some(entrypoint_path) = self
                .entrypoint_index_for(store, &doc.path, &doc.source, &doc.functions)
                .and_then(|index| doc.functions.items[index].local_call())
                .map(|function| function.path.clone())
            {
                self.calls.retain(|call| call.path != entrypoint_path);
            }
        }
        self.calls.sort_by(|a, b| a.path.cmp(&b.path));
        self.calls.dedup_by(|a, b| a.path == b.path);
    }

    pub fn install_document(
        &mut self,
        store: &dyn crate::ports::DocumentStore,
        doc: Document,
        index: Option<usize>,
    ) -> Result<OpenedDocument> {
        let entrypoint = self.entrypoint_index_for(store, &doc.path, &doc.source, &doc.functions);
        let index = index
            .or_else(|| {
                self.last_functions
                    .get(&doc.path)
                    .and_then(|name| doc.functions.items.iter().position(|f| &f.name == name))
            })
            .or(entrypoint)
            .or_else(|| doc.functions.items.iter().position(|f| f.has_body()))
            .unwrap_or(0);
        let mut graph = if doc.functions.items.get(index).is_some_and(|f| f.has_body()) {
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
        // Keep the saved graph as the baseline (refreshing a constructor is an edit).
        let saved_graph = graph.clone();
        let constructors_changed = sync_constructor_nodes(&mut graph, &constructors);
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
            .find(|tab| **tab == doc.path || same_file(store, tab, &doc.path))
        {
            tab.clone_from(&doc.path);
        } else {
            self.tabs.push(doc.path.clone());
        }
        let status = match doc.read_only_reason() {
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

        self.document = Some(doc);
        self.set_graph(saved_graph);
        self.graph = graph;
        if let Some(history) = history {
            self.edit_history = history;
        }
        Ok(OpenedDocument {
            camera,
            status,
            constructors_changed,
        })
    }
}


impl EditorSession {
    /// Apply a declaration edit, preserve the selected function by name and
    /// occurrence, and return the byte-backed edits for the unified history.
    pub fn edit_declaration(
        &mut self,
        source: &str,
        save: impl FnOnce(&mut Document, &str) -> Result<()>,
    ) -> Result<Vec<crate::history::FileEdit>> {
        let document = self.document.as_mut().context("Open a Rust file")?;
        let current = document.functions.items.get(self.function).map(|f| {
            let occurrence = document.functions.items[..self.function]
                .iter()
                .filter(|other| other.name == f.name)
                .count();
            (f.name.clone(), occurrence)
        });
        let before = document.snapshot();
        save(document, source)?;
        let files = document.edits_since(before)?;
        if let Some((name, occurrence)) = current
            && let Some((index, _)) = document
                .functions
                .items
                .iter()
                .enumerate()
                .filter(|(_, f)| f.name == name)
                .nth(occurrence)
        {
            self.function = index;
        }
        let _ = self.analyzer.sync(
            &document.path,
            &document.source,
            document.revision().value(),
        );
        Ok(files)
    }
}
