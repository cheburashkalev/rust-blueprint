use super::*;
#[cfg(any(test, feature = "test-support"))]
use std::io::{Read, Seek};
#[cfg(any(test, feature = "test-support"))]
use tempfile::NamedTempFile;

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

// A journal is confined to the adjacent source and sidecar. Never interpret
// paths from the journal or replay a source write when opening a project.
#[cfg(any(test, feature = "test-support"))]
#[derive(Serialize, Deserialize)]
struct PendingSave {
    version: u32,
    source_before: String,
    source_after: String,
    layout_before: Option<String>,
    layout_after: String,
}

pub fn pending_path(source: &Path) -> PathBuf {
    sidecar_path(source).with_extension("json.pending")
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn stage(path: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(path.parent().context("Missing parent directory")?)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.as_file_mut().rewind()?;
    let mut verified = Vec::with_capacity(bytes.len());
    file.as_file_mut().read_to_end(&mut verified)?;
    ensure!(
        bytes == verified,
        "Staged file verification failed for {}",
        path.display()
    );
    Ok(file)
}

#[cfg(any(test, feature = "test-support"))]
impl PendingSave {
    fn publish(&self, path: &Path) -> Result<fs::File> {
        let file = stage(path, &serde_json::to_vec(self)?)?;
        file.as_file()
            .try_lock()
            .context("Cannot lock pending save")?;
        file.persist_noclobber(path)
            .context("Another save is pending. Reopen the file.")
    }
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

#[cfg(any(test, feature = "test-support"))]
pub(super) fn recover(source: &Path) -> Result<()> {
    let path = pending_path(source);
    let file = match fs::File::options().read(true).write(true).open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    file.try_lock()
        .context("A save is still in progress. Reopen after it finishes.")?;
    let pending: PendingSave = serde_json::from_reader(std::io::BufReader::new(&file))
        .with_context(|| format!("Cannot read {}", path.display()))?;
    ensure!(
        pending.version == 1,
        "Unknown recovery format in {}",
        path.display()
    );
    let layout = sidecar_path(source);
    let before = pending.layout_before.as_deref().map(str::as_bytes);
    let after = pending.layout_after.as_bytes();
    let current_source = fs::read_to_string(source)?;
    let current_layout = read_optional(&layout)?;
    let current = current_layout.as_deref();
    if current_source == pending.source_after && current == before {
        validate_pending_layout(&current_source, current, after)?;
        let staged = stage(&layout, after)?;
        ensure!(
            read_optional(&layout)? == current_layout
                && fs::read_to_string(source)? == current_source,
            "Files changed during recovery"
        );
        staged.persist(&layout)?;
    } else {
        // Before either rename, or after both renames, the pair is consistent.
        ensure!(
            (current_source == pending.source_before && current == before)
                || (current_source == pending.source_after && current == Some(after)),
            "Files changed outside the editor. Preserve {} for comparison.",
            path.display()
        );
    }
    fs::remove_file(path)?;
    Ok(())
}

impl Document {
    #[cfg(any(test, feature = "test-support"))]
    pub fn prepare_rendered_transaction(
        &self,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
        rendered: (String, NodeSpans),
    ) -> Result<PreparedRender> {
        self.check_snapshot()?;
        self.prepare_rendered(index, graph, camera, rendered)
    }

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

    #[cfg(any(test, feature = "test-support"))]
    pub fn save_view(
        &mut self,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
    ) -> Result<()> {
        let rendered = self.render_function(index, graph)?;
        self.save_rendered(index, graph, camera, rendered)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn save_rendered(
        &mut self,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
        (updated, spans): (String, NodeSpans),
    ) -> Result<()> {
        self.check_snapshot()?;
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
        let sidecar_path = sidecar_path(&self.identity);
        let sidecar_directory = sidecar_path.parent().context("Missing sidecar directory")?;
        fs::create_dir_all(sidecar_directory)?;
        let view_file = stage(&sidecar_path, &bytes)?;
        // A layout change must not replace the source file or trigger a Cargo rebuild.
        if updated != self.source {
            let source_file = stage(&self.identity, updated.as_bytes())?;
            source_file
                .as_file()
                .set_permissions(fs::metadata(&self.identity)?.permissions())?;
            let pending = PendingSave {
                version: 1,
                source_before: self.source.clone(),
                source_after: updated.clone(),
                layout_before: self
                    .sidecar_bytes
                    .as_deref()
                    .map(std::str::from_utf8)
                    .transpose()?
                    .map(str::to_owned),
                layout_after: std::str::from_utf8(&bytes)?.to_owned(),
            };
            self.check_snapshot()?;
            let path = pending_path(&self.identity);
            let _lock = pending.publish(&path)?;
            self.check_pair()?;
            source_file.persist(&self.identity)?;
            ensure!(
                read_optional(&sidecar_path)? == self.sidecar_bytes
                    && fs::read_to_string(&self.identity)? == updated,
                "Files changed while saving. Reopen to recover the graph."
            );
            view_file
                .persist(sidecar_path)
                .context("Rust source saved. Reopen the file to recover the graph layout.")?;
            fs::remove_file(path).context("Save finished. Reopen to clear the pending save.")?;
        } else {
            self.check_snapshot()?;
            view_file
                .persist(sidecar_path)
                .context("Graph layout could not be saved. Retry Save.")?;
        }
        self.source = updated;
        self.functions = functions;
        self.revision = self.revision.next();
        self.sidecar = sidecar;
        self.sidecar_bytes = Some(bytes);
        Ok(())
    }
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;
