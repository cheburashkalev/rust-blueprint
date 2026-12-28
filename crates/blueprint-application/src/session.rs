//! Owns the live document and its chronological graph and file transactions.
use crate::{
    Document, analysis as analyzer, checks,
    graph::{Graph, NodeId},
    history,
    plugins::Plugins,
    project::{self, CargoConfiguration, CargoProject, Problem, RunJob},
    rust_nodes::RustFunction,
};
use anyhow::{Context, Result};
use std::{collections::BTreeMap, path::PathBuf};

pub struct EditorSession {
    pub semantic_pins: crate::semantic_pins::Analysis,
    pub(crate) graph: Graph,
    pub(crate) baseline: Graph,
    pub(crate) previous: Graph,
    pub(crate) edit_history: history::History,
    pub(crate) graph_histories: history::GraphHistories,
    pub project: Option<CargoProject>,
    pub target: Option<(usize, usize)>,
    pub document: Option<Document>,
    pub standalone: Option<PathBuf>,
    pub function: usize,
    pub tabs: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    pub handlers: Vec<String>,
    pub calls: Vec<RustFunction>,
    pub preflight: Vec<(PathBuf, usize, NodeId, String)>,
    pub node_issues: BTreeMap<NodeId, String>,
    pub moved_fields: std::collections::BTreeSet<(NodeId, String)>,
    pub last_functions: BTreeMap<PathBuf, String>,
    pub navigation: Vec<(PathBuf, usize, NodeId)>,
    pub problems: Vec<Problem>,
    /// Source-checked mapping for the active function, indexed like `problems`.
    pub diagnostic_nodes: Vec<Option<NodeId>>,
    pub checks: checks::Checks,
    pub job: Option<RunJob>,
    pub(crate) execution_origin: Option<crate::execution::ExecutionOrigin>,
    pub trace_map: Option<project::tracing::TraceMap>,
    pub(crate) trace_from_debugger: bool,
    pub trace_events: std::collections::VecDeque<project::tracing::TraceEvent>,
    pub trace_debug_objects: BTreeMap<u64, String>,
    pub trace_debug_object_keys: BTreeMap<u64, String>,
    pub last_node_execution: BTreeMap<(String, NodeId), u128>,
    pub debugger_stopped_nodes: std::collections::BTreeSet<(String, NodeId)>,
    pub debug_snapshot: Option<project::DebugSnapshot>,
    pub debug_stop_history: std::collections::VecDeque<crate::execution::DebugStopHistoryEntry>,
    pub trace_map_stale: bool,
    pub plugins: Plugins,
    pub analyzer: analyzer::Analyzer,
    pub test_failures: Vec<crate::test_results::FailedTest>,
    pub active_cargo_configuration: Option<CargoConfiguration>,
    pub execution_preferences: crate::execution::preferences::ExecutionPreferences,
    pub standard: Option<crate::rust_nodes::standard::StandardLibrary>,
}

pub struct HistoryChange {
    pub transaction: history::EditTransaction,
    pub source_changed: bool,
    pub graph_changed: bool,
    pub reload_error: Option<anyhow::Error>,
}

impl EditorSession {
    pub fn new(graph: Graph, plugins: Plugins, analyzer: analyzer::Analyzer) -> Self {
        Self {
            semantic_pins: Default::default(),
            baseline: graph.clone(),
            previous: graph.clone(),
            edit_history: history::History::new(),
            graph_histories: Default::default(),
            project: None,
            target: None,
            document: None,
            standalone: None,
            function: 0,
            tabs: vec![],
            files: vec![],
            handlers: vec![],
            calls: vec![],
            preflight: vec![],
            node_issues: BTreeMap::new(),
            moved_fields: Default::default(),
            last_functions: Default::default(),
            navigation: vec![],
            problems: vec![],
            diagnostic_nodes: vec![],
            checks: Default::default(),
            job: None,
            execution_origin: None,
            trace_map: None,
            trace_from_debugger: false,
            trace_events: std::collections::VecDeque::new(),
            trace_debug_objects: BTreeMap::new(),
            trace_debug_object_keys: BTreeMap::new(),
            last_node_execution: BTreeMap::new(),
            debugger_stopped_nodes: std::collections::BTreeSet::new(),
            debug_snapshot: None,
            debug_stop_history: Default::default(),
            trace_map_stale: false,
            plugins,
            analyzer,
            test_failures: Vec::new(),
            active_cargo_configuration: None,
            execution_preferences: Default::default(),
            standard: None,
            graph,
        }
    }

    /// Construct deliberately incomplete graphs in integration test fixtures.
    #[cfg(feature = "test-support")]
    pub fn fixture_graph_mut(&mut self) -> &mut Graph {
        &mut self.graph
    }

    pub fn graph(&self) -> &Graph {
        &self.graph
    }
    pub fn history(&self) -> &history::History {
        &self.edit_history
    }
    pub fn has_pending_edit(&self) -> bool {
        self.graph != self.previous
    }
    pub fn at_baseline(&self) -> bool {
        self.graph == self.baseline
    }

    pub fn is_read_only(&self) -> bool {
        self.document
            .as_ref()
            .and_then(Document::read_only_reason)
            .is_some()
    }

    pub(crate) fn ensure_editable(&self) -> Result<()> {
        if let Some(doc) = &self.document {
            doc.ensure_writable()?;
        }
        Ok(())
    }

    #[cfg(feature = "test-support")]
    pub fn install_fixture_graph(&mut self, graph: Graph) {
        self.set_graph(graph);
    }

    pub(crate) fn set_graph(&mut self, graph: Graph) {
        self.previous = graph.clone();
        self.baseline = graph.clone();
        self.graph = graph;
        self.edit_history.clear();
    }

    pub fn invalidate_checks(&mut self) {
        self.checks.invalidate();
        self.analyzer.invalidate();
        self.semantic_pins.invalidate();
        self.problems.clear();
        self.diagnostic_nodes.clear();
        self.preflight.clear();
        self.node_issues.clear();
        self.moved_fields.clear();
    }

    fn invalidate_after_edit(&mut self, source_changed: bool) {
        self.trace_map_stale |= self.trace_map.is_some() && source_changed;
        // A running check reports against the view captured at launch. Ignore
        // its late diagnostics after edits, even when the trace is still valid.
        if source_changed || self.checks.cargo == checks::Phase::Checking {
            self.invalidate_checks();
        }
    }

    pub fn checkpoint(&mut self, label: &str, files: Vec<history::FileEdit>) -> Result<bool> {
        self.graph.prune_routes();
        self.graph.prune_visual_template_uses();
        let changed = self.graph != self.previous;
        if changed && let Some(reason) = self.document.as_ref().and_then(Document::read_only_reason)
        {
            self.graph = self.previous.clone();
            anyhow::bail!("Read only. {reason}");
        }
        if !changed && files.is_empty() {
            return Ok(false);
        }
        let source_changed = !files.is_empty() || !trace_layout_only(&self.previous, &self.graph);
        self.invalidate_after_edit(source_changed);
        self.edit_history.record(history::EditTransaction {
            explorer: None,
            graph_before: changed
                .then(|| std::mem::replace(&mut self.previous, self.graph.clone())),
            graph_after: changed.then(|| self.graph.clone()),
            files,
            label: label.into(),
        });
        Ok(source_changed)
    }

    pub fn navigate_history(
        &mut self,
        store: &dyn crate::ports::DocumentStore,
        redo: bool,
    ) -> Result<Option<HistoryChange>> {
        if let Some(reason) = self.document.as_ref().and_then(Document::read_only_reason) {
            anyhow::bail!("Read only. {reason}");
        }
        let Some(transaction) = self.edit_history.apply(store, redo)? else {
            return Ok(None);
        };
        let graph = if redo {
            transaction.redo_graph()
        } else {
            transaction.undo_graph()
        };
        let source_changed = transaction.explorer.is_some()
            || !transaction.files.is_empty()
            || graph
                .as_ref()
                .is_some_and(|next| !trace_layout_only(&self.graph, next));
        self.invalidate_after_edit(source_changed);
        let graph_changed = graph.is_some();
        if let Some(graph) = graph {
            self.previous = graph.clone();
            self.graph = graph;
        }
        let reload_error = if transaction.explorer.is_none() && !transaction.files.is_empty() {
            self.reload_after_history(store).err()
        } else {
            None
        };
        Ok(Some(HistoryChange {
            transaction,
            source_changed,
            graph_changed,
            reload_error,
        }))
    }

    fn reload_after_history(&mut self, store: &dyn crate::ports::DocumentStore) -> Result<()> {
        let Some(document) = &self.document else {
            return Ok(());
        };
        let fresh = Document::open_with(store, &document.path)
            .with_context(|| format!("Failed to reload {}", document.path.display()))?;
        if let Ok(saved) = fresh.select_graph(self.function) {
            self.baseline = saved;
        }
        let _ = self
            .analyzer
            .sync(&fresh.path, &fresh.source, fresh.revision().value());
        self.document = Some(fresh);
        Ok(())
    }
    pub fn graph_needs_save(&self) -> bool {
        self.graph != self.baseline
            || self.document.as_ref().is_some_and(|doc| {
                doc.pending_http_output(self.function, &self.graph)
                    .is_some()
            })
    }

    pub fn has_canvas(&self) -> bool {
        self.document
            .as_ref()
            .map_or(self.project.is_none(), |doc| {
                doc.functions
                    .items
                    .get(self.function)
                    .is_some_and(|f| f.has_body())
            })
    }

    pub fn live_source(&self) -> Result<String> {
        if let Some(doc) = &self.document {
            if self.graph_needs_save() && self.function < doc.functions.items.len() {
                doc.preview(self.function, &self.graph)
            } else {
                Ok(doc.source.clone())
            }
        } else {
            self.plugins.compile(&self.graph)
        }
    }

    pub fn ensure_json_library(&mut self, services: crate::ports::Services) -> Result<()> {
        let (Some(project), Some(doc)) = (&self.project, &self.document) else {
            return Ok(());
        };
        if !self.graph.uses_json_values() {
            return Ok(());
        }
        let source = services.documents.canonicalize(&doc.path)?;
        let owner = project
            .packages
            .iter()
            .filter_map(|pkg| {
                let manifest = services.documents.canonicalize(&pkg.manifest_path).ok()?;
                let directory = manifest.parent()?;
                source
                    .starts_with(directory)
                    .then_some((directory.components().count(), pkg))
            })
            .max_by_key(|(depth, _)| *depth)
            .context("Cannot locate the package for the JSON graph")?
            .1;
        if project::cargo_dependencies::ensure_json_library(owner, services.manifests)? {
            self.project = Some(CargoProject::open_with(
                &owner.manifest_path,
                services.command_output,
            )?);
        }
        Ok(())
    }

    pub fn save(
        &mut self,
        services: crate::ports::Services,
        camera: ([f32; 2], f32, Option<NodeId>),
        destination: Option<PathBuf>,
    ) -> Result<bool> {
        if let Some(doc) = &self.document {
            doc.check_snapshot_with(services.documents)?;
        }
        self.ensure_json_library(services)?;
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
                doc.save_view_with(services.documents, self.function, &self.graph, camera)?;
                self.edit_history.attach_save(doc.edits_since(before)?);
            }
        } else {
            let path = destination.context("Save cancelled")?;
            project::save_using(&self.graph, &path, services.project_artifacts)?;
            self.standalone = Some(path);
        }
        self.baseline = self.graph.clone();
        if let Some(doc) = &self.document {
            let _ = self
                .analyzer
                .sync(&doc.path, &doc.source, doc.revision().value());
        }
        Ok(signature_changed)
    }
}

// Layout edits leave the compiled node identities and source ranges intact.
fn trace_layout_only(before: &crate::graph::Graph, after: &crate::graph::Graph) -> bool {
    before.links == after.links
        && before.modules == after.modules
        && before.cargo == after.cargo
        && before.http_port == after.http_port
        && before.user_event == after.user_event
        && before.visual_template_uses == after.visual_template_uses
        && before.nodes.len() == after.nodes.len()
        && before.nodes.iter().all(|(id, node)| {
            after.nodes.get(id).is_some_and(|other| {
                if node.position == other.position {
                    node == other
                } else {
                    let mut moved = node.clone();
                    moved.position = other.position;
                    &moved == other
                }
            })
        })
}
