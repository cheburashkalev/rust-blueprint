use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use super::history::FileEdit;
use anyhow::{Context, Result, ensure};
pub(super) use persistence::stage;
use serde::{Deserialize, Serialize};

use crate::{
    compiler::NodeSpans,
    graph::{Graph, NodeId},
    project::reverse::Functions,
};

/// Monotonic revision counter for the in-memory document state. Every write
/// path (`save_source`, `save_view`, `save_type_parameters`) bumps it so
/// background tasks (analysis, rename) can prove they analyzed the exact
/// revision they started with, and results can be rejected when the document
/// moved on. The counter is never persisted — reopening a document starts a
/// fresh sequence, which is fine because staleness only matters within one
/// editing session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Revision(u64);

impl Revision {
    pub(super) fn next(&self) -> Revision {
        Revision(self.0 + 1)
    }
    pub(super) fn is_stale_against(&self, other: Revision) -> bool {
        *self < other
    }
    /// The raw counter value, for handing to the analyzer's revision-tagged API.
    pub(super) fn value(&self) -> u64 {
        self.0
    }
}

pub(super) struct Document {
    pub(super) path: PathBuf,
    pub(super) source: String,
    pub(super) functions: Functions,
    pub(super) identity: PathBuf,
    sidecar: SavedFile,
    sidecar_bytes: Option<Vec<u8>>,
    read_only: Option<String>,
    wiring_issue: bool,
    conflict: std::cell::Cell<bool>,
    revision: Revision,
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedFile {
    version: u32,
    #[serde(default)]
    last_function: u64,
    views: Vec<SavedFunction>,
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedFunction {
    #[serde(default)]
    function_key: ports::FunctionKey,
    #[serde(default)]
    ports: ports::Ports,
    name: String,
    occurrence: usize,
    source: String,
    active: bool,
    graph: Graph,
    canvas: SavedCanvas,
    spans: NodeSpans,
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedCanvas {
    pan: [f32; 2],
    zoom: f32,
    selection: Vec<NodeId>,
    focus_entry: bool,
}

fn sidecar_path(source: &Path) -> PathBuf {
    let mut name = source.file_name().unwrap_or_default().to_os_string();
    name.push(".json");
    source.with_file_name(".rust-blueprint").join(name)
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl Document {
    pub(super) fn snapshot(&self) -> (String, Option<Vec<u8>>) {
        (self.source.clone(), self.sidecar_bytes.clone())
    }

    pub(super) fn edits_since(
        &self,
        (source, layout): (String, Option<Vec<u8>>),
    ) -> Result<Vec<FileEdit>> {
        let mut edits = Vec::new();
        if source != self.source {
            edits.push(FileEdit {
                path: self.identity.clone(),
                before: Some(source),
                after: self.source.clone(),
            });
        }
        if layout != self.sidecar_bytes
            && let Some(bytes) = &self.sidecar_bytes
        {
            edits.push(FileEdit {
                path: sidecar_path(&self.identity),
                before: layout.map(String::from_utf8).transpose()?,
                after: std::str::from_utf8(bytes)?.to_owned(),
            });
        }
        Ok(edits)
    }
    pub(super) fn open(path: &Path) -> Result<Self> {
        Self::read_document(path,true)
    }

    /// Indexing must never recover a pending save or write a sidecar.
    pub(super) fn for_search(path:&Path)->Result<Self>{
        Self::read_document(path,false)
    }

    pub(super) fn search_stamp(&self)->u64{
        use std::hash::{Hash,Hasher,DefaultHasher};
        let mut hasher=DefaultHasher::new();
        self.source.hash(&mut hasher);
        self.sidecar_bytes.hash(&mut hasher);
        hasher.finish()
    }

    fn read_document(path:&Path,recover:bool)->Result<Self>{
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("rs")),
            "Choose a .rs file"
        );
        let identity = fs::canonicalize(path)?;
        let mut read_only = if recover {
            persistence::recover(&identity).err().map(|error|format!("Unfinished save. {error:#}"))
        }else{
            ensure!(!persistence::pending_path(&identity).try_exists()?,"Pending save");
            None
        };
        let source = fs::read_to_string(&identity)?;
        let functions = Functions::parse(&source)?;
        let sidecar_bytes = read_optional(&sidecar_path(&identity))?;
        let mut sidecar = SavedFile {
            version: ports::FORMAT,
            last_function: 0,
            views: Vec::new(),
        };
        let mut wiring_issue = false;
        if read_only.is_none()
            && let Some(bytes) = &sidecar_bytes
        {
            // A newer schema may have completely different view and graph types.
            #[derive(Deserialize)]
            struct Header {
                version: u64,
            }
            let header: Header = serde_json::from_slice(bytes)
                .context("Invalid graph sidecar; preserve it before reopening")?;
            if header.version > u64::from(ports::FORMAT) {
                read_only = Some(format!(
                    "Graph format v{} requires a newer editor",
                    header.version
                ));
            } else {
                ensure!(header.version > 0, "Unsupported graph sidecar version");
                sidecar = serde_json::from_slice(bytes).context("Invalid graph sidecar")?;
                if let Err(error) = sidecar
                    .resolve_ports()
                    .and_then(|()| sidecar.reconcile_source(&source, &functions))
                {
                    // Never show a partially migrated graph or overwrite its raw JSON.
                    sidecar.views.clear();
                    wiring_issue = true;
                    read_only = Some(format!("Graph wiring needs review. {error:#}"));
                }
            }
        }
        Ok(Self {
            path: path.to_owned(),
            source,
            functions,
            identity,
            sidecar,
            sidecar_bytes,
            read_only,
            wiring_issue,
            conflict: std::cell::Cell::new(false),
            revision: Revision::default(),
        })
    }

    /// The revision of the in-memory state. Analysis and rename snapshots are
    /// tagged with this so stale results can be detected and discarded.
    pub(super) fn revision(&self) -> Revision {
        self.revision
    }

    pub(super) fn read_only_reason(&self) -> Option<&str> {
        self.read_only.as_deref()
    }

    pub(super) fn has_wiring_issue(&self) -> bool {
        self.wiring_issue
    }

    pub(super) fn wiring_report(&self) -> Result<String> {
        use std::fmt::Write as _;
        ensure!(self.wiring_issue, "No unresolved graph wiring");
        let original: SavedFile = serde_json::from_slice(
            self.sidecar_bytes
                .as_deref()
                .context("Missing original graph")?,
        )?;
        let mut report = format!(
            "{}\n{}\n",
            sidecar_path(&self.identity).display(),
            self.read_only_reason().unwrap_or_default()
        );
        for view in original.views {
            writeln!(
                report,
                "\n{} #{} · saved wiring v{}",
                view.name,
                view.occurrence + 1,
                original.version
            )?;
            for (&id, node) in &view.graph.nodes {
                for (i, input) in node.entry_inputs.iter().enumerate() {
                    writeln!(report, "  {}.{} output {}", id.0, i + 1, input.name)?;
                }
                if let Some(call) = &node.function {
                    for (i, arg) in call.parameters.iter().enumerate() {
                        writeln!(
                            report,
                            "  {}.{} input {}",
                            id.0,
                            node.kind.inputs().len() + i,
                            arg.name
                        )?;
                    }
                }
            }
            for (i, link) in view.graph.links.iter().enumerate() {
                writeln!(
                    report,
                    "  wire {i} · {}.{} → {}.{}",
                    link.from.node.0, link.from.slot, link.to.node.0, link.to.slot
                )?;
            }
        }
        Ok(report)
    }

    pub(super) fn ensure_writable(&self) -> Result<()> {
        if let Some(reason) = &self.read_only {
            anyhow::bail!("Read only. {reason}");
        }
        Ok(())
    }

    /// Replaces the document's source text, bumping the revision so background
    /// tasks know their snapshot is out of date.
    pub(super) fn set_source(&mut self, source: &str) -> Result<()> {
        self.source = source.to_owned();
        self.functions = Functions::parse(source)?;
        self.revision = self.revision.next();
        Ok(())
    }

    fn occurrence(&self, index: usize) -> Result<usize> {
        let function = self
            .functions
            .items
            .get(index)
            .context("Missing Rust function")?;
        Ok(self
            .functions
            .items
            .iter()
            .take(index)
            .filter(|f| f.name == function.name)
            .count())
    }

    pub(super) fn select_graph(&self, index: usize) -> Result<Graph> {
        self.stored_graph(index).map(|(graph, _)| graph)
    }

    fn stored_graph(&self, index: usize) -> Result<(Graph, NodeSpans)> {
        let occurrence = self.occurrence(index)?;
        let function = &self.functions.items[index];
        if let Some(view) = self.sidecar.views.iter().find(|view| {
            view.name == function.name
                && view.occurrence == occurrence
                && self.source.get(function.item_range.clone()) == Some(view.source.as_str())
        }) {
            view.graph.validate_saved()?;
            return Ok((view.graph.clone(), view.spans.clone()));
        }
        function.graph_with_spans(&self.source)
    }

    pub(super) fn pending_http_output(&self, index: usize, graph: &Graph) -> Option<&'static str> {
        let ty = graph.http_return_type()?;
        let function = self.functions.items.get(index)?;
        (function.settings(&self.source).ok()?.output != ty).then_some(ty)
    }

    pub(super) fn preview(&self, index: usize, graph: &Graph) -> Result<String> {
        self.render_function(index, graph).map(|(source, _)| source)
    }

    // Spans stay body-relative in the sidecar, including when only the signature changes.
    pub(super) fn render_function(
        &self,
        index: usize,
        graph: &Graph,
    ) -> Result<(String, NodeSpans)> {
        let function = self
            .functions
            .items
            .get(index)
            .context("Missing Rust function")?;
        let (mut baseline, stored_spans) = self.stored_graph(index)?;
        baseline.routes.clone_from(&graph.routes);
        baseline.folds.clone_from(&graph.folds);
        baseline.frames.clone_from(&graph.frames);
        baseline.bookmarks.clone_from(&graph.bookmarks);
        baseline.notes.clone_from(&graph.notes);
        // Moving a card must not rewrite comments or formatting in its Rust body.
        for (id, node) in &mut baseline.nodes {
            if let Some(edited) = graph.nodes.get(id) {
                node.position = edited.position;
            }
        }
        let (mut source, spans) = if baseline == *graph {
            (self.source.clone(), stored_spans)
        } else {
            function.replace_body_with_spans(&self.source, graph)?
        };
        if let Some(ty) = self.pending_http_output(index, graph) {
            let original = function.settings(&self.source)?;
            let edited = crate::project::reverse::FunctionSettings {
                output: ty.into(),
                ..original.clone()
            };
            source = function.replace_settings(source, (&original, &edited))?;
        }
        Ok((source, spans))
    }

    pub(super) fn select_camera(&self, index: usize) -> Option<([f32; 2], f32, Option<NodeId>)> {
        let occurrence = self.occurrence(index).ok()?;
        let function = self.functions.items.get(index)?;
        let view = self.sidecar.views.iter().find(|v| {
            v.name == function.name
                && v.occurrence == occurrence
                && self.source.get(function.item_range.clone()) == Some(v.source.as_str())
        })?;
        if view.canvas.focus_entry {
            return None;
        }
        Some((
            view.canvas.pan,
            view.canvas.zoom,
            view.canvas.selection.first().copied(),
        ))
    }

    pub(super) fn source_spans(&self, index: usize, graph: &Graph) -> Result<NodeSpans> {
        let function = self
            .functions
            .items
            .get(index)
            .context("Missing function")?;
        let (source, mut spans) = self.render_function(index, graph)?;
        let body = if self.pending_http_output(index, graph).is_some() {
            Functions::parse(&source)?.items[index].body_range()
        } else {
            function.body_range()
        };
        if let Some(body) = body {
            spans.shift(body.start);
        }
        Ok(spans)
    }

    pub(super) fn save_source(&mut self, source: &str) -> Result<()> {
        let functions = Functions::parse(source)?;
        self.check_snapshot()?;
        let file = persistence::stage(&self.identity, source.as_bytes())?;
        file.as_file()
            .set_permissions(fs::metadata(&self.identity)?.permissions())?;
        self.check_snapshot()?;
        file.persist(&self.identity)?;
        self.source = source.to_owned();
        self.functions = functions;
        self.revision = self.revision.next();
        Ok(())
    }

    pub(super) fn save_type_parameters(&mut self, source: &str) -> Result<()> {
        self.check_snapshot()?;
        super::files::commit(
            vec![(
                self.identity.clone(),
                self.source.clone(),
                source.to_owned(),
            )],
            Vec::new(),
        )?;
        *self = Self::open(&self.path)?;
        Ok(())
    }

    pub(super) fn has_conflict(&self) -> bool {
        self.conflict.get()
    }

    pub(super) fn check_snapshot(&self) -> Result<()> {
        self.ensure_writable()?;
        ensure!(
            !persistence::pending_path(&self.identity).try_exists()?,
            "Unfinished save. Reopen the file before saving."
        );
        self.check_pair()
    }

    fn check_pair(&self) -> Result<()> {
        self.conflict.set(true);
        ensure!(
            read_optional(&sidecar_path(&self.identity))? == self.sidecar_bytes,
            "Graph layout changed on disk. Reopen the file before saving."
        );
        ensure!(
            fs::canonicalize(&self.path)? == self.identity
                && fs::read_to_string(&self.identity)? == self.source,
            "{} changed on disk. Reopen it before saving.",
            self.path.display()
        );
        self.conflict.set(false);
        Ok(())
    }

    pub(super) fn save_graph(&mut self, index: usize, graph: &Graph) -> Result<()> {
        let camera = self.select_camera(index).unwrap_or(([0.0; 2], 1.0, None));
        self.save_view(index, graph, camera)
    }
}
#[path = "document_conflict.rs"]
mod conflict;
#[path = "document_persistence.rs"]
mod persistence;
#[path = "document_ports.rs"]
mod ports;
#[path = "document_rename.rs"]
mod rename;

#[cfg(test)]
#[path = "document_tests.rs"]
mod tests;
