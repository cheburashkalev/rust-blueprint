use std::{collections::BTreeSet, ops::Range};

use anyhow::{Context, Result, ensure};
use quote::{ToTokens, quote};
use syn::{Item, ItemStruct, ItemType, punctuated::Punctuated, spanned::Spanned};

mod implementations;
pub(crate) use implementations::impl_header;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    Enum,
    Structure,
    Alias,
}

impl TypeKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Enum => "Enum",
            Self::Structure => "Structure",
            Self::Alias => "Type alias",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct TypeField {
    pub name: String,
    pub rust_type: String,
    pub visibility: String,
    original_name: Option<String>,
}

impl TypeField {
    pub fn new(name: String, rust_type: String) -> Self {
        Self {
            name,
            rust_type,
            visibility: "pub".into(),
            original_name: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum TypeBody {
    Enum {
        variants: Vec<EnumVariant>,
    },
    Structure {
        fields: Vec<TypeField>,
        derive_default: bool,
    },
    Alias {
        target: String,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct EnumVariant {
    pub name: String,
    pub payload: String,
    original: Option<String>,
}

impl EnumVariant {
    pub fn new(name: String) -> Self {
        Self {
            name,
            payload: String::new(),
            original: None,
        }
    }
}

pub fn parameter_name(p: &syn::GenericParam) -> String {
    match p {
        syn::GenericParam::Type(t) => t.ident.to_string(),
        syn::GenericParam::Const(c) => c.ident.to_string(),
        syn::GenericParam::Lifetime(l) => l.lifetime.to_string(),
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct TypeSettings {
    pub name: String,
    pub parameters: String,
    pub visibility: String,
    pub body: TypeBody,
}

impl TypeSettings {
    fn generics(&self, original: &syn::Generics) -> Result<syn::Generics> {
        use syn::parse::Parser;
        let params = Punctuated::<syn::GenericParam, syn::Token![,]>::parse_terminated
            .parse_str(&self.parameters)
            .context("Enter parameters such as T or K, V")?;
        let mut names = BTreeSet::new();
        for p in &params {
            let name = parameter_name(p);
            ensure!(
                names.insert(name.trim_start_matches("r#").to_owned()),
                "Duplicate generic parameter: {name}"
            );
        }
        Ok(syn::Generics {
            params,
            where_clause: original.where_clause.clone(),
            ..Default::default()
        })
    }
    pub fn new(kind: TypeKind) -> Self {
        Self {
            name: String::new(),
            visibility: "pub(crate)".into(),
            parameters: String::new(),
            body: match kind {
                TypeKind::Enum => TypeBody::Enum {
                    variants: vec![EnumVariant::new("First".into())],
                },
                TypeKind::Structure => TypeBody::Structure {
                    fields: Vec::new(),
                    derive_default: true,
                },
                TypeKind::Alias => TypeBody::Alias {
                    target: "i64".into(),
                },
            },
        }
    }
}

enum Declaration {
    Enum(syn::ItemEnum),
    Structure(ItemStruct),
    Alias(ItemType),
}

pub struct TypeDefinition {
    pub name_offset: usize,
    pub(crate) source_offset: usize,
    pub name: String,
    pub scope: Vec<String>,
    pub range: Range<usize>,
    declaration: Declaration,
}

impl TypeDefinition {
    pub fn generics(&self) -> &syn::Generics {
        match &self.declaration {
            Declaration::Enum(i) => &i.generics,
            Declaration::Structure(i) => &i.generics,
            Declaration::Alias(i) => &i.generics,
        }
    }
    pub fn parameter_names(&self) -> Vec<String> {
        self.generics().params.iter().map(parameter_name).collect()
    }

    pub fn display_name(&self) -> String {
        let params = self.parameter_names();
        if params.is_empty() {
            self.name.clone()
        } else {
            format!("{}<{}>", self.name, params.join(", "))
        }
    }
    pub fn path_from(&self, scope: &[String]) -> String {
        let name = self.name.rsplit("::").next().unwrap_or(&self.name);
        if self.scope == scope {
            name.to_owned()
        } else {
            super::reverse::relative_item_path(scope, &self.scope, name)
        }
    }

    pub fn from_item(item: &Item, scope: &[String], offset: usize) -> Option<Self> {
        let (ident, declaration) = match item {
            Item::Enum(item) => (&item.ident, Declaration::Enum(item.clone())),
            Item::Struct(item) => (&item.ident, Declaration::Structure(item.clone())),
            Item::Type(item) => (&item.ident, Declaration::Alias(item.clone())),
            _ => return None,
        };
        let range = item.span().byte_range();
        Some(Self {
            source_offset: offset,
            name_offset: ident.span().byte_range().start + offset,
            name: scope
                .iter()
                .map(String::as_str)
                .chain([ident.to_string().as_str()])
                .collect::<Vec<_>>()
                .join("::"),
            scope: scope.to_vec(),
            range: range.start + offset..range.end + offset,
            declaration,
        })
    }

    pub const fn kind(&self) -> TypeKind {
        match self.declaration {
            Declaration::Enum(_) => TypeKind::Enum,
            Declaration::Structure(_) => TypeKind::Structure,
            Declaration::Alias(_) => TypeKind::Alias,
        }
    }

    /// Constructors exposed inside the declaring module. Signatures with conditional
    /// fields require Cargo feature resolution before their pins can be determined.
    pub fn constructors(&self) -> Vec<crate::graph::RustSyntax> {
        fn conditional(attrs: &[syn::Attribute]) -> bool {
            attrs
                .iter()
                .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
        }
        let name = self.name.rsplit("::").next().unwrap_or(&self.name);
        let make = |path: String, fields: &syn::Fields| {
            if fields.iter().any(|f| conditional(&f.attrs)) {
                return None;
            }
            let (open, close) = match fields {
                syn::Fields::Unit => ("", ""),
                syn::Fields::Named(_) => (" {", "}"),
                syn::Fields::Unnamed(_) => ("(", ")"),
            };
            let mut fragment = format!("self::{path}{open}");
            let mut inputs = Vec::new();
            let mut input_types = Vec::new();
            let mut fragments = Vec::new();
            for (index, field) in fields.iter().enumerate() {
                if index > 0 {
                    fragment.push_str(", ");
                }
                let label = if let Some(ident) = &field.ident {
                    let label = ident.to_string();
                    fragment.push_str(&label);
                    fragment.push_str(": ");
                    label
                } else {
                    format!("Arg {}", index + 1)
                };
                inputs.push(label);
                input_types.push(field.ty.to_token_stream().to_string());
                fragments.push(std::mem::take(&mut fragment));
            }
            fragment.push_str(close);
            fragments.push(fragment);
            Some(crate::graph::RustSyntax {
                title: format!("Make {path}"),
                inputs,
                input_types,
                fragments,
                variadic: None,
                rust_type: Some(name.to_owned()),
            })
        };
        match &self.declaration {
            Declaration::Structure(item)
                if item.generics.params.is_empty() && !conditional(&item.attrs) =>
            {
                make(name.to_owned(), &item.fields).into_iter().collect()
            }
            Declaration::Enum(item)
                if item.generics.params.is_empty() && !conditional(&item.attrs) =>
            {
                item.variants
                    .iter()
                    .filter(|v| !conditional(&v.attrs))
                    .filter_map(|v| make(format!("{name}::{}", v.ident), &v.fields))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn settings(&self) -> Result<TypeSettings> {
        let (name, visibility, body) = match &self.declaration {
            Declaration::Enum(item) => {
                ensure!(
                    item.variants
                        .iter()
                        .all(|v| matches!(v.fields, syn::Fields::Unit)
                            || matches!(&v.fields, syn::Fields::Unnamed(f) if f.unnamed.len()==1)),
                    "The variant editor supports unit variants and variants with one payload"
                );
                let variants = item
                    .variants
                    .iter()
                    .map(|v| EnumVariant {
                        name: v.ident.to_string(),
                        original: Some(v.ident.to_string()),
                        payload: v
                            .fields
                            .iter()
                            .next()
                            .map(|f| f.ty.to_token_stream().to_string())
                            .unwrap_or_default(),
                    })
                    .collect();
                (&item.ident, &item.vis, TypeBody::Enum { variants })
            }
            Declaration::Structure(item) => {
                ensure!(
                    !matches!(item.fields, syn::Fields::Unnamed(_)),
                    "Tuple structures are preserved; the field editor supports named fields"
                );
                let fields = item
                    .fields
                    .iter()
                    .map(|field| {
                        let name = field
                            .ident
                            .as_ref()
                            .context("Missing field name")?
                            .to_string();
                        Ok(TypeField {
                            original_name: Some(name.clone()),
                            name,
                            rust_type: field.ty.to_token_stream().to_string(),
                            visibility: field.vis.to_token_stream().to_string(),
                        })
                    })
                    .collect::<Result<_>>()?;
                (
                    &item.ident,
                    &item.vis,
                    TypeBody::Structure {
                        fields,
                        derive_default: has_default(&item.attrs)?,
                    },
                )
            }
            Declaration::Alias(item) => (
                &item.ident,
                &item.vis,
                TypeBody::Alias {
                    target: item.ty.to_token_stream().to_string(),
                },
            ),
        };
        Ok(TypeSettings {
            name: name.to_string(),
            parameters: self.generics().params.to_token_stream().to_string(),
            visibility: visibility.to_token_stream().to_string(),
            body,
        })
    }

    pub fn render(&self, settings: &TypeSettings) -> Result<String> {
        let name: syn::Ident =
            syn::parse_str(settings.name.trim()).context("Enter a valid type name")?;
        let visibility: syn::Visibility =
            syn::parse_str(&settings.visibility).context("Invalid visibility")?;
        let generics = settings.generics(self.generics())?;
        match (&self.declaration, &settings.body) {
            (Declaration::Enum(original), TypeBody::Enum { variants }) => {
                let mut item = original.clone();
                item.ident = name;
                item.vis = visibility;
                item.generics = generics;
                item.variants.clear();
                let mut seen = BTreeSet::new();
                for variant in variants {
                    let ident: syn::Ident = syn::parse_str(variant.name.trim())
                        .context("Enter a valid variant name")?;
                    ensure!(
                        seen.insert(ident.to_string().trim_start_matches("r#").to_owned()),
                        "Duplicate enum variant: {ident}"
                    );
                    let mut value = original
                        .variants
                        .iter()
                        .find(|v| {
                            variant
                                .original
                                .as_ref()
                                .is_some_and(|name| v.ident == name)
                        })
                        .cloned()
                        .unwrap_or_else(|| syn::parse_quote!(#ident));
                    if variant.payload.trim().is_empty() {
                        value.fields = syn::Fields::Unit;
                    } else {
                        let ty: syn::Type = syn::parse_str(&variant.payload)
                            .context("Invalid variant payload type")?;
                        if let syn::Fields::Unnamed(fields) = &mut value.fields {
                            fields.unnamed[0].ty = ty;
                        } else {
                            let tuple: syn::Variant = syn::parse_quote!(Payload(#ty));
                            value.fields = tuple.fields;
                        }
                        value.attrs.retain(|attr| !attr.path().is_ident("default"));
                    }
                    value.ident = ident;
                    item.variants.push(value);
                }
                if has_default(&item.attrs)?
                    && !item
                        .variants
                        .iter()
                        .any(|v| v.attrs.iter().any(|a| a.path().is_ident("default")))
                {
                    if let Some(unit) = item
                        .variants
                        .iter_mut()
                        .find(|v| matches!(v.fields, syn::Fields::Unit))
                    {
                        unit.attrs.push(syn::parse_quote!(#[default]));
                    } else {
                        ensure!(!item.variants.is_empty(), "A default enum needs a variant");
                        set_default(&mut item.attrs, false)?;
                    }
                }
                Ok(item.to_token_stream().to_string())
            }
            (Declaration::Alias(original), TypeBody::Alias { target }) => {
                let mut item = original.clone();
                item.ident = name;
                item.vis = visibility;
                item.generics = generics;
                *item.ty = syn::parse_str(target).context("Select a valid aliased type")?;
                Ok(item.to_token_stream().to_string())
            }
            (
                Declaration::Structure(original),
                TypeBody::Structure {
                    fields,
                    derive_default,
                },
            ) => {
                let mut item = original.clone();
                ensure!(
                    !matches!(item.fields, syn::Fields::Unnamed(_)),
                    "Named fields are required"
                );
                let mut names = BTreeSet::new();
                let mut updated = Punctuated::new();
                for field in fields {
                    let ident: syn::Ident =
                        syn::parse_str(field.name.trim()).context("Enter a valid field name")?;
                    ensure!(
                        names.insert(ident.to_string().trim_start_matches("r#").to_owned()),
                        "Duplicate field name: {ident}"
                    );
                    let ty: syn::Type =
                        syn::parse_str(&field.rust_type).context("Select a valid field type")?;
                    let vis: syn::Visibility =
                        syn::parse_str(&field.visibility).context("Invalid field visibility")?;
                    let mut parsed: syn::Field = syn::parse_quote!(#vis #ident: #ty);
                    if let Some(previous) = original.fields.iter().find(|previous| {
                        previous.ident.as_ref().map(ToString::to_string) == field.original_name
                    }) {
                        parsed.attrs = previous.attrs.clone();
                    }
                    updated.push(parsed);
                }
                item.ident = name;
                item.vis = visibility;
                item.generics = generics;
                set_default(&mut item.attrs, *derive_default)?;
                if !matches!(item.fields, syn::Fields::Unit) || !updated.is_empty() {
                    item.fields = syn::Fields::Named(syn::FieldsNamed {
                        brace_token: Default::default(),
                        named: updated,
                    });
                    item.semi_token = None;
                }
                if let syn::Fields::Named(fields) = &item.fields {
                    let attrs = item
                        .attrs
                        .iter()
                        .map(|attr| attr.to_token_stream().to_string())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let vis = &item.vis;
                    let ident = &item.ident;
                    let generics = &item.generics;
                    let clause = &generics.where_clause;
                    let header = quote!(#vis struct #ident #generics #clause).to_string();
                    let rows = fields
                        .named
                        .iter()
                        .map(|field| format!("    {},\n", field.to_token_stream()))
                        .collect::<String>();
                    Ok(format!("{attrs}\n{header} {{\n{rows}}}"))
                } else {
                    Ok(item.to_token_stream().to_string())
                }
            }
            _ => anyhow::bail!("The type declaration changed kind"),
        }
    }
}

pub fn new_declaration(settings: &TypeSettings) -> Result<String> {
    let item: Item = match settings.body {
        TypeBody::Enum { .. } => syn::parse_quote!(
            #[derive(Default)]
            enum NewType {}
        ),
        TypeBody::Structure { .. } => syn::parse_quote!(
            struct NewType {}
        ),
        TypeBody::Alias { .. } => syn::parse_quote!(
            type NewType = i64;
        ),
    };
    TypeDefinition::from_item(&item, &[], 0)
        .context("Missing type declaration")?
        .render(settings)
}

pub fn insert(source: &str, scope: &[String], settings: &TypeSettings) -> Result<String> {
    let file = syn::parse_file(source)?;
    let offset = usize::from(source.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
        + file.shebang.as_ref().map_or(0, String::len);
    let (items, position) = module_items(&file, scope, source.len(), offset)?;
    let name: syn::Ident =
        syn::parse_str(settings.name.trim()).context("Enter a valid type name")?;
    ensure!(
        !items
            .iter()
            .filter_map(item_name)
            .any(|existing| existing.to_string().trim_start_matches("r#")
                == name.to_string().trim_start_matches("r#")),
        "A module item named {name} already exists"
    );
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let declaration = new_declaration(settings)?
        .replace("\r\n", "\n")
        .replace('\n', newline);
    let mut updated = source.to_owned();
    updated.insert_str(
        position,
        &format!("{newline}{newline}{declaration}{newline}"),
    );
    syn::parse_file(&updated)?;
    Ok(updated)
}

pub(crate) fn module_items<'a>(
    file: &'a syn::File,
    scope: &[String],
    end: usize,
    offset: usize,
) -> Result<(&'a [Item], usize)> {
    let mut items = file.items.as_slice();
    let mut position = end;
    for part in scope {
        let module = items
            .iter()
            .find_map(|item| match item {
                Item::Mod(module) if module.ident == part => Some(module),
                _ => None,
            })
            .context("Missing inline module")?;
        let (brace, nested) = module
            .content
            .as_ref()
            .context("Open the external module's Rust file to add a type")?;
        position = brace.span.close().byte_range().start + offset;
        items = nested;
    }
    Ok((items, position))
}

pub(crate) fn item_name(item: &Item) -> Option<&syn::Ident> {
    match item {
        Item::Struct(item) => Some(&item.ident),
        Item::Type(item) => Some(&item.ident),
        Item::Enum(item) => Some(&item.ident),
        Item::Union(item) => Some(&item.ident),
        Item::Macro(item) => item.ident.as_ref(),
        Item::Trait(item) => Some(&item.ident),
        Item::Mod(item) => Some(&item.ident),
        Item::Fn(item) => Some(&item.sig.ident),
        Item::Const(item) => Some(&item.ident),
        Item::Static(item) => Some(&item.ident),
        _ => None,
    }
}

fn has_default(attrs: &[syn::Attribute]) -> Result<bool> {
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("derive")) {
        let paths =
            attr.parse_args_with(Punctuated::<syn::Path, syn::Token![,]>::parse_terminated)?;
        if paths.iter().any(|path| {
            path.segments
                .last()
                .is_some_and(|part| part.ident == "Default")
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn set_default(attrs: &mut Vec<syn::Attribute>, enabled: bool) -> Result<()> {
    if enabled == has_default(attrs)? {
        return Ok(());
    }
    if enabled {
        attrs.push(syn::parse_quote!(#[derive(Default)]));
        return Ok(());
    }
    let mut updated = Vec::new();
    for attr in attrs.drain(..) {
        if attr.path().is_ident("derive") {
            let paths =
                attr.parse_args_with(Punctuated::<syn::Path, syn::Token![,]>::parse_terminated)?;
            let retained: Punctuated<syn::Path, syn::Token![,]> = paths
                .into_iter()
                .filter(|path| {
                    !path
                        .segments
                        .last()
                        .is_some_and(|part| part.ident == "Default")
                })
                .collect();
            if !retained.is_empty() {
                updated.push(syn::parse_quote!(#[derive(#retained)]));
            }
        } else {
            updated.push(attr);
        }
    }
    *attrs = updated;
    Ok(())
}
#[cfg(test)]
mod generic_tests {
    use super::*;

    #[test]
    fn edit_and_reopen_keeps_parameters_where_clause_and_payloads() -> Result<()> {
        let item: Item = syn::parse_quote! {
            enum Answer<'a, T: Clone, const N: usize> where T: 'a {
                Empty,
                Values(&'a [T; N]),
            }
        };
        let definition = TypeDefinition::from_item(&item, &[], 0).context("enum")?;
        let mut settings = definition.settings()?;
        settings.parameters.push_str(", E");
        let TypeBody::Enum { variants } = &mut settings.body else {
            anyhow::bail!("expected enum")
        };
        let mut error = EnumVariant::new("Error".into());
        error.payload = "E".into();
        variants.push(error);

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("types.rs");
        std::fs::write(&path, definition.render(&settings)?)?;
        let source = std::fs::read_to_string(path)?;
        let reopened = crate::project::reverse::Functions::parse(&source)?;
        let saved = reopened
            .types
            .first()
            .context("missing enum after reopen")?;
        assert_eq!(saved.parameter_names(), ["'a", "T", "N", "E"]);
        assert_eq!(
            saved.generics().where_clause.to_token_stream().to_string(),
            definition
                .generics()
                .where_clause
                .to_token_stream()
                .to_string()
        );
        let TypeBody::Enum { variants } = saved.settings()?.body else {
            anyhow::bail!("expected enum")
        };
        assert_eq!(variants[1].payload, "& 'a [T ; N]");
        assert_eq!(variants[2].payload, "E");
        settings.parameters = "T, T".into();
        assert!(definition.render(&settings).is_err());
        Ok(())
    }
}
