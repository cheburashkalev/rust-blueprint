use std::{ops::Range, rc::Rc};

use anyhow::{Context, Result};
use syn::{Block, spanned::Spanned, token::Brace, visit::Visit};

use crate::{
    compiler,
    graph::{EntryInput, Graph, NodeId, Pin},
    rust_nodes::RustFunction,
};

mod builder;
mod entry;
mod signature;
mod symbols;
mod variadics;
use builder::Builder;
pub use signature::FunctionSettings;
use signature::SignatureSource;
pub use symbols::{Member, MemberKind};
use variadics::Variadics;

pub struct ImplConstant {
    pub owner: String,
    pub trait_path: Option<String>,
    pub name: String,
    pub ty: Range<usize>,
    pub value: Range<usize>,
}

#[derive(Default)]
pub struct Functions {
    pub bound_imports: std::collections::BTreeMap<String,String>,
    pub bound_sites: Vec<super::custom_types::bounds::Site>,
    pub drop_types: std::collections::BTreeSet<String>,
    pub enum_values: std::collections::BTreeMap<Vec<String>, Vec<ValueChoices>>,
    pub items: Vec<Function>,
    pub members: Vec<Member>,
    pub types: Vec<super::custom_types::TypeDefinition>,
    pub traits: Vec<TraitDefinition>,
    pub trait_implementations: Vec<TraitImplementation>,
    pub impl_constants: Vec<ImplConstant>,
    pub method_targets: std::collections::BTreeMap<String, MethodTarget>,
    visibility_scope: Vec<String>,
    current_owner: Option<String>,
    current_trait: Option<String>,
    enclosing_generics: Vec<syn::GenericParam>,
    in_inherent: bool,
    pub first_item: Option<usize>,
    scope: Vec<String>,
    offset: usize,
    variadics: Rc<Variadics>,
}

pub struct ValueChoices {
    pub prefix: String,
    pub category: &'static str,
    pub ty: String,
    pub members: Vec<String>,
}

pub struct MethodTarget {
    position: usize,
    header: String,
    gates: String,
    ambiguous: bool,
}

#[derive(Clone)]
pub struct TraitDefinition {
    pub associated_items: Vec<String>,
    pub name_offset: usize,
    pub name: String,
    pub range: Range<usize>,
}

#[derive(Clone)]
pub struct TraitImplementation {
    pub owner: String,
    pub trait_path: String,
    pub module: Vec<String>,
    pub range: Range<usize>,
    pub methods: std::collections::BTreeSet<String>,
    position: usize,
}

impl TraitImplementation {
    pub fn insert_method(
        &self,
        source: &str,
        signature: &str,
        attributes: &[String],
        method_name: &str,
        newline: &str,
    ) -> Result<(String, Range<usize>)> {
        anyhow::ensure!(
            !self.methods.contains(method_name),
            "Trait implementation already contains `{method_name}`"
        );
        anyhow::ensure!(
            source.as_bytes().get(self.position) == Some(&b'}'),
            "Trait implementation changed before the method could be added"
        );

        let close_line_start = source[..self.position]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        let close_indent = &source[close_line_start..self.position];
        let mut updated = source.to_owned();
        let (insert_at, insertion) = if close_indent.chars().all(char::is_whitespace) {
            let method_indent = format!("{close_indent}    ");
            let mut insertion = String::new();
            for attribute in attributes {
                insertion.push_str(&method_indent);
                insertion.push_str(attribute);
                insertion.push_str(newline);
            }
            insertion.push_str(&method_indent);
            insertion.push_str(signature);
            insertion.push_str(" { todo!() }");
            insertion.push_str(newline);
            (close_line_start, insertion)
        } else {
            let impl_line_start = source[..self.range.start]
                .rfind('\n')
                .map_or(0, |index| index + 1);
            let impl_indent: String = source[impl_line_start..self.range.start]
                .chars()
                .take_while(|character| matches!(character, ' ' | '\t'))
                .collect();
            let method_indent = format!("{impl_indent}    ");
            let mut insertion = newline.to_owned();
            for attribute in attributes {
                insertion.push_str(&method_indent);
                insertion.push_str(attribute);
                insertion.push_str(newline);
            }
            insertion.push_str(&method_indent);
            insertion.push_str(signature);
            insertion.push_str(" { todo!() }");
            insertion.push_str(newline);
            insertion.push_str(&impl_indent);
            (self.position, insertion)
        };
        updated.insert_str(insert_at, &insertion);
        Ok((updated, insert_at..insert_at + insertion.len()))
    }
}

impl MethodTarget {
    pub fn end_position(&self) -> usize {
        self.position
    }
    pub fn insert(&self, source: &mut String, signature: &str, newline: &str) -> Result<()> {
        self.insert_item(source, &format!("{signature} {{}}"), newline)
    }

    pub fn insert_item(&self, source: &mut String, declaration: &str, newline: &str) -> Result<()> {
        anyhow::ensure!(
            !self.ambiguous,
            "Multiple declarations of this type exist in this module"
        );
        let indent: String = source[..self.position]
            .lines()
            .last()
            .unwrap_or("")
            .chars()
            .take_while(|c| matches!(c, ' ' | '\t'))
            .collect();
        let prefix = format!(
            "{newline}{newline}{indent}{}{header} {{{newline}{indent}    ",
            self.gates.replace('\n', &format!("{newline}{indent}")),
            header = self.header
        );
        source.insert_str(
            self.position,
            &format!("{prefix}{declaration}{newline}{indent}}}"),
        );
        Ok(())
    }
}

pub struct Function {
    pub scoped_generics: Vec<syn::GenericParam>,
    pub name_offset: usize,
    pub owner: Option<String>,
    pub implementation_trait: Option<String>,
    inherent: bool,
    pub name: String,
    pub item_range: Range<usize>,
    block: Option<Block>,
    offset: usize,
    signature: SignatureSource,
    pub entry_inputs: Vec<EntryInput>,
    module: Vec<String>,
    callable_scope: Option<Vec<String>>,
    impl_type: Option<String>,
    call: Option<RustFunction>,
    free: bool,
    variadics: Rc<Variadics>,
}

impl Functions {
    pub fn parse(source: &str) -> Result<Self> {
        let file = syn::parse_file(source).context("Could not parse the Rust source")?;
        let offset = usize::from(source.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
            + file.shebang.as_ref().map_or(0, String::len);
        let mut functions = Self {
            offset,
            bound_imports: super::custom_types::bounds::imports(&file.items),
            bound_sites: super::custom_types::bounds::sites(&file,offset),
            variadics: Rc::new(Variadics::from_items(&file.items)),
            first_item: file
                .items
                .first()
                .map(|item| item.span().byte_range().start + offset),
            ..Self::default()
        };
        functions.visit_file(&file);
        Ok(functions)
    }
}

impl<'ast> Visit<'ast> for Functions {
    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        self.register_target(&item.ident, &item.generics, &item.attrs, item.span());
        if let Some(definition) = super::custom_types::TypeDefinition::from_item(
            &syn::Item::Struct(item.clone()),
            &self.scope,
            self.offset,
        ) {
            self.types.push(definition);
        }
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        self.register_target(&item.ident, &item.generics, &item.attrs, item.span());
        if let Some(definition) = super::custom_types::TypeDefinition::from_item(
            &syn::Item::Enum(item.clone()),
            &self.scope,
            self.offset,
        ) {
            self.types.push(definition);
        }
        let gated = |attrs: &[syn::Attribute]| {
            attrs
                .iter()
                .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
        };
        if gated(&item.attrs) {
            return;
        }
        let members: Vec<_> = item
            .variants
            .iter()
            .filter(|v| matches!(v.fields, syn::Fields::Unit) && !gated(&v.attrs))
            .map(|v| v.ident.to_string())
            .collect();
        if !members.is_empty() {
            let ty = item.ident.to_string();
            self.enum_values
                .entry(self.scope.clone())
                .or_default()
                .push(ValueChoices {
                    prefix: format!("self::{ty}"),
                    ty,
                    category: "Enum",
                    members,
                });
        }
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        if let Some(definition) = super::custom_types::TypeDefinition::from_item(
            &syn::Item::Type(item.clone()),
            &self.scope,
            self.offset,
        ) {
            self.types.push(definition);
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if item
            .attrs
            .iter()
            .any(|attribute| attribute.path().is_ident("test"))
        {
            return;
        }
        self.add(
            (&item.sig, &item.attrs, item.span().byte_range()),
            Some(&item.block),
            Some(&item.vis),
            true,
        );
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.add(
            (&item.sig, &item.attrs, item.span().byte_range()),
            Some(&item.block),
            Some(&item.vis),
            false,
        );
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.add(
            (&item.sig, &item.attrs, item.span().byte_range()),
            item.default.as_ref(),
            None,
            false,
        );
    }

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        self.add_member(
            &item.ident,
            item.span(),
            MemberKind::Constant,
            Some(&item.ty),
            Some(&item.vis),
        );
    }

    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        let visibility =
            matches!(item.mutability, syn::StaticMutability::None).then_some(&item.vis);
        self.add_member(
            &item.ident,
            item.span(),
            MemberKind::Static,
            Some(&item.ty),
            visibility,
        );
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.mac.path.is_ident("macro_rules")
            && let Some(name) = &item.ident
        {
            self.add_member(name, item.span(), MemberKind::Macro, None, None);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.attrs.iter().any(|attribute| {
            attribute.path().is_ident("cfg")
                && matches!(
                    attribute.parse_args::<syn::Meta>(),
                    Ok(syn::Meta::Path(path)) if path.is_ident("test")
                )
        }) {
            return;
        }
        let outer = std::mem::take(&mut self.visibility_scope);
        self.visibility_scope = super::rust_modules::limit_scope(&self.scope, &outer, &item.vis)
            .unwrap_or_else(|| self.scope.clone());
        self.enter(item.ident.to_string(), |this| {
            syn::visit::visit_item_mod(this, item)
        });
        self.visibility_scope = outer;
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        use quote::ToTokens;
        let ty = item
            .self_ty
            .to_token_stream()
            .to_string()
            .replace(" :: ", "::");
        let scope = match &item.trait_ {
            Some((_, path, _)) => format!(
                "<{ty} as {}>",
                path.to_token_stream().to_string().replace(" :: ", "::")
            ),
            None => ty,
        };
        let owner = match item.self_ty.as_ref() {
            syn::Type::Path(path) if path.qself.is_none() => {
                let mut path = path.path.clone();
                for part in &mut path.segments {
                    part.arguments = syn::PathArguments::None;
                }
                path.to_token_stream().to_string().replace(" :: ", "::")
            }
            _ => item.self_ty.to_token_stream().to_string(),
        };
        for member in &item.items {
            if let syn::ImplItem::Const(c) = member {
                let range = |span: proc_macro2::Span| {
                    let bytes = span.byte_range();
                    bytes.start + self.offset..bytes.end + self.offset
                };
                self.impl_constants.push(ImplConstant {
                    owner: self.qualified(&owner),
                    trait_path: item.trait_.as_ref().map(|(_, path, _)| path.to_token_stream().to_string().replace(" :: ", "::")),
                    name: c.ident.to_string(),
                    ty: range(c.ty.span()),
                    value: range(c.expr.span()),
                });
            }
        }
        if let Some((_, path, _)) = &item.trait_ {
            self.trait_implementations.push(TraitImplementation {
                owner: self.qualified(&owner),
                trait_path: path.to_token_stream().to_string().replace(" :: ", "::"),
                module: self.scope.clone(),
                range: item.span().byte_range().start + self.offset
                    ..item.span().byte_range().end + self.offset,
                methods: item
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        syn::ImplItem::Fn(method) => Some(method.sig.ident.to_string()),
                        _ => None,
                    })
                    .collect(),
                position: item.brace_token.span.close().byte_range().start + self.offset,
            });
        }
        if item.trait_.as_ref().is_some_and(|(_, path, _)| {
            path.segments
                .last()
                .is_some_and(|part| part.ident == "Drop")
        }) {
            let mut module = self.scope.clone();
            let mut path = owner.as_str();
            if let Some(rest) = path.strip_prefix("crate::") {
                module.clear();
                path = rest;
            } else {
                path = path.strip_prefix("self::").unwrap_or(path);
                while let Some(rest) = path.strip_prefix("super::") {
                    module.pop();
                    path = rest;
                }
            }
            module.push(path.to_owned());
            self.drop_types.insert(module.join("::"));
        }
        let previous = self.current_owner.replace(self.qualified(&owner));
        let previous_trait = std::mem::replace(
            &mut self.current_trait,
            item.trait_
                .as_ref()
                .map(|(_, path, _)| path.to_token_stream().to_string().replace(" :: ", "::")),
        );
        let previous_inherent = std::mem::replace(&mut self.in_inherent, item.trait_.is_none());
        let previous_generics = std::mem::replace(
            &mut self.enclosing_generics,
            item.generics.params.iter().cloned().collect(),
        );
        self.enter(scope, |this| {
            syn::visit::visit_item_impl(this, item);
        });
        self.in_inherent = previous_inherent;
        self.enclosing_generics = previous_generics;
        self.current_trait = previous_trait;
        self.current_owner = previous;
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        let previous_generics = std::mem::replace(
            &mut self.enclosing_generics,
            item.generics.params.iter().cloned().collect(),
        );
        let previous = self
            .current_owner
            .replace(self.qualified(&item.ident.to_string()));
        self.traits.push(TraitDefinition {
            associated_items: item.items.iter().filter_map(|member| match member {
                syn::TraitItem::Type(ty) => Some(format!("type {}", ty.ident)),
                syn::TraitItem::Const(c) => Some(format!("const {}", c.ident)),
                _ => None,
            }).collect(),
            name_offset: item.ident.span().byte_range().start + self.offset,
            name: self.qualified(&item.ident.to_string()),
            range: item.span().byte_range().start + self.offset
                ..item.span().byte_range().end + self.offset,
        });
        let previous_trait = self.current_trait.take();
        self.enter(item.ident.to_string(), |this| {
            syn::visit::visit_item_trait(this, item)
        });
        self.current_trait = previous_trait;
        self.current_owner = previous;
        self.enclosing_generics = previous_generics;
    }
}

impl Functions {
    fn qualified(&self, name: &str) -> String {
        self.scope
            .iter()
            .map(String::as_str)
            .chain([name])
            .collect::<Vec<_>>()
            .join("::")
    }

    fn register_target(
        &mut self,
        name: &syn::Ident,
        generics: &syn::Generics,
        attrs: &[syn::Attribute],
        span: proc_macro2::Span,
    ) {
        use quote::quote;
        let gates = attrs
            .iter()
            .filter(|attr| attr.path().is_ident("cfg"))
            .map(|attr| format!("{}\n", quote!(#attr)))
            .collect();
        self.method_targets
            .entry(self.qualified(&name.to_string()))
            .and_modify(|target| target.ambiguous = true)
            .or_insert(MethodTarget {
                position: span.byte_range().end + self.offset,
                header: super::custom_types::impl_header(name, generics),
                gates,
                ambiguous: false,
            });
    }

    fn enter(&mut self, name: String, visit: impl FnOnce(&mut Self)) {
        self.scope.push(name);
        visit(self);
        self.scope.pop();
    }

    fn add(
        &mut self,
        (sig, attrs, range): (&syn::Signature, &[syn::Attribute], Range<usize>),
        block: Option<&Block>,
        visibility: Option<&syn::Visibility>,
        free: bool,
    ) {
        let module = self.scope[..self.scope.len().saturating_sub(usize::from(!free))].to_vec();
        let item_path = if free {
            format!("self::{}", sig.ident)
        } else {
            let impl_path = self.scope.last().map_or("", |path| {
                if self.in_inherent {
                    path.split('<').next().unwrap_or(path).trim()
                } else {
                    path.as_str()
                }
            });
            format!("self::{impl_path}::{}", sig.ident,)
        };
        let call = syn::parse_str::<syn::ExprPath>(&item_path)
            .ok()
            .and_then(|_| {
                let mut call = RustFunction::from_signature(item_path, sig)?;
                if !self.in_inherent
                    && let Some(syn::FnArg::Receiver(receiver)) = sig.inputs.first()
                {
                    // Keep trait calls qualified to select the declared implementation.
                    use quote::ToTokens;
                    call.method = false;
                    call.parameters.first_mut()?.rust_type =
                        receiver.ty.to_token_stream().to_string();
                }
                Some(call)
            });
        let name = sig.ident.to_string();
        let name = if self.scope.is_empty() {
            name
        } else {
            format!("{}::{name}", self.scope.join("::"))
        };
        self.items.push(Function {
            scoped_generics: self
                .enclosing_generics
                .iter()
                .chain(&sig.generics.params)
                .cloned()
                .collect(),
            name_offset: sig.ident.span().byte_range().start + self.offset,
            owner: self.current_owner.clone(),
            implementation_trait: self.current_trait.clone(),
            inherent: self.in_inherent,
            name,
            item_range: (range.start + self.offset)..(range.end + self.offset),
            block: block.cloned(),
            offset: self.offset,
            signature: SignatureSource::new(sig, attrs, range.start + self.offset, self.offset),
            entry_inputs: entry::parameters(&sig.inputs),
            callable_scope: visibility.and_then(|vis| {
                super::rust_modules::limit_scope(&module, &self.visibility_scope, vis)
            }),
            impl_type: self
                .in_inherent
                .then(|| self.scope.last().cloned())
                .flatten(),
            module,
            call,
            free,
            variadics: Rc::clone(&self.variadics),
        });
    }
}

impl Function {
    pub fn inherent(&self) -> bool {
        self.inherent
    }

    pub fn is_trait_declaration(&self) -> bool {
        self.owner.is_some() && !self.inherent && self.implementation_trait.is_none()
    }
    pub fn module_path(&self) -> &[String] {
        &self.module
    }

    pub fn local_call(&self) -> Option<&RustFunction> {
        self.call.as_ref().filter(|_| self.free || self.inherent)
    }

    pub fn receiver_type(&self) -> Option<&str> {
        self.impl_type.as_deref()
    }

    pub fn visible_from(&self, caller: &Self) -> bool {
        self.callable_scope
            .as_ref()
            .is_some_and(|scope| caller.module.starts_with(scope))
    }

    pub fn call_from(&self, caller: &Self) -> Option<RustFunction> {
        if !self.visible_from(caller) {
            return None;
        }
        self.relative_call(caller)
    }

    pub fn relative_call(&self, caller: &Self) -> Option<RustFunction> {
        let mut call = self.call.clone()?;
        let name = call.path.strip_prefix("self::")?;
        call.path = relative_item_path(&caller.module, &self.module, name);
        Some(call)
    }
    pub fn same_module(&self, other: &Self) -> bool {
        self.module == other.module
    }

    pub fn has_body(&self) -> bool {
        self.block.is_some()
    }

    pub fn graph(&self, source: &str) -> Result<Graph> {
        self.graph_with_spans(source).map(|(graph, _)| graph)
    }

    pub fn body_range(&self) -> Option<Range<usize>> {
        let range = interior(&self.block.as_ref()?.brace_token);
        Some((range.start + self.offset)..(range.end + self.offset))
    }

    pub fn graph_with_spans(&self, source: &str) -> Result<(Graph, compiler::NodeSpans)> {
        let mut graph = Graph::empty();
        graph.set_entry_inputs(self.entry_inputs.clone());
        let Some(block) = &self.block else {
            return Ok((graph, compiler::NodeSpans::default()));
        };
        let mut builder = Builder {
            source: source
                .get(self.offset..)
                .context("Invalid Rust source prefix")?,
            graph,
            row: 1.0,
            shadowed: entry::shadowed(block),
            body_start: interior(&block.brace_token).start,
            spans: compiler::NodeSpans::default(),
            variadics: &self.variadics,
            module: &self.module,
        };
        builder.block(
            block,
            Pin {
                node: NodeId(0),
                slot: 0,
            },
            0.0,
        )?;
        builder
            .graph
            .set_function_output(self.settings(source)?.return_type()?)?;
        // The importer builds all statements first, including unreachable Rust
        // after a jump. Omit only an unused Then socket, never the source suffix.
        let continuations: std::collections::BTreeSet<_> = builder.graph.links.iter()
            .map(|link| link.from.node).collect();
        for (id, node) in &mut builder.graph.nodes {
            if matches!(node.kind, crate::graph::Kind::RustAction(crate::graph::RustAction::Break(_)))
                && !continuations.contains(id)
            {
                node.break_terminal = true;
            }
        }
        Ok((builder.graph, builder.spans))
    }

    pub fn replace_body(&self, source: &str, graph: &Graph) -> Result<String> {
        self.replace_body_with_spans(source, graph)
            .map(|(source, _)| source)
    }

    pub fn replace_body_with_spans(
        &self,
        source: &str,
        graph: &Graph,
    ) -> Result<(String, compiler::NodeSpans)> {
        let range = self
            .body_range()
            .context("A trait declaration has no function body")?;
        let compiler::Compilation {
            code: body,
            mut nodes,
        } = compiler::generate_body_mapped(graph)?;
        syn::parse_str::<Block>(&format!("{{\n{body}}}"))
            .context("The graph does not produce a valid Rust function body")?;
        let mut updated = source.to_owned();
        source
            .get(range.clone())
            .context("Invalid Rust function range")?;
        updated.replace_range(range, &format!("\n{body}"));
        nodes.shift(1);
        Ok((updated, nodes))
    }
}

pub(super) fn relative_item_path(from: &[String], target: &[String], name: &str) -> String {
    let shared = from.iter().zip(target).take_while(|(a, b)| a == b).count();
    let parents = from.len() - shared;
    let mut path = if parents == 0 {
        "self::".into()
    } else {
        "super::".repeat(parents)
    };
    for module in &target[shared..] {
        path.push_str(module);
        path.push_str("::");
    }
    path.push_str(name);
    path
}

fn interior(brace: &Brace) -> Range<usize> {
    brace.span.open().byte_range().end..brace.span.close().byte_range().start
}

#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod tests;
