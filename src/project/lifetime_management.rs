//! Lifetime management: finding lifetimes that are no longer needed and
//! removing them safely.
//!
//! Renaming a lifetime is handled by the project-wide symbol rename (which
//! goes through rust-analyzer and updates every field, method, impl header and
//! `where` clause at once). What this module adds is the *cleanup* side: after
//! edits, some declared lifetimes can end up unreferenced, and the editor needs
//! to tell the user which ones are safe to drop.

use syn::Token;
use syn::punctuated::Punctuated;

use super::custom_types::{TypeBody, TypeSettings};

/// A declared lifetime parameter together with how many field/payload/alias
/// types reference it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LifetimeUsage {
    /// The lifetime name as written (`'a`).
    pub name: String,
    /// How many places in the type's body reference it.
    pub references: usize,
}

impl LifetimeUsage {
    /// `true` when nothing in the type's body references this lifetime, so it
    /// can be removed without breaking the declaration.
    pub fn unused(&self) -> bool {
        self.references == 0
    }
}

/// Every lifetime parameter of `settings`, paired with how many times the
/// declaration's body references it. Used to surface "unused lifetime" hints
/// and to drive safe removal.
pub fn usage(settings: &TypeSettings) -> Vec<LifetimeUsage> {
    let Some(parameters) = parse_parameters(&settings.parameters) else {
        return Vec::new();
    };
    let body_types = field_type_strings(settings);
    parameters
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Lifetime(p) => Some(p.lifetime.ident.to_string()),
            _ => None,
        })
        .map(|name| {
            let references = body_types
                .iter()
                .filter(|rust_type| {
                    super::quick_fix::referenced_lifetimes(rust_type)
                        .iter()
                        .any(|used| *used == name)
                })
                .count();
            LifetimeUsage {
                name: format!("'{name}"),
                references,
            }
        })
        .collect()
}

/// The subset of [`usage`] whose lifetimes are referenced nowhere in the body.
pub fn unused(settings: &TypeSettings) -> Vec<LifetimeUsage> {
    usage(settings).into_iter().filter(|u| u.unused()).collect()
}

/// Whether removing the lifetime `name` from `settings` is safe — i.e. nothing
/// in the body references it and no *other* parameter's bounds depend on it.
///
/// A bound like `'x: 'name` keeps `'name` alive (removing it would dangle the
/// outlives relation), so those are reported as unsafe even when no field type
/// mentions the lifetime directly.
pub fn can_remove(settings: &TypeSettings, name: &str) -> bool {
    let bare = name.trim_start_matches('\'');
    let body_uses = field_type_strings(settings).iter().any(|rust_type| {
        super::quick_fix::referenced_lifetimes(rust_type)
            .iter()
            .any(|used| used == bare)
    });
    if body_uses {
        return false;
    }
    // A bound on another parameter that targets this lifetime must go too; to
    // keep removal simple and safe we refuse when any bound targets it.
    let Some(parameters) = parse_parameters(&settings.parameters) else {
        return true;
    };
    let bound_targets_self = parameters.iter().any(|param| {
        let bounds = match param {
            syn::GenericParam::Lifetime(p) => p
                .bounds
                .iter()
                .map(|l| l.ident.to_string())
                .collect::<Vec<_>>(),
            syn::GenericParam::Type(p) => p
                .bounds
                .iter()
                .filter_map(|b| match b {
                    syn::TypeParamBound::Lifetime(l) => Some(l.ident.to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        bounds.iter().any(|t| t == bare)
    });
    !bound_targets_self
}

fn parse_parameters(text: &str) -> Option<Punctuated<syn::GenericParam, Token![,]>> {
    use syn::parse::Parser;
    Punctuated::<syn::GenericParam, Token![,]>::parse_terminated
        .parse_str(text)
        .ok()
}

fn field_type_strings(settings: &TypeSettings) -> Vec<String> {
    match &settings.body {
        TypeBody::Structure { fields, .. } => {
            fields.iter().map(|field| field.rust_type.clone()).collect()
        }
        TypeBody::Enum { variants } => variants
            .iter()
            .map(|variant| variant.payload.clone())
            .collect(),
        TypeBody::Alias { target } => vec![target.clone()],
    }
}

#[cfg(test)]
#[path = "lifetime_management_tests.rs"]
mod tests;
