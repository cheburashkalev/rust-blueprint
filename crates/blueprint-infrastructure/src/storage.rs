use anyhow::{Result, ensure};
use blueprint_application::{document::stage, history::FileEdit, ports::DocumentStore};
use std::{fs, path::Path};

pub struct Disk;
impl DocumentStore for Disk {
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
