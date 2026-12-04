use super::{Edit, Editor};
use crate::project::{CargoPackage, rust_modules::relocated_modules};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

pub(super) use crate::project::rust_modules::relocated;
mod manifest;

pub(super) fn check_destination(old: &Path, new: &Path) -> Result<()> {
    // On a case-insensitive disk a change of capitalization resolves to the original entry.
    let case_change = old != new
        && old
            .file_name()
            .zip(new.file_name())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        && new.canonicalize().is_ok_and(|p| p == old);
    match fs::symlink_metadata(new) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(meta) if case_change && !meta.is_symlink() => Ok(()),
        Ok(_) => anyhow::bail!("A file or folder with this name already exists"),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn plan(editor: &Editor, path: &Path, name: &str) -> Result<(PathBuf, Vec<Edit>)> {
    let component = Path::new(name);
    ensure!(
        component.file_name() == Some(component.as_os_str())
            && !name.is_empty()
            && !name.contains(['/', '\\', ':']),
        "Enter a single file or folder name"
    );
    ensure!(
        !fs::symlink_metadata(path)?.is_symlink(),
        "Choose the original file instead of a symbolic link"
    );
    let old = path.canonicalize()?;
    let dest = old.with_file_name(name);
    check_destination(&old, &dest)?;
    if old.is_file() {
        ensure!(
            old.extension() == dest.extension(),
            "Keep the original file extension"
        );
    }
    let explorer = editor
        .explorer_root()
        .context("Open a folder first")?
        .canonicalize()?;
    ensure!(
        old.starts_with(&explorer) && old != explorer,
        "Choose an item inside the Explorer folder"
    );
    let mut edits = Vec::new();
    let mut roots = Vec::new();
    let open = editor.cargo_project.as_ref().filter(|c| {
        c.root()
            .canonicalize()
            .is_ok_and(|root| old.starts_with(root))
    });
    let discovered = if open.is_none() {
        old.parent()
            .into_iter()
            .flat_map(Path::ancestors)
            .map(|p| p.join("Cargo.toml"))
            .find(|p| p.is_file())
            .map(|manifest| crate::project::CargoProject::open(&manifest))
            .transpose()?
    } else {
        None
    };
    let workspace = open.map(|c| (c.root(), c.packages())).or_else(|| {
        discovered
            .as_ref()
            .map(|p| (p.workspace_root.as_path(), p.packages.as_slice()))
    });
    let root = if let Some((root, packages)) = workspace {
        let mut manifests = std::collections::BTreeMap::new();
        manifests.insert(root.join("Cargo.toml").canonicalize()?, None);
        for package in packages {
            manifests.insert(package.manifest_path.canonicalize()?, Some(package));
        }
        for (manifest, package) in manifests {
            if let Some(edit) = manifest_edit(manifest, package, &old, &dest)? {
                edits.push(edit);
            }
        }
        roots.extend(
            packages
                .iter()
                .flat_map(|p| &p.targets)
                .map(|t| t.src_path.as_path())
                .filter(|p| p.is_file())
                .map(Path::to_owned),
        );
        root.canonicalize()?
    } else {
        roots.extend(
            editor
                .rust_files
                .open_paths()
                .filter(|p| {
                    p.starts_with(&explorer)
                        || p.canonicalize().is_ok_and(|p| p.starts_with(&explorer))
                })
                .map(Path::to_owned),
        );
        for file in ["main.rs", "lib.rs", "src/main.rs", "src/lib.rs"] {
            let path = explorer.join(file);
            if path.is_file() {
                roots.push(path);
            }
        }
        explorer
    };
    edits.extend(
        relocated_modules(&roots, &root, &old, &dest)?
            .into_iter()
            .map(|(path, before, after)| Edit {
                path,
                before,
                after,
            }),
    );
    Ok((dest, edits))
}

fn manifest_edit(
    path: PathBuf,
    package: Option<&CargoPackage>,
    old: &Path,
    new: &Path,
) -> Result<Option<Edit>> {
    let base = path.parent().context("Missing package directory")?;
    let before = fs::read_to_string(&path)?;
    let mut doc = before.parse::<DocumentMut>()?;
    manifest::update_paths(&mut doc, base, old, new)?;
    for target in package.into_iter().flat_map(|p| &p.targets) {
        let Ok(src) = target.src_path.canonicalize() else {
            continue;
        };
        if !src.starts_with(old) {
            continue;
        }
        let dest = relocated(&src, old, new);
        let next_base = relocated(base, old, new);
        if src.strip_prefix(base).ok() == dest.strip_prefix(&next_base).ok() {
            continue;
        }
        let relative = dest
            .strip_prefix(next_base)?
            .to_str()
            .context("Invalid target path")?
            .replace('\\', "/");
        let kind = target
            .kind
            .first()
            .context("Missing Cargo target kind")?
            .as_str();
        match kind {
            "custom-build" => doc["package"]["build"] = value(relative),
            "bin" | "example" | "test" | "bench" => {
                let group = doc
                    .entry(kind)
                    .or_insert(Item::ArrayOfTables(ArrayOfTables::new()))
                    .as_array_of_tables_mut()
                    .context("Invalid Cargo target list")?;
                let pos = group
                    .iter()
                    .position(|t| t.get("name").and_then(Item::as_str) == Some(&target.name));
                let table = if let Some(index) = pos {
                    group.get_mut(index).context("Missing Cargo target")?
                } else {
                    let mut table = Table::new();
                    table["name"] = value(&target.name);
                    group.push(table);
                    group
                        .iter_mut()
                        .last()
                        .context("Missing new Cargo target")?
                };
                table["path"] = value(relative);
            }
            _ => doc["lib"]["path"] = value(relative),
        }
    }
    let after = doc.to_string();
    Ok((before != after).then_some(Edit {
        path,
        before,
        after,
    }))
}
