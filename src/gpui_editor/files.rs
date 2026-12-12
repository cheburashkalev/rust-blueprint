use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use super::{
    document::Document,
    history::{EditTransaction, FileEdit, apply_files},
    symbols,
};
use crate::project::{CargoProject, rust_modules};

#[path = "file_movements.rs"]
mod movements;
pub(super) use movements::ExplorerChange;
#[path = "files_rename.rs"]
mod rename_analyzer;
pub(super) use rename_analyzer::apply_text_edits;
#[path = "files_ui.rs"]
mod ui;
pub(super) use ui::Actions;

struct Edit {
    path: PathBuf,
    before: String,
    after: String,
}

struct RenamePlan {
    origin: PathBuf,
    name: String,
    files: Vec<FileEdit>,
}

impl RenamePlan {
    fn preview(&self) -> String {
        let mut text = format!("Rename to {} in these files?\n", self.name);
        for file in &self.files {
            text.push_str(&format!("\n{}\n", file.path.display()));
            if file.path.extension().is_some_and(|e| e == "rs") {
                let before = file.before.as_deref().unwrap_or_default();
                let mut changes = before
                    .lines()
                    .zip(file.after.lines())
                    .enumerate()
                    .filter(|(_, (old, new))| old != new);
                for (i, (old, new)) in changes.by_ref().take(3) {
                    text.push_str(&format!(
                        "L{} − {}\n    + {}\n",
                        i + 1,
                        old.trim(),
                        new.trim()
                    ));
                }
                let more = changes.count();
                if more > 0 {
                    text.push_str(&format!("… {more} more changed lines\n"));
                }
            } else {
                text.push_str("Update the saved graph and source mapping.\n");
            }
        }
        text
    }
}

fn plan_rename(
    session: &crate::analyzer::Snapshot,
    declaration: (&Path, &str, usize),
    name: &str,
) -> Result<RenamePlan> {
    if name.starts_with('\'') {
        syn::parse_str::<syn::Lifetime>(name).context("Enter a valid Rust lifetime")?;
    } else {
        syn::parse_str::<syn::Ident>(name).context("Enter a valid Rust name")?;
    }
    let (path, source, offset) = declaration;
    let edits = rename_analyzer::plan(session, path, source, offset, name)?;
    let mut files = Vec::new();
    for edit in edits {
        syn::parse_file(&edit.after)?;
        let doc = Document::open(&edit.path)?;
        ensure!(
            doc.source == edit.before,
            "{} changed during rename",
            edit.path.display()
        );
        let layout = doc.sidecar_edit(&edit.after)?;
        files.push(FileEdit {
            path: edit.path,
            before: Some(edit.before),
            after: edit.after,
        });
        if let Some((path, before, after)) = layout {
            files.push(FileEdit {
                path,
                before: Some(before),
                after,
            });
        }
    }
    Ok(RenamePlan {
        origin: path.to_owned(),
        name: name.to_owned(),
        files,
    })
}

#[cfg(test)]
pub(super) fn rename_symbol(
    session: &crate::analyzer::Snapshot,
    declaration: (&Path, &str, usize),
    name: &str,
) -> Result<()> {
    let plan = plan_rename(session, declaration, name)?;
    apply_files(&plan.files, true)
}

pub(super) fn create_folder_at(
    parent: &mut Document,
    directory: &Path,
    name: &str,
) -> Result<Document> {
    syn::parse_str::<syn::Ident>(name).context("Enter a valid module name")?;
    let directory = directory.join(name);
    fs::create_dir(&directory).context("The folder already exists or cannot be created")?;
    match symbols::create_module(parent, &directory.join("mod.rs"), None) {
        Ok(document) => Ok(document),
        Err(error) => {
            if !directory.join("mod.rs").exists() {
                fs::remove_dir(&directory)?;
            }
            Err(error)
        }
    }
}

fn guarded_path(project: &CargoProject, path: &Path) -> Result<PathBuf> {
    let root = project.workspace_root.canonicalize()?;
    let path = path.canonicalize()?;
    ensure!(
        path.starts_with(&root) && path != root,
        "Choose a file inside the open project"
    );
    ensure!(
        project
            .packages
            .iter()
            .any(|p| CargoProject::is_blueprint_manifest(&p.manifest_path)),
        "File changes require a Rust Blueprint project"
    );
    ensure!(
        !project.packages.iter().any(|p| p
            .manifest_path
            .canonicalize()
            .is_ok_and(|p| p.starts_with(&path))
            || p.targets.iter().any(|t| t
                .src_path
                .canonicalize()
                .is_ok_and(|p| p.starts_with(&path)))),
        "Cargo manifests and target roots cannot be moved or deleted here"
    );
    ensure!(
        path.file_name()
            .is_none_or(|name| name != ".rust-blueprint")
            && !path.components().any(|c| c.as_os_str() == ".git"),
        "Editor metadata cannot be moved or deleted here"
    );
    Ok(path)
}

fn roots(project: &CargoProject) -> Vec<PathBuf> {
    project
        .packages
        .iter()
        .flat_map(|p| p.targets.iter().map(|t| t.src_path.clone()))
        .collect()
}

fn sidecar(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".json");
    path.with_file_name(".rust-blueprint").join(name)
}

fn rename(
    project: &CargoProject,
    path: &Path,
    name: &str,
    review: impl FnOnce(&str) -> bool,
) -> Result<Option<EditTransaction>> {
    let old = guarded_path(project, path)?;
    ensure!(
        !name.is_empty()
            && Path::new(name).components().count() == 1
            && !matches!(name, "." | ".."),
        "Enter a filename, not a path"
    );
    let new = old.with_file_name(name);
    ensure!(!new.exists(), "The destination already exists");
    if old.is_file() {
        ensure!(
            new.extension() == old.extension(),
            "Keep the existing file extension"
        );
    }
    let root = project.workspace_root.canonicalize()?;
    let edits = rust_modules::relocated_modules(&roots(project), &root, &old, &new)?;
    let mut movements = vec![(old.clone(), new.clone())];
    if old.is_file() && sidecar(&old).exists() {
        let next = sidecar(&new);
        ensure!(!next.exists(), "A saved graph already uses that filename");
        movements.push((sidecar(&old), next));
    }
    review_commit(edits, movements, review, "Rename file")
}

fn delete(
    project: &CargoProject,
    path: &Path,
    review: impl FnOnce(&str) -> bool,
) -> Result<Option<EditTransaction>> {
    let old = guarded_path(project, path)?;
    let root = project.workspace_root.canonicalize()?;
    let roots = roots(project);
    let removed = |path: &Path| path.starts_with(&old);
    let owners = rust_modules::module_owners(roots.iter().map(PathBuf::as_path), &root, &removed)?;
    let mut edits = Vec::new();
    for (owner, kinds) in owners {
        if owner.starts_with(&old) {
            continue;
        }
        let before = fs::read_to_string(&owner)?;
        let after = rust_modules::without_module_declarations(&owner, &kinds, &removed, &before)?;
        edits.push((owner, before, after));
    }
    let trash = root.join(".rust-blueprint").join("trash");
    fs::create_dir_all(&trash)?;
    let staging = tempfile::Builder::new()
        .prefix("removed-")
        .tempdir_in(trash)?
        .keep();
    let mut movements = vec![(
        old.clone(),
        staging.join(old.file_name().context("Missing filename")?),
    )];
    if old.is_file() && sidecar(&old).exists() {
        movements.push((sidecar(&old), staging.join("graph.json")));
    }
    let applied = review_commit(edits, movements, review, "Remove from project")?;
    if applied.is_none() {
        fs::remove_dir(staging)?;
    }
    // Keep a recoverable copy; deleting from the explorer never destroys the last copy.
    Ok(applied)
}

pub(super) fn persist(path: &Path, expected: &str, updated: &str) -> Result<()> {
    ensure!(
        fs::read_to_string(path)? == expected,
        "{} changed on disk; reopen before retrying",
        path.display()
    );
    let file = super::document::stage(path, updated.as_bytes())?;
    file.as_file()
        .set_permissions(fs::metadata(path)?.permissions())?;
    ensure!(
        fs::read_to_string(path)? == expected,
        "{} changed while preparing the update",
        path.display()
    );
    file.persist(path)?;
    Ok(())
}

pub(super) fn commit(
    edits: Vec<(PathBuf, String, String)>,
    movements: Vec<(PathBuf, PathBuf)>,
) -> Result<()> {
    review_commit(edits, movements, |_| true, "Edit source").map(|_| ())
}

pub(super) fn review_commit(
    mut edits: Vec<(PathBuf, String, String)>,
    movements: Vec<(PathBuf, PathBuf)>,
    review: impl FnOnce(&str) -> bool,
    label: &str,
) -> Result<Option<EditTransaction>> {
    let mut sidecars = Vec::new();
    for (path, _, after) in &edits {
        if let Some(edit) = Document::open(path)?.sidecar_edit(after)? {
            sidecars.push(edit);
        }
    }
    edits.extend(sidecars);
    let mut preview = String::new();
    for (from, to) in &movements {
        if from.extension().is_some_and(|ext| ext == "rs") {
            ensure!(
                !sidecar(from).with_extension("json.pending").try_exists()?,
                "Reopen {} to finish its pending save first",
                from.display()
            );
        }
        preview.push_str(&format!("{} → {}\n", from.display(), to.display()));
    }
    for (path, before, after) in &edits {
        ensure!(
            fs::read_to_string(path)? == *before,
            "{} changed on disk",
            path.display()
        );
        if path.extension().is_some_and(|ext| ext == "rs") {
            syn::parse_file(after)?;
            let prefix = before
                .lines()
                .zip(after.lines())
                .take_while(|(a, b)| a == b)
                .count();
            let old = before.lines().nth(prefix).unwrap_or_default();
            let new = after.lines().nth(prefix).unwrap_or_default();
            preview.push_str(&format!(
                "\n{} · L{}\n− {}\n+ {}\n",
                path.display(),
                prefix + 1,
                old.trim(),
                new.trim()
            ));
        } else {
            preview.push_str(&format!("\nUpdate saved graph {}\n", path.display()));
        }
    }
    let files: Vec<_> = edits
        .into_iter()
        .map(|(path, before, after)| FileEdit {
            path,
            before: Some(before),
            after,
        })
        .collect();
    let explorer = if movements.is_empty() {
        None
    } else {
        Some(ExplorerChange::capture(movements, &files)?)
    };
    if !review(&preview) {
        return Ok(None);
    }
    if let Some(change) = &explorer {
        change.apply(&files, true)?;
    } else {
        apply_files(&files, true)?;
    }
    Ok(Some(EditTransaction {
        explorer,
        graph_before: None,
        graph_after: None,
        files,
        label: label.into(),
    }))
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
