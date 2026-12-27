use super::{Functions, declaration, protect_associated_types};
use anyhow::{Context, Result, ensure};
use std::ops::Range;
use syn::{ImplItem, TraitItem, spanned::Spanned, visit::Visit};

// Never edit an impl based on a matching basename alone.
fn matches_impl(imp: &crate::project::reverse::TraitImplementation, key: &str) -> bool {
    let Ok(path) = syn::parse_str::<syn::Path>(&imp.trait_path) else {
        return false;
    };
    if path.leading_colon.is_some() {
        return false;
    }
    let mut components = imp.module.clone();
    for part in path.segments {
        match part.ident.to_string().as_str() {
            "crate" => components.clear(),
            "self" => {}
            "super" => {
                if components.pop().is_none() {
                    return false;
                }
            }
            name => components.push(name.to_owned()),
        }
    }
    components.join("::") == key
}

#[derive(Clone)]
pub(super) struct Binding {
    pub index: usize,
    pub label: String,
    pub module: Vec<String>,
    pub name: String,
    pub value: String,
    signature: String,
    target: Range<usize>,
}

pub(super) fn bindings(source: &str, key: &str) -> Result<Vec<Binding>> {
    let (_, item) = declaration(source, key)?;
    let parsed = Functions::parse(source)?;
    let mut result = vec![];
    for (index, imp) in parsed.trait_implementations.iter().enumerate() {
        if !matches_impl(imp, key) {
            continue;
        }
        let text = &source[imp.range.clone()];
        let implementation = syn::parse_str::<syn::ItemImpl>(text)?;
        let open = implementation.brace_token.span.open().byte_range().start;
        let close = implementation.brace_token.span.close().byte_range().start;
        for member in &item.items {
            let TraitItem::Type(t) = member else { continue };
            if !t.generics.params.is_empty()
                || t.attrs
                    .iter()
                    .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
            {
                continue;
            }
            let mut existing = implementation.items.iter().filter_map(|m| match m {
                ImplItem::Type(v) if v.ident == t.ident => Some(v),
                _ => None,
            });
            let range = if let Some(v) = existing.next() {
                if existing.next().is_some() || !v.generics.params.is_empty() {
                    continue;
                }
                v.ty.span().byte_range()
            } else {
                close..close
            };
            result.push(Binding {
                index,
                label: format!("impl {} for {}", imp.trait_path, imp.owner),
                module: imp.module.clone(),
                name: t.ident.to_string(),
                value: text[range.clone()].to_owned(),
                signature: text[..open].to_owned(),
                target: imp.range.start + range.start..imp.range.start + range.end,
            });
        }
    }
    Ok(result)
}

pub(super) fn set_binding(source: &str, key: &str, old: &Binding, value: &str) -> Result<String> {
    let current = bindings(source, key)?
        .into_iter()
        .find(|b| {
            b.index == old.index
                && b.name == old.name
                && b.signature == old.signature
                && b.value == old.value
        })
        .context("Implementation changed. Reopen this trait.")?;
    let ty = syn::parse_str::<syn::Type>(value).context("Choose a concrete type")?;
    ensure!(
        !matches!(ty, syn::Type::Infer(_) | syn::Type::ImplTrait(_)),
        "Choose a concrete type"
    );
    let mut refs = References::new(&old.name, key);
    refs.visit_type(&ty);
    ensure!(!refs.found, "A type cannot refer to its own definition");
    let replacement = if current.target.is_empty() {
        let nl = super::nl(source);
        let tail = source[..current.target.start]
            .rsplit('\n')
            .next()
            .unwrap_or("");
        let indent = &tail[..tail.len() - tail.trim_start().len()];
        let lead = if tail.trim().is_empty() {
            String::new()
        } else {
            format!("{nl}{indent}")
        };
        format!("{lead}    type {} = {value};{nl}{indent}", old.name)
    } else {
        value.to_owned()
    };
    let mut updated = source.to_owned();
    updated.replace_range(current.target, &replacement);
    syn::parse_file(&updated)?;
    Ok(updated)
}

struct References<'a> {
    name: &'a str,
    owner: &'a str,
    found: bool,
    check_self: bool,
}
impl<'a> References<'a> {
    fn new(name: &'a str, key: &'a str) -> Self {
        Self {
            name,
            owner: key.rsplit("::").next().unwrap_or(key),
            found: false,
            check_self: true,
        }
    }
}
impl<'ast> Visit<'ast> for References<'_> {
    fn visit_path(&mut self, p: &'ast syn::Path) {
        let mut segments = p.segments.iter();
        if let Some(first) = segments.next()
            && (self.check_self && first.ident == "Self" || first.ident == self.owner)
                && segments.next().is_some_and(|s| s.ident == self.name)
            {
                self.found = true
            }
        for segment in &p.segments {
            if segment.ident == self.owner
                && let syn::PathArguments::AngleBracketed(args) = &segment.arguments
            {
                self.found |= args
                    .args
                    .iter()
                    .any(|a| matches!(a,syn::GenericArgument::AssocType(t) if t.ident==self.name));
            }
        }
        syn::visit::visit_path(self, p);
    }
    fn visit_type_path(&mut self, p: &'ast syn::TypePath) {
        if let Some(q) = &p.qself
            && q.position > 0
            && p.path
                .segments
                .get(q.position - 1)
                .is_some_and(|s| s.ident == self.owner)
            && p.path
                .segments
                .get(q.position)
                .is_some_and(|s| s.ident == self.name)
        {
            self.found = true;
        }
        syn::visit::visit_type_path(self, p);
    }
}

pub(super) fn remove(source: &str, key: &str, name: &str) -> Result<(String, usize)> {
    let (range, item) = declaration(source, key)?;
    let mut members = item
        .items
        .iter()
        .filter(|m| matches!(m,TraitItem::Type(t) if t.ident==name));
    let target = members.next().context("Associated type no longer exists")?;
    ensure!(members.next().is_none(), "Ambiguous associated type");
    let r = target.span().byte_range();
    let mut ranges = Vec::new();
    ranges.push(range.start + r.start..range.start + r.end);
    let parsed = Functions::parse(source)?;
    for imp in &parsed.trait_implementations {
        if !matches_impl(imp, key) {
            continue;
        }
        let implementation = syn::parse_str::<syn::ItemImpl>(&source[imp.range.clone()])?;
        let mut refs = References::new(name, key);
        for m in &implementation.items {
            if matches!(m,ImplItem::Type(t) if t.ident==name) {
                let r = m.span().byte_range();
                ranges.push(imp.range.start + r.start..imp.range.start + r.end);
            } else {
                refs.visit_impl_item(m);
            }
        }
        ensure!(
            !refs.found,
            "Self::{name} is used in the implementation for {}",
            imp.owner
        );
    }
    let count = ranges.len() - 1;
    let mut updated = source.to_owned();
    ranges.sort_by_key(|r| r.start);
    for r in ranges.into_iter().rev() {
        updated.replace_range(r, "");
    }
    let (_, after) = declaration(&updated, key)?;
    protect_associated_types(&item, &after)?;
    let mut refs = References::new(name, key);
    refs.visit_item_trait(&after);
    ensure!(!refs.found, "{name} is used by this trait");

    // Outside this trait, Self may designate a completely different type.
    let mut external = References::new(name, key);
    external.check_self = false;
    external.visit_file(&syn::parse_file(&updated)?);
    ensure!(!external.found, "{name} is still referenced in this file");
    Ok((updated, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_replace_and_delete_in_selected_trait() -> Result<()> {
        let source = "trait Engine { /// Output\r\n type Output; type State; }\r\nstruct A; impl Engine for A { type State = bool; }\r\nmod nested { trait Engine { type Output; } impl Engine for u8 { type Output = u16; } }\r\n";
        let first = bindings(source, "Engine")?;
        assert_eq!(first.len(), 2);
        assert!(set_binding(source, "Engine", &first[0], "Self::Output").is_err());
        let once = set_binding(source, "Engine", &first[0], "u32")?;
        assert!(once.contains("type Output = u32;"));
        assert!(set_binding(&once, "Engine", &first[0], "bool").is_err());
        let updated = set_binding(&once, "Engine", &bindings(&once, "Engine")?[0], "Vec<u8>")?;
        assert_eq!(updated.matches("type Output = Vec<u8>;").count(), 1);
        let (clean, count) = remove(&updated, "Engine", "Output")?;
        assert_eq!(count, 1);
        assert!(!clean.contains("/// Output"));
        assert!(clean.contains("type State = bool;"));
        assert!(clean.contains("type Output = u16;"));
        let temp = tempfile::tempdir()?;
        for text in [updated, clean] {
            std::fs::write(temp.path().join("test.rs"), text)?;
            let result = std::process::Command::new("rustc")
                .current_dir(temp.path())
                .args([
                    "--edition=2024",
                    "--crate-type=lib",
                    "--emit=metadata",
                    "test.rs",
                ])
                .output()?;
            ensure!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        Ok(())
    }

    #[test]
    fn block_referenced_associated_types() -> Result<()> {
        for source in [
            "trait E { type X; fn f(&self)->Option<Self::X>; }",
            "trait E { type X; const MIN: Self::X; }",
            "trait E { type X; } type Value = <A as E>::X;",
            "trait E { type X; } fn use_it<T:E<X=u32>>(){}",
            "trait E { type X; } impl E for A {type X = u32; fn f()->Self::X {0}}",
        ] {
            assert!(remove(source, "E", "X").is_err(), "{source}");
        }
        let (updated, n) = remove(
            "trait E {type ы; type Type1;} impl other::E for A {type ы = bool;}",
            "E",
            "ы",
        )?;
        assert_eq!(n, 0);
        assert!(updated.contains("type ы = bool;"));
        assert!(updated.contains("type Type1;"));
        Ok(())
    }
}
