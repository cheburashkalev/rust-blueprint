use super::*;

// Show the changed interval with original line numbers. Common prefix/suffix
// lines are omitted, including for an insertion at the end of a file.
fn comparison(left: &str, right: &str) -> String {
    if left == right {
        return "Rust source is identical.".into();
    }
    let disk: Vec<_> = left.split_inclusive('\n').collect();
    let local: Vec<_> = right.split_inclusive('\n').collect();
    let first = disk.iter().zip(&local).take_while(|(a, b)| a == b).count();
    let tail = disk[first..]
        .iter()
        .rev()
        .zip(local[first..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut output = String::from("− On disk    + In editor\n");
    for (mark, lines) in [("−", disk), ("+", local)] {
        for (i, line) in lines[first..lines.len() - tail].iter().enumerate() {
            output.push_str(&format!("{mark} {:>5}  {}", first + i + 1, line));
            if !line.ends_with('\n') {
                output.push_str("  [no final newline]\n");
            }
        }
    }
    output
}

impl Document {
    pub fn compare_disk_with(&self, store: &dyn crate::ports::DocumentStore, local: &str) -> Result<String> {
        let source = read_optional_with(store, &self.path)?;
        let layout = read_optional_with(store, &sidecar_path(&self.identity))?;
        self.compare_snapshots(local, source.as_deref(), layout)
    }

    #[cfg(test)]
    pub fn compare_disk(&self, local: &str) -> Result<String> {
        let source = read_optional(&self.path)?;
        let layout = read_optional(&sidecar_path(&self.identity))?;
        self.compare_snapshots(local, source.as_deref(), layout)
    }

    fn compare_snapshots(&self, local: &str, source: Option<&[u8]>, layout: Option<Vec<u8>>) -> Result<String> {
        let mut result = format!("{}\n", self.path.display());
        match source {
            Some(disk) => result.push_str(&comparison(std::str::from_utf8(disk)?, local)),
            None => result.push_str("Source removed from disk."),
        }
        if layout != self.sidecar_bytes {
            result.push_str("\nGraph layout changed outside the editor.\n");
            let describe = |bytes: Option<&[u8]>| -> String {
                let Some(bytes) = bytes else {
                    return "missing".into();
                };
                match serde_json::from_slice::<SavedFile>(bytes) {
                    Ok(file) => file
                        .views
                        .iter()
                        .map(|v| {
                            format!(
                                "{} ({} nodes, {} wires, zoom {:.0}%)",
                                v.name,
                                v.graph.nodes.len(),
                                v.graph.links.len(),
                                v.canvas.zoom * 100.
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", "),
                    Err(_) => "unrecognized format".into(),
                }
            };
            result.push_str(&format!(
                "On disk: {}\nAt open: {}",
                describe(layout.as_deref()),
                describe(self.sidecar_bytes.as_deref())
            ));
        }
        Ok(result)
    }

    pub fn save_copy_with(
        &self,
        store: &dyn crate::ports::DocumentStore,
        parent: &Path,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
    ) -> Result<PathBuf> {
        self.ensure_writable()?;
        let filename = self.identity.file_name().context("Missing source name")?;
        store.copy_document(crate::ports::CopyDocument { parent, filename, source: &self.source, layout: self.sidecar_bytes.as_deref() }, &mut |path| {
            let mut copy = Self::open_with(store, path)?;
            copy.save_view_with(store, index, graph, camera)?;
            ensure!(Self::open_with(store, path)?.select_graph(index)? == *graph, "Cannot verify saved graph copy");
            Ok(())
        })
    }

    #[cfg(test)]
    pub fn save_copy(
        &self,
        parent: &Path,
        index: usize,
        graph: &Graph,
        camera: ([f32; 2], f32, Option<NodeId>),
    ) -> Result<PathBuf> {
        self.ensure_writable()?;
        let name = self.identity.file_name().context("Missing source name")?;
        let folder = tempfile::Builder::new()
            .prefix("blueprint-copy-")
            .tempdir_in(parent)?;
        let path = folder.path().join(name);
        fs::write(&path, &self.source)?;
        if let Some(bytes) = &self.sidecar_bytes {
            let layout = sidecar_path(&path);
            fs::create_dir_all(layout.parent().context("Missing copy directory")?)?;
            fs::write(layout, bytes)?;
        }
        let mut copy = Self::open(&path)?;
        copy.save_view(index, graph, camera)?;
        ensure!(
            Self::open(&path)?.select_graph(index)? == *graph,
            "Cannot verify saved graph copy"
        );
        Ok(folder.keep().join(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_and_copy_preserve_the_original_and_all_saved_functions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        fs::write(&path, "// пример\nfn value() -> i64 { 1 }\nfn other() {}\n")?;
        let mut doc = Document::open(&path)?;
        let other = doc.select_graph(1)?;
        doc.save_view(1, &other, ([4., 5.], 0.5, None))?;
        let mut graph = doc.select_graph(0)?;
        graph
            .nodes
            .values_mut()
            .find(|node| node.value == "1")
            .context("literal")?
            .value = "42".into();
        let external = doc.source.replace("{ 1 }", "{ 17 }");
        fs::write(&path, &external)?;
        let original_layout = fs::read(sidecar_path(&path))?;
        assert!(doc.save_graph(0, &graph).is_err());
        assert!(doc.has_conflict());
        let diff = doc.compare_disk(&doc.preview(0, &graph)?)?;
        assert!(diff.contains("17") && diff.contains("42") && !diff.contains("fn other"));
        let camera = ([30., -15.], 0.9, None);
        let copy = doc.save_copy(dir.path(), 0, &graph, camera)?;
        let reopened = Document::open(&copy)?;
        assert_eq!(reopened.select_graph(0)?, graph);
        assert_eq!(reopened.select_camera(0), Some(camera));
        assert_eq!(reopened.select_camera(1), doc.select_camera(1));
        assert_eq!(fs::read_to_string(&path)?, external);
        assert_eq!(fs::read(sidecar_path(&path))?, original_layout);
        assert!(doc.has_conflict());
        assert!(!Document::open(&path)?.has_conflict());
        Ok(())
    }
}
