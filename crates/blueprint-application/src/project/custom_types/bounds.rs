//! Map generic constraints to editable source spans. Only the selected
//! bound changes. syn validates the resulting declaration before it is saved.
use super::parameter_name;
use anyhow::{Context as _, Result, ensure};
use quote::ToTokens;
use syn::punctuated::Punctuated;

/// One editable bound attached to a single generic parameter.
///
/// The display text is the source form of the bound without the parameter
/// prefix (`Clone`, `Into<String>`, `'a`, `?Sized`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bound {
    /// Source form of the bound, e.g. `Clone`, `Iterator<Item = String>`,
    /// `'a`, `?Sized`, `for<'a> Fn(&'a str)`.
    pub text: String,
    /// `true` when the bound constrains the parameter to a lifetime
    /// (`T: 'a`, `'a: 'b`), `false` for trait bounds including `?Sized` sugar.
    pub lifetime: bool,
}

impl Bound {
    /// Parse a single bound from its source form. Accepts any valid
    /// `syn::TypeParamBound`; `?`-prefixed sugar parses as a modifier on the
    /// trait bound, so it round-trips through `to_token_stream` unchanged.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        ensure!(!text.is_empty(), "Enter a bound such as Clone or 'a");
        let parsed: syn::TypeParamBound =
            syn::parse_str(text).with_context(|| format!("Invalid bound: {text}"))?;
        Ok(Self {
            text: parsed.to_token_stream().to_string(),
            lifetime: matches!(parsed, syn::TypeParamBound::Lifetime(_)),
        })
    }
}

fn to_bound(bound: &syn::TypeParamBound) -> Bound {
    Bound {
        text: bound.to_token_stream().to_string(),
        lifetime: matches!(bound, syn::TypeParamBound::Lifetime(_)),
    }
}

use std::ops::Range;
use syn::spanned::Spanned;

#[derive(Clone)]
pub struct BoundGroup {
    pub name: String,
    pub predicate: bool,
    pub lifetime: bool,
    pub entries: Vec<(Bound, Range<usize>)>,
    pub insert: usize,
    colon: Option<usize>,
    remove_predicate: Option<Range<usize>>,
    pub where_start: Option<(usize, bool)>,
    other_bounds: Vec<Bound>,
}

pub fn groups(g: &syn::Generics, offset: usize) -> Vec<BoundGroup> {
    let mut result = Vec::new();
    let range = |span: proc_macro2::Span| {
        let r = span.byte_range();
        r.start + offset..r.end + offset
    };
    let types = |p: &Punctuated<syn::TypeParamBound, syn::Token![+]>| {
        p.iter().map(|b| (to_bound(b), range(b.span()))).collect()
    };
    let lives = |p: &Punctuated<syn::Lifetime, syn::Token![+]>| {
        p.iter()
            .map(|b| {
                (
                    Bound {
                        text: b.to_string(),
                        lifetime: true,
                    },
                    range(b.span()),
                )
            })
            .collect()
    };
    for p in &g.params {
        let (insert, colon, entries) = match p {
            syn::GenericParam::Type(t) => {
                (range(t.ident.span()).end, t.colon_token, types(&t.bounds))
            }
            syn::GenericParam::Lifetime(l) => (
                range(l.lifetime.span()).end,
                l.colon_token,
                lives(&l.bounds),
            ),
            _ => continue,
        };
        result.push(BoundGroup {
            name: parameter_name(p),
            predicate: false,
            lifetime: matches!(p, syn::GenericParam::Lifetime(_)),
            entries,
            insert,
            colon: colon.map(|c| range(c.span).start),
            remove_predicate: None,
            where_start: None,
            other_bounds: vec![],
        });
    }
    if let Some(w) = &g.where_clause {
        for (i, p) in w.predicates.iter().enumerate() {
            let (name, entries, lifetime, colon) = match p {
                syn::WherePredicate::Type(t) => {
                    let ty = &t.bounded_ty;
                    let binder = &t.lifetimes;
                    (
                        quote::quote!(#binder #ty).to_string(),
                        types(&t.bounds),
                        false,
                        t.colon_token,
                    )
                }
                syn::WherePredicate::Lifetime(l) => (
                    l.lifetime.to_string(),
                    lives(&l.bounds),
                    true,
                    l.colon_token,
                ),
                _ => continue,
            };
            let mut remove = range(p.span());
            if w.predicates.len() == 1 {
                remove = range(w.span());
            } else if let Some(comma) = w
                .predicates
                .pairs()
                .nth(i)
                .and_then(|pair| pair.punct().copied())
            {
                remove.end = range(comma.span).end;
            }
            result.push(BoundGroup {
                name,
                predicate: true,
                lifetime,
                entries,
                insert: range(colon.span).end,
                colon: None,
                remove_predicate: Some(remove),
                where_start: None,
                other_bounds: vec![],
            });
        }
    }
    for i in 0..result.len() {
        result[i].other_bounds = result
            .iter()
            .enumerate()
            .filter(|(j, r)| *j != i && r.name == result[i].name)
            .flat_map(|(_, r)| r.entries.iter().map(|(b, _)| b.clone()))
            .collect();
    }
    result
}

impl BoundGroup {
    pub fn edit(
        &self,
        source: &mut String,
        index: Option<usize>,
        value: Option<&str>,
    ) -> Result<()> {
        let parsed = value.map(Bound::parse).transpose()?;
        if let Some(bound) = &parsed {
            ensure!(
                !self.lifetime || bound.lifetime,
                "A lifetime only accepts another lifetime"
            );
            ensure!(
                !self.other_bounds.contains(bound),
                "Duplicate bound on {}",
                self.name
            );
            ensure!(
                !self
                    .entries
                    .iter()
                    .enumerate()
                    .any(|(i, (b, _))| Some(i) != index && b == bound),
                "Duplicate bound on {}",
                self.name
            );
        }
        let (range, text) = match (index, value) {
            (Some(i), value) => {
                let (_, r) = self.entries.get(i).context("Bound no longer exists")?;
                if let Some(v) = value {
                    (r.clone(), v.trim().to_owned())
                } else {
                    let remove = if self.entries.len() == 1 {
                        self.remove_predicate
                            .clone()
                            .unwrap_or(self.colon.unwrap_or(r.start)..r.end)
                    } else if let Some((_, next)) = self.entries.get(i + 1) {
                        r.start..next.start
                    } else {
                        self.entries[i - 1].1.end..r.end
                    };
                    (remove, String::new())
                }
            }
            (None, Some(v)) => {
                if let Some((at, exists)) = self.where_start {
                    let predicate: syn::WherePredicate =
                        syn::parse_str(&format!("{}: {v}", self.name))?;
                    (
                        at..at,
                        format!(
                            "{} {} ",
                            if exists { "," } else { " where" },
                            predicate.to_token_stream()
                        ),
                    )
                } else if let Some((_, last)) = self.entries.last() {
                    (last.end..last.end, format!(" + {}", v.trim()))
                } else {
                    let at = self.insert;
                    (
                        at..at,
                        format!(
                            "{} {}",
                            if self.colon.is_some() || self.predicate {
                                ""
                            } else {
                                ":"
                            },
                            v.trim()
                        ),
                    )
                }
            }
            _ => anyhow::bail!("Choose a bound"),
        };
        ensure!(source.get(range.clone()).is_some(), "Declaration changed");
        let mut updated = source.clone();
        updated.replace_range(range, &text);
        syn::parse_file(&updated)?;
        *source = updated;
        Ok(())
    }
}

// Names exported by the Rust 2024 prelude remain available without rust-docs.
pub const PRELUDE: &[&str] = &[
    "Copy",
    "Send",
    "Sized",
    "Sync",
    "Unpin",
    "Drop",
    "Fn",
    "FnMut",
    "FnOnce",
    "AsyncFn",
    "AsyncFnMut",
    "AsyncFnOnce",
    "ToOwned",
    "Clone",
    "PartialEq",
    "PartialOrd",
    "Eq",
    "Ord",
    "AsRef",
    "AsMut",
    "Into",
    "From",
    "Default",
    "Iterator",
    "Extend",
    "IntoIterator",
    "DoubleEndedIterator",
    "ExactSizeIterator",
    "ToString",
    "FromIterator",
    "TryFrom",
    "TryInto",
    "Future",
    "IntoFuture",
];

pub fn imports(items: &[syn::Item]) -> std::collections::BTreeMap<String, String> {
    use syn::UseTree;
    fn add(tree: &UseTree, prefix: &str, out: &mut std::collections::BTreeMap<String, String>) {
        match tree {
            UseTree::Path(p) => add(&p.tree, &format!("{prefix}{}::", p.ident), out),
            UseTree::Group(g) => {
                for tree in &g.items {
                    add(tree, prefix, out)
                }
            }
            UseTree::Name(n) => {
                out.insert(n.ident.to_string(), format!("{prefix}{}", n.ident));
            }
            UseTree::Rename(n) => {
                out.insert(n.rename.to_string(), format!("{prefix}{}", n.ident));
            }
            _ => {}
        }
    }
    let mut out = std::collections::BTreeMap::new();
    for item in items {
        if let syn::Item::Use(u) = item {
            add(&u.tree, "", &mut out)
        }
    }
    out
}

#[derive(Clone)]
pub struct ArgumentField {
    pub label: String,
    pub current: String,
    argument: Option<usize>,
    associated: Option<syn::Ident>,
}

pub fn argument_fields(
    bound: &syn::TraitBound,
    definition: Option<&syn::ItemTrait>,
) -> Vec<ArgumentField> {
    let Some(segment) = bound.path.segments.last() else {
        return Vec::new();
    };
    let args = match &segment.arguments {
        syn::PathArguments::None => None,
        syn::PathArguments::AngleBracketed(a) => Some(&a.args),
        _ => return vec![],
    };
    let mut fields = vec![];
    let params = definition
        .into_iter()
        .flat_map(|d| d.generics.type_params())
        .collect::<Vec<_>>();
    let mut position = 0;
    for (i, arg) in args.into_iter().flatten().enumerate() {
        match arg {
            syn::GenericArgument::Type(t) => {
                let label = params
                    .get(position)
                    .map_or_else(|| format!("Type {}", position + 1), |p| p.ident.to_string());
                fields.push(ArgumentField {
                    label,
                    current: t.to_token_stream().to_string(),
                    argument: Some(i),
                    associated: None,
                });
                position += 1;
            }
            syn::GenericArgument::AssocType(a) => fields.push(ArgumentField {
                label: a.ident.to_string(),
                current: a.ty.to_token_stream().to_string(),
                argument: Some(i),
                associated: Some(a.ident.clone()),
            }),
            _ => {}
        }
    }
    if let Some(p) = params.get(position) {
        fields.push(ArgumentField {
            label: p.ident.to_string(),
            current: String::new(),
            argument: None,
            associated: None,
        });
    }
    if let Some(definition) = definition {
        for item in &definition.items {
            if let syn::TraitItem::Type(t) = item
                && t.generics.params.is_empty()
                && !fields
                    .iter()
                    .any(|field| field.associated.as_ref() == Some(&t.ident))
            {
                fields.push(ArgumentField {
                    label: t.ident.to_string(),
                    current: String::new(),
                    argument: None,
                    associated: Some(t.ident.clone()),
                });
            }
        }
    }
    fields
}

impl ArgumentField {
    pub fn apply(&self, mut bound: syn::TraitBound, value: &str) -> Result<String> {
        let ty = syn::parse_str::<syn::Type>(value)?;
        let segment = bound.path.segments.last_mut().context("Missing trait")?;
        if matches!(segment.arguments, syn::PathArguments::None) {
            segment.arguments =
                syn::PathArguments::AngleBracketed(syn::AngleBracketedGenericArguments {
                    colon2_token: None,
                    lt_token: Default::default(),
                    args: Default::default(),
                    gt_token: Default::default(),
                });
        }
        let syn::PathArguments::AngleBracketed(args) = &mut segment.arguments else {
            anyhow::bail!("Expected trait arguments")
        };
        if let Some(i) = self.argument {
            match &mut args.args[i] {
                syn::GenericArgument::Type(t) => *t = ty,
                syn::GenericArgument::AssocType(a) => a.ty = ty,
                _ => anyhow::bail!("Argument changed"),
            }
        } else if let Some(name) = &self.associated {
            args.args.push(syn::parse_quote!(#name = #ty));
        } else {
            let before = args
                .args
                .iter()
                .position(|a| {
                    matches!(
                        a,
                        syn::GenericArgument::AssocType(_) | syn::GenericArgument::Constraint(_)
                    )
                })
                .unwrap_or(args.args.len());
            args.args.insert(before, syn::GenericArgument::Type(ty));
        }
        Ok(bound.to_token_stream().to_string())
    }
}

pub struct Site {
    pub range: Range<usize>,
    pub label: String,
    pub groups: Vec<BoundGroup>,
    pub generics: syn::Generics,
    pub owner: Option<String>,
}

pub fn sites(file: &syn::File, offset: usize) -> Vec<Site> {
    use syn::visit::Visit;
    struct Collector {
        offset: usize,
        sites: Vec<Site>,
    }
    impl Collector {
        fn add(
            &mut self,
            span: proc_macro2::Span,
            label: String,
            g: &syn::Generics,
            end: usize,
            owner: Option<String>,
        ) {
            if g.params.is_empty() && g.where_clause.is_none() {
                return;
            }
            let range = span.byte_range();
            let mut rows = groups(g, self.offset);
            let position = g
                .where_clause
                .as_ref()
                .and_then(|w| w.predicates.last())
                .map(|p| (self.offset + p.span().byte_range().end, true))
                .unwrap_or((self.offset + end, false));
            for i in 0..rows.len() {
                if !rows[i].predicate
                    && !rows
                        .iter()
                        .any(|row| row.predicate && row.name == rows[i].name)
                {
                    let mut extra = rows[i].clone();
                    extra.where_start = Some(position);
                    extra
                        .other_bounds
                        .extend(extra.entries.drain(..).map(|(b, _)| b));
                    extra.predicate = true;
                    rows.push(extra);
                }
            }
            self.sites.push(Site {
                range: range.start + self.offset..range.end + self.offset,
                groups: rows,
                label,
                generics: g.clone(),
                owner,
            });
        }
        fn signature(&mut self, s: &syn::Signature) {
            let span = s.span();
            self.add(
                span,
                format!("fn {}", s.ident),
                &s.generics,
                span.byte_range().end,
                None,
            );
        }
    }
    impl<'ast> Visit<'ast> for Collector {
        fn visit_signature(&mut self, s: &'ast syn::Signature) {
            self.signature(s)
        }
        fn visit_item_struct(&mut self, t: &'ast syn::ItemStruct) {
            let end = match &t.fields {
                syn::Fields::Named(f) => f.brace_token.span.open().byte_range().start,
                _ => t.semi_token.map_or_else(|| t.span().byte_range().end, |semi|semi.span.byte_range().start),
            };
            self.add(t.span(), t.ident.to_string(), &t.generics, end, None)
        }
        fn visit_item_enum(&mut self, t: &'ast syn::ItemEnum) {
            self.add(
                t.span(),
                t.ident.to_string(),
                &t.generics,
                t.brace_token.span.open().byte_range().start,
                None,
            )
        }
        fn visit_item_type(&mut self, t: &'ast syn::ItemType) {
            self.add(
                t.span(),
                t.ident.to_string(),
                &t.generics,
                t.eq_token.span.byte_range().start,
                None,
            )
        }
        fn visit_item_trait(&mut self, t: &'ast syn::ItemTrait) {
            self.add(
                t.span(),
                format!("trait {}", t.ident),
                &t.generics,
                t.brace_token.span.open().byte_range().start,
                None,
            );
            syn::visit::visit_item_trait(self, t);
        }
        fn visit_item_impl(&mut self, t: &'ast syn::ItemImpl) {
            let ty = &t.self_ty;
            let owner = if let syn::Type::Path(p) = ty.as_ref() {
                p.path.segments.last().map(|s| s.ident.to_string())
            } else {
                None
            };
            self.add(
                t.span(),
                format!("impl {}", ty.to_token_stream()),
                &t.generics,
                t.brace_token.span.open().byte_range().start,
                owner,
            );
            syn::visit::visit_item_impl(self, t);
        }
    }
    let mut c = Collector {
        offset,
        sites: vec![],
    };
    c.visit_file(file);
    c.sites
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compact(text: &str) -> String {
        text.split_whitespace().collect()
    }

    fn edit(params: &str, index: Option<usize>, value: Option<&str>) -> Result<String> {
        let mut file = format!("struct Test<{params}>;");
        let parsed = syn::parse_str::<syn::ItemStruct>(&file)?;
        groups(&parsed.generics, 0)[0].edit(&mut file, index, value)?;
        Ok(file["struct Test<".len()..file.len() - 2].to_owned())
    }

    #[test]
    fn parses_and_round_trips_structural_bounds() -> Result<()> {
        for text in [
            "Clone",
            "'a",
            "'static",
            "?Sized",
            "Iterator<Item = String>",
            "Into<String>",
            "AsRef<str>",
            "for<'a> Fn(&'a str)",
            "std::fmt::Debug",
        ] {
            let added = edit("T", None, Some(text))?;
            assert_eq!(added, format!("T: {text}"));
            assert_eq!(edit(&added, Some(0), None)?, "T");
        }
        Ok(())
    }

    #[test]
    fn add_remove_preserves_other_bounds_and_order() -> Result<()> {
        let added = edit("T: Default, U = usize", None, Some("Clone"))?;
        assert_eq!(added, "T: Default + Clone, U = usize");
        assert_eq!(edit(&added, Some(0), None)?, "T: Clone, U = usize");
        Ok(())
    }

    #[test]
    fn rejects_duplicate_bounds() -> Result<()> {
        assert!(edit("T: Clone", None, Some("Clone")).is_err());
        assert!(edit("T: Clone + Send", Some(1), Some("Clone")).is_err());
        let mut s = "struct S<T: Clone> where T: Send;".to_owned();
        let item = syn::parse_str::<syn::ItemStruct>(&s)?;
        assert!(
            groups(&item.generics, 0)[0]
                .edit(&mut s, None, Some("Send"))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn lifetime_parameters_accept_only_lifetimes() -> Result<()> {
        assert_eq!(edit("'a, 'b", None, Some("'b"))?, "'a: 'b, 'b");
        assert!(edit("'a", None, Some("Sync")).is_err());
        Ok(())
    }

    #[test]
    fn invalid_bound_text_is_rejected() {
        for value in ["Clone +", "", "not a trait !!"] {
            assert!(Bound::parse(value).is_err());
        }
    }

    #[test]
    fn replace_keeps_position_and_others() -> Result<()> {
        assert_eq!(
            edit("T: Clone + Send", Some(1), Some("Sync"))?,
            "T: Clone + Sync"
        );
        Ok(())
    }

    #[test]
    fn unknown_trait_can_be_entered() -> Result<()> {
        assert_eq!(
            edit("T", None, Some("vendor::Trait<X>"))?,
            "T: vendor::Trait<X>"
        );
        Ok(())
    }

    #[test]
    fn argument_picker_edits_only_requested_type() -> Result<()> {
        let def: syn::ItemTrait = syn::parse_str("trait Produce<T>{type Item;}")?;
        let mut text = "Produce".to_owned();
        for (field, value) in [("T", "u8"), ("Item", "String"), ("T", "u16")] {
            let syn::TypeParamBound::Trait(t) = syn::parse_str(&text)? else {
                unreachable!()
            };
            text = argument_fields(&t, Some(&def))
                .iter()
                .find(|f| f.label == field)
                .context("missing field")?
                .apply(t, value)?;
        }
        assert_eq!(compact(&text), "Produce<u16,Item=String>");
        Ok(())
    }

    #[test]
    fn associated_type_bounds_round_trip() -> Result<()> {
        let stripped = edit("T: Iterator<Item = String> + 'static", Some(0), None)?;
        assert_eq!(stripped, "T: 'static");
        assert_eq!(
            edit(&stripped, None, Some("Iterator<Item = String>"))?,
            "T: 'static + Iterator<Item = String>"
        );
        Ok(())
    }
}
