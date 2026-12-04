use super::*;
impl Document {
    pub(in crate::gpui_editor) fn save_view(
        &mut self,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
    ) -> Result<()> {
        graph.validate_saved()?;
        ensure!(
            camera.0.iter().all(|v| v.is_finite()) && camera.1.is_finite() && camera.1 > 0.0,
            "Invalid canvas view"
        );
        let occurrence = self.occurrence(index)?;
        let (updated, spans) = self.render_function(index, graph)?;
        let functions = Functions::parse(&updated)?;
        let function = functions
            .items
            .get(index)
            .context("Missing updated function")?;
        let mut views = self.sidecar.views.clone();
        views.retain(|view| view.name != function.name || view.occurrence != occurrence);
        for view in &mut views {
            view.active = false;
        }
        views.push(SavedFunction {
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
        let sidecar = SavedFile { version: 1, views };
        let bytes = serde_json::to_vec(&sidecar)?;
        let sidecar_path = sidecar_path(&self.identity);
        self.check_source()?;
        ensure!(
            read_optional(&sidecar_path)? == self.sidecar_bytes,
            "Graph layout changed on disk. Reopen it before saving."
        );
        let directory = self.identity.parent().context("Missing source directory")?;
        let mut source_file = tempfile::NamedTempFile::new_in(directory)?;
        source_file.write_all(updated.as_bytes())?;
        source_file
            .as_file()
            .set_permissions(fs::metadata(&self.identity)?.permissions())?;
        let sidecar_directory = sidecar_path.parent().context("Missing sidecar directory")?;
        fs::create_dir_all(sidecar_directory)?;
        let mut view_file = tempfile::NamedTempFile::new_in(sidecar_directory)?;
        view_file.write_all(&bytes)?;
        source_file.persist(&self.identity)?;
        self.source = updated;
        self.functions = functions;
        view_file
            .persist(sidecar_path)
            .context("Rust source saved, but graph layout could not be saved. Retry Save.")?;
        self.sidecar = sidecar;
        self.sidecar_bytes = Some(bytes);
        Ok(())
    }
}
