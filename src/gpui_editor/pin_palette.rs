//! Blueprint-inspired colors for exact Rust value types. This never changes a graph.
use syn::{GenericArgument, PathArguments, Type, TypePath};

pub(super) const BOOLEAN: u32 = 0xa32a44;
pub(super) const BYTE: u32 = 0x176a84;
pub(super) const INT: u32 = 0x22c99a;
pub(super) const INT64: u32 = 0x86b869;
pub(super) const FLOAT: u32 = 0xa5e644;
pub(super) const STRING: u32 = 0xe833b3;
pub(super) const CHAR: u32 = 0xba9bf4;
pub(super) const STR: u32 = 0xffa0c6;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Nominal {
    pub string: bool,
    pub vec: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Tone {
    pub rgb: u32,
    pub collection: bool,
}


impl Tone {
    /// The same hue as the pin, lightened only for legibility against the card.
    pub(super) fn label_rgb(self, highlighted: bool) -> u32 {
        match (self.rgb, highlighted) {
            (BOOLEAN, false) => 0xc27284,
            (BYTE, false) => 0x5692a5,
            (STRING, false) => 0xea43b9,
            (BOOLEAN, true) => 0xe4c1c9,
            (BYTE, true) => 0xb5cfd8,
            (INT, true) => 0x74ddbf,
            (INT64, true) => 0xb4d3a2,
            (STRING, true) => 0xf7b6e4,
            (CHAR, true) => 0xd4c1f8,
            (STR, true) => 0xffb5d3,
            _ => self.rgb,
        }
    }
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

fn primitive(name: &str) -> Option<u32> {
    Some(match name {
        "bool" => BOOLEAN,
        "u8" => BYTE,
        "i32" => INT,
        "i64" | "u64" => INT64,
        "f32" | "f64" => FLOAT,
        "char" => CHAR,
        "&str" => STR,
        _ => return None,
    })
}

fn standard(path: &TypePath, namespace: &str, name: &str, proven: bool) -> bool {
    if path.qself.is_some() {
        return false;
    }
    let mut parts = path.path.segments.iter();
    let Some(root) = parts.next() else { return false };
    if proven && root.ident == name && parts.len() == 0 && path.path.leading_colon.is_none() {
        return true;
    }
    let Some(module) = parts.next() else { return false };
    let Some(leaf) = parts.next() else { return false };
    (path.path.leading_colon.is_some() || proven)
        && (root.ident == "std" || root.ident == "alloc")
        && matches!(root.arguments, PathArguments::None)
        && module.ident == namespace
        && matches!(module.arguments, PathArguments::None)
        && leaf.ident == name
        && parts.len() == 0
}

fn scalar(ty: &Type, nominal: Nominal) -> Option<u32> {
    let ty = ungroup(ty);
    if let Type::Reference(r) = ty {
        let Type::Path(path) = ungroup(&r.elem) else { return None };
        if path.qself.is_some() {
            return None;
        }
        let name = path.path.get_ident()?;
        // Color a borrow of an exact primitive like its value, without
        // changing the displayed type or accepting borrowed named types.
        return if r.mutability.is_none() && name == "str" {
            Some(STR)
        } else {
            primitive(&name.to_string())
        };
    }
    let Type::Path(path) = ty else { return None };
    if path.qself.is_none()
        && let Some(ident) = path.path.get_ident()
        && let Some(rgb) = primitive(&ident.to_string())
    {
        return Some(rgb);
    }
    (standard(path, "string", "String", nominal.string)
        && path.path.segments.last().is_some_and(|p| matches!(p.arguments, PathArguments::None)))
    .then_some(STRING)
}

pub(super) fn tone(raw: &str, nominal: Nominal) -> Option<Tone> {
    let raw = raw.trim();
    if let Some(rgb) = primitive(raw) {
        return Some(Tone { rgb, collection: false });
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
            let GenericArgument::Type(first) = args.args.first()? else { return None };
            Some(first)
        }
        _ => None,
    };
    if let Some(element) = element {
        return Some(Tone { rgb: scalar(element, nominal)?, collection: true });
    }
    Some(Tone { rgb: scalar(&ty, nominal)?, collection: false })
}

pub(super) fn needs_definition(raw: &str) -> bool {
    (raw.contains("String") || raw.contains("Vec"))
        && tone(raw, Nominal::default()).is_none()
        && tone(raw, Nominal { string: true, vec: true }).is_some()
}

pub(super) fn definition(reply: &serde_json::Value) -> Nominal {
    let entries = match reply {
        serde_json::Value::Array(items) => items.as_slice(),
        serde_json::Value::Object(_) => std::slice::from_ref(reply),
        _ => return Nominal::default(),
    };
    let mut known = Nominal::default();
    for entry in entries {
        let Some(path) = super::empty_string::rust_library_path(entry) else {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_scalars_arrays_and_vecs_have_distinct_families() {
        let cases = [
            ("bool", BOOLEAN), ("u8", BYTE), ("i32", INT), ("i64", INT64), ("u64", INT64),
            ("f32", FLOAT), ("f64", FLOAT), ("::std::string::String", STRING),
            ("char", CHAR), ("&'static str", STR),
        ];
        for (ty, rgb) in cases {
            assert_eq!(tone(ty, Nominal::default()), Some(Tone { rgb, collection: false }));
            for wrapper in [format!("[{ty}; N]"), format!("::alloc::vec::Vec<{ty}, Global>")] {
                assert_eq!(tone(&wrapper, Nominal::default()), Some(Tone { rgb, collection: true }));
            }
        }
        assert_eq!(cases.map(|(_, color)| color).into_iter().collect::<std::collections::BTreeSet<_>>().len(), 8);
    }

    #[test]
    fn borrows_of_exact_primitives_share_the_value_tint() {
        for primitive in ["bool", "u8", "i32", "i64", "u64", "f32", "f64", "char"] {
            let nominal = Nominal::default();
            let expected = tone(primitive, nominal);
            assert!(expected.is_some(), "{primitive}");
            for spelling in [format!("&{primitive}"), format!("&mut {primitive}"),
                format!("&'a {primitive}"), format!("&'a mut ({primitive})")]
            {
                assert_eq!(tone(&spelling, nominal), expected, "{spelling}");
                assert_eq!(tone(&format!("[{spelling}; 2]"), nominal),
                    expected.map(|tone| Tone { collection: true, ..tone }), "{spelling}");
            }
        }
        let proven = Nominal { string: true, vec: true };
        for unsupported in ["&strange::i64", "&crate::Counter", "&T", "&_", "&String",
            "&Vec<i64>", "&[i64]", "&Option<i64>", "&mut str"]
        {
            assert_eq!(tone(unsupported, proven), None, "{unsupported}");
        }
        assert_eq!(tone("&'a str", proven), Some(Tone { rgb: STR, collection: false }));
    }

    #[test]
    fn no_guess_for_wrappers_namesakes_or_ambiguous_short_names() {
        let known = Nominal { string: true, vec: true };
        for ty in ["Option<i64>", "Box<bool>", "&mut str", "str", "&usize", "usize",
            "i16", "_", "T", "Color", "my::String", "my::Vec<i64>", "::other::String",
            "[Vec<i64>; 2]", "Result<String, Error>", "&[bool]", "String<Vec<u8>>"]
        {
            assert_eq!(tone(ty, known), None, "{ty}");
        }
        for raw in ["String", "Vec<String>", "Vec<i64>", "[String; 3]"] {
            assert!(needs_definition(raw), "{raw}");
            assert_eq!(tone(raw, Nominal::default()), None, "{raw}");
            assert!(tone(raw, known).is_some(), "{raw}");
        }
    }
}

