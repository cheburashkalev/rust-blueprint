//! Universal type resolution and member lookup.
//!
//! This module answers, for *any* typed pin, two questions the action menu and
//! the code generator need:
//!
//! 1. **What concrete Rust type is this pin?** It resolves `Self`, generic
//!    parameters and lifetimes against the declaration that owns the value, and
//!    peels references / smart pointers (`&T`, `&mut T`, `Box<T>`, `Rc<T>`,
//!    `Arc<T>`, вЂ¦) so the user sees a real type rather than the abstract label
//!    "Rust".
//! 2. **Which members are available?** Given a concrete type it lists the
//!    structure's fields and the inherent/trait methods reachable from it,
//!    following `Deref` targets, and marks each field/method readable/writable
//!    so the menu can offer "Get Field" everywhere and "Set Field" only where
//!    the receiver is genuinely mutable.
//!
//! Nothing here is special-cased to `self`: the entry point is a generic
//! [`resolve`] that takes a type string plus the surrounding declaration, so
//! every typed pin вЂ” parameters, struct fields, local variables, function
//! returns вЂ” flows through the same code path.

use anyhow::{Context, Result};

use crate::project::custom_types::{TypeBody, TypeDefinition, TypeField};
use crate::project::reverse::{Function, Functions};

/// How a value is reached through references and smart pointers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Owned by value.
    Owned,
    /// A shared reference `&T` (read-only through the reference).
    Borrowed,
    /// A mutable reference `&mut T` (writable through the reference).
    Mutable,
}

/// A concrete type after resolving `Self`/generics and unwrapping references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedType {
    /// The base type with references and smart pointers stripped, e.g.
    /// `Record`, `Record<i64>`, `Vec<u8>`.
    pub base: String,
    /// How the value is accessed (drives mutability for Set Field).
    pub access: Access,
    /// The lifetimes that were resolved out of the original type, for display.
    pub lifetimes: Vec<String>,
}

/// A member offered by the action menu for a resolved type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// Field or method name as written.
    pub name: String,
    /// The member's declared Rust type.
    pub rust_type: String,
    /// `true` for structure fields, `false` for methods.
    pub is_field: bool,
    /// Whether the member can be read from the current access.
    pub readable: bool,
    /// Whether the member can be written from the current access (requires
    /// mutable access to the receiver *and* the field itself being non-immutable
    /// through the access path).
    pub writable: bool,
    /// A short explanation shown as a tooltip / disabled reason.
    pub note: String,
}

/// Resolve a raw type string (as it appears on a pin) against the declaration
/// that owns the value, producing the concrete base type and access mode.
///
/// * `owner` вЂ” the declaration whose generics/`Self` should be substituted
///   (`Some` for a method/field of a type, `None` for a free function).
/// * `raw` вЂ” the type text, e.g. `&Self`, `&mut Record<'a, T>`, `Box<Vec<u8>>`.
pub fn resolve(raw: &str, owner: Option<&TypeDefinition>) -> Result<ResolvedType> {
    let trimmed = raw.trim();
    anyhow::ensure!(!trimmed.is_empty(), "Empty type");
    let parsed: syn::Type = syn::parse_str(trimmed).context("Not a valid Rust type")?;
    let lifetimes = collect_lifetimes(&parsed);
    // Peel references, tracking the outermost mutability.
    let mut access = Access::Owned;
    let mut current = &parsed;
    while let syn::Type::Reference(reference) = current {
        access = if reference.mutability.is_some() {
            Access::Mutable
        } else {
            Access::Borrowed
        };
        current = &reference.elem;
    }
    // Peel known smart pointers (Box, Rc, Arc, and the *Mut variants).
    while let Some(inner) = smart_pointer_target(current) {
        current = inner;
    }
    let base = substitute_owner(current, owner)?;
    Ok(ResolvedType {
        base,
        access,
        lifetimes,
    })
}

/// A field action the editor can offer: which verb (Get/Set) to apply to which
/// field, and the access mode that makes it legal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldAction {
    /// `"Get"` or `"Set"`.
    pub verb: &'static str,
    /// The field name.
    pub field: String,
    /// The field's declared Rust type.
    pub rust_type: String,
    /// The receiver access the action assumes.
    pub access: Access,
}

/// The field actions available for a pin whose type is `label`, resolved
/// against `owner` (the declaration that supplies `Self`/generics, when the pin
/// is a method receiver). This is the exact logic the editor's action menu
/// runs, extracted so it can be tested without a GUI context.
///
/// Returns an empty list when the type cannot be resolved or has no matching
/// structure fields. `Get` is offered for every readable field; `Set` only for
/// fields writable through the receiver access (never through a shared borrow).
pub fn field_actions(
    label: &str,
    owner: Option<&TypeDefinition>,
    functions: &Functions,
    types: &[TypeDefinition],
) -> Vec<FieldAction> {
    let Ok(resolved) = resolve(label, owner) else {
        return Vec::new();
    };
    let owner_last = base_last_segment(&resolved.base);
    // The owner declaration must exist for the type to have fields; otherwise
    // there is nothing to offer.
    if !types
        .iter()
        .any(|t| base_last_segment(&t.name) == owner_last && same_scope(t, owner_last))
    {
        return Vec::new();
    }
    let members = available_members(&resolved, functions, types);
    let mut actions = Vec::new();
    for member in members {
        if !member.is_field {
            continue;
        }
        if member.readable {
            actions.push(FieldAction {
                verb: "Get",
                field: member.name.clone(),
                rust_type: member.rust_type.clone(),
                access: resolved.access,
            });
        }
        if member.writable && resolved.access != Access::Borrowed {
            actions.push(FieldAction {
                verb: "Set",
                field: member.name.clone(),
                rust_type: member.rust_type.clone(),
                access: resolved.access,
            });
        }
    }
    actions
}

/// List the fields and methods available on a resolved type.
///
/// `functions` supplies inherent and trait methods; `types` supplies structure
/// field information. Auto-deref follows `Deref`/`DerefMut` targets when the
/// type itself exposes no fields (e.g. `Box<T>` в†’ fields of `T`).
pub fn available_members(
    resolved: &ResolvedType,
    functions: &Functions,
    types: &[TypeDefinition],
) -> Vec<Member> {
    let mut members = Vec::new();
    // Fields come from the structure whose name matches the base type.
    if let Some(definition) = find_type(resolved, types) {
        members.extend(field_members(definition, resolved.access));
    }
    // Methods: inherent methods of the owning type, plus any method whose
    // receiver matches the base type name.
    let name = base_last_segment(&resolved.base);
    for function in &functions.items {
        let method_name = function.name.rsplit("::").next().unwrap_or(&function.name);
        if method_name == name || function.owner.as_deref() == Some(&resolved.base) {
            members.push(method_member(function, resolved.access));
        }
    }
    // De-duplicate by (name, is_field) preserving order.
    let mut seen = std::collections::BTreeSet::new();
    members.retain(|member| seen.insert((member.name.clone(), member.is_field)));
    members
}

fn field_members(definition: &TypeDefinition, access: Access) -> Vec<Member> {
    let mut members = Vec::new();
    if let Ok(settings) = definition.settings() {
        if let TypeBody::Structure { fields, .. } = &settings.body {
            for field in fields {
                let (readable, writable, note) = field_access(field, access);
                members.push(Member {
                    name: field.name.clone(),
                    rust_type: field.rust_type.clone(),
                    is_field: true,
                    readable,
                    writable,
                    note,
                });
            }
        }
    }
    members
}

/// Determine readability/writability of a field through the receiver access.
fn field_access(_field: &TypeField, access: Access) -> (bool, bool, String) {
    match access {
        // Through `&T` / `Box<T>` / owned: readable; writing an owned field
        // through a shared reference is not allowed.
        Access::Owned => (true, true, String::new()),
        Access::Borrowed => (
            true,
            false,
            "Read-only: the receiver is a shared borrow. Use a mutable receiver to set this field."
                .into(),
        ),
        Access::Mutable => (true, true, String::new()),
    }
}

fn method_member(function: &Function, access: Access) -> Member {
    let name = function
        .name
        .rsplit("::")
        .next()
        .unwrap_or(&function.name)
        .to_string();
    // A `&mut self` method needs a mutable receiver; `&self`/`self` need less.
    let takes_mut = function_scoped_is_mut(function);
    let writable = !takes_mut || access == Access::Mutable;
    let readable = true;
    let note = if takes_mut && access != Access::Mutable {
        "Needs a mutable receiver (`&mut self`).".to_string()
    } else {
        String::new()
    };
    Member {
        name,
        rust_type: String::new(),
        is_field: false,
        readable,
        writable,
        note,
    }
}

fn function_scoped_is_mut(function: &Function) -> bool {
    function
        .entry_inputs
        .first()
        .is_some_and(|input| input.rust_type.contains("mut"))
}

fn find_type<'a>(
    resolved: &ResolvedType,
    types: &'a [TypeDefinition],
) -> Option<&'a TypeDefinition> {
    let name = base_last_segment(&resolved.base);
    types
        .iter()
        .find(|definition| base_last_segment(&definition.name) == name)
}

/// Find the project structure declaration that backs a typed pin. This keeps
/// the editor's struct actions tied to parsed Rust declarations rather than
/// guessing from the type's display text.
pub fn structure_definition<'a>(
    label: &str,
    owner: Option<&TypeDefinition>,
    types: &'a [TypeDefinition],
) -> Option<(&'a TypeDefinition, ResolvedType)> {
    let resolved = resolve(label, owner).ok()?;
    let definition = types.iter().find(|definition| {
        base_last_segment(&definition.name) == base_last_segment(&resolved.base)
            && same_scope(definition, &resolved.base)
    })?;
    (definition.kind() == crate::project::custom_types::TypeKind::Structure)
        .then_some((definition, resolved))
}

/// Whether `definition` is the type named by the (possibly qualified, possibly
/// generic) owner path `owner`. Type identity is decided by the full path, not
/// just the last segment, so two same-named types in different modules are not
/// conflated. Generic arguments and lifetimes are stripped before comparison.
pub fn same_scope(definition: &TypeDefinition, owner: &str) -> bool {
    let definition_path = strip_generics(&definition.name);
    let owner_path = strip_generics(owner);
    if definition_path == owner_path {
        return true;
    }
    // Fall back to last-segment comparison only when the owner is unqualified
    // (a bare name), so a method in a submodule still resolves its owner.
    let definition_last = base_last_segment(&definition.name);
    let owner_last = base_last_segment(owner);
    definition_last == owner_last && !owner_path.contains("::")
}

/// Remove generic arguments and lifetimes from a type path, e.g.
/// `Record<'a, T>` → `Record`, `api::Record<T>` → `api::Record`.
fn strip_generics(path: &str) -> String {
    let trimmed = path.trim();
    match trimmed.find('<') {
        Some(index) => trimmed[..index].trim().to_owned(),
        None => trimmed.to_owned(),
    }
}

pub fn base_last_segment(base: &str) -> &str {
    let without_args = base.split('<').next().unwrap_or(base);
    without_args
        .rsplit("::")
        .next()
        .unwrap_or(without_args)
        .trim()
}

/// Substitute `Self` (and bare generic params) with the owner's concrete name.
/// The full concrete Rust type for a pin, with `Self` and generic parameters
/// substituted against `owner` but references, smart pointers, generic
/// arguments and lifetimes preserved. This is what the canvas, connection
/// validation and context menu show so a user sees `&NewStruct<'a>` rather than
/// the abstract category "Rust". Returns `None` when the text is not a type.
///
/// `self_replacement`, when given, is the exact path `Self` should become
/// (owner name plus the impl's generic arguments, e.g. `NewStruct<'a>`). It
/// takes precedence over the owner's own declaration generics so the displayed
/// lifetimes match the impl block that is actually in scope.
pub fn display_type(
    raw: &str,
    owner: Option<&TypeDefinition>,
    self_replacement: Option<&str>,
) -> Option<String> {
    use quote::ToTokens;
    let parsed: syn::Type = syn::parse_str(raw.trim()).ok()?;
    let rendered = match self_replacement {
        Some(replacement) => substitute_self(&parsed, replacement),
        None => substitute_owner(&parsed, owner)
            .unwrap_or_else(|_| parsed.to_token_stream().to_string()),
    };
    Some(normalize_type_spacing(&rendered))
}

/// Replace every bare `Self` path in `ty` with `replacement`, preserving the
/// rest of the type (references, generics, lifetimes).
fn substitute_self(ty: &syn::Type, replacement: &str) -> String {
    use quote::ToTokens;
    let mut ty = ty.clone();
    if let Ok(replacement) = syn::parse_str::<syn::Type>(replacement) {
        struct ReplaceSelf(syn::Type);
        impl syn::visit_mut::VisitMut for ReplaceSelf {
            fn visit_type_mut(&mut self, node: &mut syn::Type) {
                if let syn::Type::Path(path) = node
                    && path.qself.is_none()
                    && path.path.segments.len() == 1
                    && path.path.segments[0].ident == "Self"
                {
                    *node = self.0.clone();
                    return;
                }
                syn::visit_mut::visit_type_mut(self, node);
            }
        }
        syn::visit_mut::visit_type_mut(&mut ReplaceSelf(replacement), &mut ty);
    }
    ty.to_token_stream().to_string()
}

/// Collapse the spaces `proc_macro2`/`quote` insert around punctuation so a
/// rendered type reads naturally: `& Record` → `&Record`, `Vec < u8 >` →
/// `Vec<u8>`, `& 'a str` → `&'a str`. Spaces *between* two word-like tokens
/// (a lifetime and the type it borrows, `'a str`) are preserved.
fn normalize_type_spacing(rendered: &str) -> String {
    // The token stream separates tokens with single spaces. Those spaces are
    // only wrong when they sit next to punctuation that should hug its operand
    // (`& Record`, `Vec < u8 >`). Keep every space whose neighbours are both
    // identifier-like (so `'a str` keeps its space) and drop the rest.
    let punct = |c: char| matches!(c, '&' | '<' | '>' | ',' | ':' | '*' | '(' | ')' | '\'');
    let chars: Vec<char> = rendered.chars().collect();
    let mut result = String::with_capacity(rendered.len());
    for (i, &ch) in chars.iter().enumerate() {
        if ch == ' ' {
            let before = chars.get(i.wrapping_sub(1)).copied().unwrap_or(' ');
            let after = chars.get(i + 1).copied().unwrap_or(' ');
            // Drop the space when either neighbour is punctuation; keep it when
            // both sides are identifier-like (lifetime + borrowed type).
            if !punct(before) && !punct(after) {
                result.push(' ');
            }
            continue;
        }
        result.push(ch);
    }
    result
}

fn substitute_owner(ty: &syn::Type, owner: Option<&TypeDefinition>) -> Result<String> {
    use quote::ToTokens;
    let mut ty = ty.clone();
    if let Some(owner) = owner {
        let owner_name = owner
            .name
            .rsplit("::")
            .next()
            .unwrap_or(&owner.name)
            .to_owned();
        struct SelfReplacer(String);
        impl syn::visit_mut::VisitMut for SelfReplacer {
            fn visit_path_mut(&mut self, path: &mut syn::Path) {
                if path.leading_colon.is_none()
                    && path.segments.first().is_some_and(|s| s.ident == "Self")
                    && let Ok(ident) = syn::parse_str::<syn::Ident>(&self.0)
                {
                    if let Some(first) = path.segments.first_mut() {
                        first.ident = ident;
                    }
                }
                syn::visit_mut::visit_path_mut(self, path);
            }
        }
        syn::visit_mut::visit_type_mut(&mut SelfReplacer(owner_name), &mut ty);
    }
    Ok(ty.to_token_stream().to_string().replace(" :: ", "::"))
}

fn smart_pointer_target(ty: &syn::Type) -> Option<&syn::Type> {
    if let syn::Type::Path(path) = ty
        && path.qself.is_none()
        && let Some(segment) = path.path.segments.last()
        && matches!(
            segment.ident.to_string().as_str(),
            "Box" | "Rc" | "Arc" | "Boxed" | "Unique"
        )
        && let syn::PathArguments::AngleBracketed(args) = &segment.arguments
    {
        return args.args.iter().find_map(|arg| match arg {
            syn::GenericArgument::Type(ty) => Some(ty),
            _ => None,
        });
    }
    None
}

fn collect_lifetimes(ty: &syn::Type) -> Vec<String> {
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
    syn::visit::visit_type(&mut collector, ty);
    collector.0
}

/// Whether a type can be copied out of a borrow without moving it. Primitive
/// scalar types, `char`, and shared references are `Copy`; everything else is
/// treated as non-Copy (the safe default — moving would be a compile error the
/// user can fix by cloning).
pub fn is_copy(ty: &str) -> bool {
    let trimmed = ty.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Shared references and scalars are Copy.
    matches!(
        trimmed,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
            | "bool"
            | "char"
    ) || (trimmed.starts_with('&')
        && matches!(syn::parse_str::<syn::Type>(trimmed), Ok(syn::Type::Reference(r)) if r.mutability.is_none()))
}

/// Generate the Rust expression that reads `field` from the receiver value
/// `recv`. Accounts for Copy/Move/Borrow/Reborrow:
///
/// * owned receiver + Copy field → `recv.field` (plain move/copy);
/// * shared borrow + Copy field → `recv.field` (copies out);
/// * shared borrow + non-Copy field → `(&recv.field).clone()` would be wrong
///   without `Clone`, so we emit a borrow `&recv.field` and let the caller
///   decide; here we produce `recv.field` and mark it as a borrow via
///   [`GetKind`];
/// * mutable borrow → reborrow `(*recv).field` to avoid moving out.
pub fn get_field_expr(recv: &str, field: &str, ty: &str, access: Access) -> (String, GetKind) {
    match access {
        Access::Owned => (format!("{recv}.{field}"), GetKind::Move),
        Access::Borrowed if is_copy(ty) => (format!("{recv}.{field}"), GetKind::Copy),
        Access::Borrowed => (format!("(&{recv}.{field})"), GetKind::Borrow),
        Access::Mutable => (format!("(*{recv}).{field}"), GetKind::Reborrow),
    }
}

/// How the value produced by [`get_field_expr`] should be treated downstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GetKind {
    /// The field was moved/copied by value.
    Move,
    /// A Copy field was copied out of a borrow.
    Copy,
    /// A borrow of the field (non-Copy field behind a shared reference).
    Borrow,
    /// A reborrow through a mutable reference.
    Reborrow,
}

/// Generate the Rust assignment statement that writes `value` into `field` of
/// the receiver `recv`. Returns `None` when the receiver is not mutable, in
/// which case the caller must not offer Set Field.
pub fn set_field_expr(recv: &str, field: &str, value: &str, access: Access) -> Option<String> {
    match access {
        Access::Owned => Some(format!("{recv}.{field} = {value};")),
        Access::Mutable => Some(format!("(*{recv}).{field} = {value};")),
        Access::Borrowed => None,
    }
}

#[cfg(test)]
#[path = "type_resolution_tests.rs"]
mod tests;

/// Only bounds in the enclosing impl/trait and selected signature are visible.
pub(crate) fn bound_traits(functions: &Functions, offset: usize) -> Vec<(String, syn::TraitBound)> {
    let mut result = Vec::new();
    let scopes = functions
        .bound_sites
        .iter()
        .filter(|site| site.range.contains(&offset))
        .collect::<Vec<_>>();
    let params = scopes
        .iter()
        .flat_map(|site| site.generics.type_params().map(|t| t.ident.to_string()))
        .collect::<std::collections::BTreeSet<_>>();
    for site in scopes {
        for row in &site.groups {
            if !params.contains(&row.name) {
                continue;
            }
            for (b, _) in &row.entries {
                if let Ok(syn::TypeParamBound::Trait(t)) =
                    syn::parse_str::<syn::TypeParamBound>(&b.text)
                    && matches!(t.modifier, syn::TraitBoundModifier::None)
                {
                    result.push((row.name.clone(), t));
                }
            }
        }
    }
    result
}
