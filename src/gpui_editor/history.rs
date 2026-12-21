//! Unified edit history: one chronological list of transactions covering both
//! the node graph and the files on disk.
//!
//! A *transaction* is everything a single user operation changed:
//!
//! * `graph` — the node graph immediately before the operation (`None` when the
//!   operation did not touch the graph),
//! * `files` — `(path, source before, source after)` for every file the
//!   operation wrote, so undo/redo can restore the exact bytes,
//! * `label` — human readable description shown in the status line.
//!
//! Undo walks the history backwards, redo forwards, and the cursor marks where
//! the next transaction will be recorded. Transactions are capped so the
//! history cannot grow without bound in a long session.

use anyhow::{Result, ensure};
use std::{fs, path::PathBuf};

/// Maximum number of transactions kept in either direction.
pub(super) const LIMIT: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileEdit {
    pub path: PathBuf,
    /// None denotes creation of the first layout file for an existing source.
    pub before: Option<String>,
    pub after: String,
}

impl FileEdit {
    fn check(&self, redo: bool) -> Result<()> {
        let expected = if redo {
            self.before.as_deref()
        } else {
            Some(self.after.as_str())
        };
        let matches = match fs::read_to_string(&self.path) {
            Ok(actual) => Some(actual.as_str()) == expected,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => expected.is_none(),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            matches,
            "{} changed on disk. No history changes applied.",
            self.path.display()
        );
        Ok(())
    }

    fn write(&self, redo: bool) -> Result<()> {
        if let Some(before) = &self.before {
            let (old, new) = if redo {
                (before, &self.after)
            } else {
                (&self.after, before)
            };
            return super::files::persist(&self.path, old, new);
        }
        ensure!(
            self.path.extension().is_some_and(|e| e == "json")
                && self
                    .path
                    .parent()
                    .and_then(|p| p.file_name())
                    .is_some_and(|n| n == ".rust-blueprint"),
            "Only a newly created JSON file in .rust-blueprint can be removed by history"
        );
        self.check(redo)?;
        if redo {
            super::document::stage(&self.path, self.after.as_bytes())?
                .persist_noclobber(&self.path)?;
        } else {
            fs::remove_file(&self.path)?;
        }
        Ok(())
    }
}

pub(super) fn apply_files(files: &[FileEdit], redo: bool) -> Result<()> {
    for file in files {
        file.check(redo)?;
    }
    for (written, file) in files.iter().enumerate() {
        if let Err(error) = file.write(redo) {
            let mut failures = Vec::new();
            for prior in files[..written].iter().rev() {
                if let Err(rollback) = prior.write(!redo) {
                    failures.push(rollback.to_string());
                }
            }
            if !failures.is_empty() {
                return Err(
                    error.context(format!("Rollback needs attention: {}", failures.join(", ")))
                );
            }
            return Err(error);
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(super) struct EditTransaction {
    pub explorer: Option<super::files::ExplorerChange>,
    /// Graph immediately before the operation, `None` when the operation did
    /// not touch the graph. Restored on undo.
    pub graph_before: Option<crate::graph::Graph>,
    /// Graph immediately after the operation. Re-applied on redo.
    pub graph_after: Option<crate::graph::Graph>,
    pub files: Vec<FileEdit>,
    pub label: String,
}

impl EditTransaction {
    /// The graph to apply when undoing this transaction.
    pub(super) fn undo_graph(&self) -> Option<crate::graph::Graph> {
        self.graph_before.clone()
    }

    /// The graph to apply when redoing this transaction.
    pub(super) fn redo_graph(&self) -> Option<crate::graph::Graph> {
        self.graph_after.clone()
    }
}

/// Chronological history of edits with a cursor separating "undone" from
/// "current". `cursor` is the number of transactions that can be redone.
#[derive(Default)]
pub(super) struct History {
    undo: Vec<EditTransaction>,
    redo: Vec<EditTransaction>,
}

struct Parked {
    path: PathBuf,
    function: usize,
    snapshot: (String, Option<Vec<u8>>),
    history: History,
}

/// A graph may be revisited through a tab, Back or Project. The entire
/// source/layout pair must still match, since a transaction can rewrite both.
#[derive(Default)]
pub(super) struct GraphHistories(std::collections::VecDeque<Parked>);

impl GraphHistories {
    pub(super) fn park(&mut self, doc: &super::Document, function: usize, history: History) {
        self.0
            .retain(|item| item.path != doc.path || item.function != function);
        if (history.is_empty() && !history.can_redo())
            || doc.read_only_reason().is_some()
            || doc.has_conflict()
        {
            return;
        }
        self.0.push_back(Parked {
            path: doc.path.clone(),
            function,
            snapshot: doc.snapshot(),
            history,
        });
        while self.0.len() > 8 {
            self.0.pop_front();
        }
    }

    pub(super) fn resume(&mut self, doc: &super::Document, function: usize) -> Option<History> {
        let index = self
            .0
            .iter()
            .position(|item| item.path == doc.path && item.function == function)?;
        let item = self.0.remove(index)?;
        (doc.read_only_reason().is_none() && doc.snapshot() == item.snapshot)
            .then_some(item.history)
    }
}

impl History {
    /// Saving is the disk checkpoint for the gesture just completed. It must
    /// never be recorded as part of the next gesture.
    pub(super) fn attach_save(&mut self, edits: Vec<FileEdit>) {
        let Some(last) = self.undo.last_mut() else {
            return;
        };
        if last.explorer.is_some() {
            // The path of an explorer edit may have changed. Never merge a
            // later save at its destination into the original source edits.
            self.record(EditTransaction {
                explorer: None,
                graph_before: None,
                graph_after: None,
                files: edits,
                label: "Save graph view".into(),
            });
            return;
        }
        for edit in edits {
            if let Some(existing) = last.files.iter_mut().find(|old| old.path == edit.path) {
                if edit.before.as_ref() == Some(&existing.after) {
                    existing.after = edit.after;
                }
            } else {
                last.files.push(edit);
            }
        }
    }

    pub(super) fn apply(&mut self, redo: bool) -> Result<Option<EditTransaction>> {
        let next = if redo {
            self.redo.last()
        } else {
            self.undo.last()
        };
        if let Some(next) = next {
            if let Some(change) = &next.explorer {
                change.apply(&next.files, redo)?;
            } else {
                apply_files(&next.files, redo)?;
            }
        }
        Ok(if redo { self.redo() } else { self.undo() })
    }

    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.undo.is_empty()
    }

    /// Records a completed operation. Any redo entries are dropped because the
    /// user made a fresh edit.
    pub(super) fn record(&mut self, transaction: EditTransaction) {
        if transaction.graph_before.is_none()
            && transaction.graph_after.is_none()
            && transaction.files.is_empty()
            && transaction.explorer.is_none()
        {
            return;
        }
        self.redo.clear();
        self.undo.push(transaction);
        if self.undo.len() > LIMIT {
            self.undo.remove(0);
        }
    }

    /// Pops the most recent transaction. Returns it when there is one.
    pub(super) fn undo(&mut self) -> Option<EditTransaction> {
        let transaction = self.undo.pop()?;
        self.redo.push(transaction);
        self.redo.last().cloned()
    }

    /// Pops the oldest undone transaction for a redo.
    pub(super) fn redo(&mut self) -> Option<EditTransaction> {
        let transaction = self.redo.pop()?;
        self.undo.push(transaction.clone());
        Some(transaction)
    }

    /// Drops the redo branch whenever new work is recorded while the user has
    /// undone some steps.
    pub(super) fn truncate_redo(&mut self) {
        self.redo.clear();
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(super) fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub(super) fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// Replaces the history with a single snapshot (e.g. after opening a
    /// project, where the initial state is not an "edit" the user can undo).
    pub(super) fn reset(&mut self, graph: crate::graph::Graph) {
        self.clear();
        let _ = graph;
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "history_e2e_tests.rs"]
mod e2e_tests;
