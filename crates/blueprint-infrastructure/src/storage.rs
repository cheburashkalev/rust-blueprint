use anyhow::{Result, ensure};
use blueprint_application::{history::FileEdit, ports::{DocumentStore, EntryKind, PublishModule}};
use std::io::{Read, Seek, Write};
use tempfile::NamedTempFile;

fn stage(path: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(path.parent().context("Missing parent directory")?)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.as_file_mut().rewind()?;
    let mut verified = Vec::with_capacity(bytes.len());
    file.as_file_mut().read_to_end(&mut verified)?;
    ensure!(bytes == verified, "Staged file verification failed for {}", path.display());
    Ok(file)
}
use std::{fs, path::Path};

pub struct Disk;
impl DocumentStore for Disk {
    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        fs::read(path)
    }

    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn entry_kind_no_follow(&self, path: &Path) -> std::io::Result<EntryKind> {
        let kind = fs::symlink_metadata(path)?.file_type();
        Ok(if kind.is_file() {
            EntryKind::File
        } else if kind.is_dir() {
            EntryKind::Directory
        } else {
            EntryKind::LinkOrSpecial
        })
    }

    fn directory_entries(&self, path: &Path) -> std::io::Result<Vec<std::ffi::OsString>> {
        fs::read_dir(path)?.map(|entry| entry.map(|entry| entry.file_name())).collect()
    }

    fn create_directory(&self, path: &Path) -> std::io::Result<()> {
        fs::create_dir(path)
    }

    fn remove_empty_directory(&self, path: &Path) -> std::io::Result<()> {
        fs::remove_dir(path)
    }

    fn reserve_trash_directory(&self, path: &Path) -> Result<PathBuf> {
        if let Some(metadata) = path.parent() {
            use std::io::ErrorKind::AlreadyExists;
            match fs::create_dir(metadata) {
                Ok(()) => {}
                Err(error) if error.kind() == AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
            ensure!(
                self.entry_kind_no_follow(metadata)? == EntryKind::Directory,
                "Project metadata is not its own directory: {}", metadata.display()
            );
        }
        use std::io::ErrorKind::AlreadyExists;
        match fs::create_dir(path) {
            Ok(()) => {}
            Err(error) if error.kind() == AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        ensure!(self.entry_kind_no_follow(path)? == EntryKind::Directory, "Trash is not its own directory");
        Ok(tempfile::Builder::new().prefix("removed-").tempdir_in(path)?.keep())
    }

    fn move_to_vacant(&self, from: &Path, to: &Path) -> Result<()> {
        require_vacant(self, to)?;
        fs::rename(from, to)
            .with_context(|| format!("Cannot move {} to {}", from.display(), to.display()))
    }

    fn publish_module(&self, module: PublishModule<'_>, commit_parent: &mut dyn FnMut() -> Result<()>) -> Result<()> {
        publish_module(self, module, commit_parent)
    }

    fn save_document(&self, request: blueprint_application::ports::SaveDocument<'_>) -> Result<()> {
        document_io::save(request)
    }

    fn recover_document(&self, identity: &Path, validate: blueprint_application::ports::ValidateRecovery) -> Result<()> {
        document_io::recover(identity, validate)
    }

    fn copy_document(&self, request: blueprint_application::ports::CopyDocument<'_>, write_view: &mut dyn FnMut(&Path) -> Result<()>) -> Result<PathBuf> {
        document_io::copy(request, write_view)
    }

    fn check(&self, edit: &FileEdit, redo: bool) -> Result<()> {
        let expected = if redo {
            edit.before.as_deref()
        } else {
            Some(edit.after.as_str())
        };
        let matches = match fs::read_to_string(&edit.path) {
            Ok(actual) => Some(actual.as_str()) == expected,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => expected.is_none(),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            matches,
            "{} changed on disk. No history changes applied.",
            edit.path.display()
        );
        Ok(())
    }

    fn write(&self, edit: &FileEdit, redo: bool) -> Result<()> {
        if let Some(before) = &edit.before {
            let (old, new) = if redo {
                (before, &edit.after)
            } else {
                (&edit.after, before)
            };
            return persist(&edit.path, old, new);
        }
        ensure!(
            edit.path.extension().is_some_and(|e| e == "json")
                && edit
                    .path
                    .parent()
                    .and_then(|p| p.file_name())
                    .is_some_and(|n| n == ".rust-blueprint"),
            "Only a newly created JSON file in .rust-blueprint can be removed by history"
        );
        self.check(edit, redo)?;
        if redo {
            fs::create_dir_all(edit.path.parent().context("Missing layout directory")?)?;
            stage(&edit.path, edit.after.as_bytes())?.persist_noclobber(&edit.path)?;
        } else {
            fs::remove_file(&edit.path)?;
        }
        Ok(())
    }
}

fn require_vacant(store: &Disk, path: &Path) -> Result<()> {
    match store.entry_kind_no_follow(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => anyhow::bail!("Destination already exists: {}", path.display()),
    }
}

fn publish_module(store: &Disk, module: PublishModule<'_>, commit_parent: &mut dyn FnMut() -> Result<()>) -> Result<()> {
    ensure!(
        module.source_path.extension().is_some_and(|ext| ext == "rs"),
        "New Rust modules need a .rs source path"
    );
    if let Some((layout, _)) = module.layout {
        ensure!(
            layout == blueprint_application::files::sidecar(module.source_path),
            "Module layout path does not match the new source"
        );
    }
    require_vacant(store, module.source_path)?;
    let mut staged = vec![(module.source_path, module.source, stage(module.source_path, module.source)?)];
    if let Some((layout, bytes)) = module.layout {
        let directory = layout.parent().context("Missing layout directory")?;
        match fs::create_dir(directory) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        ensure!(store.entry_kind_no_follow(directory)? == EntryKind::Directory, "Layout is not its own directory");
        require_vacant(store, layout)?;
        staged.push((layout, bytes, stage(layout, bytes)?));
    }
    let mut published: Vec<(&Path, &[u8])> = Vec::new();
    let publish = (|| -> Result<()> {
        for (path, bytes, file) in staged {
            file.persist_noclobber(path)?;
            published.push((path, bytes));
        }
        commit_parent()
    })();
    if let Err(error) = publish {
        let mut failures = Vec::new();
        for (path, bytes) in published.into_iter().rev() {
            let revert = (|| -> Result<()> {
                ensure!(
                    store.entry_kind_no_follow(path)? == EntryKind::File && fs::read(path)? == bytes,
                    "{} changed after publication; it was not removed",
                    path.display()
                );
                fs::remove_file(path)?;
                Ok(())
            })();
            if let Err(failure) = revert {
                failures.push(format!("{failure:#}"));
            }
        }
        ensure!(failures.is_empty(), "{error:#}. Module rollback failed: {}", failures.join("; "));
        return Err(error);
    }
    Ok(())
}

fn persist(path: &Path, expected: &str, updated: &str) -> Result<()> {
    ensure!(
        fs::read_to_string(path)? == expected,
        "{} changed on disk; reopen before retrying",
        path.display()
    );
    let file = stage(path, updated.as_bytes())?;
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

use anyhow::Context as _;
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf};

impl Disk {
    fn path() -> Option<PathBuf> {
        if cfg!(windows) {
            std::env::var_os("APPDATA").map(PathBuf::from)
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|s| PathBuf::from(s).join(".config")))
        }
        .map(|p| p.join("Rust Blueprint").join("gpui.json"))
    }
}

impl blueprint_application::ports::SettingsStore for Disk {
    fn executable_directory(&self) -> Option<PathBuf> {
        std::env::current_exe().ok()?.parent().map(Path::to_owned)
    }

    fn modified_time(&self, path: &Path) -> Option<std::time::SystemTime> {
        fs::metadata(path).ok()?.modified().ok()
    }

    fn load(&self) -> Result<Vec<u8>> {
        Ok(fs::read(
            Self::path().context("Settings directory unavailable")?,
        )?)
    }

    fn legacy_recent(&self) -> Option<Vec<PathBuf>> {
        #[derive(Deserialize)]
        struct Entry {
            manifest: PathBuf,
        }
        let path = Self::path()?.parent()?.join("data").join("app.ron");
        let settings: BTreeMap<String, String> =
            ron::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        let entries: Vec<Entry> = ron::from_str(settings.get("recent-cargo-projects-v1")?).ok()?;
        Some(entries.into_iter().map(|entry| entry.manifest).collect())
    }

    fn save(&self, bytes: &[u8]) -> Result<()> {
        save_settings_to(
            &Self::path().context("Settings directory unavailable")?,
            bytes,
        )
    }
}

pub fn save_settings_to(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("Missing settings directory")?;
    fs::create_dir_all(parent)?;
    stage(path, bytes)?.persist(path)?;
    Ok(())
}

impl blueprint_application::project::cargo_dependencies::ManifestStore for Disk {
    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        Ok(path.canonicalize()?)
    }

    fn read(&self, path: &Path) -> Result<String> {
        Ok(fs::read_to_string(path)?)
    }

    fn replace(&self, path: &Path, expected: &str, updated: &str) -> Result<()> {
        persist(path, expected, updated)
    }
}

#[cfg(test)]
#[path = "manifest_tests.rs"]
mod manifest_tests;

#[path = "document_io.rs"]
mod document_io;

#[cfg(test)]
#[path="recovery_tests.rs"]
mod recovery_tests;
