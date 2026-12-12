//! Quick Fix engine: turns a [`BorrowAnalysis`] / [`FieldDiagnostic`] into a
//! concrete, named repair the editor can offer the user.
//!
//! Every fix is *descriptive* (it knows what it will change) but *applying* it
//! is the caller's job through the existing `TypeSettings` rewriting helpers,
//! so the same fixes can be driven from an inline badge, the Problems tab, or
//! a future "Fix all" command. Fixes are classified as:
//!
//! * [`FixKind::Auto`] — unambiguous, safe to apply without asking (e.g. giving
//!   each elided borrow its own fresh lifetime);
//! * [`FixKind::Choice`] — needs the user to pick a lifetime (e.g. reuse an
//!   existing bound lifetime instead of creating a new one).

use syn::Token;
use syn::punctuated::Punctuated;

use super::custom_types::{BorrowAnalysis, ElidedBorrow, FieldDiagnostic, UnboundLifetime};

/// How much certainty a fix carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixKind {
    /// Unambiguous; can be applied automatically (e.g. "Fix all").
    Auto,
    /// The user must choose a lifetime before it can be applied.
    Choice,
}

/// One concrete repair offered for a field/payload/alias type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickFix {
    /// Stable id used to group fixes that share a label.
    pub id: String,
    /// Human-readable description shown in the UI ("Add lifetime 'a").
    pub label: String,
    /// What the fix will do, in words.
    pub description: String,
    pub kind: FixKind,
    /// The specific lifetime this fix introduces or reuses, when applicable.
    pub lifetime: Option<String>,
    /// The repair strategy, discriminated so the editor can apply it.
    pub action: FixAction,
}

/// The mutation a [`QuickFix`] performs on a type's lifetime parameters and
/// borrow sites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FixAction {
    /// Give every elided borrow in the type its own fresh lifetime.
    ResolveElidedBorrows,
    /// Rewrite every elided borrow to use one specific existing lifetime.
    UseLifetime { name: String },
    /// Add a brand-new lifetime parameter and use it for the unbound reference.
    CreateLifetime { name: String },
    /// Remove a lifetime parameter that is no longer referenced.
    RemoveUnusedLifetime { name: String },
}

/// Inspect a type and produce the fixes the editor can offer, given the set of
/// lifetime names currently bound by the declaration and the next free name to
/// hand out.
///
/// Returns an empty vector when the type is already complete.
pub fn fixes_for_type(rust_type: &str, bound: &[String], next_free: &str) -> Vec<QuickFix> {
    let Some(ty) = syn::parse_str::<syn::Type>(rust_type.trim()).ok() else {
        return Vec::new();
    };
    let analysis = super::custom_types::analyze_borrows(&ty, bound);
    fixes_for_analysis(&analysis, bound, next_free)
}

/// Build fixes from an already-computed analysis. Split out so callers that
/// have a [`BorrowAnalysis`] in hand (and the Problems tab) do not need to
/// re-parse the type.
pub fn fixes_for_analysis(
    analysis: &BorrowAnalysis,
    bound: &[String],
    next_free: &str,
) -> Vec<QuickFix> {
    let mut fixes = Vec::new();
    if analysis.is_complete() {
        return fixes;
    }
    // Unbound named lifetimes: offer to create each one, or reuse an existing
    // bound lifetime. These are errors, so the create-fix is the primary path.
    for unbound in &analysis.unbound {
        fixes.push(QuickFix {
            id: format!("create-{}", unbound.name),
            label: format!("Add lifetime {}", unbound.name),
            description: format!(
                "Declare `{}` as a lifetime parameter of this type.",
                unbound.name
            ),
            kind: FixKind::Auto,
            lifetime: Some(unbound.name.clone()),
            action: FixAction::CreateLifetime {
                name: unbound.name.clone(),
            },
        });
        // Reuse each existing bound lifetime as an alternative.
        for name in bound {
            fixes.push(QuickFix {
                id: format!("reuse-{name}-for-{}", unbound.name),
                label: format!("Use lifetime {name}"),
                description: format!(
                    "Replace `{}` with the existing lifetime `{name}`.",
                    unbound.name
                ),
                kind: FixKind::Choice,
                lifetime: Some(name.clone()),
                action: FixAction::UseLifetime { name: name.clone() },
            });
        }
    }
    // Elided borrows: the automatic fix gives each its own fresh lifetime.
    if !analysis.elided.is_empty() {
        fixes.push(QuickFix {
            id: "resolve-elided".into(),
            label: format!("Add lifetime {next_free}"),
            description: "Give each bare borrow its own fresh lifetime parameter.".into(),
            kind: FixKind::Auto,
            lifetime: Some(next_free.to_owned()),
            action: FixAction::ResolveElidedBorrows,
        });
        // Offer reuse of each bound lifetime for every elided borrow.
        for name in bound {
            fixes.push(QuickFix {
                id: format!("use-{name}-for-elided"),
                label: format!("Use lifetime {name}"),
                description: format!("Point every bare borrow at the existing `{name}`."),
                kind: FixKind::Choice,
                lifetime: Some(name.clone()),
                action: FixAction::UseLifetime { name: name.clone() },
            });
        }
    }
    fixes
}

/// Whether a diagnostic can be repaired automatically (i.e. there is at least
/// one [`FixKind::Auto`] fix). Used to decide whether a "Quick Fix" affordance
/// should appear at all.
pub fn has_automatic_fix(
    diagnostic: &FieldDiagnostic,
    analysis: &BorrowAnalysis,
    bound: &[String],
) -> bool {
    if diagnostic.error {
        // Unbound lifetimes are the only auto-fixable error; unsized/parse
        // errors need the user to change the type by hand.
        return !analysis.unbound.is_empty();
    }
    !analysis.elided.is_empty() || !analysis.unbound.is_empty()
}

/// The lifetime names referenced anywhere in a type, used by the unused-lifetime
/// cleanup (Stage 5). Kept here so the whole "which lifetimes does this type
/// actually use" question has one home.
pub fn referenced_lifetimes(rust_type: &str) -> Vec<String> {
    let Some(ty) = syn::parse_str::<syn::Type>(rust_type.trim()).ok() else {
        return Vec::new();
    };
    struct Collector(Vec<String>);
    impl syn::visit::Visit<'_> for Collector {
        fn visit_lifetime(&mut self, node: &syn::Lifetime) {
            let name = node.ident.to_string();
            if name != "static" && name != "_" && !self.0.contains(&name) {
                self.0.push(name);
            }
            syn::visit::visit_lifetime(self, node);
        }
    }
    let mut collector = Collector(Vec::new());
    syn::visit::visit_type(&mut collector, &ty);
    collector.0
}

/// Convenience: the bound lifetime names of a `parameters` token stream.
pub fn bound_lifetime_names(parameters: &Punctuated<syn::GenericParam, Token![,]>) -> Vec<String> {
    parameters
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Lifetime(lifetime) => Some(lifetime.lifetime.ident.to_string()),
            _ => None,
        })
        .collect()
}

/// Re-export the borrow-site description so callers can render precise messages
/// without depending on the `custom_types` module path directly.
pub use super::custom_types::{ElidedBorrow as ElidedBorrowInfo, UnboundLifetime as UnboundInfo};

use anyhow::{Context, Result};
use quote::ToTokens;
use syn::visit_mut::VisitMut;

use super::custom_types::{TypeBody, TypeSettings};

/// Apply a [`QuickFix`] to a type declaration, returning the updated settings.
///
/// This is the single entry point the editor uses to carry out a fix; it works
/// for struct fields, enum payloads and alias targets uniformly. Applying a fix
/// never fails for a well-formed type — it only reports when the parameters
/// cannot be parsed.
pub fn apply_fix(settings: &TypeSettings, fix: &QuickFix) -> Result<TypeSettings> {
    match &fix.action {
        FixAction::ResolveElidedBorrows => {
            let (updated, _) = super::custom_types::resolve_elided_borrows(settings)?;
            Ok(updated)
        }
        FixAction::UseLifetime { name } => apply_use_lifetime(settings, name),
        FixAction::CreateLifetime { name } => apply_create_lifetime(settings, name),
        FixAction::RemoveUnusedLifetime { name } => apply_remove_unused_lifetime(settings, name),
    }
}

/// Rewrite every elided borrow in the type to use one specific existing
/// lifetime, and make sure that lifetime is a parameter.
fn apply_use_lifetime(settings: &TypeSettings, name: &str) -> Result<TypeSettings> {
    use syn::parse::Parser;
    let mut parameters: Punctuated<syn::GenericParam, Token![,]> =
        Punctuated::<syn::GenericParam, Token![,]>::parse_terminated
            .parse_str(&settings.parameters)
            .context("Enter parameters such as T or K, V")?;
    // Ensure the target lifetime is declared.
    let present = parameters.iter().any(|param| match param {
        syn::GenericParam::Lifetime(lifetime) => {
            lifetime.lifetime.ident.to_string() == name.trim_start_matches('\'')
        }
        _ => false,
    });
    if !present {
        let ident: syn::Ident =
            syn::parse_str(name.trim_start_matches('\'')).context("Invalid lifetime name")?;
        parameters.push(syn::GenericParam::Lifetime(syn::LifetimeParam::new(
            syn::Lifetime::new(name, ident.span()),
        )));
    }
    let mut rewrite = |rust_type: &str| -> Result<String> {
        let ty: syn::Type = syn::parse_str(rust_type).context("Select a valid field type")?;
        let rewritten = point_borrows_at(&ty, name);
        Ok(rewritten.to_token_stream().to_string())
    };
    let mut updated = settings.clone();
    match &mut updated.body {
        TypeBody::Structure { fields, .. } => {
            for field in fields {
                field.rust_type = rewrite(&field.rust_type)?;
            }
        }
        TypeBody::Enum { variants } => {
            for variant in variants {
                variant.payload = rewrite(&variant.payload)?;
            }
        }
        TypeBody::Alias { target } => {
            *target = rewrite(target)?;
        }
    }
    updated.parameters = parameters.to_token_stream().to_string();
    Ok(updated)
}

/// Add a brand-new lifetime parameter. The type already references this name
/// (that is why it was reported as unbound), so no borrow rewriting is needed —
/// declaring the parameter is the whole fix. Elided borrows, if any, are pointed
/// at the new lifetime as well so the declaration stays complete.
fn apply_create_lifetime(settings: &TypeSettings, name: &str) -> Result<TypeSettings> {
    use syn::parse::Parser;
    let mut parameters: Punctuated<syn::GenericParam, Token![,]> =
        Punctuated::<syn::GenericParam, Token![,]>::parse_terminated
            .parse_str(&settings.parameters)
            .context("Enter parameters such as T or K, V")?;
    let bare = name.trim_start_matches('\'');
    let present = parameters.iter().any(|param| match param {
        syn::GenericParam::Lifetime(lifetime) => lifetime.lifetime.ident.to_string() == bare,
        _ => false,
    });
    if !present {
        let ident: syn::Ident = syn::parse_str(bare).context("Invalid lifetime name")?;
        parameters.push(syn::GenericParam::Lifetime(syn::LifetimeParam::new(
            syn::Lifetime::new(name, ident.span()),
        )));
    }
    let mut rewrite = |rust_type: &str| -> Result<String> {
        let ty: syn::Type = syn::parse_str(rust_type).context("Select a valid field type")?;
        let rewritten = point_borrows_at(&ty, name);
        Ok(rewritten.to_token_stream().to_string())
    };
    let mut updated = settings.clone();
    match &mut updated.body {
        TypeBody::Structure { fields, .. } => {
            for field in fields {
                field.rust_type = rewrite(&field.rust_type)?;
            }
        }
        TypeBody::Enum { variants } => {
            for variant in variants {
                variant.payload = rewrite(&variant.payload)?;
            }
        }
        TypeBody::Alias { target } => {
            *target = rewrite(target)?;
        }
    }
    updated.parameters = parameters.to_token_stream().to_string();
    Ok(updated)
}

/// Remove a lifetime parameter that no field/payload/alias type references any
/// more. Returns the settings unchanged when the lifetime is still in use.
fn apply_remove_unused_lifetime(settings: &TypeSettings, name: &str) -> Result<TypeSettings> {
    use syn::parse::Parser;
    let bare = name.trim_start_matches('\'');
    let referenced: Vec<String> = match &settings.body {
        TypeBody::Structure { fields, .. } => fields
            .iter()
            .flat_map(|field| referenced_lifetimes(&field.rust_type))
            .collect(),
        TypeBody::Enum { variants } => variants
            .iter()
            .flat_map(|variant| referenced_lifetimes(&variant.payload))
            .collect(),
        TypeBody::Alias { target } => referenced_lifetimes(target),
    };
    if referenced.iter().any(|used| used == bare) {
        // Still in use; nothing to remove.
        return Ok(settings.clone());
    }
    let mut parameters: Punctuated<syn::GenericParam, Token![,]> =
        Punctuated::<syn::GenericParam, Token![,]>::parse_terminated
            .parse_str(&settings.parameters)
            .context("Enter parameters such as T or K, V")?;
    let retained: Punctuated<syn::GenericParam, Token![,]> = parameters
        .into_iter()
        .filter(|param| match param {
            syn::GenericParam::Lifetime(lifetime) => lifetime.lifetime.ident.to_string() != bare,
            _ => true,
        })
        .collect();
    let mut updated = settings.clone();
    updated.parameters = retained.to_token_stream().to_string();
    Ok(updated)
}

/// Point every elided borrow inside `ty` at the lifetime `name`.
fn point_borrows_at(ty: &syn::Type, name: &str) -> syn::Type {
    struct Pointer {
        name: syn::Lifetime,
    }
    impl VisitMut for Pointer {
        fn visit_type_reference_mut(&mut self, node: &mut syn::TypeReference) {
            if node.lifetime.is_none() {
                node.lifetime = Some(self.name.clone());
            }
            syn::visit_mut::visit_type_reference_mut(self, node);
        }
    }
    let mut ty = ty.clone();
    let lifetime = syn::Lifetime::new(name, proc_macro2::Span::call_site());
    let mut pointer = Pointer { name: lifetime };
    syn::visit_mut::visit_type_mut(&mut pointer, &mut ty);
    ty
}

#[cfg(test)]
#[path = "quick_fix_tests.rs"]
mod tests;
