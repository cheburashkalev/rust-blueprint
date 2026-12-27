use anyhow::{Context, Result, ensure};
use blueprint_application::project::{ProjectArtifactStore, ProjectBundle, plan_program};
use blueprint_domain::dependencies::CargoSetup;
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

pub struct DiskArtifacts;

impl ProjectArtifactStore for DiskArtifacts {
    fn install_new(&self, parent: &Path, name: &str, bundle: &ProjectBundle) -> Result<PathBuf> {
        let name = Path::new(name);
        ensure!(
            name.components().count() == 1
                && matches!(name.components().next(), Some(Component::Normal(_))),
            "Invalid project directory name"
        );
        ensure!(
            bundle.files().all(|(path, _)| path == Path::new("Cargo.toml")
                || (path.starts_with("src") && path != Path::new("src"))),
            "A new project can install only its source tree and Cargo.toml"
        );
        let staging = tempfile::Builder::new()
            .prefix(".blueprint-project-")
            .tempdir_in(parent)?;
        write_bundle(staging.path(), bundle)?;
        let root = parent.join(name);
        fs::create_dir(&root).with_context(|| format!("Could not create {}", root.display()))?;
        if let Err(error) = fs::rename(staging.path().join("src"), root.join("src")) {
            fs::remove_dir(&root)
                .with_context(|| format!("Could not clean up {} after {error}", root.display()))?;
            return Err(error).context("Could not install project sources");
        }
        let manifest = root.join("Cargo.toml");
        if let Err(error) = fs::rename(staging.path().join("Cargo.toml"), &manifest) {
            fs::rename(root.join("src"), staging.path().join("src"))
                .and_then(|()| fs::remove_dir(&root))
                .with_context(|| format!("Could not clean up {} after {error}", root.display()))?;
            return Err(error).context("Could not install Cargo.toml");
        }
        Ok(manifest)
    }

    fn publish(&self, parent: &Path, prefix: &str, bundle: &ProjectBundle) -> Result<PathBuf> {
        let dir = tempfile::Builder::new().prefix(prefix).tempdir_in(parent)?;
        write_bundle(dir.path(), bundle)?;
        Ok(dir.keep())
    }

    fn export_workspace(&self, root: &Path, parent: &Path) -> Result<PathBuf> {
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

    fn save_blueprint(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let parent = path.parent().context("Missing project directory")?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(bytes)?;
        temporary.flush()?;
        temporary.persist(path)?;
        Ok(())
    }
}

pub(crate) fn write_project(code: &str, dir: &Path, setup: &CargoSetup) -> Result<()> {
    write_bundle(dir, &plan_program(code, setup)?)
}

fn write_bundle(dir: &Path, bundle: &ProjectBundle) -> Result<()> {
    for (path, data) in bundle.files() {
        ensure!(
            path.components().next().is_some()
                && path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
            "Invalid project artifact path: {}",
            path.display()
        );
        let dest = dir.join(path);
        fs::create_dir_all(dest.parent().context("Missing artifact folder")?)?;
        fs::write(&dest, data).with_context(|| format!("Could not write {}", dest.display()))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn export_cargo_project(root: &Path, parent: &Path) -> Result<PathBuf> {
    DiskArtifacts.export_workspace(root, parent)
}

#[cfg(test)]
pub(crate) fn migrate_http_project(
    source: &Path,
    parent: &Path,
    plugins: &blueprint_application::plugins::Plugins,
) -> Result<PathBuf> {
    blueprint_application::project::migrate_http_project_using(
        source,
        parent,
        plugins,
        &crate::storage::Disk,
        &DiskArtifacts,
    )
}

#[cfg(test)]
pub(crate) fn create_cargo_project(
    parent: &Path,
    name: &str,
    kind: blueprint_application::project::ProjectKind,
) -> Result<PathBuf> {
    blueprint_application::project::create_cargo_project_using(parent, name, kind, &DiskArtifacts)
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

#[cfg(test)]
mod tests {
    use super::*;
    use blueprint_application::project::{ProjectKind, create_cargo_project_using};

    #[test]
    fn existing_projects_are_not_replaced_and_export_only_copies_source_files() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let export = tempfile::tempdir()?;
        let manifest = create_cargo_project_using(
            parent.path(),
            "adapter_fixture",
            ProjectKind::HttpApi,
            &DiskArtifacts,
        )?;
        let root = manifest.parent().context("Missing fixture directory")?;
        let old_source = fs::read(root.join("src/main.rs"))?;
        let old_layout = fs::read(root.join("src/.rust-blueprint/main.rs.json"))?;
        assert!(
            create_cargo_project_using(
                parent.path(),
                "adapter_fixture",
                ProjectKind::HttpApi,
                &DiskArtifacts
            )
            .is_err()
        );
        assert_eq!(fs::read(root.join("src/main.rs"))?, old_source);
        assert_eq!(
            fs::read(root.join("src/.rust-blueprint/main.rs.json"))?,
            old_layout
        );
        for ignored in ["target", ".git", ".omo"] {
            fs::create_dir(root.join(ignored))?;
            fs::write(root.join(ignored).join("sentinel"), "not part of export")?;
        }

        assert!(DiskArtifacts.export_workspace(root, root).is_err());
        let copy = DiskArtifacts.export_workspace(root, export.path())?;
        assert_eq!(fs::read(copy.join("Cargo.toml"))?, fs::read(&manifest)?);
        assert_eq!(fs::read(copy.join("src/main.rs"))?, old_source);
        assert_eq!(
            fs::read(copy.join("src/.rust-blueprint/main.rs.json"))?,
            old_layout
        );
        for ignored in ["target", ".git", ".omo"] {
            assert!(!copy.join(ignored).exists());
            assert!(root.join(ignored).join("sentinel").is_file());
        }
        Ok(())
    }
}
