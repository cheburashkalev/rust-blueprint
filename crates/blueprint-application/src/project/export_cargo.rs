use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

pub fn export_cargo_project(root: &Path, parent: &Path) -> Result<PathBuf> {
    let root = root.canonicalize()?;
    let parent = parent.canonicalize()?;
    ensure!(
        !parent.starts_with(&root),
        "Choose an export folder outside the project"
    );
    let directory = tempfile::Builder::new()
        .prefix("blueprint-export-")
        .tempdir_in(parent)?;
    copy_sources(&root, directory.path())?;
    ensure!(
        directory.path().join("Cargo.toml").is_file(),
        "Project has no Cargo.toml"
    );
    Ok(directory.keep())
}

fn copy_sources(source: &Path, destination: &Path) -> Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_str(), Some("target" | ".git" | ".omo")) {
            continue;
        }
        let kind = entry.file_type()?;
        ensure!(
            !kind.is_symlink(),
            "Export does not copy symbolic links: {}",
            entry.path().display()
        );
        let target = destination.join(name);
        if kind.is_dir() {
            fs::create_dir(&target)?;
            copy_sources(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &target)
                .with_context(|| format!("Could not export {}", entry.path().display()))?;
        }
    }
    Ok(())
}
