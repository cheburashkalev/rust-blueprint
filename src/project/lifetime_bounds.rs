//! Lifetime bound analysis and editing.
//!
//! A *bound* constrains how two lifetimes (or a type and a lifetime) relate:
//! `'a: 'b` reads "'a outlives 'b" and `T: 'a` reads "T contains no reference
//! shorter than 'a". The editor can:
//!
//! * compute the bounds a type's field types *require* (so the declaration is
//!   valid),
//! * tell auto-derived bounds apart from ones the user wrote by hand, and
//! * add or remove a bound without disturbing the others.
//!
//! Bounds live on the generic parameters themselves (`'a: 'b`, `T: 'a`) and in
//! the `where` clause, both of which round-trip through the `parameters` string
//! via `syn`, so this module only has to reason about `syn::GenericParam`.

use quote::ToTokens;
use syn::Token;
use syn::punctuated::Punctuated;

use super::custom_types::{TypeBody, TypeSettings};

/// A single outlives relationship, e.g. `'a: 'b` or `T: 'a`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LifetimeBound {
    /// The subject being constrained (`'a` or `T`).
    pub subject: String,
    /// The lifetime it must outlive (`'b` or `'static`).
    pub target: String,
    /// `true` when the bound was derived automatically from the field types
    /// rather than written by the user. Auto bounds can be recomputed freely;
    /// manual bounds are preserved and never removed without confirmation.
    pub automatic: bool,
}

/// Parse the bounds declared on a type's generic parameters.
pub fn declared_bounds(
    parameters: &Punctuated<syn::GenericParam, Token![,]>,
) -> Vec<LifetimeBound> {
    let mut bounds = Vec::new();
    for param in parameters {
        match param {
            syn::GenericParam::Lifetime(p) => {
                let subject = format!("'{}", p.lifetime.ident);
                for lifetime in &p.bounds {
                    bounds.push(LifetimeBound {
                        subject: subject.clone(),
                        target: lifetime.ident.to_string(),
                        automatic: false,
                    });
                }
            }
            syn::GenericParam::Type(p) => {
                let subject = p.ident.to_string();
                for bound in &p.bounds {
                    if let Some(target) = bound_target(bound) {
                        bounds.push(LifetimeBound {
                            subject: subject.clone(),
                            target,
                            automatic: false,
                        });
                    }
                }
            }
            syn::GenericParam::Const(_) => {}
        }
    }
    bounds
}

/// Render a bound as `subject: target`.
pub fn render_bound(bound: &LifetimeBound) -> String {
    format!("{}: {}", bound.subject, bound.target)
}

/// The set of bounds the field/payload/alias types of `settings` require so the
/// declaration compiles. Currently this covers the common case where a field
/// holds `&'long T` while another field or the same field also mentions a
/// shorter-or-equal lifetime: the long one must outlive the short one.
///
/// Returns bounds marked `automatic = true`. The caller decides whether to add
/// them (auto path) or surface them for confirmation (manual path).
pub fn required_bounds(settings: &TypeSettings) -> Vec<LifetimeBound> {
    let Some(parameters) = parse_parameters(&settings.parameters) else {
        return Vec::new();
    };
    let field_types = field_type_strings(settings);
    let mut bounds = Vec::new();
    // For every field type, collect the lifetimes it references; a field that
    // references more than one lifetime does not by itself imply an outlives
    // relation (they can be independent), so we only record bounds the user can
    // reason about: an explicitly-written `&'long &'short T` nests, meaning
    // 'long: 'short.
    for rust_type in &field_types {
        let Some(ty) = syn::parse_str::<syn::Type>(rust_type).ok() else {
            continue;
        };
        collect_nested_outlives(&ty, &mut bounds);
    }
    // De-duplicate while preserving order.
    let mut seen = std::collections::BTreeSet::new();
    bounds.retain(|b| seen.insert((b.subject.clone(), b.target.clone())));
    let _ = parameters;
    bounds
}

/// Add `bound` to the parameter list if it is not already present. Returns the
/// updated settings and whether anything changed.
pub fn add_bound(
    settings: &TypeSettings,
    bound: &LifetimeBound,
) -> syn::Result<(TypeSettings, bool)> {
    let Some(mut parameters) = parse_parameters(&settings.parameters) else {
        return Ok((settings.clone(), false));
    };
    let already = declared_bounds(&parameters)
        .into_iter()
        .any(|b| b.subject == bound.subject && b.target == bound.target);
    if already {
        return Ok((settings.clone(), false));
    }
    if attach_bound(&mut parameters, &bound.subject, &bound.target) {
        let mut updated = settings.clone();
        updated.parameters = parameters.to_token_stream().to_string();
        return Ok((updated, true));
    }
    Ok((settings.clone(), false))
}

/// Remove `bound` from the parameter list. Returns the updated settings and
/// whether anything changed.
pub fn remove_bound(
    settings: &TypeSettings,
    bound: &LifetimeBound,
) -> syn::Result<(TypeSettings, bool)> {
    let Some(mut parameters) = parse_parameters(&settings.parameters) else {
        return Ok((settings.clone(), false));
    };
    let target_bare = bound.target.trim_start_matches('\'');
    let mut changed = false;
    for param in &mut parameters {
        match param {
            syn::GenericParam::Lifetime(p) => {
                if format!("'{}", p.lifetime.ident) != bound.subject {
                    continue;
                }
                let before = p.bounds.len();
                let kept: Punctuated<syn::Lifetime, Token![+]> = p
                    .bounds
                    .clone()
                    .into_iter()
                    .filter(|l| l.ident.to_string() != target_bare)
                    .collect();
                p.bounds = kept;
                if p.bounds.len() != before {
                    changed = true;
                }
            }
            syn::GenericParam::Type(p) => {
                if p.ident.to_string() != bound.subject {
                    continue;
                }
                let before = p.bounds.len();
                let kept: Punctuated<syn::TypeParamBound, Token![+]> = p
                    .bounds
                    .clone()
                    .into_iter()
                    .filter(|b| bound_target(b).as_deref() != Some(target_bare))
                    .collect();
                p.bounds = kept;
                if p.bounds.len() != before {
                    changed = true;
                }
            }
            syn::GenericParam::Const(_) => {}
        }
    }
    if changed {
        let mut updated = settings.clone();
        updated.parameters = parameters.to_token_stream().to_string();
        return Ok((updated, true));
    }
    Ok((settings.clone(), false))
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

/// Extract the target lifetime from an outlives bound (`'a: 'b`, `T: 'b`,
/// `T: 'static`). Returns `None` for trait bounds.
fn bound_target(bound: &syn::TypeParamBound) -> Option<String> {
    match bound {
        syn::TypeParamBound::Lifetime(lifetime) => Some(lifetime.ident.to_string()),
        _ => None,
    }
}

/// Walk a type looking for nested references like `&'long &'short T`, which
/// imply `'long: 'short`. Records each implied relation.
fn collect_nested_outlives(ty: &syn::Type, bounds: &mut Vec<LifetimeBound>) {
    struct Walker {
        stack: Vec<String>,
        bounds: Vec<LifetimeBound>,
    }
    impl syn::visit::Visit<'_> for Walker {
        fn visit_type_reference(&mut self, node: &syn::TypeReference) {
            if let Some(lifetime) = &node.lifetime {
                let name = lifetime.ident.to_string();
                if name != "static" && name != "_" {
                    // Every lifetime already on the stack must outlive this one.
                    for outer in &self.stack {
                        if outer != &name {
                            self.bounds.push(LifetimeBound {
                                subject: outer.clone(),
                                target: name.clone(),
                                automatic: true,
                            });
                        }
                    }
                    self.stack.push(name);
                }
            }
            syn::visit::visit_type_reference(self, node);
            if let Some(lifetime) = &node.lifetime {
                let name = lifetime.ident.to_string();
                if name != "static" && name != "_" {
                    if let Some(position) = self.stack.iter().rposition(|n| *n == name) {
                        self.stack.truncate(position);
                    }
                }
            }
        }
    }
    let mut walker = Walker {
        stack: Vec::new(),
        bounds: Vec::new(),
    };
    syn::visit::visit_type(&mut walker, ty);
    bounds.append(&mut walker.bounds);
}

fn attach_bound(
    parameters: &mut Punctuated<syn::GenericParam, Token![,]>,
    subject: &str,
    target: &str,
) -> bool {
    let target_bare = target.trim_start_matches('\'');
    for param in parameters.iter_mut() {
        match param {
            syn::GenericParam::Lifetime(p) => {
                if format!("'{}", p.lifetime.ident) != subject {
                    continue;
                }
                if p.bounds.iter().any(|l| l.ident.to_string() == target_bare) {
                    return false;
                }
                p.bounds
                    .push(syn::Lifetime::new(target, proc_macro2::Span::call_site()));
                return true;
            }
            syn::GenericParam::Type(p) => {
                if p.ident.to_string() != subject {
                    continue;
                }
                if p.bounds.iter().any(|b| {
                    bound_target(b).is_some_and(|t| t == target_bare || format!("'{t}") == target)
                }) {
                    return false;
                }
                p.bounds
                    .push(syn::TypeParamBound::Lifetime(syn::Lifetime::new(
                        target,
                        proc_macro2::Span::call_site(),
                    )));
                return true;
            }
            syn::GenericParam::Const(_) => {}
        }
    }
    false
}

#[cfg(test)]
#[path = "lifetime_bounds_tests.rs"]
mod tests;
