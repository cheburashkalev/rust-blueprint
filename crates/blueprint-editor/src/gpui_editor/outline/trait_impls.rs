use anyhow::{Context as _, Result, ensure};
use quote::ToTokens;
use std::collections::{HashMap, HashSet};
use syn::visit_mut::VisitMut;

use super::Editor;
use crate::gpui_editor::document::Document;
use crate::project::reverse::{Function, TraitDefinition, TraitImplementation};
use gpui::Context;

pub(super) fn resolve_trait<'a>(
    implementation: &TraitImplementation,
    traits: &'a [TraitDefinition],
) -> Option<&'a TraitDefinition> {
    let mut path = syn::parse_str::<syn::Path>(&implementation.trait_path).ok()?;
    for segment in &mut path.segments {
        segment.arguments = syn::PathArguments::None;
    }
    let path = path.to_token_stream().to_string().replace(" :: ", "::");
    let path = path.trim_start_matches("::");
    let mut candidates = Vec::new();

    if let Some(path) = path.strip_prefix("crate::") {
        candidates.push(path.to_owned());
    } else if let Some(path) = path.strip_prefix("self::") {
        candidates.push(qualified(&implementation.module, path));
    } else if path.starts_with("super::") {
        let mut module = implementation.module.clone();
        let mut rest = path;
        while let Some(parent) = rest.strip_prefix("super::") {
            module.pop()?;
            rest = parent;
        }
        candidates.push(qualified(&module, rest));
    } else {
        for length in (0..=implementation.module.len()).rev() {
            candidates.push(qualified(&implementation.module[..length], path));
        }
    }

    if let Some(definition) = traits.iter().find(|definition| {
        candidates
            .iter()
            .any(|candidate| candidate == &definition.name)
    }) {
        return Some(definition);
    }

    let basename = path.rsplit("::").next()?;
    let mut same_name = traits
        .iter()
        .filter(|definition| definition.name.rsplit("::").next() == Some(basename));
    let definition = same_name.next()?;
    same_name.next().is_none().then_some(definition)
}

fn qualified(module: &[String], item: &str) -> String {
    module
        .iter()
        .map(String::as_str)
        .chain([item])
        .collect::<Vec<_>>()
        .join("::")
}

pub(super) fn trait_method_signature(
    function: &Function,
    trait_definition: &TraitDefinition,
    implementation: &TraitImplementation,
    source: &str,
) -> Result<(String, Vec<String>)> {
    let mut item = syn::parse_str::<syn::TraitItemFn>(
        source
            .get(function.item_range.clone())
            .context("Trait method source range is no longer valid")?,
    )
    .context("Could not parse trait method")?;
    let trait_item = syn::parse_str::<syn::ItemTrait>(
        source
            .get(trait_definition.range.clone())
            .context("Trait definition source range is no longer valid")?,
    )
    .context("Could not parse trait definition")?;
    let trait_path = syn::parse_str::<syn::Path>(&implementation.trait_path)
        .context("Could not parse implementation trait path")?;
    GenericSubstitution::new(&trait_item.generics, &trait_path, &item.sig.generics)
        .visit_signature_mut(&mut item.sig);
    let signature = item.sig.to_token_stream().to_string();
    let attributes = item
        .attrs
        .iter()
        .map(ToTokens::to_token_stream)
        .map(|tokens| tokens.to_string())
        .collect();
    Ok((signature, attributes))
}

#[derive(Default)]
struct GenericSubstitution {
    types: HashMap<String, syn::Type>,
    lifetimes: HashMap<String, syn::Lifetime>,
    constants: HashMap<String, syn::Expr>,
    shadowed: HashSet<String>,
}

impl GenericSubstitution {
    fn new(
        trait_generics: &syn::Generics,
        trait_path: &syn::Path,
        method_generics: &syn::Generics,
    ) -> Self {
        use syn::{GenericArgument, GenericParam, PathArguments};

        let mut substitution = Self::default();
        substitution
            .shadowed
            .extend(
                method_generics
                    .params
                    .iter()
                    .map(|parameter| match parameter {
                        GenericParam::Lifetime(parameter) => parameter.lifetime.to_string(),
                        GenericParam::Type(parameter) => parameter.ident.to_string(),
                        GenericParam::Const(parameter) => parameter.ident.to_string(),
                    }),
            );
        let arguments = trait_path
            .segments
            .last()
            .and_then(|segment| match &segment.arguments {
                PathArguments::AngleBracketed(arguments) => Some(&arguments.args),
                _ => None,
            });
        let mut arguments = arguments.into_iter().flatten().filter(|argument| {
            matches!(
                argument,
                GenericArgument::Lifetime(_) | GenericArgument::Type(_) | GenericArgument::Const(_)
            )
        });
        for parameter in &trait_generics.params {
            match parameter {
                GenericParam::Lifetime(parameter) => {
                    if let Some(GenericArgument::Lifetime(argument)) = arguments.next() {
                        substitution
                            .lifetimes
                            .insert(parameter.lifetime.to_string(), argument.clone());
                    }
                }
                GenericParam::Type(parameter) => {
                    if let Some(GenericArgument::Type(argument)) = arguments.next() {
                        substitution
                            .types
                            .insert(parameter.ident.to_string(), argument.clone());
                    } else if let Some(default) = &parameter.default {
                        substitution
                            .types
                            .insert(parameter.ident.to_string(), default.clone());
                    }
                }
                GenericParam::Const(parameter) => {
                    if let Some(GenericArgument::Const(argument)) = arguments.next() {
                        substitution
                            .constants
                            .insert(parameter.ident.to_string(), argument.clone());
                    } else if let Some(default) = &parameter.default {
                        substitution
                            .constants
                            .insert(parameter.ident.to_string(), default.clone());
                    }
                }
            }
        }
        substitution
    }
}

impl syn::visit_mut::VisitMut for GenericSubstitution {
    fn visit_type_mut(&mut self, ty: &mut syn::Type) {
        if let syn::Type::Path(path) = ty
            && path.qself.is_none()
            && path.path.leading_colon.is_none()
            && (path.path.segments.len() == 1
                || (path.path.segments.len() == 2 && path.path.segments[0].ident == "Self"))
            && path
                .path
                .segments
                .iter()
                .all(|s| matches!(s.arguments, syn::PathArguments::None))
        {
            let name = path
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>()
                .join("::");
            if !self.shadowed.contains(&name)
                && let Some(replacement) = self.types.get(&name)
            {
                *ty = replacement.clone();
                return;
            }
        }
        syn::visit_mut::visit_type_mut(self, ty);
    }

    fn visit_lifetime_mut(&mut self, lifetime: &mut syn::Lifetime) {
        let name = lifetime.to_string();
        if !self.shadowed.contains(&name)
            && let Some(replacement) = self.lifetimes.get(&name)
        {
            *lifetime = replacement.clone();
            return;
        }
        syn::visit_mut::visit_lifetime_mut(self, lifetime);
    }

    fn visit_expr_mut(&mut self, expression: &mut syn::Expr) {
        if let syn::Expr::Path(path) = expression
            && path.qself.is_none()
            && path.path.leading_colon.is_none()
            && path.path.segments.len() == 1
            && matches!(path.path.segments[0].arguments, syn::PathArguments::None)
        {
            let name = path.path.segments[0].ident.to_string();
            if !self.shadowed.contains(&name)
                && let Some(replacement) = self.constants.get(&name)
            {
                *expression = replacement.clone();
                return;
            }
        }
        syn::visit_mut::visit_expr_mut(self, expression);
    }
}

pub(super) fn method_basename(function: &Function) -> &str {
    function.name.rsplit("::").next().unwrap_or(&function.name)
}

impl Editor {
    pub(super) fn add_trait_impl_method(
        &mut self,
        implementation_index: usize,
        trait_method_index: usize,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.commit_symbol_name(cx)?;
        if self.session.graph_needs_save() {
            self.save()?;
        }

        let (source, implementation, signature, attributes, method_name, path) = {
            let document = self.session.document.as_ref().context("Open a Rust file")?;
            let implementation = document
                .functions
                .trait_implementations
                .get(implementation_index)
                .context("Trait implementation no longer exists")?
                .clone();
            let trait_definition = resolve_trait(&implementation, &document.functions.traits)
                .context("Trait definition could not be resolved")?;
            let function = document
                .functions
                .items
                .get(trait_method_index)
                .context("Trait method no longer exists")?;
            ensure!(
                function.is_trait_declaration()
                    && function.owner.as_deref() == Some(trait_definition.name.as_str()),
                "Trait method does not belong to this implementation"
            );
            let method_name = method_basename(function).to_owned();
            ensure!(
                !implementation.methods.contains(&method_name),
                "Trait implementation already contains `{method_name}`"
            );
            let (signature, attributes) = trait_method_signature(
                function,
                trait_definition,
                &implementation,
                &document.source,
            )?;
            (
                document.source.clone(),
                implementation,
                signature,
                attributes,
                method_name,
                document.path.clone(),
            )
        };
        let newline = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let (updated, inserted) = implementation.insert_method(
            &source,
            &signature,
            &attributes,
            &method_name,
            newline,
        )?;
        self.save_outline_source(updated)?;
        let method_index = self.session
            .document
            .as_ref()
            .context("Project document closed while adding trait method")?
            .functions
            .items
            .iter()
            .position(|function| {
                function.owner.as_deref() == Some(implementation.owner.as_str())
                    && function.implementation_trait.as_deref()
                        == Some(implementation.trait_path.as_str())
                    && method_basename(function) == method_name
                    && inserted.contains(&function.item_range.start)
            })
            .context("Generated trait method could not be located")?;
        self.install_document(Document::open_with(self.services.documents, &path)?, Some(method_index))?;
        self.selected = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use std::process::Command;

    #[test]
    fn resolves_local_and_crate_qualified_trait_impls() -> Result<()> {
        let source = r#"
mod api {
    pub trait Marker { fn mark(&self); }
    pub struct Local;
    impl Marker for Local {}
    pub struct Qualified;
    impl crate::api::Marker for Qualified {}
    pub struct SelfQualified;
    impl self::Marker for SelfQualified {}
    mod inner {
        pub struct Nested;
        impl super::Marker for Nested {}
    }
}
"#;
        let functions = crate::project::reverse::Functions::parse(source)?;
        assert_eq!(functions.traits.len(), 1);
        assert_eq!(functions.trait_implementations.len(), 4);
        let local = resolve_trait(&functions.trait_implementations[0], &functions.traits)
            .context("local trait path")?;
        let qualified = resolve_trait(&functions.trait_implementations[1], &functions.traits)
            .context("crate-qualified trait path")?;
        let self_qualified = resolve_trait(&functions.trait_implementations[2], &functions.traits)
            .context("self-qualified trait path")?;
        let super_qualified = resolve_trait(&functions.trait_implementations[3], &functions.traits)
            .context("super-qualified trait path")?;
        assert_eq!(local.name, "api::Marker");
        assert_eq!(qualified.name, "api::Marker");
        assert_eq!(self_qualified.name, "api::Marker");
        assert_eq!(super_qualified.name, "api::Marker");

        let generic_source = r#"
trait Convert<T> {
    fn convert<U>(&self, value: T, fallback: U) -> (T, U);
}
struct Small;
impl Convert<u16> for Small {}
"#;
        let generic_functions = crate::project::reverse::Functions::parse(generic_source)?;
        let generic_impl = generic_functions
            .trait_implementations
            .first()
            .context("generic impl")?;
        let generic_trait =
            resolve_trait(generic_impl, &generic_functions.traits).context("generic trait")?;
        let convert = generic_functions
            .items
            .iter()
            .find(|function| function.is_trait_declaration())
            .context("generic trait method")?;
        let (signature, attributes) =
            trait_method_signature(convert, generic_trait, generic_impl, generic_source)?;
        assert!(signature.contains("value : u16"), "{signature}");
        assert!(signature.contains("fallback : U"), "{signature}");
        assert!(!signature.contains("value : T"), "{signature}");
        let (generated, _) =
            generic_impl.insert_method(generic_source, &signature, &attributes, "convert", "\n")?;
        let dir = tempfile::tempdir()?;
        let source_path = dir.path().join("specialized_trait.rs");
        std::fs::write(&source_path, generated)?;
        let output = Command::new("rustc")
            .current_dir(dir.path())
            .args(["--edition=2024", "--crate-type=lib"])
            .arg(&source_path)
            .output()?;
        assert!(
            output.status.success(),
            "Specialized trait method signature did not compile:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
}

impl Editor {
    pub(in crate::gpui_editor) fn bound_calls(&self) -> Vec<crate::rust_nodes::RustFunction> {
        let Some(doc) = self.session.document.as_ref() else {
            return vec![];
        };
        let Some(caller) = doc.functions.items.get(self.session.function) else {
            return vec![];
        };
        let mut calls = Vec::new();
        for (param, bound) in
            crate::project::type_resolution::bound_traits(&doc.functions, caller.name_offset)
        {
            if let Some(def) = self.bound_definition(&bound) {
                calls.extend(trait_calls(&param, &bound, def));
            }
        }
        calls
    }

    pub(super) fn bound_definition(&self, bound: &syn::TraitBound) -> Option<syn::ItemTrait> {
        let doc = self.session.document.as_ref()?;
        let path = bound
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::");
        let path = doc
            .functions
            .bound_imports
            .get(&path)
            .map_or(path.as_str(), String::as_str);
        let local = doc
            .functions
            .traits
            .iter()
            .find(|t| {
                t.name
                    == path
                        .trim_start_matches("crate::")
                        .trim_start_matches("self::")
            })
            .and_then(|t| doc.source.get(t.range.clone()));
        let text = local.or_else(|| {
            let docs = self.session
                .standard
                .iter()
                .flat_map(|s| s.types.iter())
                .chain(self.libs.indexed_traits());
            let suffix = format!("::{path}");
            let mut candidates = docs.filter(|(name, d)| {
                d.url.as_deref().is_some_and(|v| v.contains("/trait."))
                    && (name.as_str() == path || name.ends_with(&suffix))
            });
            let (_, d) = candidates.next()?;
            candidates.next().is_none().then_some(d.signature.as_str())
        })?;
        syn::parse_str(text)
            .or_else(|_| syn::parse_str(&text.replace("{ ... }", ";").replace("{ … }", ";")))
            .ok()
    }
}

fn trait_calls(
    param: &str,
    bound: &syn::TraitBound,
    definition: syn::ItemTrait,
) -> Vec<crate::rust_nodes::RustFunction> {
    let Ok(receiver) = syn::parse_str::<syn::Type>(param) else {
        return vec![];
    };
    let mut calls = Vec::new();
    for item in definition.items {
        let syn::TraitItem::Fn(method) = item else {
            continue;
        };
        let mut sig = method.sig;
        let mut substitution =
            GenericSubstitution::new(&definition.generics, &bound.path, &sig.generics);
        substitution.types.insert("Self".into(), receiver.clone());
        if let Some(segment) = bound.path.segments.last()
            && let syn::PathArguments::AngleBracketed(args) = &segment.arguments
        {
            for arg in &args.args {
                if let syn::GenericArgument::AssocType(binding) = arg {
                    substitution
                        .types
                        .insert(format!("Self::{}", binding.ident), binding.ty.clone());
                }
            }
        }
        for arg in &mut sig.inputs {
            if let syn::FnArg::Typed(arg) = arg {
                substitution.visit_type_mut(&mut arg.ty);
            }
        }
        substitution.visit_return_type_mut(&mut sig.output);
        if let Some(f) =
            crate::rust_nodes::RustFunction::from_signature(format!("{param}::{}", sig.ident), &sig)
        {
            calls.push(f);
        }
    }
    calls
}
