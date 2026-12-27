use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use quote::{ToTokens, quote};
use syn::{
    GenericParam, Generics, Ident, Item, ItemImpl, Type, spanned::Spanned, visit_mut::VisitMut,
};

use super::{TypeDefinition, TypeKind, module_items, parameter_name};

pub fn impl_header(name: &Ident, generics: &Generics) -> String {
    let (params, args, clause) = generics.split_for_impl();
    quote!(impl #params #name #args #clause).to_string()
}

impl TypeDefinition {
    /// Update the same-module inherent blocks created by the editor.
    pub fn sync_method_impls(&self, source: &mut String) -> Result<()> {
        if self.kind() == TypeKind::Alias {
            return Ok(());
        }
        let file = syn::parse_file(source)?;
        let (items, _) = module_items(&file, &self.scope, source.len(), self.source_offset)?;
        let short_name = self.name.rsplit("::").next().unwrap_or(&self.name);
        let (owner, updated) = items
            .iter()
            .find_map(|item| match item {
                Item::Struct(s) if s.ident == short_name => Some((&s.ident, &s.generics)),
                Item::Enum(e) if e.ident == short_name => Some((&e.ident, &e.generics)),
                _ => None,
            })
            .context("Type no longer exists")?;
        for item in items.iter().rev() {
            let Item::Impl(block) = item else { continue };
            // Bound-only edits must not rewrite independently maintained impl headers.
            if same_bindings(self.generics(), updated)
                && constraints(self.generics()) != constraints(updated)
            {
                merge_bounds(
                    source,
                    self.source_offset,
                    block,
                    owner,
                    self.generics(),
                    updated,
                )?;
                continue;
            }
            let Some(header) = updated_header(block, owner, self.generics(), updated) else {
                continue;
            };
            let last = block
                .generics
                .where_clause
                .as_ref()
                .map_or_else(|| block.self_ty.span(), Spanned::span);
            let range = self.source_offset + block.impl_token.span.byte_range().start
                ..self.source_offset + last.byte_range().end;
            source.replace_range(range, &header);
        }
        Ok(())
    }
}

fn updated_header(
    block: &ItemImpl,
    owner: &Ident,
    old: &Generics,
    new: &Generics,
) -> Option<String> {
    let Type::Path(target) = block.self_ty.as_ref() else {
        return None;
    };
    if block.trait_.is_some()
        || target.qself.is_some()
        || target.path.leading_colon.is_some()
        || target.path.segments.len() != 1
        || target.path.segments[0].ident != *owner
        || block.generics.params.len() != old.params.len()
    {
        return None;
    }
    // The type declaration and an impl have independent generic bindings. A rename
    // on the declaration can legitimately leave the impl using its original names.
    let mut bindings = Bindings::default();
    for (parameter, local) in old.params.iter().zip(&block.generics.params) {
        if std::mem::discriminant(parameter) != std::mem::discriminant(local) {
            return None;
        }
        bindings
            .0
            .insert(parameter_name(parameter), parameter_name(local));
    }
    let (params, _, clause) = block.generics.split_for_impl();
    let actual = quote!(impl #params #target #clause).to_string();
    if actual != impl_header(owner, &bindings.apply(old)) {
        return None; // Specialized or independently constrained impl.
    }
    let mut occupied: BTreeSet<_> = block
        .items
        .iter()
        .filter_map(|item| match item {
            syn::ImplItem::Fn(f) => Some(&f.sig.generics.params),
            _ => None,
        })
        .flatten()
        .map(parameter_name)
        .collect();
    occupied.extend(bindings.0.values().cloned());
    for param in &new.params {
        let name = parameter_name(param);
        if let std::collections::btree_map::Entry::Vacant(entry) = bindings.0.entry(name) {
            let name = entry.key();
            let mut local = name.clone();
            for suffix in 1.. {
                if occupied.insert(local.clone()) {
                    break;
                }
                local = format!("{name}{suffix}");
            }
            entry.insert(local);
        }
    }
    let header = impl_header(owner, &bindings.apply(new));
    (header != actual).then_some(header)
}

#[derive(Default)]
struct Bindings(BTreeMap<String, String>);

impl Bindings {
    fn apply(&mut self, generics: &Generics) -> Generics {
        let mut mapped = generics.clone();
        self.visit_generics_mut(&mut mapped);
        for p in &mut mapped.params {
            match p {
                GenericParam::Type(p) => self.rename(&mut p.ident),
                GenericParam::Const(p) => self.rename(&mut p.ident),
                GenericParam::Lifetime(_) => {}
            }
        }
        mapped
    }

    fn rename(&self, ident: &mut Ident) {
        if let Some(local) = self.0.get(&ident.to_string()) {
            // The mapped value is always a valid identifier; if it somehow is
            // not, leave the original binding untouched rather than panicking.
            if let Ok(parsed) = syn::parse_str::<Ident>(local) {
                *ident = parsed;
            }
        }
    }
}

impl VisitMut for Bindings {
    fn visit_path_mut(&mut self, path: &mut syn::Path) {
        if path.leading_colon.is_none()
            && let Some(first) = path.segments.first_mut()
        {
            self.rename(&mut first.ident);
        }
        syn::visit_mut::visit_path_mut(self, path);
    }

    fn visit_lifetime_mut(&mut self, lifetime: &mut syn::Lifetime) {
        if let Some(local) = self.0.get(&lifetime.to_string()) {
            *lifetime = syn::Lifetime::new(local, lifetime.span());
        }
    }
}

fn same_bindings(a: &Generics, b: &Generics) -> bool {
    a.params
        .iter()
        .map(parameter_name)
        .eq(b.params.iter().map(parameter_name))
}

fn constraints(g: &Generics) -> BTreeSet<(String, String)> {
    super::bounds::groups(g, 0)
        .into_iter()
        .flat_map(|row| {
            row.entries
                .into_iter()
                .map(move |(bound, _)| (row.name.clone(), bound.text))
        })
        .collect()
}

fn merge_bounds(
    source: &mut String,
    offset: usize,
    block: &ItemImpl,
    owner: &Ident,
    previous: &Generics,
    updated: &Generics,
) -> Result<()> {
    let Type::Path(target) = block.self_ty.as_ref() else {
        return Ok(());
    };
    if target.qself.is_some()
        || target.path.leading_colon.is_some()
        || target.path.segments.len() != 1
        || target.path.segments[0].ident != *owner
    {
        return Ok(());
    }
    let syn::PathArguments::AngleBracketed(args) = &target.path.segments[0].arguments else {
        return Ok(());
    };
    if args.args.len() != updated.params.len() {
        return Ok(());
    }
    let mut bindings = Bindings::default();
    for (param, arg) in updated.params.iter().zip(&args.args) {
        let local = arg.to_token_stream().to_string();
        if !block.generics.params.iter().any(|p| {
            parameter_name(p) == local && std::mem::discriminant(p) == std::mem::discriminant(param)
        }) {
            return Ok(());
        }
        bindings.0.insert(parameter_name(param), local);
    }
    let mapped = bindings.apply(updated);
    let mut existing = constraints(&block.generics);
    // Replace a single edited trait application in place. Keeping both
    // Iterator<Item = A> and Iterator<Item = B> would make the impl invalid.
    let old = constraints(&bindings.apply(previous));
    let new = constraints(&mapped);
    let removed = old.difference(&new).collect::<Vec<_>>();
    let added = new.difference(&old).collect::<Vec<_>>();
    let mut replacement = None;
    if let ([before], [after]) = (removed.as_slice(), added.as_slice())
        && before.0 == after.0
        && !existing.contains(*after)
        && let (Ok(a), Ok(b)) = (
            syn::parse_str::<syn::TraitBound>(&before.1),
            syn::parse_str::<syn::TraitBound>(&after.1),
        )
        && a.path
            .segments
            .iter()
            .map(|s| &s.ident)
            .eq(b.path.segments.iter().map(|s| &s.ident))
    {
        for row in super::bounds::groups(&block.generics, offset) {
            if row.name == before.0
                && let Some((_, range)) = row.entries.into_iter().find(|(b, _)| b.text == before.1)
            {
                replacement = Some((range, after.1.clone()));
                break;
            }
        }
    }
    if let Some((range, value)) = replacement {
        source.replace_range(range, &value);
        return Ok(());
    }
    let mut inserts = BTreeMap::<usize, String>::new();
    let mut extra = Vec::new();
    let mut where_bounds = BTreeMap::<String, Vec<String>>::new();
    for row in super::bounds::groups(&mapped, 0) {
        for (bound, _) in row.entries {
            if !existing.insert((row.name.clone(), bound.text.clone())) {
                continue;
            }
            if row.predicate {
                where_bounds
                    .entry(row.name.clone())
                    .or_default()
                    .push(bound.text);
                continue;
            }
            let Some(local) = block
                .generics
                .params
                .iter()
                .find(|p| parameter_name(p) == row.name)
            else {
                continue;
            };
            let (pos, has_bounds) = match local {
                GenericParam::Type(t) => (
                    t.bounds.last().map_or(t.ident.span(), Spanned::span),
                    !t.bounds.is_empty(),
                ),
                GenericParam::Lifetime(t) => (
                    t.bounds.last().map_or(t.lifetime.span(), Spanned::span),
                    !t.bounds.is_empty(),
                ),
                _ => continue,
            };
            let insert = inserts.entry(offset + pos.byte_range().end).or_default();
            insert.push_str(if has_bounds || !insert.is_empty() {
                " + "
            } else {
                ": "
            });
            insert.push_str(&bound.text);
        }
    }
    for (name, bounds) in where_bounds {
        let predicate =
            syn::parse_str::<syn::WherePredicate>(&format!("{name}: {}", bounds.join(" + ")))?;
        extra.push(predicate.to_token_stream().to_string());
    }
    if !extra.is_empty() {
        let prefix = match &block.generics.where_clause {
            None => " where ",
            Some(w) if !w.predicates.is_empty() && !w.predicates.trailing_punct() => ", ",
            _ => " ",
        };
        inserts.insert(
            offset + block.brace_token.span.open().byte_range().start,
            format!("{prefix}{} ", extra.join(", ")),
        );
    }
    for (pos, text) in inserts.into_iter().rev() {
        source.insert_str(pos, &text);
    }
    Ok(())
}
