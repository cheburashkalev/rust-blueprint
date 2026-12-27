use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use super::{
    document::Document,
    history::{EditTransaction, FileEdit, apply_files},
    symbols,
};
use crate::{
    ports::{DocumentStore, EntryKind},
    project::{CargoProject, rust_modules},
    session::EditorSession,
    workspace::OpenedDocument,
};

#[path = "file_movements.rs"]
mod movements;
pub use movements::ExplorerChange;
#[path = "files_rename.rs"]
mod rename_analyzer;
pub use rename_analyzer::apply_text_edits;

struct Edit {
    path: PathBuf,
    before: String,
    after: String,
}

pub struct RenamePlan {
    pub origin: PathBuf,
    pub name: String,
    pub files: Vec<FileEdit>,
}

impl RenamePlan {
    pub fn needs_review(&self) -> bool {
        self.files
            .iter()
            .filter(|edit| edit.path.extension().is_some_and(|ext| ext == "rs"))
            .count()
            > 1
    }

    pub fn preview(&self) -> String {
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

pub fn plan_rename(
    documents: &dyn DocumentStore,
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
    let edits = rename_analyzer::plan(documents, session, path, source, offset, name)?;
    let mut files = Vec::new();
    for edit in edits {
        syn::parse_file(&edit.after)?;
        let doc = Document::open_with(documents, &edit.path)?;
        ensure!(
            doc.source == edit.before,
            "{} changed during rename",
            edit.path.display()
        );
        let layout = doc.sidecar_edit_with(documents, &edit.after)?;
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

pub fn rename_symbol(
    store: &dyn crate::ports::DocumentStore,
    session: &crate::analyzer::Snapshot,
    declaration: (&Path, &str, usize),
    name: &str,
) -> Result<()> {
    let plan = plan_rename(store, session, declaration, name)?;
    apply_files(store, &plan.files, true)
}

pub fn module_owner(
    store: &dyn DocumentStore,
    project: &CargoProject,
    dir: &std::path::Path,
    target: Option<(usize, usize)>,
) -> Result<PathBuf> {
    let selected = target.and_then(|(p, t)| project.packages.get(p)?.targets.get(t));
    for t in selected
        .into_iter()
        .chain(project.packages.iter().flat_map(|p| &p.targets))
    {
        if let Ok(path) = store.canonicalize(&t.src_path)
            && path.parent() == Some(dir)
        {
            return Ok(path);
        }
    }
    let root = store.canonicalize(&project.workspace_root)?;
    [dir.join("mod.rs"), dir.with_extension("rs")]
        .into_iter()
        .filter_map(|p| store.canonicalize(&p).ok())
        .find(|p| p.starts_with(&root) && store.is_file(p))
        .context("This folder has no parent Rust module")
}

pub fn create_folder_at(
    store: &dyn DocumentStore,
    parent: &mut Document,
    directory: &Path,
    name: &str,
) -> Result<Document> {
    syn::parse_str::<syn::Ident>(name).context("Enter a valid module name")?;
    let directory = directory.join(name);
    store
        .create_directory(&directory)
        .context("The folder already exists or cannot be created")?;
    match symbols::create_module(store, parent, &directory.join("mod.rs"), None) {
        Ok(document) => Ok(document),
        Err(error) => {
            if is_absent(store, &directory.join("mod.rs"))?
                && let Err(cleanup) = store.remove_empty_directory(&directory)
            {
                anyhow::bail!("{error:#}. Cannot remove unused module directory: {cleanup}");
            }
            Err(error)
        }
    }
}

fn is_absent(store: &dyn DocumentStore, path: &Path) -> Result<bool> {
    match store.entry_kind_no_follow(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn ensure_absent(store: &dyn DocumentStore, path: &Path, message: &str) -> Result<()> {
    ensure!(is_absent(store, path)?, "{message}");
    Ok(())
}

fn guarded_path(store: &dyn DocumentStore, project: &CargoProject, path: &Path) -> Result<PathBuf> {
    let root = store.canonicalize(&project.workspace_root)?;
    ensure!(
        store.entry_kind_no_follow(path)? != EntryKind::LinkOrSpecial,
        "Cannot move a link or special file"
    );
    let path = store.canonicalize(path)?;
    ensure!(
        path.starts_with(&root) && path != root,
        "Choose a file inside the open project"
    );
    ensure!(
        project
            .packages
            .iter()
            .any(
                |p| CargoProject::has_blueprint_marker(&p.manifest_path, &|path| {
                    Ok(String::from_utf8(store.read(path)?)?)
                })
            ),
        "File changes require a Rust Blueprint project"
    );
    ensure!(
        !project.packages.iter().any(|p| store
            .canonicalize(&p.manifest_path)
            .is_ok_and(|p| p.starts_with(&path))
            || p.targets.iter().any(|t| store
                .canonicalize(&t.src_path)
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

pub fn sidecar(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".json");
    path.with_file_name(".rust-blueprint").join(name)
}

pub fn rename(
    store: &dyn crate::ports::DocumentStore,
    project: &CargoProject,
    path: &Path,
    name: &str,
    review: impl FnOnce(&str) -> bool,
) -> Result<Option<EditTransaction>> {
    let old = guarded_path(store, project, path)?;
    ensure!(
        !name.is_empty()
            && Path::new(name).components().count() == 1
            && !matches!(name, "." | ".."),
        "Enter a filename, not a path"
    );
    let new = old.with_file_name(name);
    ensure!(is_absent(store, &new)?, "The destination already exists");
    if store.is_file(&old) {
        ensure!(
            new.extension() == old.extension(),
            "Keep the existing file extension"
        );
    }
    let root = store.canonicalize(&project.workspace_root)?;
    let edits = rust_modules::relocated_modules(store, &roots(project), &root, &old, &new)?;
    let mut movements = vec![(old.clone(), new.clone())];
    if store.is_file(&old) && !is_absent(store, &sidecar(&old))? {
        let next = sidecar(&new);
        ensure!(
            is_absent(store, &next)?,
            "A saved graph already uses that filename"
        );
        movements.push((sidecar(&old), next));
    }
    review_commit(store, edits, movements, review, "Rename file")
}

pub fn delete(
    store: &dyn crate::ports::DocumentStore,
    project: &CargoProject,
    path: &Path,
    review: impl FnOnce(&str) -> bool,
) -> Result<Option<EditTransaction>> {
    let old = guarded_path(store, project, path)?;
    let root = store.canonicalize(&project.workspace_root)?;
    let roots = roots(project);
    let removed = |path: &Path| path.starts_with(&old);
    let owners =
        rust_modules::module_owners(store, roots.iter().map(PathBuf::as_path), &root, &removed)?;
    let mut edits = Vec::new();
    for (owner, kinds) in owners {
        if owner.starts_with(&old) {
            continue;
        }
        let before = String::from_utf8(store.read(&owner)?)?;
        let after =
            rust_modules::without_module_declarations(store, &owner, &kinds, &removed, &before)?;
        edits.push((owner, before, after));
    }
    let trash = root.join(".rust-blueprint").join("trash");
    let staging = store.reserve_trash_directory(&trash)?;
    let mut movements = vec![(
        old.clone(),
        staging.join(old.file_name().context("Missing filename")?),
    )];
    if store.is_file(&old) && !is_absent(store, &sidecar(&old))? {
        movements.push((sidecar(&old), staging.join("graph.json")));
    }
    let applied = review_commit(store, edits, movements, review, "Remove from project");
    if !matches!(&applied, Ok(Some(_)))
        && let Err(cleanup) = store.remove_empty_directory(&staging)
    {
        return match applied {
            Err(error) => Err(error.context(format!(
                "The recoverable copy remains in {}: {cleanup}",
                staging.display()
            ))),
            _ => Err(cleanup.into()),
        };
    }
    // Keep a recoverable copy; deleting from the explorer never destroys the last copy.
    applied
}

pub fn commit(
    store: &dyn crate::ports::DocumentStore,
    edits: Vec<(PathBuf, String, String)>,
    movements: Vec<(PathBuf, PathBuf)>,
) -> Result<()> {
    review_commit(store, edits, movements, |_| true, "Edit source").map(|_| ())
}

pub fn review_commit(
    store: &dyn crate::ports::DocumentStore,
    mut edits: Vec<(PathBuf, String, String)>,
    movements: Vec<(PathBuf, PathBuf)>,
    review: impl FnOnce(&str) -> bool,
    label: &str,
) -> Result<Option<EditTransaction>> {
    let mut sidecars = Vec::new();
    for (path, _, after) in &edits {
        if let Some(edit) = Document::open_with(store, path)?.sidecar_edit_with(store, after)? {
            sidecars.push(edit);
        }
    }
    edits.extend(sidecars);
    let mut preview = String::new();
    for (from, to) in &movements {
        if from.extension().is_some_and(|ext| ext == "rs") {
            ensure!(
                is_absent(store, &sidecar(from).with_extension("json.pending"))?,
                "Reopen {} to finish its pending save first",
                from.display()
            );
        }
        preview.push_str(&format!("{} → {}\n", from.display(), to.display()));
    }
    for (path, before, after) in &edits {
        ensure!(
            String::from_utf8(store.read(path)?)? == *before,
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
        Some(ExplorerChange::capture(store, movements, &files)?)
    };
    if !review(&preview) {
        return Ok(None);
    }
    if let Some(change) = &explorer {
        change.apply(store, &files, true)?;
    } else {
        apply_files(store, &files, true)?;
    }
    Ok(Some(EditTransaction {
        explorer,
        graph_before: None,
        graph_after: None,
        files,
        label: label.into(),
    }))
}

impl EditorSession {
    pub fn request_symbol_rename(
        &mut self,
        documents: &'static dyn DocumentStore,
        offset: usize,
        name: &str,
    ) -> Result<std::sync::mpsc::Receiver<Result<RenamePlan>>> {
        ensure!(
            self.job.is_none(),
            "Wait for the current operation to finish"
        );
        let doc = self.document.as_ref().context("Open a Rust file")?;
        if let Some(reason) = doc.read_only_reason() {
            anyhow::bail!("Read only. {reason}");
        }
        doc.check_snapshot_with(documents)?;
        let path = documents.canonicalize(&doc.path)?;
        let source = doc.source.clone();
        let name = name.to_owned();
        let snapshot = self
            .analyzer
            .snapshot(&path, &source, doc.revision().value())?;
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("native-symbol-rename".into())
            .spawn(move || {
                let _ = sender.send(plan_rename(
                    documents,
                    &snapshot,
                    (&path, &source, offset),
                    &name,
                ));
            })?;
        Ok(receiver)
    }

    pub fn check_symbol_rename(
        &self,
        documents: &dyn DocumentStore,
        plan: &RenamePlan,
    ) -> Result<()> {
        let doc = self
            .document
            .as_ref()
            .context("Document closed during rename")?;
        if let Some(reason) = doc.read_only_reason() {
            anyhow::bail!("Read only. {reason}");
        }
        ensure!(
            documents.canonicalize(&doc.path)? == plan.origin && !self.graph_needs_save(),
            "Document changed during rename. Nothing was written. Retry the rename."
        );
        doc.check_snapshot_with(documents)
    }

    /// A rename and its source maps enter history only after the new document is active.
    pub fn apply_symbol_rename(
        &mut self,
        documents: &dyn DocumentStore,
        plan: RenamePlan,
    ) -> Result<OpenedDocument> {
        self.check_symbol_rename(documents, &plan)?;
        let before = self.graph.clone();
        let index = self.function;
        apply_files(documents, &plan.files, true)?;
        let previous_history = std::mem::take(&mut self.edit_history);
        let opened = Document::open_with(documents, &plan.origin)
            .and_then(|doc| self.install_document(documents, doc, Some(index)));
        self.edit_history = previous_history;
        match opened {
            Ok(mut opened) => {
                self.finish_transaction_open(&mut opened);
                self.edit_history.record(EditTransaction {
                    explorer: None,
                    graph_before: Some(before),
                    graph_after: Some(self.graph.clone()),
                    files: plan.files,
                    label: format!("Rename to {}", plan.name),
                });
                Ok(opened)
            }
            Err(error) => {
                if let Err(rollback) = apply_files(documents, &plan.files, false) {
                    anyhow::bail!(
                        "Rename could not reopen the document: {error:#}. Rollback failed: {rollback:#}"
                    );
                }
                Err(error)
            }
        }
    }
}

impl EditorSession {
    /// Finish an already-applied explorer action. Keep its history entry only
    /// if the relocated document can be opened, and reverse the file action otherwise.
    pub fn finish_explorer_change(
        &mut self,
        documents: &dyn DocumentStore,
        mut transaction: EditTransaction,
        path: PathBuf,
        index: Option<usize>,
    ) -> Result<OpenedDocument> {
        let change = transaction
            .explorer
            .as_mut()
            .context("Missing file operation")?;
        change.before = Some((
            self.document
                .as_ref()
                .context("Missing open file")?
                .path
                .clone(),
            self.function,
        ));
        let opened = match self.open_explorer_change(documents, change, true, &path, index) {
            Ok(opened) => opened,
            Err(error) => {
                if let Err(rollback) = change.apply(documents, &transaction.files, false) {
                    anyhow::bail!(
                        "Could not open the file after moving it: {error:#}. Rollback failed: {rollback:#}"
                    );
                }
                return Err(error);
            }
        };
        change.after = Some((path, self.function));
        self.edit_history.record(transaction);
        Ok(opened)
    }

    pub fn open_explorer_change(
        &mut self,
        documents: &dyn DocumentStore,
        change: &ExplorerChange,
        redo: bool,
        path: &Path,
        index: Option<usize>,
    ) -> Result<OpenedDocument> {
        let doc = Document::open_with(documents, path)?;
        let history = std::mem::take(&mut self.edit_history);
        let opened = self.install_document(documents, doc, index);
        self.edit_history = history;
        let mut opened = opened?;
        self.finish_transaction_open(&mut opened);
        let (old, _) = change.paths(redo);
        self.tabs.retain(|p| !p.starts_with(old));
        Ok(opened)
    }

    // Constructor refresh belongs to the document being installed here, not a
    // second undo step following an already-recorded file transaction.
    fn finish_transaction_open(&mut self, opened: &mut OpenedDocument) {
        if opened.constructors_changed {
            self.previous = self.graph.clone();
            opened.constructors_changed = false;
        }
    }
}

#[cfg(test)]
#[path = "files_transaction_tests.rs"]
mod transaction_tests;
