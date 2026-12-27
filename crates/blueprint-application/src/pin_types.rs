use syn::{GenericArgument, PathArguments, Type, TypePath};
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Nominal {
    pub string: bool,
    pub vec: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scalar {
    Bool,
    Integer,
    Float,
    OwnedString,
    Char,
    Str,
}
pub struct PinType {
    pub scalar: Scalar,
    pub collection: bool,
}
fn ungroup(mut ty: &Type) -> &Type {
    loop {
        ty = match ty {
            Type::Paren(p) => &p.elem,
            Type::Group(p) => &p.elem,
            _ => return ty,
        };
    }
}

/// Exact Rust primitive spellings supported by the shared integer palette.
pub const INTEGER_PRIMITIVES: [&str; 12] = [
    "i8", "i16", "i32", "i64", "i128", "isize",
    "u8", "u16", "u32", "u64", "u128", "usize",
];

fn primitive(name: &str) -> Option<Scalar> {
    Some(match name {
        "bool" => Scalar::Bool,
        name if INTEGER_PRIMITIVES.contains(&name) => Scalar::Integer,
        "f32" | "f64" => Scalar::Float,
        "char" => Scalar::Char,
        "&str" => Scalar::Str,
        _ => return None,
    })
}

fn standard(path: &TypePath, namespace: &str, name: &str, proven: bool) -> bool {
    if path.qself.is_some() {
        return false;
    }
    let mut parts = path.path.segments.iter();
    let Some(root) = parts.next() else {
        return false;
    };
    if proven && root.ident == name && parts.len() == 0 && path.path.leading_colon.is_none() {
        return true;
    }
    let Some(module) = parts.next() else {
        return false;
    };
    let Some(leaf) = parts.next() else {
        return false;
    };
    (path.path.leading_colon.is_some() || proven)
        && (root.ident == "std" || root.ident == "alloc")
        && matches!(root.arguments, PathArguments::None)
        && module.ident == namespace
        && matches!(module.arguments, PathArguments::None)
        && leaf.ident == name
        && parts.len() == 0
}

fn scalar(ty: &Type, nominal: Nominal) -> Option<Scalar> {
    let ty = ungroup(ty);
    if let Type::Reference(r) = ty {
        let Type::Path(path) = ungroup(&r.elem) else {
            return None;
        };
        if path.qself.is_some() {
            return None;
        }
        let name = path.path.get_ident()?;
        // Color a borrow of an exact primitive like its value, without
        // changing the displayed type or accepting borrowed named types.
        return if r.mutability.is_none() && name == "str" {
            Some(Scalar::Str)
        } else {
            primitive(&name.to_string())
        };
    }
    let Type::Path(path) = ty else { return None };
    if path.qself.is_none()
        && let Some(ident) = path.path.get_ident()
        && let Some(scalar) = primitive(&ident.to_string())
    {
        return Some(scalar);
    }
    (standard(path, "string", "String", nominal.string)
        && path
            .path
            .segments
            .last()
            .is_some_and(|p| matches!(p.arguments, PathArguments::None)))
    .then_some(Scalar::OwnedString)
}

pub fn classify(raw: &str, nominal: Nominal) -> Option<PinType> {
    let raw = raw.trim();
    if let Some(scalar) = primitive(raw) {
        return Some(PinType {
            scalar,
            collection: false,
        });
    }
    // Skip parsing the overwhelming majority of unrelated user types.
    if !raw.starts_with(['[', '&', '(']) && !raw.contains("String") && !raw.contains("Vec") {
        return None;
    }
    let ty: Type = syn::parse_str(raw).ok()?;
    let element = match ungroup(&ty) {
        Type::Array(array) => Some(&*array.elem),
        Type::Path(p) if standard(p, "vec", "Vec", nominal.vec) => {
            let PathArguments::AngleBracketed(args) = &p.path.segments.last()?.arguments else {
                return None;
            };
            let GenericArgument::Type(first) = args.args.first()? else {
                return None;
            };
            Some(first)
        }
        _ => None,
    };
    if let Some(element) = element {
        return Some(PinType {
            scalar: scalar(element, nominal)?,
            collection: true,
        });
    }
    Some(PinType {
        scalar: scalar(&ty, nominal)?,
        collection: false,
    })
}

pub fn needs_definition(raw: &str) -> bool {
    (raw.contains("String") || raw.contains("Vec"))
        && classify(raw, Nominal::default()).is_none()
        && classify(
            raw,
            Nominal {
                string: true,
                vec: true,
            },
        )
        .is_some()
}

pub fn definition(snapshot: &crate::analyzer::Snapshot, reply: &serde_json::Value) -> Nominal {
    let entries = match reply {
        serde_json::Value::Array(items) => items.as_slice(),
        serde_json::Value::Object(_) => std::slice::from_ref(reply),
        _ => return Nominal::default(),
    };
    let mut known = Nominal::default();
    for entry in entries {
        let Some(path) = super::empty_string::rust_library_path(snapshot, entry) else {
            return Nominal::default();
        };
        let path = path.to_string_lossy().replace('\\', "/");
        match path.as_str() {
            "alloc/src/string.rs" => known.string = true,
            "alloc/src/vec/mod.rs" => known.vec = true,
            // Local rust-analyzer can report Vec's allocator as an additional target.
            "alloc/src/alloc.rs" | "core/src/alloc/mod.rs" => {}
            _ => return Nominal::default(),
        }
    }
    known
}
