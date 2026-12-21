use std::{collections::BTreeSet, ops::Range};

use anyhow::{Context, Result, ensure};
use quote::{ToTokens, quote};
use syn::{Item, ItemStruct, ItemType, punctuated::Punctuated, spanned::Spanned};

/// A borrow site whose lifetime is omitted from a type declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElidedBorrow;

/// A named lifetime referenced by a type but not declared by its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnboundLifetime {
    pub name: String,
}

/// Borrow/lifetime findings for a field type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BorrowAnalysis {
    pub elided: Vec<ElidedBorrow>,
    pub unbound: Vec<UnboundLifetime>,
}

impl BorrowAnalysis {
    pub fn is_complete(&self) -> bool {
        self.elided.is_empty() && self.unbound.is_empty()
    }
}

/// Small diagnostic context consumed by the quick-fix picker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldDiagnostic {
    pub error: bool,
}

/// Analyze explicit and elided lifetime references in a type.
pub fn analyze_borrows(ty: &syn::Type, bound: &[String]) -> BorrowAnalysis {
    struct Visitor<'a> {
        bound: &'a [String],
        result: BorrowAnalysis,
    }
    impl<'ast> syn::visit::Visit<'ast> for Visitor<'_> {
        fn visit_type_reference(&mut self, reference: &'ast syn::TypeReference) {
            if let Some(lifetime) = &reference.lifetime {
                let name = lifetime.ident.to_string();
                if name != "static"
                    && !self
                        .bound
                        .iter()
                        .any(|bound| bound.trim_start_matches('\'') == name)
                    && !self
                        .result
                        .unbound
                        .iter()
                        .any(|item| item.name == lifetime.to_string())
                {
                    self.result.unbound.push(UnboundLifetime {
                        name: lifetime.to_string(),
                    });
                }
            } else {
                self.result.elided.push(ElidedBorrow);
            }
            syn::visit::visit_type_reference(self, reference);
        }
    }
    let mut visitor = Visitor {
        bound,
        result: BorrowAnalysis::default(),
    };
    syn::visit::visit_type(&mut visitor, ty);
    visitor.result
}

/// Resolve elided borrows in a type declaration by assigning fresh lifetime
/// parameters. The update is conservative: malformed type text is left alone.
pub fn resolve_elided_borrows(settings: &TypeSettings) -> Result<(TypeSettings, usize)> {
    use syn::visit_mut::VisitMut;
    struct Resolver {
        next: usize,
        added: usize,
    }
    impl VisitMut for Resolver {
        fn visit_type_reference_mut(&mut self, reference: &mut syn::TypeReference) {
            if reference.lifetime.is_none() {
                let name = format!("'{}", lifetime_name(self.next));
                self.next += 1;
                self.added += 1;
                reference.lifetime = Some(syn::Lifetime::new(&name, reference.and_token.span));
            }
            syn::visit_mut::visit_type_reference_mut(self, reference);
        }
    }

    let mut updated = settings.clone();
    let used = settings
        .parameters
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    let mut resolver = Resolver { next: 0, added: 0 };
    while used.contains(&lifetime_name(resolver.next)) {
        resolver.next += 1;
    }
    let mut resolve = |text: &mut String| -> Result<()> {
        let Ok(mut ty) = syn::parse_str::<syn::Type>(text) else {
            return Ok(());
        };
        resolver.visit_type_mut(&mut ty);
        *text = quote::ToTokens::to_token_stream(&ty).to_string();
        Ok(())
    };
    match &mut updated.body {
        TypeBody::Structure { fields, .. } => {
            for field in fields {
                resolve(&mut field.rust_type)?;
            }
        }
        TypeBody::Enum { variants } => {
            for variant in variants {
                resolve(&mut variant.payload)?;
            }
        }
        TypeBody::Alias { target } => resolve(target)?,
    }
    if resolver.added > 0 {
        let lifetimes = (0..resolver.next)
            .filter(|index| {
                used.contains(&lifetime_name(*index)) || *index >= resolver.next - resolver.added
            })
            .map(|index| format!("'{}", lifetime_name(index)))
            .collect::<Vec<_>>();
        let existing = settings.parameters.trim().trim_matches(',').trim();
        updated.parameters = if existing.is_empty() {
            lifetimes.join(", ")
        } else {
            format!(
                "{existing}, {}",
                lifetimes
                    .iter()
                    .filter(|l| !existing.contains(l.as_str()))
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
    }
    Ok((updated, resolver.added))
}

fn lifetime_name(index: usize) -> String {
    let mut value = index;
    let mut name = String::new();
    loop {
        name.insert(0, char::from(b'a' + (value % 26) as u8));
        if value < 26 {
            break;
        }
        value = value / 26 - 1;
    }
    name
}

pub mod bounds;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldVisibility {
    Private,
    Crate,
    Public,
}

impl FieldVisibility {
    pub const ALL: [Self; 3] = [Self::Private, Self::Crate, Self::Public];

    pub const fn token(self) -> &'static str {
        match self {
            Self::Private => "",
            Self::Crate => "pub(crate)",
            Self::Public => "pub",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Private => "Private",
            Self::Crate => "Crate",
            Self::Public => "Public",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text.replace(' ', "").as_str() {
            "pub" => Self::Public,
            "pub(crate)" => Self::Crate,
            _ => Self::Private,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct TypeField {
    pub name: String,
    pub rust_type: String,
    pub visibility: FieldVisibility,
    original_name: Option<String>,
}

impl TypeField {
    pub fn new(name: String, rust_type: String) -> Self {
        Self {
            name,
            rust_type,
            visibility: FieldVisibility::Public,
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

/// Rejects references whose lifetime is not bound by the type's own generic
/// parameters, and borrows whose lifetime is elided (`&str`, `&mut Vec<T>`).
/// Without this check the editor happily renders `field_1: &'a mut Vec<T>`
/// for a struct with no `'a` parameter, or a field typed `&str`, and the
/// generated code only fails later at compile time with a confusing
/// "missing lifetime specifier" / "unknown lifetime" error far from the
/// edited panel.
fn ensure_lifetimes_bound(
    rust_type: &str,
    parameters: &Punctuated<syn::GenericParam, syn::Token![,]>,
) -> Result<()> {
    let bounds: Vec<String> = parameters
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Lifetime(lifetime) => Some(lifetime.lifetime.ident.to_string()),
            _ => None,
        })
        .collect();
    let ty: syn::Type = syn::parse_str(rust_type).context("Select a valid field type")?;
    for lifetime in collect_lifetimes(&ty) {
        let name = lifetime.ident.to_string();
        if name == "static" {
            continue;
        }
        ensure!(
            bounds.iter().any(|bound| *bound == name),
            "Lifetime '{name}' is not a parameter of this type. \
             Add it to Type parameters or pick another borrow."
        );
    }
    ensure_borrows_are_explicit(&ty)?;
    Ok(())
}

/// Rejects borrows with an elided lifetime. A struct field, enum payload or
/// alias target typed `&str` is invalid on its own: it needs a lifetime
/// parameter, `'static`, or an owned type. Borrows inside function pointer
/// types (`fn(&str)`, `Box<dyn Fn(&str)>`) are exempt: each elided lifetime
/// there becomes a fresh parameter, which rustc accepts.
fn ensure_borrows_are_explicit(ty: &syn::Type) -> Result<()> {
    struct Collector {
        elided: bool,
    }
    impl<'ast> syn::visit::Visit<'ast> for Collector {
        fn visit_type_reference(&mut self, node: &'ast syn::TypeReference) {
            self.elided |= node.lifetime.is_none();
            syn::visit::visit_type_reference(self, node);
        }
        fn visit_type_bare_fn(&mut self, _: &'ast syn::TypeBareFn) {}
        fn visit_path_arguments(&mut self, arguments: &'ast syn::PathArguments) {
            if matches!(arguments, syn::PathArguments::Parenthesized(_)) {
                return;
            }
            syn::visit::visit_path_arguments(self, arguments);
        }
    }
    let mut collector = Collector { elided: false };
    syn::visit::visit_type(&mut collector, ty);
    ensure!(
        !collector.elided,
        "A borrow needs an explicit lifetime here: add a lifetime parameter like 'a and pick it, use 'static, or choose an owned type such as String."
    );
    Ok(())
}

fn collect_lifetimes(ty: &syn::Type) -> Vec<syn::Lifetime> {
    let mut found = Vec::new();
    struct Collector<'ast>(&'ast mut Vec<syn::Lifetime>);
    impl<'ast> syn::visit::Visit<'ast> for Collector<'ast> {
        fn visit_lifetime(&mut self, node: &'ast syn::Lifetime) {
            self.0.push(node.clone());
            syn::visit::visit_lifetime(self, node);
        }
    }
    syn::visit::visit_type(&mut Collector(&mut found), ty);
    found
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
                    derive_default: false,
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
    pub(crate) fn alias(&self) -> Option<&syn::ItemType> {
        match &self.declaration {
            Declaration::Alias(item) => Some(item),
            _ => None,
        }
    }

    pub(crate) fn structure(&self) -> Option<&syn::ItemStruct> {
        match &self.declaration {
            Declaration::Structure(item) => Some(item),
            _ => None,
        }
    }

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
            Declaration::Structure(item) if !conditional(&item.attrs) => {
                make(name.to_owned(), &item.fields).into_iter().collect()
            }
            Declaration::Enum(item) if !conditional(&item.attrs) => item
                .variants
                .iter()
                .filter(|v| !conditional(&v.attrs))
                .filter_map(|v| make(format!("{name}::{}", v.ident), &v.fields))
                .collect(),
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
                            visibility: FieldVisibility::parse(
                                &field.vis.to_token_stream().to_string(),
                            ),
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
        let bound: Punctuated<syn::GenericParam, syn::Token![,]> = generics.params.clone();
        let bound_lifetimes =
            |rust_type: &str| -> Result<()> { ensure_lifetimes_bound(rust_type, &bound) };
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
                        bound_lifetimes(&variant.payload)?;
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
                bound_lifetimes(target)?;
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
                    bound_lifetimes(&field.rust_type)?;
                    let ty: syn::Type =
                        syn::parse_str(&field.rust_type).context("Select a valid field type")?;
                    let vis: syn::Visibility = syn::parse_str(field.visibility.token())
                        .context("Invalid field visibility")?;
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
    fn bp132_struct_constructors_initialize_independent_values_without_default() -> Result<()> {
        let mut settings = TypeSettings::new(TypeKind::Structure);
        settings.name = "Counter".into();
        let TypeBody::Structure {
            fields,
            derive_default,
        } = &mut settings.body
        else {
            anyhow::bail!("expected structure")
        };
        assert!(!*derive_default, "Default must be an explicit opt-in");
        fields.push(TypeField::new("token".into(), "NonDefault".into()));
        let declaration = new_declaration(&settings)?;
        assert!(!declaration.contains("derive (Default)"), "{declaration}");

        let item: Item = syn::parse_quote! {
            struct Counter<T> {
                value: u64,
                token: T,
            }
        };
        let definition = TypeDefinition::from_item(&item, &[], 0).context("Counter")?;
        let constructor = definition
            .constructors()
            .into_iter()
            .next()
            .context("Make Counter")?;
        assert_eq!(constructor.inputs, ["value", "token"]);
        assert_eq!(constructor.input_types, ["u64", "T"]);

        let mut graph = crate::graph::Graph::empty();
        let place_counter =
            |graph: &mut crate::graph::Graph, value: &str| -> Result<crate::graph::NodeId> {
                let mut node = crate::graph::Node::new(crate::graph::Kind::RustSyntax);
                node.syntax = Some(constructor.clone());
                node.struct_type = "Counter".into();
                let id = graph.place(node, [240.0, 80.0])?;
                graph
                    .nodes
                    .get_mut(&id)
                    .context("Make node")?
                    .set_default(0, Some(value.to_owned()))?;
                graph
                    .nodes
                    .get_mut(&id)
                    .context("Make node")?
                    .set_default(1, Some("NonDefault".into()))?;
                Ok(id)
            };
        let first = place_counter(&mut graph, "1")?;
        let second = place_counter(&mut graph, "2")?;
        let first_binding = graph.place(
            crate::graph::Node::new(crate::graph::Kind::RustLet),
            [500.0, 80.0],
        )?;
        let second_binding = graph.place(
            crate::graph::Node::new(crate::graph::Kind::RustLet),
            [760.0, 80.0],
        )?;
        for (id, name, mutable) in [
            (first_binding, "first", true),
            (second_binding, "second", false),
        ] {
            graph
                .nodes
                .get_mut(&id)
                .context("local binding")?
                .local_binding = Some(crate::graph::LocalBinding::Named {
                name: name.into(),
                rust_type: "Counter<NonDefault>".into(),
                mutable,
                by_ref: false,
            });
        }
        let mut read_first = crate::graph::Node::new(crate::graph::Kind::RustSyntax);
        read_first.syntax = Some(crate::graph::RustSyntax {
            title: "Get · first".into(),
            inputs: Vec::new(),
            input_types: Vec::new(),
            fragments: Vec::new(),
            variadic: None,
            rust_type: Some("Counter<NonDefault>".into()),
        });
        read_first.value = "first".into();
        let read_first = graph.place(read_first, [760.0, 240.0])?;
        let mut set_first = crate::graph::Node::field_set("value", "u64");
        set_first.struct_type = "Counter<NonDefault>".into();
        set_first.set_default(2, Some("9_u64".into()))?;
        let set_first = graph.place(set_first, [1000.0, 80.0])?;
        let link = |from, from_slot, to, to_slot| crate::graph::Link {
            from: crate::graph::Pin {
                node: from,
                slot: from_slot,
            },
            to: crate::graph::Pin {
                node: to,
                slot: to_slot,
            },
        };
        graph.connect(link(crate::graph::NodeId(0), 0, first_binding, 0))?;
        graph.connect(link(first_binding, 0, second_binding, 0))?;
        graph.connect(link(second_binding, 0, set_first, 0))?;
        graph.connect(link(first, 0, first_binding, 1))?;
        graph.connect(link(second, 0, second_binding, 1))?;
        graph.connect(link(read_first, 0, set_first, 1))?;

        let body = crate::compiler::generate_body(&graph)?;
        assert!(body.contains("value: 1"), "{body}");
        assert!(body.contains("value: 2"), "{body}");
        assert!(body.contains("first.value = 9_u64"), "{body}");
        let source = format!(
            "struct NonDefault; struct Counter<T> {{ value: u64, token: T }}\nfn main() {{ {body} assert_eq!(first.value, 9); assert_eq!(second.value, 2); }}"
        );
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("main.rs");
        let executable = dir.path().join("counter-test.exe");
        std::fs::write(&path, source)?;
        let output = std::process::Command::new("rustc")
            .arg("--edition=2024")
            .arg(&path)
            .arg("-o")
            .arg(&executable)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let run = std::process::Command::new(executable).output()?;
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        Ok(())
    }

    #[test]
    fn field_visibility_round_trips_through_render_and_settings() -> Result<()> {
        for (visibility, expected) in [
            (FieldVisibility::Private, "pub struct Point"),
            (FieldVisibility::Crate, "pub struct Point"),
            (FieldVisibility::Public, "pub struct Point"),
        ] {
            let item: Item = syn::parse_quote! {
                pub struct Point {
                    x: i64,
                }
            };
            let definition = TypeDefinition::from_item(&item, &[], 0).context("struct")?;
            let mut settings = definition.settings()?;
            let TypeBody::Structure { fields, .. } = &mut settings.body else {
                anyhow::bail!("expected structure")
            };
            fields[0].visibility = visibility;
            let rendered = definition.render(&settings)?;
            assert!(
                rendered.contains(expected),
                "expected {expected:?} in {rendered:?}"
            );
            let field_line = rendered
                .lines()
                .find(|line| line.contains('x'))
                .unwrap_or_default();
            match visibility {
                FieldVisibility::Private => {
                    assert!(
                        !field_line.contains("pub"),
                        "private field leaked visibility: {field_line:?}"
                    );
                }
                FieldVisibility::Crate => {
                    assert!(
                        field_line.contains("pub (crate)"),
                        "crate field lost visibility: {field_line:?}"
                    );
                }
                FieldVisibility::Public => {
                    assert!(
                        field_line.contains("pub x"),
                        "public field lost visibility: {field_line:?}"
                    );
                }
            }

            let dir = tempfile::tempdir()?;
            let path = dir.path().join("point.rs");
            std::fs::write(&path, &rendered)?;
            let reopened =
                crate::project::reverse::Functions::parse(&std::fs::read_to_string(&path)?)?;
            let saved = reopened
                .types
                .first()
                .context("missing struct after reopen")?;
            let TypeBody::Structure { fields, .. } = saved.settings()?.body else {
                anyhow::bail!("expected structure after reopen")
            };
            assert_eq!(fields[0].visibility, visibility);
        }
        assert_eq!(
            FieldVisibility::parse("pub (crate)"),
            FieldVisibility::Crate
        );
        assert_eq!(FieldVisibility::parse("invented"), FieldVisibility::Private);
        assert_eq!(FieldVisibility::Public.token(), "pub");
        Ok(())
    }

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

    #[test]
    fn unbound_lifetimes_in_fields_variants_and_aliases_are_rejected() -> Result<()> {
        let item: Item = syn::parse_quote! {
            struct Wrapper {
                data: Vec<u8>,
            }
        };
        let definition = TypeDefinition::from_item(&item, &[], 0).context("struct")?;

        // The screenshot case: a field typed `&'a mut Vec<T>` on a struct that
        // has no `'a` parameter must fail in the editor, not at rustc.
        let mut settings = definition.settings()?;
        if let TypeBody::Structure { fields, .. } = &mut settings.body {
            fields[0].rust_type = "&'a mut Vec<T>".into();
        }
        let error = definition
            .render(&settings)
            .err()
            .context("expected error")?;
        assert!(
            format!("{error:#}").contains("'a"),
            "error should name the unbound lifetime: {error:#}"
        );

        // 'static is always valid.
        if let TypeBody::Structure { fields, .. } = &mut settings.body {
            fields[0].rust_type = "&'static str".into();
        }
        assert!(definition.render(&settings).is_ok());

        // Adding the lifetime as a type parameter makes the borrow valid.
        if let TypeBody::Structure { fields, .. } = &mut settings.body {
            fields[0].rust_type = "&'a Vec<T>".into();
        }
        settings.parameters = "'a, T".into();
        let rendered = definition.render(&settings)?;
        assert!(
            rendered.contains("& 'a Vec"),
            "unexpected render: {rendered}"
        );

        // The same rule applies to enum variant payloads.
        let enum_item: Item = syn::parse_quote! {
            enum Boxed {
                Empty,
            }
        };
        let enum_definition = TypeDefinition::from_item(&enum_item, &[], 0).context("enum")?;
        let mut settings = enum_definition.settings()?;
        if let TypeBody::Enum { variants, .. } = &mut settings.body {
            variants[0].payload = "&'a str".into();
        }
        assert!(enum_definition.render(&settings).is_err());

        // And to alias targets.
        let alias_item: Item = syn::parse_quote! {
            type Alias = u64;
        };
        let alias_definition = TypeDefinition::from_item(&alias_item, &[], 0).context("alias")?;
        let mut settings = alias_definition.settings()?;
        settings.body = TypeBody::Alias {
            target: "&'a str".into(),
        };
        assert!(alias_definition.render(&settings).is_err());
        Ok(())
    }

    #[test]
    fn elided_lifetime_borrows_are_rejected_everywhere() -> Result<()> {
        let item: Item = syn::parse_quote! {
            struct Wrapper {
                data: Vec<u8>,
            }
        };
        let definition = TypeDefinition::from_item(&item, &[], 0).context("struct")?;
        let mut settings = definition.settings()?;

        for rust_type in ["&str", "&mut str", "Vec<&u8>"] {
            if let TypeBody::Structure { fields, .. } = &mut settings.body {
                fields[0].rust_type = rust_type.into();
            }
            let error = definition
                .render(&settings)
                .err()
                .context("expected error")?;
            assert!(
                format!("{error:#}").to_lowercase().contains("lifetime"),
                "error should explain the missing lifetime for {rust_type}: {error:#}"
            );
        }

        // An explicit lifetime bound by a parameter keeps working.
        if let TypeBody::Structure { fields, .. } = &mut settings.body {
            fields[0].rust_type = "&'a str".into();
        }
        settings.parameters = "'a".into();
        assert!(definition.render(&settings).is_ok());

        // Elided borrows inside function pointer types are exempt: each one
        // becomes a fresh lifetime parameter there.
        for rust_type in ["fn(&str)", "Box<dyn Fn(&str)>", "fn(&str) -> &u8"] {
            if let TypeBody::Structure { fields, .. } = &mut settings.body {
                fields[0].rust_type = rust_type.into();
            }
            assert!(
                definition.render(&settings).is_ok(),
                "{rust_type} should stay valid"
            );
        }

        // Enum variant payloads get the same rule.
        let enum_item: Item = syn::parse_quote! {
            enum Boxed {
                Empty,
            }
        };
        let enum_definition = TypeDefinition::from_item(&enum_item, &[], 0).context("enum")?;
        let mut settings = enum_definition.settings()?;
        if let TypeBody::Enum { variants, .. } = &mut settings.body {
            variants[0].payload = "&str".into();
        }
        assert!(enum_definition.render(&settings).is_err());

        // And so do alias targets.
        let alias_item: Item = syn::parse_quote! {
            type Alias = u64;
        };
        let alias_definition = TypeDefinition::from_item(&alias_item, &[], 0).context("alias")?;
        let mut settings = alias_definition.settings()?;
        settings.body = TypeBody::Alias {
            target: "&str".into(),
        };
        assert!(alias_definition.render(&settings).is_err());
        Ok(())
    }
}
