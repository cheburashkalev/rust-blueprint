use super::*;

pub struct PreparedRender {
    source: String,
    functions: Functions,
    sidecar: SavedFile,
    bytes: Vec<u8>,
    files: Vec<FileEdit>,
}

impl PreparedRender {
    pub fn file_edits(&self) -> &[FileEdit] {
        &self.files
    }
}

pub fn pending_path(source: &Path) -> PathBuf {
    sidecar_path(source).with_extension("json.pending")
}

pub(super) fn validate_pending_layout(current_source: &str, current: Option<&[u8]>, after: &[u8]) -> Result<()> {
    if let Some(bytes) = current {
        let previous: SavedFile = serde_json::from_slice(bytes)?;
        ensure!(
            (1..=ports::FORMAT).contains(&previous.version),
            "Cannot replace a newer graph format"
        );
    }
    let mut saved: SavedFile = serde_json::from_slice(after)?;
    saved.resolve_ports()?;
    let functions = Functions::parse(current_source)?;
    let active = saved
        .views
        .iter()
        .find(|view| view.active)
        .context("Missing active view")?;
    let function = functions
        .items
        .iter()
        .filter(|f| f.name == active.name)
        .nth(active.occurrence)
        .context("Missing recovered function")?;
    ensure!(
        current_source.get(function.item_range.clone()) == Some(active.source.as_str()),
        "Pending graph no longer matches its function"
    );
    active.graph.validate_saved()?;
    Ok(())
}


impl Document {

    pub fn prepare_rendered_transaction_with(
        &self,
        store: &dyn crate::ports::DocumentStore,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
        rendered: (String, NodeSpans),
    ) -> Result<PreparedRender> {
        self.check_snapshot_with(store)?;
        self.prepare_rendered(index, graph, camera, rendered)
    }

    fn prepare_rendered(
        &self,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
        (updated, spans): (String, NodeSpans),
    ) -> Result<PreparedRender> {
        graph.validate_saved()?;
        ensure!(
            camera.0.iter().all(|v| v.is_finite()) && camera.1.is_finite() && camera.1 > 0.0,
            "Invalid canvas view"
        );
        let occurrence = self.occurrence(index)?;
        let functions = Functions::parse(&updated)?;
        let function = functions
            .items
            .get(index)
            .context("Missing updated function")?;
        let mut sidecar = self.sidecar.clone();
        let existing = sidecar
            .views
            .iter()
            .position(|view| view.name == function.name && view.occurrence == occurrence);
        let (function_key, ports) = if let Some(i) = existing {
            let old = sidecar.views.remove(i);
            let previous_matches = self
                .source
                .get(self.functions.items[index].item_range.clone())
                == Some(old.source.as_str());
            (
                old.function_key,
                old.ports.capture(graph, previous_matches)?,
            )
        } else {
            (
                sidecar.next_function()?,
                ports::Ports::default().capture(graph, false)?,
            )
        };
        for view in &mut sidecar.views {
            view.active = false;
        }
        sidecar.views.push(SavedFunction {
            function_key,
            ports,
            name: function.name.clone(),
            occurrence,
            source: updated[function.item_range.clone()].to_owned(),
            active: true,
            graph: graph.clone(),
            canvas: SavedCanvas {
                pan: camera.0,
                zoom: camera.1,
                selection: camera.2.into_iter().collect(),
                focus_entry: false,
            },
            spans,
        });
        let bytes = serde_json::to_vec(&sidecar)?;
        let mut files = Vec::new();
        if updated != self.source {
            files.push(FileEdit {
                path: self.identity.clone(),
                before: Some(self.source.clone()),
                after: updated.clone(),
            });
        }
        let path = sidecar_path(&self.identity);
        let before = self
            .sidecar_bytes
            .as_deref()
            .map(std::str::from_utf8)
            .transpose()?
            .map(str::to_owned);
        let after = String::from_utf8(bytes.clone())?;
        if before.as_deref() != Some(after.as_str()) {
            files.push(FileEdit {
                path,
                before,
                after,
            });
        }
        Ok(PreparedRender {
            source: updated,
            functions,
            sidecar,
            bytes,
            files,
        })
    }

    pub fn finish_rendered_transaction(&mut self, prepared: PreparedRender) {
        self.source = prepared.source;
        self.functions = prepared.functions;
        self.revision = self.revision.next();
        self.sidecar = prepared.sidecar;
        self.sidecar_bytes = Some(prepared.bytes);
    }

    pub fn save_view_with(
        &mut self,
        store: &dyn crate::ports::DocumentStore,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
    ) -> Result<()> {
        let rendered = self.render_function(index, graph)?;
        self.save_rendered_with(store, index, graph, camera, rendered)
    }

    pub fn save_rendered_with(
        &mut self,
        store: &dyn crate::ports::DocumentStore,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
        rendered: (String, NodeSpans),
    ) -> Result<()> {
        self.check_snapshot_with(store)?;
        let prepared = self.prepare_rendered(index, graph, camera, rendered)?;
        let saved = store.save_document(crate::ports::SaveDocument {
            path: &self.path,
            identity: &self.identity,
            source_before: &self.source,
            source_after: &prepared.source,
            layout_before: self.sidecar_bytes.as_deref(),
            layout_after: &prepared.bytes,
        });
        if saved.is_err() {
            // Retain the document; a concurrent write/journal, if present, must be resolved by reopening.
            let _ = self.check_snapshot_with(store);
        }
        saved?;
        self.finish_rendered_transaction(prepared);
        Ok(())
    }


}
