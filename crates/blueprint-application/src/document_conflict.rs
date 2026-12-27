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

}
