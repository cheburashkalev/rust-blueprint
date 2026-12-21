use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::Range,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use syn::{Attribute, Expr, Item, ItemMod, Lit, Visibility, spanned::Spanned};

use crate::rust_nodes::RustFunction;
mod relocation;
pub use relocation::{relocated, relocated_modules};

pub struct ModuleTree {
    files: Vec<(PathBuf, Vec<String>)>,
    calls: Vec<ModuleCall>,
}

pub(crate) struct TraceModuleReference {
    pub declaration: Range<usize>,
    pub path_attribute: Option<Range<usize>>,
    pub source: PathBuf,
}

/// Lists unconditional external module declarations and their resolved files,
/// using the same Rust module path rules as the workspace indexer.
pub(crate) fn trace_module_references(
    file_path: &Path,
    is_root: bool,
    workspace: &Path,
) -> Result<Vec<TraceModuleReference>> {
    let source = fs::read_to_string(file_path)?;
    let file = syn::parse_file(&source)?;
    let workspace = workspace.canonicalize()?;
    let directory = file_path.parent().context("Missing module directory")?;
    let offset = usize::from(source.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
        + file.shebang.as_ref().map_or(0, String::len);
    let mut references = Vec::new();
    collect_trace_module_references(
        &file.items,
        (directory, &module_directory(file_path, is_root)),
        &workspace,
        offset,
        &mut references,
    );
    Ok(references)
}

fn collect_trace_module_references(
    items: &[Item],
    (explicit_dir, default_dir): (&Path, &Path),
    workspace: &Path,
    offset: usize,
    references: &mut Vec<TraceModuleReference>,
) {
    for item in items {
        let Item::Mod(item) = item else { continue };
        if !unconditional(&item.attrs) {
            continue;
        }
        let Some((path, _)) = module_location(item, explicit_dir, default_dir) else {
            continue;
        };
        if let Some((_, items)) = &item.content {
            collect_trace_module_references(items, (&path, &path), workspace, offset, references);
            continue;
        }
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        if !path.starts_with(workspace) {
            continue;
        }
        let path_attribute = item
            .attrs
            .iter()
            .find(|attribute| attribute.path().is_ident("path"))
            .map(|attribute| {
                let range = attribute.span().byte_range();
                range.start + offset..range.end + offset
            });
        let declaration = item.span().byte_range();
        references.push(TraceModuleReference {
            declaration: declaration.start + offset..declaration.end + offset,
            path_attribute,
            source: path,
        });
    }
}

struct ModuleCall {
    file: PathBuf,
    scope: Vec<String>,
    function: RustFunction,
}

impl ModuleTree {
    pub fn files(&self) -> impl Iterator<Item = (&Path, &[String])> {
        self.files
            .iter()
            .map(|(path, module)| (path.as_path(), module.as_slice()))
    }

    pub fn function_file(&self, path: &str) -> Option<&Path> {
        self.calls
            .iter()
            .find(|call| {
                call.function.path.trim_start_matches("crate::")
                    == path.trim_start_matches("crate::")
            })
            .map(|call| call.file.as_path())
    }
    pub fn read(root: &Path, workspace: &Path) -> Self {
        let mut tree = Self {
            files: Vec::new(),
            calls: Vec::new(),
        };
        if let Ok(workspace) = workspace.canonicalize() {
            tree.read_file(root, true, &[], &[], &workspace, &mut Vec::new());
        }
        tree
    }

    pub fn calls_from(&self, file: &Path, inline: &[String]) -> Option<Vec<RustFunction>> {
        let (_, module) = self.files.iter().find(|(path, _)| path == file)?;
        let scope: Vec<_> = module.iter().chain(inline).cloned().collect();
        Some(
            self.calls
                .iter()
                .filter(|call| call.file != file && scope.starts_with(&call.scope))
                .map(|call| call.function.clone())
                .collect(),
        )
    }

    fn read_file(
        &mut self,
        path: &Path,
        root: bool,
        module: &[String],
        scope: &[String],
        workspace: &Path,
        ancestors: &mut Vec<PathBuf>,
    ) {
        let Ok(path) = path.canonicalize() else {
            return;
        };
        if !path.starts_with(workspace) || ancestors.contains(&path) {
            return;
        }
        let Some(directory) = path.parent() else {
            return;
        };
        let Ok(source) = fs::read_to_string(&path) else {
            return;
        };
        let Ok(file) = syn::parse_file(&source) else {
            return;
        };
        let nested = module_directory(&path, root);
        self.files.push((path.clone(), module.to_vec()));
        ancestors.push(path.clone());
        self.items(
            &file.items,
            &path,
            (directory, &nested),
            (module, scope),
            workspace,
            ancestors,
        );
        ancestors.pop();
    }

    fn items(
        &mut self,
        items: &[Item],
        file: &Path,
        (explicit_dir, default_dir): (&Path, &Path),
        (module, scope): (&[String], &[String]),
        workspace: &Path,
        ancestors: &mut Vec<PathBuf>,
    ) {
        for item in items {
            match item {
                Item::Mod(item) if unconditional(&item.attrs) => {
                    let Some(scope) = limit_scope(module, scope, &item.vis) else {
                        continue;
                    };
                    let name = item.ident.to_string();
                    let child: Vec<_> = module.iter().cloned().chain([name.clone()]).collect();
                    let Some((path, explicit)) = module_location(item, explicit_dir, default_dir)
                    else {
                        continue;
                    };
                    if let Some((_, items)) = &item.content {
                        self.items(
                            items,
                            file,
                            (&path, &path),
                            (&child, &scope),
                            workspace,
                            ancestors,
                        );
                    } else {
                        self.read_file(&path, explicit, &child, &scope, workspace, ancestors);
                    }
                }
                Item::Fn(item) if unconditional(&item.attrs) => {
                    let Some(scope) = limit_scope(module, scope, &item.vis) else {
                        continue;
                    };
                    let name = item.sig.ident.to_string();
                    let path = std::iter::once("crate")
                        .chain(module.iter().map(String::as_str))
                        .chain([name.as_str()])
                        .collect::<Vec<_>>()
                        .join("::");
                    if let Some(function) = RustFunction::from_signature(path, &item.sig) {
                        self.calls.push(ModuleCall {
                            file: file.to_owned(),
                            scope,
                            function,
                        });
                    }
                }
                _ => {}
            }
        }
    }
}

fn module_location(item: &ItemMod, explicit: &Path, default: &Path) -> Option<(PathBuf, bool)> {
    if let Some(path) = path_attribute(&item.attrs) {
        return Some((explicit.join(path), true));
    }
    let name = item.ident.to_string();
    let name = name.trim_start_matches("r#");
    if item.content.is_some() {
        Some((default.join(name), false))
    } else {
        default_module_file(default, name).map(|path| (path, false))
    }
}

fn outline_modules(
    items: &[Item],
    explicit: &Path,
    default: &Path,
    visit: &mut impl FnMut(&ItemMod, PathBuf, bool),
) {
    for item in items {
        let Item::Mod(item) = item else { continue };
        // A conditional path can select a different file in each build configuration.
        if item
            .attrs
            .iter()
            .any(|attr| attr.path().is_ident("cfg_attr"))
        {
            continue;
        }
        let Some((path, explicit)) = module_location(item, explicit, default) else {
            continue;
        };
        if let Some((_, items)) = &item.content {
            outline_modules(items, &path, &path, visit);
        } else if let Ok(path) = path.canonicalize() {
            visit(item, path, explicit);
        }
    }
}

pub fn module_owners<'a>(
    roots: impl Iterator<Item = &'a Path>,
    workspace: &Path,
    removed: &impl Fn(&Path) -> bool,
) -> Result<BTreeMap<PathBuf, BTreeSet<bool>>> {
    let workspace = workspace.canonicalize()?;
    let mut pending: Vec<_> = roots
        .filter_map(|root| root.canonicalize().ok().map(|path| (path, true)))
        .collect();
    let mut visited = BTreeMap::<_, BTreeSet<_>>::new();
    let mut owners = BTreeSet::new();
    while let Some((path, root)) = pending.pop() {
        if removed(&path)
            || !path.starts_with(&workspace)
            || !visited.entry(path.clone()).or_default().insert(root)
        {
            continue;
        }
        let Some(directory) = path.parent() else {
            continue;
        };
        let Ok(source) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(file) = syn::parse_file(&source) else {
            continue;
        };
        outline_modules(
            &file.items,
            directory,
            &module_directory(&path, root),
            &mut |_, target, explicit| {
                if target.starts_with(&workspace) && removed(&target) {
                    owners.insert(path.clone());
                } else {
                    pending.push((target, explicit));
                }
            },
        );
    }
    visited.retain(|path, _| owners.contains(path));
    Ok(visited)
}

pub fn without_module_declarations(
    owner: &Path,
    roots: &BTreeSet<bool>,
    removed: &impl Fn(&Path) -> bool,
    source: &str,
) -> Result<String> {
    let file = syn::parse_file(source)?;
    let directory = owner.parent().context("Missing module directory")?;
    let offset = usize::from(source.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
        + file.shebang.as_ref().map_or(0, String::len);
    let mut ranges = BTreeSet::new();
    let mut other_targets = BTreeSet::new();
    for &root in roots {
        outline_modules(
            &file.items,
            directory,
            &module_directory(owner, root),
            &mut |item, target, _| {
                let range = item.span().byte_range();
                let range = (range.start + offset, range.end + offset);
                if removed(&target) {
                    ranges.insert(range);
                } else {
                    other_targets.insert(range);
                }
            },
        );
    }
    ensure!(
        !ranges.is_empty(),
        "Module declaration changed in {}",
        owner.display()
    );
    let mut updated = source.to_string();
    ranges.retain(|range| !other_targets.contains(range));
    for (start, end) in ranges.into_iter().rev() {
        let line_start = source[..start].rfind('\n').map_or(0, |pos| pos + 1);
        let line_end = source[end..]
            .find('\n')
            .map_or(source.len(), |pos| end + pos + 1);
        if source[line_start..start].trim().is_empty() && source[end..line_end].trim().is_empty() {
            updated.replace_range(line_start..line_end, "");
        } else {
            updated.replace_range(start..end, "");
        }
    }
    Ok(updated)
}

fn unconditional(attrs: &[Attribute]) -> bool {
    !attrs.iter().any(|attr| {
        let path = attr.path();
        path.is_ident("cfg") || path.is_ident("cfg_attr") || path.is_ident("test")
    })
}

pub(super) fn limit_scope(
    module: &[String],
    outer: &[String],
    visibility: &Visibility,
) -> Option<Vec<String>> {
    let own = match visibility {
        Visibility::Public(_) => Vec::new(),
        Visibility::Inherited => module.to_vec(),
        Visibility::Restricted(vis) => {
            let mut segments = vis.path.segments.iter().map(|part| part.ident.to_string());
            let mut scope = match segments.next()?.as_str() {
                "crate" => Vec::new(),
                "self" => module.to_vec(),
                "super" => module.split_last()?.1.to_vec(),
                _ => return None,
            };
            for segment in segments {
                if segment == "super" {
                    scope.pop()?;
                } else {
                    scope.push(segment);
                }
            }
            scope
        }
    };
    if own.starts_with(outer) {
        Some(own)
    } else if outer.starts_with(&own) {
        Some(outer.to_vec())
    } else {
        None
    }
}

fn path_attribute(attrs: &[Attribute]) -> Option<String> {
    attrs.iter().find_map(|attr| {
        if !attr.path().is_ident("path") {
            return None;
        }
        let value = attr.meta.require_name_value().ok()?;
        let Expr::Lit(value) = &value.value else {
            return None;
        };
        let Lit::Str(path) = &value.lit else {
            return None;
        };
        Some(path.value())
    })
}

fn module_directory(path: &Path, root: bool) -> PathBuf {
    let parent = path.parent().unwrap_or(path);
    if root || path.file_name().is_some_and(|name| name == "mod.rs") {
        parent.to_owned()
    } else {
        parent.join(path.file_stem().unwrap_or_default())
    }
}

fn default_module_file(directory: &Path, name: &str) -> Option<PathBuf> {
    let flat = directory.join(format!("{name}.rs"));
    let nested = directory.join(name).join("mod.rs");
    match (flat.is_file(), nested.is_file()) {
        (true, false) => Some(flat),
        (false, true) => Some(nested),
        _ => None,
    }
}

pub fn module_name(path: &Path) -> Result<syn::Ident> {
    let part = if path.file_name().is_some_and(|name| name == "mod.rs") {
        path.parent().and_then(Path::file_name)
    } else {
        path.file_stem()
    };
    let name = part
        .and_then(|part| part.to_str())
        .context("Missing module name")?;
    syn::parse_str::<syn::Ident>(name)
        .with_context(|| format!("{name} is not a valid Rust module name"))
}

pub fn declaration(
    parent: &Path,
    root: bool,
    child: &Path,
    source: &str,
) -> Result<Option<String>> {
    ensure!(parent != child, "A file cannot be its own module");
    let name = module_name(child)?;
    let module_name = name.to_string();
    let disk_name = module_name.trim_start_matches("r#");
    let directory = parent.parent().context("Missing parent module directory")?;
    let nested = module_directory(parent, root);
    let file = syn::parse_file(source).context("Could not read the parent module")?;
    for item in file.items {
        if let Item::Mod(item) = item
            && item.ident == name
        {
            let current = path_attribute(&item.attrs)
                .map(|path| directory.join(path))
                .or_else(|| default_module_file(&nested, disk_name));
            ensure!(
                item.content.is_none()
                    && unconditional(&item.attrs)
                    && current.and_then(|path| path.canonicalize().ok()).as_deref() == Some(child),
                "The parent already declares a module named {name}"
            );
            return Ok(None);
        }
    }
    ensure!(
        !reaches_file(child, parent),
        "This connection would create a module cycle"
    );
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let flat = nested.join(format!("{disk_name}.rs"));
    let folder = nested.join(disk_name).join("mod.rs");
    // A file loaded with #[path] can own a different default module directory.
    let conventional = (root || parent.file_name().is_some_and(|name| name == "mod.rs"))
        && ((child == flat && !folder.is_file()) || (child == folder && !flat.is_file()));
    let attribute = if conventional {
        String::new()
    } else {
        let path = relative_file(directory, child)?;
        let literal = syn::LitStr::new(&path, proc_macro2::Span::call_site());
        format!("#[path = {}]{newline}", quote::quote!(#literal))
    };
    Ok(Some(format!(
        "{newline}{attribute}pub(crate) mod {name};{newline}"
    )))
}

pub(crate) fn relative_file(directory: &Path, child: &Path) -> Result<String> {
    let common = directory
        .ancestors()
        .find(|ancestor| child.starts_with(ancestor))
        .context("The module files must be on the same volume")?;
    let parents = directory.strip_prefix(common)?.components().count();
    let child = child.strip_prefix(common)?;
    let child = child.to_str().context("Unsupported module path")?;
    Ok(format!("{}{child}", "../".repeat(parents)).replace('\\', "/"))
}

fn reaches_file(child: &Path, parent: &Path) -> bool {
    let Some(workspace) = child
        .ancestors()
        .find(|directory| directory.join("Cargo.toml").is_file())
        .or_else(|| child.parent())
    else {
        return false;
    };
    [true, false].into_iter().any(|root| {
        let mut tree = ModuleTree {
            files: Vec::new(),
            calls: Vec::new(),
        };
        tree.read_file(child, root, &[], &[], workspace, &mut Vec::new());
        tree.files.iter().any(|(path, _)| path == parent)
    })
}
