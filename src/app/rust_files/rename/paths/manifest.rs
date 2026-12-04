use crate::project::rust_modules::{relative_file, relocated};
use anyhow::Result;
use std::path::Path;
use toml_edit::{DocumentMut, Item, TableLike, Value};

pub(super) fn update_paths(
    doc: &mut DocumentMut,
    base: &Path,
    old: &Path,
    new: &Path,
) -> Result<()> {
    let next_base = relocated(base, old, new);
    let update = |value: &mut Value| -> Result<()> {
        let Some(text) = value.as_str() else {
            return Ok(());
        };
        let Ok(original) = base.join(text).canonicalize() else {
            return Ok(());
        };
        let dest = relocated(&original, old, new);
        if dest == original && next_base == base {
            return Ok(());
        }
        let relative = relative_file(&next_base, &dest)?;
        let name = if relative.is_empty() { "." } else { &relative };
        if name != text {
            let decor = value.decor().clone();
            *value = Value::from(name);
            *value.decor_mut() = decor;
        }
        Ok(())
    };
    let paths_in = |table: &mut dyn TableLike| -> Result<()> {
        for (_, entry) in table.iter_mut() {
            if let Some(path) = entry
                .as_table_like_mut()
                .and_then(|t| t.get_mut("path"))
                .and_then(Item::as_value_mut)
            {
                update(path)?;
            }
        }
        Ok(())
    };
    let deps = |table: &mut dyn TableLike| -> Result<()> {
        for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
            if let Some(group) = table.get_mut(key).and_then(Item::as_table_like_mut) {
                paths_in(group)?;
            }
        }
        Ok(())
    };
    deps(doc.as_table_mut())?;
    if let Some(workspace) = doc.get_mut("workspace").and_then(Item::as_table_like_mut) {
        for key in ["members", "default-members", "exclude"] {
            if let Some(items) = workspace.get_mut(key).and_then(Item::as_array_mut) {
                for value in items.iter_mut() {
                    update(value)?;
                }
            }
        }
        deps(workspace)?;
    }
    if let Some(targets) = doc.get_mut("target").and_then(Item::as_table_like_mut) {
        for (_, target) in targets.iter_mut() {
            if let Some(table) = target.as_table_like_mut() {
                deps(table)?;
            }
        }
    }
    if let Some(patch) = doc.get_mut("patch").and_then(Item::as_table_like_mut) {
        for (_, registry) in patch.iter_mut() {
            if let Some(table) = registry.as_table_like_mut() {
                paths_in(table)?;
            }
        }
    }
    if let Some(group) = doc.get_mut("replace").and_then(Item::as_table_like_mut) {
        paths_in(group)?;
    }
    if let Some(package) = doc.get_mut("package").and_then(Item::as_table_like_mut) {
        for key in ["workspace", "readme", "license-file"] {
            if let Some(value) = package.get_mut(key).and_then(Item::as_value_mut) {
                update(value)?;
            }
        }
    }
    Ok(())
}
