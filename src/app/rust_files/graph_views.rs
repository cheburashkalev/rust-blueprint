use std::{
    collections::BTreeMap,
    fs,
    hash::{DefaultHasher, Hasher},
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Editor, FunctionView, RustFile};
use crate::{
    canvas::{Canvas, CanvasView},
    compiler::NodeSpans,
    graph::Graph,
};

#[derive(Deserialize, Serialize)]
struct SavedFile {
    version: u32,
    views: Vec<SavedFunction>,
}

#[derive(Deserialize, Serialize)]
struct SavedFunction {
    name: String,
    occurrence: usize,
    source: String,
    active: bool,
    graph: Graph,
    canvas: CanvasView,
    spans: NodeSpans,
}

pub(in crate::app) fn view_path(source: &Path) -> PathBuf {
    let mut name = source.file_name().unwrap_or_default().to_os_string();
    name.push(".json");
    source.with_file_name(".rust-blueprint").join(name)
}

fn revision(bytes: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}

impl RustFile {
    pub(super) fn restore_graph_views(&mut self) {
        let Ok(bytes) = fs::read(view_path(&self.identity)) else {
            return;
        };
        self.view_revision = Some(revision(&bytes));
        let Ok(saved) = serde_json::from_slice::<SavedFile>(&bytes) else {
            return;
        };
        if saved.version != 1 {
            return;
        }
        let mut indices = BTreeMap::<&str, Vec<usize>>::new();
        for (index, function) in self.functions.items.iter().enumerate() {
            indices.entry(&function.name).or_default().push(index);
        }
        let mut changed_http = Vec::new();
        for view in saved.views {
            let Some(&index) = indices
                .get(view.name.as_str())
                .and_then(|v| v.get(view.occurrence))
            else {
                continue;
            };
            let function = &self.functions.items[index];
            if view.graph.validate_saved().is_err() {
                continue;
            }
            if self.source[function.item_range.clone()] != view.source {
                if view
                    .graph
                    .nodes
                    .values()
                    .any(|n| matches!(n.kind, crate::graph::Kind::HttpAction(_)))
                {
                    changed_http.push((view.name, view.graph, view.canvas));
                }
                continue;
            }
            if !view.spans.entries().all(|(range, id)| {
                view.graph.nodes.contains_key(&id)
                    && function
                        .body_range()
                        .is_some_and(|body| self.source[body].get(range.clone()).is_some())
            }) {
                continue;
            }
            if view.active {
                self.selected = Some(index);
            }
            self.node_spans.insert(index, view.spans);
            self.views.insert(
                index,
                FunctionView {
                    baseline: view.graph.clone(),
                    canvas: Canvas::from_saved(view.canvas, &view.graph),
                    graph: view.graph,
                },
            );
        }
        self.restore_http_snapshots(changed_http);
    }

    fn persist_graph_views(
        &mut self,
        active: Option<(&Graph, &Canvas)>,
        closing: bool,
    ) -> Result<()> {
        let mut views = Vec::new();
        let mut occurrences = BTreeMap::new();
        for (index, function) in self.functions.items.iter().enumerate() {
            let count = occurrences.entry(&function.name).or_insert(0);
            let occurrence = *count;
            *count += 1;
            let selected = self.selected == Some(index);
            let view = active.filter(|_| selected).or_else(|| {
                self.views
                    .get(&index)
                    .map(|view| (&view.graph, &view.canvas))
            });
            if let Some((graph, canvas)) = view {
                views.push(SavedFunction {
                    name: function.name.clone(),
                    occurrence,
                    source: self.source[function.item_range.clone()].into(),
                    active: selected,
                    graph: graph.clone(),
                    canvas: canvas.saved_view(),
                    spans: self.node_spans.get(&index).cloned().unwrap_or_default(),
                });
            }
        }
        if views.is_empty() && self.view_revision.is_none() {
            return Ok(());
        }
        let path = view_path(&self.identity);
        let bytes = serde_json::to_vec(&SavedFile { version: 1, views })?;
        let next_revision = revision(&bytes);
        if self.view_revision == Some(next_revision) && path.is_file() {
            return Ok(());
        }
        let on_disk = match fs::read(&path) {
            Ok(bytes) => Some(revision(&bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        // Closing an old window must not undo work saved by another instance.
        if closing && on_disk != self.view_revision {
            return Ok(());
        }
        if fs::read_to_string(&self.identity)? != self.disk_source {
            ensure!(
                closing,
                "{} changed on disk. Reopen it before saving the graph.",
                self.path.display()
            );
            return Ok(());
        }
        let dir = path.parent().context("Missing graph view directory")?;
        fs::create_dir_all(dir)?;
        let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
        temporary.write_all(&bytes)?;
        temporary.persist(path)?;
        self.view_revision = Some(next_revision);
        Ok(())
    }
}

impl Editor {
    pub(super) fn write_graph_views(&mut self, index: usize, closing: bool) -> Result<()> {
        let file = &mut self.rust_files.files[index];
        let active = (self.rust_files.active == Some(index)).then_some((&self.graph, &self.canvas));
        file.persist_graph_views(active, closing)
            .with_context(|| format!("Could not save the graph view for {}", file.path.display()))
    }

    pub(super) fn keep_clean_graph_view(&mut self, index: usize) -> Result<()> {
        let file = &self.rust_files.files[index];
        if !self.rust_file_dirty(index)
            && file.identity.is_file()
            && (view_path(&file.identity).is_file()
                || self
                    .cargo_project
                    .as_ref()
                    .is_none_or(|cargo| file.path.starts_with(cargo.root())))
        {
            self.write_graph_views(index, true)?;
        }
        Ok(())
    }

    pub(in crate::app) fn keep_clean_graph_views(&mut self) -> Result<()> {
        for index in 0..self.rust_files.files.len() {
            self.keep_clean_graph_view(index)?;
        }
        Ok(())
    }
}
