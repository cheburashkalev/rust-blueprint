use super::{FileEdit, apply_files, sidecar};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs,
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

fn inventory(root: &Path, original: &Path, edits: &[FileEdit]) -> Result<Tree> {
    let mut pending = vec![PathBuf::new()];
    let mut tree = Tree::new();
    while let Some(relative) = pending.pop() {
        let path = if relative.as_os_str().is_empty() {
            root.to_owned()
        } else {
            root.join(&relative)
        };
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("Cannot verify {}", path.display()))?;
        ensure!(
            metadata.is_dir() || metadata.is_file(),
            "Cannot move a link or special file: {}",
            path.display()
        );
        let contents = if metadata.is_dir() {
            for entry in fs::read_dir(&path)? {
                pending.push(relative.join(entry?.file_name()));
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
                Contents::File(fs::read(&path)?.into())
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
pub(in crate::gpui_editor) struct ExplorerChange {
    moves: Arc<[Movement]>,
    pub(crate) before: Option<(PathBuf, usize)>,
    pub(crate) after: Option<(PathBuf, usize)>,
}

fn vacant(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => anyhow::bail!("Destination already exists: {}", path.display()),
    }
}

fn relocate(from: &Path, to: &Path) -> Result<()> {
    vacant(to)?;
    fs::rename(from, to)
        .with_context(|| format!("Cannot move {} to {}", from.display(), to.display()))
}

impl ExplorerChange {
    pub(super) fn capture(paths: Vec<(PathBuf, PathBuf)>, edits: &[FileEdit]) -> Result<Self> {
        let mut moves = Vec::new();
        for (from, to) in paths {
            let tree = inventory(&from, &from, edits)?;
            moves.push(Movement { from, to, tree });
        }
        Ok(Self {
            moves: moves.into(),
            before: None,
            after: None,
        })
    }

    pub(in crate::gpui_editor) fn paths(&self, redo: bool) -> (&Path, &Path) {
        self.moves[0].paths(redo)
    }

    pub(in crate::gpui_editor) fn apply(&self, files: &[FileEdit], redo: bool) -> Result<()> {
        for movement in self.moves.iter() {
            let (from, to) = movement.paths(redo);
            vacant(to)?;
            ensure!(
                inventory(from, &movement.from, files)? == movement.tree,
                "{} changed since the operation was prepared",
                from.display()
            );
            for path in [from, to] {
                if path.extension().is_some_and(|ext| ext == "rs") {
                    let layout = sidecar(path);
                    vacant(&layout.with_extension("json.pending"))?;
                    if !self
                        .moves
                        .iter()
                        .any(|m| m.from == layout || m.to == layout)
                    {
                        vacant(&layout)?;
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
        apply_files(&current, redo)?;
        for (i, movement) in self.moves.iter().enumerate() {
            let (from, to) = movement.paths(redo);
            if let Err(error) = relocate(from, to) {
                let mut failures = Vec::new();
                for prior in self.moves[..i].iter().rev() {
                    let (a, b) = prior.paths(!redo);
                    if let Err(err) = relocate(a, b) {
                        failures.push(err.to_string());
                    }
                }
                if let Err(err) = apply_files(&current, !redo) {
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
