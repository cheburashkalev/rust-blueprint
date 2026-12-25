use syn::{GenericArgument, Path, PathArguments, Type};

pub(super) fn compatible(source: &Type, target: &Type, receiver: bool) -> bool {
    match (source, target) {
        (Type::Group(group), target) => compatible(&group.elem, target, receiver),
        (source, Type::Group(group)) => compatible(source, &group.elem, receiver),
        (Type::Paren(paren), target) => compatible(&paren.elem, target, receiver),
        (source, Type::Paren(paren)) => compatible(source, &paren.elem, receiver),
        (Type::Path(source), Type::Path(target))
            if source.qself.is_none() && target.qself.is_none() =>
        {
            paths_match(&source.path, &target.path, receiver)
        }
        (Type::Reference(source), Type::Reference(target)) => {
            (target.mutability.is_none() || source.mutability.is_some())
                && compatible(&source.elem, &target.elem, false)
        }
        (Type::Tuple(source), Type::Tuple(target)) => {
            source.elems.len() == target.elems.len()
                && source
                    .elems
                    .iter()
                    .zip(&target.elems)
                    .all(|(source, target)| compatible(source, target, false))
        }
        (Type::Array(source), Type::Array(target)) => {
            let same_length = match (&source.len, &target.len) {
                (syn::Expr::Lit(source), syn::Expr::Lit(target)) => {
                    match (&source.lit, &target.lit) {
                        (syn::Lit::Int(source), syn::Lit::Int(target)) => {
                            source.base10_digits() == target.base10_digits()
                        }
                        _ => true,
                    }
                }
                _ => true,
            };
            same_length && compatible(&source.elem, &target.elem, false)
        }
        (Type::Path(source), Type::Slice(target)) if receiver && source.qself.is_none() => {
            vec_element(&source.path).is_some_and(|elem| compatible(elem, &target.elem, false))
        }
        (Type::Array(source), Type::Slice(target)) => compatible(&source.elem, &target.elem, false),
        (Type::Slice(source), Type::Slice(target)) => compatible(&source.elem, &target.elem, false),
        (source, target) => !is_concrete(source) || !is_concrete(target),
    }
}

fn is_concrete(ty: &Type) -> bool {
    match ty {
        Type::Path(path) => path.qself.is_none() && !is_generic(&path.path),
        Type::Reference(_) | Type::Array(_) | Type::Slice(_) | Type::Tuple(_) => true,
        _ => false,
    }
}

fn is_generic(path: &Path) -> bool {
    path.get_ident().is_some_and(|ident| {
        let name = ident.to_string();
        let mut chars = name.chars();
        name == "Self" || (chars.next().is_some_and(char::is_uppercase) && chars.next().is_none())
    })
}

fn paths_match(source: &Path, target: &Path, receiver: bool) -> bool {
    if is_generic(source) || is_generic(target) {
        return true;
    }
    let (Some(source_name), Some(target_name)) = (source.segments.last(), target.segments.last())
    else {
        return true;
    };
    if receiver && source_name.ident == "String" && target_name.ident == "str" {
        return true;
    }
    if source_name.ident != target_name.ident {
        return false;
    }
    if source.segments.len() > 1
        && target.segments.len() > 1
        && !source
            .segments
            .iter()
            .map(|segment| &segment.ident)
            .eq(target.segments.iter().map(|segment| &segment.ident))
    {
        return false;
    }
    let (PathArguments::AngleBracketed(source), PathArguments::AngleBracketed(target)) =
        (&source_name.arguments, &target_name.arguments)
    else {
        return true;
    };

    source
        .args
        .iter()
        .filter_map(type_argument)
        .zip(target.args.iter().filter_map(type_argument))
        .all(|(source, target)| compatible(source, target, false))
}

pub(super) fn is_vec_owner(name: &str) -> bool {
    matches!(name.trim_start_matches("::"), "Vec" | "std::vec::Vec" | "alloc::vec::Vec")
}

fn vec_element(path: &Path) -> Option<&Type> {
    let name = path.segments.iter().map(|s| s.ident.to_string()).collect::<Vec<_>>().join("::");
    if !is_vec_owner(&name) {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &path.segments.last()?.arguments else {
        return None;
    };
    args.args.iter().next().and_then(type_argument)
}

fn type_argument(argument: &GenericArgument) -> Option<&Type> {
    match argument {
        GenericArgument::Type(ty) => Some(ty),
        _ => None,
    }
}
