use super::{FileEdit, apply_files, sidecar};
use crate::ports::{DocumentStore, EntryKind};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Contents {
    Directory,
    Edited,
    File(Arc<[u8]>),
}

type Tree = BTreeMap<PathBuf, Contents>;

fn inventory(
    store: &dyn DocumentStore,
    root: &Path,
    original: &Path,
    edits: &[FileEdit],
) -> Result<Tree> {
    let mut pending = vec![PathBuf::new()];
    let mut tree = Tree::new();
    while let Some(relative) = pending.pop() {
        let path = if relative.as_os_str().is_empty() {
            root.to_owned()
        } else {
            root.join(&relative)
        };
        let kind = store
            .entry_kind_no_follow(&path)
            .with_context(|| format!("Cannot verify {}", path.display()))?;
        ensure!(
            kind != EntryKind::LinkOrSpecial,
            "Cannot move a link or special file: {}",
            path.display()
        );
        let contents = if kind == EntryKind::Directory {
            for name in store.directory_entries(&path)? {
                pending.push(relative.join(name));
            }
            Contents::Directory
        } else {
            ensure!(
                !path.to_string_lossy().ends_with(".json.pending"),
                "Finish the pending save before moving {}",
                path.display()
            );
            let key = if relative.as_os_str().is_empty() {
                original.to_owned()
            } else {
                original.join(&relative)
            };
            if edits.iter().any(|file| file.path == key) {
                Contents::Edited
            } else {
                Contents::File(store.read(&path)?.into())
            }
        };
        tree.insert(relative, contents);
    }
    Ok(tree)
}

#[derive(Clone, Debug)]
struct Movement {
    from: PathBuf,
    to: PathBuf,
    tree: Tree,
}

impl Movement {
    fn paths(&self, redo: bool) -> (&Path, &Path) {
        if redo {
            (&self.from, &self.to)
        } else {
            (&self.to, &self.from)
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExplorerChange {
    moves: Arc<[Movement]>,
    pub before: Option<(PathBuf, usize)>,
    pub after: Option<(PathBuf, usize)>,
}

pub(super) fn vacant(store: &dyn DocumentStore, path: &Path) -> Result<()> {
    match store.entry_kind_no_follow(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => anyhow::bail!("Destination already exists: {}", path.display()),
    }
}

impl ExplorerChange {
    pub(super) fn capture(
        store: &dyn DocumentStore,
        paths: Vec<(PathBuf, PathBuf)>,
        edits: &[FileEdit],
    ) -> Result<Self> {
        let mut moves = Vec::new();
        for (from, to) in paths {
            let tree = inventory(store, &from, &from, edits)?;
            moves.push(Movement { from, to, tree });
        }
        Ok(Self {
            moves: moves.into(),
            before: None,
            after: None,
        })
    }

    pub fn paths(&self, redo: bool) -> (&Path, &Path) {
        self.moves[0].paths(redo)
    }

    pub fn apply(&self, store: &dyn DocumentStore, files: &[FileEdit], redo: bool) -> Result<()> {
        for movement in self.moves.iter() {
            let (from, to) = movement.paths(redo);
            vacant(store, to)?;
            ensure!(
                inventory(store, from, &movement.from, files)? == movement.tree,
                "{} changed since the operation was prepared",
                from.display()
            );
            for path in [from, to] {
                if path.extension().is_some_and(|ext| ext == "rs") {
                    let layout = sidecar(path);
                    vacant(store, &layout.with_extension("json.pending"))?;
                    if !self
                        .moves
                        .iter()
                        .any(|m| m.from == layout || m.to == layout)
                    {
                        vacant(store, &layout)?;
                    }
                }
            }
        }
        // All source rewrites take place at the current locations. Undo
        // therefore validates the post-rename paths before moving anything.
        let mut current = files.to_vec();
        if !redo {
            for file in &mut current {
                if let Some(m) = self.moves.iter().find(|m| file.path.starts_with(&m.from)) {
                    file.path = crate::project::rust_modules::relocated(&file.path, &m.from, &m.to);
                }
            }
        }
        apply_files(store, &current, redo)?;
        for (i, movement) in self.moves.iter().enumerate() {
            let (from, to) = movement.paths(redo);
            if let Err(error) = store.move_to_vacant(from, to) {
                let mut failures = Vec::new();
                for prior in self.moves[..i].iter().rev() {
                    let (a, b) = prior.paths(!redo);
                    if let Err(err) = store.move_to_vacant(a, b) {
                        failures.push(err.to_string());
                    }
                }
                if let Err(err) = apply_files(store, &current, !redo) {
                    failures.push(err.to_string());
                }
                ensure!(
                    failures.is_empty(),
                    "{error:#}. Rollback needs attention: {}",
                    failures.join(", ")
                );
                return Err(error);
            }
        }
        Ok(())
    }
}
