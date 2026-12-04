use quote::ToTokens;
use serde::{Deserialize, Serialize};
use syn::{Attribute, Expr, Item, Lit, Meta};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Documentation {
    pub signature: String,
    pub summary: String,
    pub url: Option<String>,
}

pub(super) fn doc_comments(attrs: &[Attribute]) -> String {
    let lines = attrs
        .iter()
        .filter_map(|attr| {
            let Meta::NameValue(meta) = &attr.meta else {
                return None;
            };
            if !meta.path.is_ident("doc") {
                return None;
            }
            let Expr::Lit(expr) = &meta.value else {
                return None;
            };
            let Lit::Str(text) = &expr.lit else {
                return None;
            };
            Some(text.value())
        })
        .collect::<Vec<_>>()
        .join("\n");
    lines
        .lines()
        .map(str::trim)
        .skip_while(|line| line.is_empty())
        .take_while(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn type_item(item: &Item) -> Option<(String, Documentation)> {
    let (keyword, ident, generics, attrs) = match item {
        Item::Struct(data) => ("struct", &data.ident, &data.generics, &data.attrs),
        Item::Enum(data) => ("enum", &data.ident, &data.generics, &data.attrs),
        Item::Type(data) => ("type", &data.ident, &data.generics, &data.attrs),
        Item::Trait(data) => ("trait", &data.ident, &data.generics, &data.attrs),
        _ => return None,
    };
    Some((
        ident.to_string(),
        Documentation {
            signature: format!("{keyword} {ident}{}", generics.to_token_stream()),
            summary: doc_comments(attrs),
            url: None,
        },
    ))
}

pub fn type_path(ty: &str) -> Option<String> {
    let ty = syn::parse_str::<syn::Type>(ty).ok()?;
    fn name(ty: &syn::Type) -> Option<String> {
        match ty {
            syn::Type::Path(path) if path.qself.is_none() => Some(
                path.path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>()
                    .join("::"),
            ),
            syn::Type::Reference(reference) => name(&reference.elem),
            syn::Type::Slice(_) => Some("slice".into()),
            syn::Type::Array(_) => Some("array".into()),
            syn::Type::Tuple(tuple) if tuple.elems.is_empty() => Some("unit".into()),
            syn::Type::Tuple(_) => Some("tuple".into()),
            _ => None,
        }
    }
    name(&ty)
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};

    #[test]
    fn import_retains_summaries_for_functions_and_types() -> Result<()> {
        let module = crate::rust_nodes::import(
            "sizes.rs".into(),
            r"
            /// A count of bytes.
            pub struct Bytes(u64);

            /// Returns the byte count.
            ///
            /// This paragraph is beyond the summary.
            fn count(value: Bytes) -> u64 { value.0 }
        ",
            0,
        )?;
        let function = module.functions.first().context("Missing function")?;
        assert_eq!(function.docs.summary, "Returns the byte count.");
        let docs = module
            .types
            .get("Bytes")
            .context("Missing type documentation")?;
        assert_eq!(docs.summary, "A count of bytes.");
        Ok(())
    }
}
