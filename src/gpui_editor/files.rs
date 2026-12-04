use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use super::{document::Document, symbols};
use crate::project::{CargoProject, rust_modules};

#[path = "../app/rust_files/rename/analyzer.rs"]
mod rename_analyzer;
#[path = "files_ui.rs"]
mod ui;
pub(super) use ui::Actions;

struct Edit {
    path: PathBuf,
    before: String,
    after: String,
}

pub(super) fn rename_symbol(
    session: &crate::analyzer::Snapshot,
    declaration: (&Path, &str, usize),
    name: &str,
) -> Result<Vec<PathBuf>> {
    if name.starts_with('\'') {
        syn::parse_str::<syn::Lifetime>(name).context("Enter a valid Rust lifetime")?;
    } else {
        syn::parse_str::<syn::Ident>(name).context("Enter a valid Rust name")?;
    }
    let (path, source, offset) = declaration;
    let edits = rename_analyzer::plan(session, path, source, offset, name)?;
    let paths = edits.iter().map(|edit| edit.path.clone()).collect();
    commit(
        edits
            .into_iter()
            .map(|edit| (edit.path, edit.before, edit.after))
            .collect(),
        Vec::new(),
    )?;
    Ok(paths)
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

pub(super) fn rename(project: &CargoProject, path: &Path, name: &str) -> Result<PathBuf> {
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
    commit(edits, movements)?;
    Ok(new)
}

pub(super) fn delete(project: &CargoProject, path: &Path) -> Result<()> {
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
    commit(edits, movements)?;
    // Keep a recoverable copy; deleting from the explorer never destroys the last copy.
    Ok(())
}

fn persist(path: &Path, expected: &str, updated: &str) -> Result<()> {
    ensure!(
        fs::read_to_string(path)? == expected,
        "{} changed on disk; reopen before retrying",
        path.display()
    );
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("Missing directory")?)?;
    file.write_all(updated.as_bytes())?;
    file.as_file()
        .set_permissions(fs::metadata(path)?.permissions())?;
    file.persist(path)?;
    Ok(())
}

pub(super) fn commit(
    mut edits: Vec<(PathBuf, String, String)>,
    movements: Vec<(PathBuf, PathBuf)>,
) -> Result<()> {
    let mut sidecars = Vec::new();
    for (path, _, after) in &edits {
        if let Some(edit) = Document::open(path)?.sidecar_edit(after)? {
            sidecars.push(edit);
        }
    }
    edits.extend(sidecars);
    for (path, before, after) in &edits {
        ensure!(
            fs::read_to_string(path)? == *before,
            "{} changed on disk",
            path.display()
        );
        if path.extension().is_some_and(|ext| ext == "rs") {
            syn::parse_file(after)?;
        }
    }
    let mut written = 0;
    let mut moved = 0;
    let result = (|| -> Result<()> {
        for (path, before, after) in &edits {
            persist(path, before, after)?;
            written += 1;
        }
        for (from, to) in &movements {
            ensure!(!to.exists(), "Destination appeared during the operation");
            fs::rename(from, to)?;
            moved += 1;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut failures = Vec::new();
        for (from, to) in movements.iter().take(moved).rev() {
            if let Err(rollback) = fs::rename(to, from) {
                failures.push(rollback.to_string());
            }
        }
        for (path, before, after) in edits.iter().take(written).rev() {
            if let Err(rollback) = persist(path, after, before) {
                failures.push(rollback.to_string());
            }
        }
        ensure!(
            failures.is_empty(),
            "{error:#}; rollback needs attention: {}",
            failures.join("; ")
        );
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
