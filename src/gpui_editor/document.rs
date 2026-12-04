use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    compiler::NodeSpans,
    graph::{Graph, NodeId},
    project::reverse::Functions,
};

pub(super) struct Document {
    pub(super) path: PathBuf,
    pub(super) source: String,
    pub(super) functions: Functions,
    identity: PathBuf,
    sidecar: SavedFile,
    sidecar_bytes: Option<Vec<u8>>,
}

#[derive(Deserialize, Serialize)]
struct SavedFile {
    version: u32,
    views: Vec<SavedFunction>,
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedFunction {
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
    pub(super) fn open(path: &Path) -> Result<Self> {
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("rs")),
            "Choose a .rs file"
        );
        let identity = fs::canonicalize(path)?;
        let source = fs::read_to_string(&identity)?;
        let functions = Functions::parse(&source)?;
        let sidecar_bytes = read_optional(&sidecar_path(&identity))?;
        let sidecar = match &sidecar_bytes {
            Some(bytes) => serde_json::from_slice::<SavedFile>(bytes)
                .context("Invalid graph sidecar; preserve it before reopening")?,
            None => SavedFile {
                version: 1,
                views: Vec::new(),
            },
        };
        ensure!(sidecar.version == 1, "Unsupported graph sidecar version");
        Ok(Self {
            path: path.to_owned(),
            source,
            functions,
            identity,
            sidecar,
            sidecar_bytes,
        })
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
    fn render_function(&self, index: usize, graph: &Graph) -> Result<(String, NodeSpans)> {
        let function = self
            .functions
            .items
            .get(index)
            .context("Missing Rust function")?;
        let (mut baseline, stored_spans) = self.stored_graph(index)?;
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
        self.check_source()?;
        let mut file =
            tempfile::NamedTempFile::new_in(self.identity.parent().context("Missing directory")?)?;
        file.write_all(source.as_bytes())?;
        file.as_file()
            .set_permissions(fs::metadata(&self.identity)?.permissions())?;
        file.persist(&self.identity)?;
        self.source = source.to_owned();
        self.functions = functions;
        Ok(())
    }

    pub(super) fn save_type_parameters(&mut self, source: &str) -> Result<()> {
        self.check_source()?;
        ensure!(
            read_optional(&sidecar_path(&self.identity))? == self.sidecar_bytes,
            "Graph layout changed on disk. Reopen the file before saving."
        );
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

    fn check_source(&self) -> Result<()> {
        ensure!(
            fs::canonicalize(&self.path)? == self.identity
                && fs::read_to_string(&self.identity)? == self.source,
            "{} changed on disk. Reopen it before saving.",
            self.path.display()
        );
        Ok(())
    }

    pub(super) fn save_graph(&mut self, index: usize, graph: &Graph) -> Result<()> {
        let camera = self.select_camera(index).unwrap_or(([0.0; 2], 1.0, None));
        self.save_view(index, graph, camera)
    }
}
#[path = "document_persistence.rs"]
mod persistence;
#[path = "document_rename.rs"]
mod rename;

#[cfg(test)]
#[path = "document_tests.rs"]
mod tests;
