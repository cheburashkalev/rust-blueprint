//! Visual classification only. Never infer a callee's borrow mode from a wire.
use super::Editor;
use crate::graph::{Kind, Node, Pin};
use std::collections::BTreeSet;
use syn::{FnArg, GenericParam, PathArguments, Type};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_editor) struct MutableBorrow {
    pub collection: bool,
}

fn outer(mut ty: &Type) -> &Type {
    loop {
        ty = match ty {
            Type::Group(group) => &group.elem,
            Type::Paren(paren) => &paren.elem,
            _ => return ty,
        };
    }
}

fn reference(ty: &Type) -> Option<MutableBorrow> {
    let Type::Reference(reference) = outer(ty) else { return None };
    reference.mutability?;
    let value = outer(&reference.elem);
    if matches!(value, Type::Infer(_)) {
        return None;
    }
    let collection = match value {
        Type::Array(_) | Type::Slice(_) => true,
        Type::Path(path) if path.qself.is_none() => path.path.segments.last().is_some_and(|s| {
            matches!(s.ident.to_string().as_str(), "Vec" | "VecDeque" | "HashMap" | "BTreeMap" | "HashSet" | "BTreeSet")
        }),
        _ => false,
    };
    Some(MutableBorrow { collection })
}

pub(super) fn receiver_borrow(raw: &str) -> Option<MutableBorrow> {
    match syn::parse_str::<FnArg>(raw) {
        Ok(FnArg::Receiver(receiver)) => reference(&receiver.ty),
        _ => direct_borrow(raw),
    }
}

pub(super) fn direct_borrow(raw: &str) -> Option<MutableBorrow> {
    // Most canvas pins are ordinary owned types.
    if !raw.trim_start().starts_with(['&', '(']) {
        return None;
    }
    reference(&syn::parse_str::<Type>(raw).ok()?)
}

pub(super) fn explicit_not_mutable(raw: &str) -> bool {
    if !raw.trim_start().starts_with(['&', '(', '*']) {
        return false;
    }
    match syn::parse_str::<Type>(raw).as_ref().ok().map(outer) {
        Some(Type::Reference(r)) => r.mutability.is_none(),
        Some(Type::Ptr(_)) => true,
        _ => false,
    }
}

pub(super) fn alias_borrow(
    editor: &Editor,
    node: &Node,
    pin: Pin,
    output: bool,
    raw: &str,
) -> Option<MutableBorrow> {
    let doc = editor.session.document.as_ref()?;
    // Avoid running declaration matching for ordinary pins on every frame.
    let parsed = syn::parse_str::<Type>(raw).ok()?;
    let Type::Path(path) = outer(&parsed) else { return None };
    let ident = &path.path.segments.last()?.ident;
    if !doc.functions.types.iter().any(|def| {
        def.alias().is_some() && def.name.rsplit("::").next().is_some_and(|last| ident == last)
    }) {
        return None;
    }
    let caller = doc.functions.items.get(editor.session.function)?;
    // Entry declarations and known local calls have a precise lookup scope.
    // For foreign/ambiguous declarations rely on the existing semantic facts.
    let function = if node.kind == Kind::Start && output {
        caller
    } else {
        let call = node.function.as_ref().filter(|f| !f.method)?;
        let mut matching = doc.functions.items.iter().filter(|candidate| {
            candidate.call_from(caller).is_some_and(|f| {
                f.path == call.path && f.returns == call.returns
                    && f.parameters.iter().map(|p| (&p.name,&p.rust_type))
                        .eq(call.parameters.iter().map(|p| (&p.name,&p.rust_type)))
            })
        });
        let function = matching.next()?;
        if matching.next().is_some() || node.pin_declared_type(pin.slot, output) != Some(raw) {
            return None;
        }
        function
    };
    let scope = function.module_path();
    let mut ty = &parsed;
    let type_names = |p: &GenericParam| match p { GenericParam::Type(p) => Some(p.ident.to_string()), _ => None };
    let mut generics = function.scoped_generics.iter().filter_map(type_names).collect::<BTreeSet<_>>();
    let mut visited = BTreeSet::new();
    for _ in 0..16 {
        if let Type::Reference(_) = outer(ty) {
            return reference(ty);
        }
        let Type::Path(path) = outer(ty) else { return None };
        if path.qself.is_some() || path.path.leading_colon.is_some() {
            return None;
        }
        let mut parts = path.path.segments.iter();
        let first = parts.next()?;
        let name = if path.path.segments.len() == 1 {
            if generics.contains(&first.ident.to_string()) {
                return None;
            }
            &first.ident
        } else if path.path.segments.len() == 2 && first.ident == "self"
            && matches!(first.arguments, PathArguments::None)
        {
            &parts.next()?.ident
        } else {
            return None;
        };
        if !visited.insert(name.to_string()) {
            return None;
        }
        let mut defs = doc.functions.types.iter()
            .filter(|def| def.scope == scope && def.name.rsplit("::").next().is_some_and(|last| name == last));
        let alias = defs.next()?.alias()?;
        if defs.next().is_some() || alias.attrs.iter().any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr")) {
            return None;
        }
        ty = &alias.ty;
        generics = alias.generics.params.iter().filter_map(type_names).collect();
    }
    None
}
