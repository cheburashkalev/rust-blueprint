use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use quote::quote;
use syn::{
    GenericParam, Generics, Ident, Item, ItemImpl, Type, spanned::Spanned, visit_mut::VisitMut,
};

use super::{TypeDefinition, TypeKind, module_items, parameter_name};

pub(crate) fn impl_header(name: &Ident, generics: &Generics) -> String {
    let (params, args, clause) = generics.split_for_impl();
    quote!(impl #params #name #args #clause).to_string()
}

impl TypeDefinition {
    /// Update the same-module inherent blocks created by the editor.
    pub(crate) fn sync_method_impls(&self, source: &mut String) -> Result<()> {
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
        if !bindings.0.contains_key(&name) {
            let mut local = name.clone();
            for suffix in 1.. {
                if occupied.insert(local.clone()) {
                    break;
                }
                local = format!("{name}{suffix}");
            }
            bindings.0.insert(name, local);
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
