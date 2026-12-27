//! Blueprint-inspired colors for exact Rust value types. This never changes a graph.
pub(super) use blueprint_application::pin_types::{Nominal, needs_definition};
use blueprint_application::pin_types::{classify,Scalar};

pub(super) const BOOLEAN: u32 = 0xa32a44;
pub(super) const BYTE: u32 = 0x176a84;
pub(super) const INT: u32 = 0x22c99a;
pub(super) const INT64: u32 = 0x86b869;
pub(super) const FLOAT: u32 = 0xa5e644;
pub(super) const STRING: u32 = 0xe833b3;
pub(super) const CHAR: u32 = 0xba9bf4;
pub(super) const STR: u32 = 0xffa0c6;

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

pub(super) fn tone(raw: &str, nominal: Nominal) -> Option<Tone> {
    let ty = classify(raw, nominal)?;
    let rgb = match ty.scalar {
        Scalar::Bool => BOOLEAN,
        Scalar::U8 => BYTE,
        Scalar::I32 => INT,
        Scalar::Integer64 => INT64,
        Scalar::Float => FLOAT,
        Scalar::OwnedString => STRING,
        Scalar::Char => CHAR,
        Scalar::Str => STR,
    };
    Some(Tone { rgb, collection: ty.collection })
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

