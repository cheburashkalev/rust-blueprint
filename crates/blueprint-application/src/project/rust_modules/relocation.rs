use super::*;

// Preserve a module's Rust name when its physical file or directory is renamed.
pub fn relocated_modules(
    store: &dyn DocumentStore,
    roots: &[PathBuf],
    workspace: &Path,
    old: &Path,
    new: &Path,
) -> Result<Vec<(PathBuf, String, String)>> {
    let mut walk = Relocation {
        store,
        old,
        new,
        pending: roots.iter().cloned().map(|p| (p, true, true)).collect(),
    };
    let mut seen = BTreeSet::new();
    let mut changes = BTreeMap::new();
    while let Some((file, was_root, now_root)) = walk.pending.pop() {
        let file = store.canonicalize(&file)?;
        if !file.starts_with(workspace) || !seen.insert((file.clone(), was_root, now_root)) {
            continue;
        }
        let source = read_utf8(store, &file)?;
        let ast = syn::parse_file(&source)
            .with_context(|| format!("Could not read modules in {}", file.display()))?;
        let offset = usize::from(source.starts_with('\u{feff}')) * 3
            + ast.shebang.as_ref().map_or(0, String::len);
        let dest = relocated(&file, old, new);
        let mut edits = Vec::new();
        walk.items(
            &ast.items,
            (
                file.parent().context("Missing parent")?,
                &module_directory(&file, was_root),
            ),
            (
                dest.parent().context("Missing destination parent")?,
                &module_directory(&dest, now_root),
            ),
            &mut edits,
        )?;
        if edits.is_empty() {
            continue;
        }
        let mut after = source.clone();
        edits.sort_by_key(|(range, _)| range.start);
        for (range, text) in edits.into_iter().rev() {
            after.replace_range(range.start + offset..range.end + offset, &text);
        }
        if let Some((_, existing)) = changes.insert(file, (source, after.clone())) {
            ensure!(
                existing == after,
                "Conflicting module paths across Cargo targets"
            );
        }
    }
    Ok(changes
        .into_iter()
        .map(|(p, (before, after))| (p, before, after))
        .collect())
}

pub fn relocated(path: &Path, old: &Path, new: &Path) -> PathBuf {
    match path.strip_prefix(old) {
        Ok(tail) if tail.as_os_str().is_empty() => new.to_owned(),
        Ok(tail) => new.join(tail),
        Err(_) => path.to_owned(),
    }
}

struct Relocation<'a> {
    store: &'a dyn DocumentStore,
    old: &'a Path,
    new: &'a Path,
    pending: Vec<(PathBuf, bool, bool)>,
}

impl Relocation<'_> {
    fn items(
        &mut self,
        items: &[Item],
        (explicit, default): (&Path, &Path),
        (next_explicit, next_default): (&Path, &Path),
        edits: &mut Vec<(std::ops::Range<usize>, String)>,
    ) -> Result<()> {
        for item in items {
            let Item::Mod(item) = item else { continue };
            let name = item.ident.to_string();
            let name = name.trim_start_matches("r#");
            let attribute = path_attribute(&item.attrs);
            if let Some((_, items)) = &item.content {
                let (dir, next) = match &attribute {
                    Some(path) => (explicit.join(path), next_explicit.join(path)),
                    None => (default.join(name), next_default.join(name)),
                };
                self.items(items, (&dir, &dir), (&next, &next), edits)?;
                continue;
            }
            let Some((target, was_explicit)) = module_location(self.store, item, explicit, default)
            else {
                continue;
            };
            let Ok(old_file) = self.store.canonicalize(&target) else {
                continue;
            };
            let new_file = relocated(&old_file, self.old, self.new);
            let expected = match &attribute {
                Some(path) => next_explicit.join(path),
                None if old_file.file_name().is_some_and(|part| part == "mod.rs") => {
                    next_default.join(name).join("mod.rs")
                }
                None => next_default.join(format!("{name}.rs")),
            };
            // Resolve the prospective location against the old tree, including ../ aliases.
            let expected = std::path::absolute(expected)?;
            let prospective = relocated(&expected, self.new, self.old);
            let same = self
                .store
                .canonicalize(&prospective)
                .is_ok_and(|path| path == old_file)
                && !expected.starts_with(self.old);
            if !same {
                let path = relative_file(next_explicit, &new_file)?;
                let literal = syn::LitStr::new(&path, proc_macro2::Span::call_site());
                if let Some(attr) = item.attrs.iter().find(|attr| attr.path().is_ident("path")) {
                    edits.push((
                        attr.span().byte_range(),
                        format!("#[path = {}]", quote::quote!(#literal)),
                    ));
                } else {
                    let start = item.span().byte_range().start;
                    edits.push((
                        start..start,
                        format!("#[path = {}] ", quote::quote!(#literal)),
                    ));
                }
            }
            self.pending
                .push((old_file, was_explicit, was_explicit || !same));
        }
        Ok(())
    }
}
