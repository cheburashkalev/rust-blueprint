use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use super::{Editor, document::persist_checked_source};
use crate::project::{
    reverse::Functions,
    rust_modules::{module_owners, without_module_declarations},
};

struct OwnerEdit {
    path: PathBuf,
    before: String,
    after: String,
    draft: Option<(usize, String, Functions)>,
}

impl OwnerEdit {
    fn write(&self, before: &str, after: &str) -> Result<()> {
        persist_checked_source(&self.path, &self.path, before, after)
            .with_context(|| format!("Could not update {}", self.path.display()))
    }
}

impl Editor {
    pub(in crate::app) fn delete_source_path(
        &mut self,
        removed: impl Fn(&Path) -> bool,
        delete: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let owners = self
            .cargo_project
            .as_ref()
            .map(|cargo| module_owners(cargo.target_sources(), cargo.root(), &removed))
            .transpose()?
            .unwrap_or_default();
        let mut edits = Vec::with_capacity(owners.len());
        for (path, roots) in owners {
            let before = fs::read_to_string(&path)?;
            let after = without_module_declarations(&path, &roots, &removed, &before)?;
            if before == after {
                continue;
            }
            let draft = if let Some((index, file)) = self
                .rust_files
                .files
                .iter()
                .enumerate()
                .find(|(_, file)| file.identity == path)
            {
                ensure!(
                    file.disk_source == before,
                    "{} changed on disk. Close and reopen it before deleting its module.",
                    file.path.display()
                );
                let source = without_module_declarations(&path, &roots, &removed, &file.source)?;
                let functions = Functions::parse(&source)?;
                Some((index, source, functions))
            } else {
                None
            };
            edits.push(OwnerEdit {
                path,
                before,
                after,
                draft,
            });
        }

        let mut completed = 0;
        let result = (|| -> Result<()> {
            for edit in &edits {
                edit.write(&edit.before, &edit.after)?;
                completed += 1;
            }
            delete()
        })();
        if let Err(error) = result {
            let mut restore_errors = Vec::new();
            for edit in edits[..completed].iter().rev() {
                if let Err(restore) = edit.write(&edit.after, &edit.before) {
                    restore_errors.push(format!("{restore:#}"));
                }
            }
            if !restore_errors.is_empty() {
                return Err(error.context(format!(
                    "Could not restore module declarations\n{}",
                    restore_errors.join("\n")
                )));
            }
            return Err(error);
        }

        for edit in edits {
            if let Some((index, source, functions)) = edit.draft {
                self.rust_files.files[index].accept_source_edit(edit.after, source, functions);
            }
        }
        self.problems = None;
        self.problem_source = None;
        self.compiled_problems = None;
        if self
            .cargo_project
            .as_ref()
            .is_some_and(|cargo| !cargo.root().is_dir())
        {
            self.cargo_project = None;
        } else if let Some(cargo) = &mut self.cargo_project {
            cargo.refresh_target_selection();
            if cargo.source().is_some_and(|(path, _)| !path.is_file()) {
                self.clear_manifest_preview();
            }
        }
        let tabs = self
            .rust_files
            .files
            .iter()
            .enumerate()
            .filter_map(|(index, file)| {
                (removed(&file.identity)
                    || std::path::absolute(&file.path).is_ok_and(|path| removed(&path)))
                .then_some(index)
            })
            .collect::<Vec<_>>();
        self.remove_rust_tabs(&tabs)?;
        self.reload_module_calls();
        Ok(())
    }
}
