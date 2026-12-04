use super::*;

fn displayed_destination(
    display: &Path,
    identity: &Path,
    old: &Path,
    new: &Path,
) -> Option<PathBuf> {
    let tail = identity.strip_prefix(old).ok()?;
    let prefix = display.ancestors().nth(tail.components().count())?;
    Some(paths::relocated(
        display,
        prefix,
        &prefix.with_file_name(new.file_name()?),
    ))
}

impl Editor {
    pub(super) fn commit_rename(
        &mut self,
        edits: Vec<Edit>,
        movement: Option<(&Path, &Path)>,
    ) -> Result<()> {
        ensure!(
            !self.rust_changes_pending(),
            "The graph changed during rename. Save and try again."
        );
        let mut replacements = Vec::new();
        let mut active_view = None;
        for (index, file) in self.rust_files.files.iter().enumerate() {
            if let Some(edit) = edits.iter().find(|e| e.path == file.identity) {
                ensure!(
                    file.disk_source == edit.before,
                    "{} changed on disk. Reopen it before renaming.",
                    file.path.display()
                );
                let mut updated = RustFile::from_source(
                    file.path.clone(),
                    file.identity.clone(),
                    edit.after.clone(),
                )?;
                updated.restore_graph_views();
                let snapshots = self
                    .http_view_snapshots(index)
                    .into_iter()
                    .filter_map(|(name, graph, canvas)| {
                        let i = file.functions.items.iter().position(|f| f.name == name)?;
                        Some((updated.functions.items.get(i)?.name.clone(), graph, canvas))
                    })
                    .collect();
                updated.restore_http_snapshots(snapshots);
                updated.selected = file.selected;
                if self.rust_files.active == Some(index)
                    && let Some(selected) = file.selected
                {
                    active_view = Some(updated.view(selected)?);
                }
                replacements.push((index, updated));
            }
        }
        let graph_path = self.path.as_ref().and_then(|p| {
            let (old, new) = movement?;
            displayed_destination(p, &p.canonicalize().ok()?, old, new)
        });
        let mut written = 0;
        let mut refreshed = None;
        let mut moved = false;
        let mut moved_views = None;
        let cargo_root = self.cargo_project.as_ref().and_then(|cargo| {
            let (old, _) = movement?;
            (edits
                .iter()
                .any(|e| e.path.file_name().is_some_and(|n| n == "Cargo.toml"))
                || cargo.packages().iter().any(|p| {
                    p.manifest_path
                        .canonicalize()
                        .is_ok_and(|p| p.starts_with(old))
                }))
            .then(|| cargo.root().to_path_buf())
        });
        let targets = if cargo_root.is_some() {
            self.cargo_project
                .iter()
                .flat_map(|c| c.target_sources())
                .filter(|p| p.is_file())
                .map(Path::canonicalize)
                .collect::<std::io::Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        let result = (|| -> Result<()> {
            for edit in &edits {
                persist_checked_source(&edit.path, &edit.path, &edit.before, &edit.after)?;
                written += 1;
            }
            if let Some((old, new)) = movement {
                paths::check_destination(old, new)?;
                fs::rename(old, new).context("Could not rename the file or folder")?;
                moved = true;
                if new.is_file()
                    && old
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
                {
                    let before = super::super::view_path(old);
                    let after = super::super::view_path(new);
                    if before.is_file() && before != after {
                        paths::check_destination(&before, &after)
                            .context("Cannot move the saved graph to the new file name")?;
                        fs::rename(&before, &after).context("Could not rename the graph view")?;
                        moved_views = Some((before, after));
                    }
                }
                if let Some(root) = cargo_root {
                    let project = crate::project::CargoProject::open(&root.join("Cargo.toml"))?;
                    let actual: std::collections::BTreeSet<_> = project
                        .packages
                        .iter()
                        .flat_map(|p| &p.targets)
                        .filter_map(|t| t.src_path.canonicalize().ok())
                        .collect();
                    ensure!(
                        targets
                            .iter()
                            .all(|p| actual.contains(&paths::relocated(p, old, new))),
                        "The new name would remove a target from this Cargo workspace"
                    );
                    refreshed = Some(project);
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            let mut failures = Vec::new();
            if let Some((before, after)) = moved_views
                && let Err(e) = fs::rename(after, before)
            {
                failures.push(e.to_string());
            }
            if moved && let Some((old, new)) = movement {
                fs::rename(new, old).with_context(|| {
                    format!(
                        "Rename failed ({error:#}) and {} could not be restored",
                        old.display()
                    )
                })?;
            }
            for edit in edits[..written].iter().rev() {
                if let Err(e) =
                    persist_checked_source(&edit.path, &edit.path, &edit.after, &edit.before)
                {
                    failures.push(format!("{e:#}"));
                }
            }
            if !failures.is_empty() {
                bail!(
                    "{error:#}. Could not restore all files: {}",
                    failures.join(", ")
                );
            }
            return Err(error);
        }
        let refreshed_files: Vec<_> = replacements.iter().map(|(i, _)| *i).collect();
        for (index, file) in replacements {
            self.rust_files.files[index] = file;
        }
        if let Some(view) = active_view {
            self.graph = view.graph;
            self.baseline = view.baseline;
            self.canvas = view.canvas;
            self.node_menu = None;
        }
        if let Some((old, new)) = movement {
            self.quick_open = Default::default();
            for file in &mut self.rust_files.files {
                if let Some(path) = displayed_destination(&file.path, &file.identity, old, new) {
                    file.path = path;
                    file.identity = paths::relocated(&file.identity, old, new);
                }
            }
            if let Some(path) = graph_path {
                self.path = Some(path);
            }
            if let (Some(project), Some(cargo)) = (refreshed, &mut self.cargo_project) {
                cargo.refresh_project(project);
            }
        }
        self.problems = None;
        self.compiled_problems = None;
        self.problem_source = None;
        self.reload_module_calls();
        self.refresh_explorer_listing();
        for index in refreshed_files {
            if self.http_view_snapshots(index).is_empty() {
                continue;
            }
            self.write_graph_views(index, false)?;
        }
        Ok(())
    }
}
