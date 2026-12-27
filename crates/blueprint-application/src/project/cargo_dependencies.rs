use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    thread,
};

use anyhow::{Context, Result, ensure};

use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike, Value, value};

use super::{
    CargoProject, LibraryIndex, cargo_command,
    indexing::{self, LoadLibraryDocs},
};
use crate::dependencies::Dependency;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum DependencyKind {
    #[default]
    Normal,
    Development,
    Build,
}

impl DependencyKind {
    pub const ALL: [Self; 3] = [Self::Normal, Self::Development, Self::Build];

    pub fn table(self) -> &'static str {
        match self {
            Self::Normal => "dependencies",
            Self::Development => "dev-dependencies",
            Self::Build => "build-dependencies",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Development => "Development",
            Self::Build => "Build",
        }
    }

    pub fn from_metadata(kind: Option<&str>) -> Self {
        match kind {
            Some("dev") => Self::Development,
            Some("build") => Self::Build,
            _ => Self::Normal,
        }
    }
}

#[derive(Clone)]
pub struct DependencyEdit {
    pub manifest: PathBuf,
    pub kind: DependencyKind,
    pub target: Option<String>,
    pub key: String,
    pub package: String,
    pub dependency: Option<Dependency>,
}

/// Manifest IO used by dependency workflows. Replacement is conditional on
/// the expected bytes and preserves the file's permissions.
pub trait ManifestStore: Sync {
    fn canonicalize(&self, path: &Path) -> Result<PathBuf>;
    fn read(&self, path: &Path) -> Result<String>;
    fn replace(&self, path: &Path, expected: &str, updated: &str) -> Result<()>;
}

pub struct CargoLibraryBuild {
    pub project: CargoProject,
    pub manifest: PathBuf,
    pub index: LibraryIndex,
    pub issues: Vec<String>,
}

pub fn manage_dependencies(
    manifest: PathBuf,
    edit: Option<DependencyEdit>,
    execute: crate::ports::CommandOutput,
    manifests: &'static dyn ManifestStore,
    load_docs: LoadLibraryDocs,
    ctx: impl super::WakeUi,
) -> Result<Receiver<Result<CargoLibraryBuild>>> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("cargo-project-libraries".into())
        .spawn(move || {
            if sender
                .send(manage_with(
                    &manifest,
                    edit.as_ref(),
                    execute,
                    manifests,
                    load_docs,
                ))
                .is_ok()
            {
                ctx.request_repaint();
            }
        })?;
    Ok(receiver)
}

fn manage_with(
    manifest: &Path,
    edit: Option<&DependencyEdit>,
    execute: crate::ports::CommandOutput,
    manifests: &dyn ManifestStore,
    load_docs: LoadLibraryDocs,
) -> Result<CargoLibraryBuild> {
    let manifest = manifests.canonicalize(manifest)?;
    let directory = manifest.parent().context("Missing package directory")?;
    let original = manifests.read(&manifest)?;
    let updated = edit
        .map(|edit| {
            ensure!(
                manifests.canonicalize(&edit.manifest)? == manifest,
                "The selected package changed"
            );
            edit_manifest(&original, edit)
        })
        .transpose()?;
    if let Some(updated) = &updated {
        manifests.replace(&manifest, &original, updated)?;
    }
    let resolved = (|| -> Result<_> {
        let output = execute(
            cargo_command(directory)
                .args(["metadata", "--format-version", "1", "--manifest-path"])
                .arg(&manifest),
        )
        .context("Could not resolve Cargo dependencies")?;
        ensure!(
            output.success,
            "Cargo could not resolve dependencies\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        CargoProject::open_with(&manifest, execute)
    })();
    let project = match resolved {
        Ok(project) => project,
        Err(error) => {
            if let Some(updated) = &updated {
                manifests
                    .replace(&manifest, updated, &original)
                    .with_context(|| format!("Could not restore Cargo.toml after {error:#}"))?;
            }
            return Err(error);
        }
    };
    let (index, issues) = match indexing::index_workspace_dependencies(
        execute, &manifest, &project, manifests, load_docs,
    ) {
        Ok(indexed) => indexed,
        Err(error) => (
            LibraryIndex::new(),
            vec![format!(
                "Dependencies were saved, but indexing failed: {error:#}"
            )],
        ),
    };
    Ok(CargoLibraryBuild {
        project,
        manifest,
        index,
        issues,
    })
}

/// Generated JSON expressions refer to the crate by its standard Rust name.
pub fn ensure_json_library(
    package: &super::CargoPackage,
    manifests: &dyn ManifestStore,
) -> Result<bool> {
    let path = &package.manifest_path;
    let original = manifests.read(path)?;
    let mut manifest = original.parse::<DocumentMut>()?;
    let deps = manifest
        .as_table_mut()
        .entry("dependencies")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .context("Invalid Cargo dependencies")?;
    if deps.contains_key("serde_json") {
        return Ok(false);
    }
    ensure!(
        !package
            .dependencies
            .iter()
            .any(|d| d.name == "serde_json" && d.rename.is_some() && d.kind.is_none()),
        "JSON nodes require the dependency name serde_json. Update the alias in Libraries."
    );
    deps.insert("serde_json", value("1"));
    let updated = manifest.to_string();
    let updated = if original.contains("\r\n") {
        updated.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        updated
    };
    manifests.replace(path, &original, &updated)?;
    Ok(true)
}

fn edit_manifest(source: &str, edit: &DependencyEdit) -> Result<String> {
    let mut document = source
        .parse::<DocumentMut>()
        .context("Invalid Cargo.toml")?;
    let mut table: &mut dyn TableLike = document.as_table_mut();
    let mut route = Vec::new();
    if let Some(target) = &edit.target {
        route.extend(["target", target.as_str()]);
    }
    route.push(edit.kind.table());
    for part in route {
        table = table
            .entry(part)
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .context("Invalid dependency table")?;
    }
    if let Some(dependency) = &edit.dependency {
        let mut checked = crate::dependencies::Dependencies::default();
        checked.insert(edit.package.clone(), dependency.clone())?;
        ensure!(
            !edit.key.is_empty()
                && edit
                    .key
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_')),
            "Invalid dependency alias"
        );
        let entry = table
            .entry(&edit.key)
            .or_insert(Item::Value(Value::InlineTable(InlineTable::new())));
        if entry.as_str().is_some() {
            let decor = entry
                .as_value()
                .context("Invalid dependency")?
                .decor()
                .clone();
            let mut replacement = Value::InlineTable(InlineTable::new());
            *replacement.decor_mut() = decor;
            *entry = Item::Value(replacement);
        }
        let dependency_table = entry
            .as_table_like_mut()
            .context("Invalid dependency declaration")?;
        ensure!(
            !dependency_table.contains_key("path") && !dependency_table.contains_key("git"),
            "Select a registry dependency to edit its version"
        );
        dependency_table.remove("workspace");
        dependency_table.insert("version", value(&dependency.version));
        dependency_table.insert("default-features", value(dependency.default_features));
        let features: Array = dependency.features.iter().map(String::as_str).collect();
        dependency_table.insert("features", value(features));
        if edit.key != edit.package {
            dependency_table.insert("package", value(&edit.package));
        }
    } else {
        ensure!(
            table.remove(&edit.key).is_some(),
            "The dependency was already removed. Refresh the list."
        );
        if !has_dependency(document.as_table(), &edit.key) {
            let own_feature = document
                .get("features")
                .and_then(Item::as_table_like)
                .is_some_and(|features| features.contains_key(&edit.key));
            if let Some(features) = document
                .get_mut("features")
                .and_then(Item::as_table_like_mut)
            {
                for (_, feature) in features.iter_mut() {
                    if let Some(values) = feature.as_array_mut() {
                        values.retain(|value| {
                            value.as_str().is_none_or(|feature| {
                                feature != format!("dep:{}", edit.key)
                                    && !feature.starts_with(&format!("{}/", edit.key))
                                    && !feature.starts_with(&format!("{}?/", edit.key))
                                    && (own_feature || feature != edit.key)
                            })
                        });
                    }
                }
            }
        }
    }
    let output = document.to_string();
    Ok(if source.contains("\r\n") {
        output.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        output
    })
}

fn has_dependency(table: &dyn TableLike, key: &str) -> bool {
    DependencyKind::ALL.iter().any(|kind| {
        table
            .get(kind.table())
            .and_then(Item::as_table_like)
            .is_some_and(|dependencies| dependencies.contains_key(key))
    }) || table
        .get("target")
        .and_then(Item::as_table_like)
        .is_some_and(|targets| {
            targets.iter().any(|(_, target)| {
                target
                    .as_table_like()
                    .is_some_and(|target| has_dependency(target, key))
            })
        })
}

#[cfg(test)]
mod tests;
