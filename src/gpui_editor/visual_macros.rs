use super::{Editor, clipboard::Fragment, history};
use crate::graph::{
    Graph, Kind, Link, LocalBinding, Node, NodeId, Pin, Signal, VisualTemplatePort,
    VisualTemplateUse,
};
use anyhow::{Context as _, Result, ensure};
use proc_macro2::{Literal, TokenStream, TokenTree};
use quote::ToTokens;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};
use syn::{
    parse::{Parse, ParseStream, Parser as _},
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
};

const LIBRARY_VERSION: u32 = 1;
const MAX_TEMPLATE_EXPANSION_DEPTH: usize = 32;

#[derive(Clone, Deserialize, Serialize)]
struct Library {
    version: u32,
    macros: Vec<Definition>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            version: LIBRARY_VERSION,
            macros: Vec::new(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Definition {
    #[serde(default)]
    pub(super) id: String,
    #[serde(default = "default_template_version")]
    pub(super) version: u32,
    pub(super) name: String,
    pub(super) fragment: Fragment,
    pub(super) inputs: Vec<String>,
    pub(super) outputs: Vec<String>,
    #[serde(default)]
    pub(super) input_ports: Vec<MacroPort>,
    #[serde(default)]
    pub(super) output_ports: Vec<MacroPort>,
    #[serde(default)]
    pub(super) type_parameters: Vec<TypeParameter>,
    #[serde(default)]
    pub(super) dependencies: Vec<TemplateDependency>,
}

fn default_template_version() -> u32 {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct TemplateDependency {
    pub(super) template_id: String,
    pub(super) version: u32,
}

fn template_id(name: &str) -> String {
    format!("visual-template:{}", name.to_lowercase())
}

type TemplateRevision = (String, u32);

fn validate_library(library: &Library) -> Result<()> {
    let mut definitions = BTreeMap::<TemplateRevision, &Definition>::new();
    let mut names = BTreeMap::<String, String>::new();
    for definition in &library.macros {
        let normalized = definition.name.to_lowercase();
        if let Some(existing) = names.insert(normalized, definition.id.clone()) {
            ensure!(
                existing == definition.id,
                "Visual template names must identify one stable template"
            );
        }
        ensure!(
            definitions
                .insert((definition.id.clone(), definition.version), definition)
                .is_none(),
            "Visual template revision is duplicated"
        );
        let dependencies: BTreeSet<_> = definition
            .dependencies
            .iter()
            .map(|dependency| (dependency.template_id.clone(), dependency.version))
            .collect();
        ensure!(
            dependencies.len() == definition.dependencies.len(),
            "Visual template dependency is duplicated"
        );
    }

    for definition in definitions.values() {
        let embedded: BTreeSet<_> = fragment_dependencies(&definition.fragment)
            .into_iter()
            .filter(|dependency| dependency.template_id != definition.id)
            .collect();
        let declared: BTreeSet<_> = definition.dependencies.iter().cloned().collect();
        ensure!(
            embedded == declared,
            "Visual template ‘{}’ has inconsistent dependency metadata",
            definition.name
        );
        for dependency in &definition.dependencies {
            ensure!(
                definitions.contains_key(&(dependency.template_id.clone(), dependency.version)),
                "Visual template ‘{}’ depends on missing revision {} v{}",
                definition.name,
                dependency.template_id,
                dependency.version
            );
        }
    }

    let mut completed = BTreeMap::new();
    let mut visiting = BTreeSet::new();
    for revision in definitions.keys() {
        template_depth(revision, &definitions, &mut visiting, &mut completed)?;
    }
    Ok(())
}

fn template_depth(
    revision: &TemplateRevision,
    definitions: &BTreeMap<TemplateRevision, &Definition>,
    visiting: &mut BTreeSet<TemplateRevision>,
    completed: &mut BTreeMap<TemplateRevision, usize>,
) -> Result<usize> {
    if let Some(depth) = completed.get(revision) {
        return Ok(*depth);
    }
    ensure!(
        !visiting.contains(revision),
        "Visual template dependency cycle detected"
    );
    ensure!(
        visiting.len() < MAX_TEMPLATE_EXPANSION_DEPTH,
        "Visual template nesting exceeds the limit of {MAX_TEMPLATE_EXPANSION_DEPTH}"
    );
    visiting.insert(revision.clone());
    let definition = definitions
        .get(revision)
        .context("Visual template revision is missing")?;
    let dependency_depth = definition
        .dependencies
        .iter()
        .map(|dependency| {
            template_depth(
                &(dependency.template_id.clone(), dependency.version),
                definitions,
                visiting,
                completed,
            )
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .max()
        .unwrap_or(0);
    visiting.remove(revision);
    let depth = dependency_depth + 1;
    ensure!(
        depth <= MAX_TEMPLATE_EXPANSION_DEPTH,
        "Visual template nesting exceeds the limit of {MAX_TEMPLATE_EXPANSION_DEPTH}"
    );
    completed.insert(revision.clone(), depth);
    Ok(depth)
}

fn latest_definitions(library: &Library) -> Vec<Definition> {
    let mut latest = BTreeMap::<String, &Definition>::new();
    for definition in &library.macros {
        let replace = latest
            .get(&definition.id)
            .is_none_or(|current| current.version < definition.version);
        if replace {
            latest.insert(definition.id.clone(), definition);
        }
    }
    latest.into_values().cloned().collect()
}

fn fragment_dependencies(fragment: &Fragment) -> Vec<TemplateDependency> {
    let mut dependencies = BTreeSet::new();
    for (index, usage) in fragment.visual_template_uses.iter().enumerate() {
        let contained_by_later_use = fragment
            .visual_template_uses
            .iter()
            .skip(index + 1)
            .any(|outer| usage.nodes.is_subset(&outer.nodes));
        if !contained_by_later_use {
            dependencies.insert(TemplateDependency {
                template_id: usage.template_id.clone(),
                version: usage.version,
            });
        }
    }
    dependencies.into_iter().collect()
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct MacroPort {
    pub(super) node: NodeId,
    pub(super) slot: usize,
    pub(super) name: String,
    pub(super) kind: PortKind,
    #[serde(default)]
    pub(super) type_constraint: Option<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
pub(super) enum PortKind {
    Execution,
    Value,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct TypeParameter {
    pub(super) name: String,
    pub(super) bounds: Vec<String>,
}

fn read(path: &std::path::Path) -> Result<(Library, Option<String>)> {
    match fs::read_to_string(path) {
        Ok(source) => {
            let mut library: Library = serde_json::from_str(&source)
                .with_context(|| format!("Invalid visual macro library: {}", path.display()))?;
            ensure!(
                library.version == LIBRARY_VERSION,
                "Unsupported visual macro library version {}",
                library.version
            );
            for definition in &mut library.macros {
                if definition.id.trim().is_empty() {
                    definition.id = template_id(&definition.name);
                }
                ensure!(
                    !definition.id.trim().is_empty()
                        && definition.version > 0
                        && !definition.name.trim().is_empty()
                        && !definition.fragment.nodes.is_empty(),
                    "Visual macro library contains an incomplete definition"
                );
                validate_type_parameters(&definition.type_parameters)?;
                for (ports, output) in [
                    (&definition.input_ports, false),
                    (&definition.output_ports, true),
                ] {
                    for port in ports {
                        let node = definition
                            .fragment
                            .nodes
                            .get(&port.node)
                            .context("Visual macro port refers to a missing node")?;
                        let (_, signal) = node
                            .pin(port.slot, output)
                            .context("Visual macro port refers to a missing pin")?;
                        ensure!(
                            (signal == Signal::Flow) == (port.kind == PortKind::Execution),
                            "Visual macro port kind does not match its graph pin"
                        );
                    }
                }
            }
            validate_library(&library)?;
            Ok((library, Some(source)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok((Library::default(), None))
        }
        Err(error) => Err(error.into()),
    }
}

fn boundary_ports(
    graph: &Graph,
    nodes: &BTreeSet<NodeId>,
) -> Result<(Vec<MacroPort>, Vec<MacroPort>)> {
    let mut inputs = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    for link in &graph.links {
        let from_inside = nodes.contains(&link.from.node);
        let to_inside = nodes.contains(&link.to.node);
        match (from_inside, to_inside) {
            (false, true) => {
                inputs.insert((link.to.node, link.to.slot));
            }
            (true, false) => {
                outputs.insert((link.from.node, link.from.slot));
            }
            _ => {}
        }
    }
    let inferred = graph.inferred_pins().ok();
    let make_port = |(id, slot): (NodeId, usize), output: bool| -> Result<MacroPort> {
        let node = &graph.nodes[&id];
        let (name, signal) = node.pin(slot, output).context("Boundary pin is missing")?;
        let type_constraint = if output {
            inferred
                .as_ref()
                .and_then(|pins| pins.label(Pin { node: id, slot }, true))
        } else {
            node.input_type(slot).or_else(|| {
                inferred
                    .as_ref()
                    .and_then(|pins| pins.label(Pin { node: id, slot }, false))
            })
        }
        .map(str::to_owned)
        .or_else(|| signal_type(signal));
        Ok(MacroPort {
            node: id,
            slot,
            name: name.to_owned(),
            kind: if signal == Signal::Flow {
                PortKind::Execution
            } else {
                PortKind::Value
            },
            type_constraint,
        })
    };
    let mut inputs = inputs
        .into_iter()
        .map(|pin| make_port(pin, false))
        .collect::<Result<Vec<_>>>()?;
    let mut outputs = outputs
        .into_iter()
        .map(|pin| make_port(pin, true))
        .collect::<Result<Vec<_>>>()?;
    assign_unique_names(graph, &mut inputs);
    assign_unique_names(graph, &mut outputs);
    Ok((inputs, outputs))
}

fn signal_type(signal: Signal) -> Option<String> {
    Some(
        match signal {
            Signal::Flow => return None,
            Signal::Int => "i64",
            Signal::Float => "f64",
            Signal::Text => "String",
            Signal::Bool => "bool",
            Signal::Router | Signal::Route | Signal::Listener => return None,
            Signal::Value | Signal::Rust | Signal::Json | Signal::JsonInput => return None,
        }
        .into(),
    )
}

fn assign_unique_names(graph: &Graph, ports: &mut [MacroPort]) {
    let mut seen = BTreeSet::new();
    for port in ports {
        let base = port.name.clone();
        if !seen.insert(base.clone()) {
            let node = &graph.nodes[&port.node];
            port.name = format!("{} · {base} · #{}", node.display_name(), port.node.0);
            seen.insert(port.name.clone());
        }
    }
}

pub(super) fn parse_type_parameters(source: &str) -> Result<Vec<TypeParameter>> {
    if source.trim().is_empty() {
        return Ok(Vec::new());
    }
    let item: syn::ItemFn = syn::parse_str(&format!("fn __visual_macro<{source}>() {{}}"))
        .context("Enter generic parameters such as T: Clone, E: std::fmt::Debug")?;
    let mut names = BTreeSet::new();
    item.sig
        .generics
        .params
        .iter()
        .map(|parameter| {
            let syn::GenericParam::Type(parameter) = parameter else {
                anyhow::bail!("Visual macros currently support type parameters, not lifetimes or const parameters")
            };
            ensure!(
                parameter.default.is_none() && parameter.attrs.is_empty(),
                "Visual macro type parameters cannot have defaults or attributes"
            );
            let name = parameter.ident.to_string();
            ensure!(names.insert(name.clone()), "Duplicate type parameter {name}");
            Ok(TypeParameter {
                name,
                bounds: parameter
                    .bounds
                    .iter()
                    .map(ToTokens::to_token_stream)
                    .map(|tokens| tokens.to_string())
                    .collect(),
            })
        })
        .collect()
}

fn validate_type_parameters(parameters: &[TypeParameter]) -> Result<()> {
    if parameters.is_empty() {
        return Ok(());
    }
    let source = parameters
        .iter()
        .map(|parameter| {
            if parameter.bounds.is_empty() {
                parameter.name.clone()
            } else {
                format!("{}: {}", parameter.name, parameter.bounds.join(" + "))
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let parsed = parse_type_parameters(&source)?;
    ensure!(
        parsed.len() == parameters.len()
            && parsed.iter().zip(parameters).all(|(parsed, stored)| {
                parsed.name == stored.name && parsed.bounds == stored.bounds
            }),
        "Visual macro type parameters are invalid"
    );
    Ok(())
}

struct TypeBinding {
    name: syn::Ident,
    _equals: syn::Token![=],
    ty: syn::Type,
}

impl Parse for TypeBinding {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        Ok(Self {
            name: input.parse()?,
            _equals: input.parse()?,
            ty: input.parse()?,
        })
    }
}

pub(super) fn parse_type_arguments(
    parameters: &[TypeParameter],
    source: &str,
) -> Result<BTreeMap<String, syn::Type>> {
    ensure!(
        !parameters.is_empty(),
        "This visual macro has no type parameters"
    );
    let parser = Punctuated::<TypeBinding, syn::Token![,]>::parse_terminated;
    let bindings = parser
        .parse_str(source)
        .context("Use named type bindings such as T = i64, E = String")?;
    let expected: BTreeSet<_> = parameters.iter().map(|p| p.name.as_str()).collect();
    let mut result = BTreeMap::new();
    for binding in bindings {
        let name = binding.name.to_string();
        ensure!(
            expected.contains(name.as_str()),
            "Unknown type parameter {name}"
        );
        ensure!(
            result.insert(name.clone(), binding.ty).is_none(),
            "Type parameter {name} is bound more than once"
        );
    }
    ensure!(
        result.len() == parameters.len(),
        "Provide a Rust type for every macro parameter: {}",
        parameters
            .iter()
            .filter(|parameter| !result.contains_key(&parameter.name))
            .map(|parameter| parameter.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(result)
}

struct SourceReplacements<'a> {
    types: &'a BTreeMap<String, syn::Type>,
    locals: &'a BTreeMap<String, String>,
    edits: Vec<(std::ops::Range<usize>, String)>,
}

impl SourceReplacements<'_> {
    fn push(&mut self, span: proc_macro2::Span, replacement: String) {
        let range = span.byte_range();
        if !range.is_empty() {
            self.edits.push((range, replacement));
        }
    }

    fn visit_tokens(&mut self, tokens: TokenStream) {
        for token in tokens {
            match token {
                TokenTree::Ident(ident) => {
                    if let Some(replacement) = self.locals.get(&ident.to_string()) {
                        self.push(ident.span(), replacement.clone());
                    }
                }
                TokenTree::Group(group) => {
                    self.visit_tokens(group.stream());
                }
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }

    fn visit_macro_tokens(&mut self, node: &syn::Macro) {
        let name = node
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string());
        if name
            .as_deref()
            .is_some_and(|name| matches!(name, "stringify" | "concat_idents"))
        {
            return;
        }
        let parser = Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        if let Ok(expressions) = parser.parse2(node.tokens.clone()) {
            if let Some(index) = name.as_deref().and_then(format_argument_index)
                && let Some(syn::Expr::Lit(expression)) = expressions.iter().nth(index)
                && let syn::Lit::Str(literal) = &expression.lit
                && let Some(replacement) =
                    rewrite_format_literal(&Literal::string(&literal.value()), self.locals)
            {
                self.push(literal.span(), replacement);
            }
            for expression in &expressions {
                self.visit_expr(expression);
            }
        } else {
            self.visit_tokens(node.tokens.clone());
        }
    }
}

fn format_argument_index(name: &str) -> Option<usize> {
    match name {
        "format" | "format_args" | "print" | "println" | "eprint" | "eprintln" | "panic"
        | "todo" | "unimplemented" => Some(0),
        "write" | "writeln" | "assert" | "debug_assert" => Some(1),
        "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne" => Some(2),
        _ => None,
    }
}

impl<'ast> Visit<'ast> for SourceReplacements<'_> {
    fn visit_type_path(&mut self, node: &'ast syn::TypePath) {
        if node.qself.is_none() {
            if node.path.segments.len() == 1
                && let Some(name) = node.path.get_ident().map(ToString::to_string)
                && let Some(replacement) = self.types.get(&name)
            {
                self.push(node.span(), replacement.to_token_stream().to_string());
                return;
            }
            if node.path.segments.len() > 1
                && let Some(first) = node.path.segments.first()
                && let Some(replacement) = self.types.get(&first.ident.to_string())
            {
                self.push(
                    first.ident.span(),
                    replacement.to_token_stream().to_string(),
                );
                visit::visit_type_path(self, node);
                return;
            }
        }
        visit::visit_type_path(self, node);
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if node.qself.is_none()
            && node.path.segments.len() > 1
            && let Some(first) = node.path.segments.first()
            && let Some(replacement) = self.types.get(&first.ident.to_string())
        {
            self.push(
                first.ident.span(),
                format!("<{}>", replacement.to_token_stream()),
            );
            visit::visit_expr_path(self, node);
            return;
        }
        if node.qself.is_none()
            && let Some(name) = node.path.get_ident().map(ToString::to_string)
            && let Some(replacement) = self.locals.get(&name)
        {
            self.push(node.span(), replacement.clone());
            return;
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
        if let Some(replacement) = self.locals.get(&node.ident.to_string()) {
            self.push(node.ident.span(), replacement.clone());
        }
        visit::visit_pat_ident(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        visit::visit_macro(self, node);
        self.visit_macro_tokens(node);
    }
}

fn rewrite_format_literal(literal: &Literal, locals: &BTreeMap<String, String>) -> Option<String> {
    let parsed = syn::parse_str::<syn::LitStr>(&literal.to_string()).ok()?;
    let old = parsed.value();
    let mut rewritten = String::with_capacity(old.len());
    let chars: Vec<_> = old.chars().collect();
    let mut index = 0;
    let mut changed = false;
    while index < chars.len() {
        if chars[index] == '{' && chars.get(index + 1) == Some(&'{') {
            rewritten.push_str("{{");
            index += 2;
            continue;
        }
        if chars[index] == '}' && chars.get(index + 1) == Some(&'}') {
            rewritten.push_str("}}");
            index += 2;
            continue;
        }
        if chars[index] == '{'
            && let Some(end) = chars[index + 1..].iter().position(|c| *c == '}')
        {
            let end = index + 1 + end;
            let body: String = chars[index + 1..end].iter().collect();
            let head_end = body.find(':').unwrap_or(body.len());
            let head = &body[..head_end];
            let trimmed = head.trim();
            if let Some(name) = locals.get(trimmed) {
                let leading = head.len() - head.trim_start().len();
                let trailing = head.len() - head.trim_end().len();
                rewritten.push('{');
                rewritten.push_str(&head[..leading]);
                rewritten.push_str(name);
                if trailing > 0 {
                    rewritten.push_str(&head[head.len() - trailing..]);
                }
                rewritten.push_str(&body[head_end..]);
                rewritten.push('}');
                changed = true;
            } else {
                rewritten.push('{');
                rewritten.push_str(&body);
                rewritten.push('}');
            }
            index = end + 1;
            continue;
        }
        rewritten.push(chars[index]);
        index += 1;
    }
    changed.then(|| {
        syn::LitStr::new(&rewritten, parsed.span())
            .to_token_stream()
            .to_string()
    })
}

fn rewrite_source(
    source: &str,
    types: &BTreeMap<String, syn::Type>,
    locals: &BTreeMap<String, String>,
) -> Result<String> {
    if source.is_empty() || types.is_empty() && locals.is_empty() {
        return Ok(source.to_owned());
    }
    let prefix = "{\n";
    let wrapped = format!("{prefix}{source}\n}}");
    let block: syn::Block = syn::parse_str(&wrapped).context("Invalid source in visual macro")?;
    let mut replacements = SourceReplacements {
        types,
        locals,
        edits: Vec::new(),
    };
    replacements.visit_block(&block);
    let mut edits = replacements
        .edits
        .into_iter()
        .filter_map(|(range, replacement)| {
            let start = range.start.checked_sub(prefix.len())?;
            let end = range.end.checked_sub(prefix.len())?;
            (start < end && end <= source.len()).then_some((start..end, replacement))
        })
        .collect::<Vec<_>>();
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut result = source.to_owned();
    let mut previous = source.len();
    for (range, replacement) in edits {
        ensure!(
            range.end <= previous,
            "Overlapping replacements in visual macro source"
        );
        result.replace_range(range.clone(), &replacement);
        previous = range.start;
    }
    Ok(result)
}

fn substitute_type(source: &str, arguments: &BTreeMap<String, syn::Type>) -> Result<String> {
    if source.trim().is_empty() || arguments.is_empty() {
        return Ok(source.to_owned());
    }
    let item = format!("fn __rbm_type() -> {source} {{ loop {{}} }}");
    let item = rewrite_source(&item, arguments, &BTreeMap::new())?;
    let function: syn::ItemFn =
        syn::parse_str(&item).context("Invalid Rust type in visual macro")?;
    let syn::ReturnType::Type(_, ty) = function.sig.output else {
        anyhow::bail!("Invalid Rust type in visual macro")
    };
    Ok(ty.to_token_stream().to_string())
}

#[derive(Default)]
struct BindingNames(BTreeSet<String>);

impl<'ast> Visit<'ast> for BindingNames {
    fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
        let name = node.ident.to_string();
        if name != "_" {
            self.0.insert(name);
        }
        visit::visit_pat_ident(self, node);
    }
}

fn names_in_pattern(pattern: &str, names: &mut BindingNames) -> Result<()> {
    use syn::parse::Parser as _;
    let pattern = syn::Pat::parse_single.parse_str(pattern)?;
    names.visit_pat(&pattern);
    Ok(())
}

fn names_in_source(source: &str, names: &mut BindingNames) -> Result<()> {
    let block: syn::Block =
        syn::parse_str(&format!("{{\n{source}\n}}")).context("Invalid source in visual macro")?;
    names.visit_block(&block);
    Ok(())
}

fn unique_local_names(
    definition: &Definition,
    instance: NodeId,
) -> Result<BTreeMap<String, String>> {
    let mut names = BindingNames::default();
    for node in definition.fragment.nodes.values() {
        match node.local_binding.as_ref() {
            Some(LocalBinding::Named { name, .. }) => {
                names.0.insert(name.clone());
            }
            Some(LocalBinding::Pattern(pattern)) => names_in_pattern(pattern, &mut names)?,
            None => {}
        }
        if let crate::graph::Kind::Loop(crate::graph::LoopKind::For, _) = node.kind {
            names_in_pattern(&node.value, &mut names)?;
        }
        for arm in &node.match_arms {
            names_in_pattern(&arm.pattern, &mut names)?;
        }
        if matches!(
            node.kind,
            crate::graph::Kind::RustBlock | crate::graph::Kind::RustStatement
        ) {
            names_in_source(&node.value, &mut names)?;
        }
    }
    Ok(names
        .0
        .into_iter()
        .map(|name| {
            let raw = name.strip_prefix("r#").unwrap_or(name.as_str());
            let replacement = format!("__rbm{}_{}", instance.0, raw);
            (name, replacement)
        })
        .collect())
}

fn rewrite_pattern(source: &str, locals: &BTreeMap<String, String>) -> Result<String> {
    if locals.is_empty() {
        return Ok(source.to_owned());
    }
    let prefix = "let ";
    let wrapped = format!("{prefix}{source} = (); ");
    let statement: syn::Stmt = syn::parse_str(&wrapped).context("Invalid binding pattern")?;
    let no_types = BTreeMap::new();
    let mut replacements = SourceReplacements {
        types: &no_types,
        locals,
        edits: Vec::new(),
    };
    replacements.visit_stmt(&statement);
    let mut edits = replacements
        .edits
        .into_iter()
        .filter_map(|(range, replacement)| {
            let start = range.start.checked_sub(prefix.len())?;
            let end = range.end.checked_sub(prefix.len())?;
            (start < end && end <= source.len()).then_some((start..end, replacement))
        })
        .collect::<Vec<_>>();
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut result = source.to_owned();
    for (range, replacement) in edits {
        result.replace_range(range, &replacement);
    }
    Ok(result)
}

fn update_syntax_fragments(
    node: &mut crate::graph::Node,
    id: NodeId,
    types: &BTreeMap<String, syn::Type>,
    locals: &BTreeMap<String, String>,
) -> Result<()> {
    let Some(syntax) = node.syntax.as_mut() else {
        return Ok(());
    };
    if syntax.fragments.is_empty() || syntax.fragments.len() != syntax.inputs.len() + 1 {
        return Ok(());
    }
    let mut source = syntax.fragments[0].clone();
    let markers = (0..syntax.inputs.len())
        .map(|slot| format!("__rbm_arg_{}_{}", id.0, slot))
        .collect::<Vec<_>>();
    for (slot, marker) in markers.iter().enumerate() {
        source.push_str(marker);
        source.push_str(&syntax.fragments[slot + 1]);
    }
    let rewritten = rewrite_source(&source, types, locals)?;
    let mut rest = rewritten.as_str();
    let mut fragments = Vec::with_capacity(markers.len() + 1);
    for marker in &markers {
        let (before, after) = rest
            .split_once(marker)
            .context("Visual macro input marker was lost during substitution")?;
        fragments.push(before.to_owned());
        rest = after;
    }
    fragments.push(rest.to_owned());
    syntax.fragments = fragments;
    Ok(())
}

fn update_node(
    node: &mut crate::graph::Node,
    id: NodeId,
    types: &BTreeMap<String, syn::Type>,
    locals: &BTreeMap<String, String>,
) -> Result<()> {
    for value in node.input_defaults.values_mut() {
        *value = rewrite_source(value, types, locals)?;
    }
    node.return_type = substitute_type(&node.return_type, types)?;
    node.struct_type = substitute_type(&node.struct_type, types)?;
    for field in &mut node.struct_fields {
        field.rust_type = substitute_type(&field.rust_type, types)?;
    }
    if let Some(binding) = &mut node.local_binding {
        match binding {
            LocalBinding::Named {
                name, rust_type, ..
            } => {
                if let Some(replacement) = locals.get(name) {
                    name.clone_from(replacement);
                }
                *rust_type = substitute_type(rust_type, types)?;
            }
            LocalBinding::Pattern(pattern) => {
                *pattern = rewrite_pattern(pattern, locals)?;
            }
        }
    }
    if let Some(function) = &mut node.function {
        function.path = rewrite_source(&function.path, types, &BTreeMap::new())?;
        function.returns = substitute_type(&function.returns, types)?;
        for parameter in &mut function.parameters {
            parameter.rust_type = substitute_type(&parameter.rust_type, types)?;
            parameter.value = rewrite_source(&parameter.value, types, locals)?;
        }
    }
    for arm in &mut node.match_arms {
        arm.pattern = rewrite_pattern(&arm.pattern, locals)?;
    }
    if let crate::graph::Kind::Loop(crate::graph::LoopKind::For, _) = node.kind {
        node.value = rewrite_pattern(&node.value, locals)?;
    } else if matches!(
        node.kind,
        crate::graph::Kind::RustExpr
            | crate::graph::Kind::RustBlock
            | crate::graph::Kind::RustStatement
            | crate::graph::Kind::RustInvoke
            | crate::graph::Kind::RustFunctionResult
            | crate::graph::Kind::RustIf
            | crate::graph::Kind::RustElseIf
            | crate::graph::Kind::RustMatch(_)
            | crate::graph::Kind::RustAction(_)
            | crate::graph::Kind::RustLoop
    ) {
        node.value = rewrite_source(&node.value, types, locals)?;
    } else if matches!(node.kind, crate::graph::Kind::Variant(_)) {
        node.value = substitute_type(&node.value, types)?;
    }
    if let Some(syntax) = node.syntax.as_mut() {
        syntax.input_types = syntax
            .input_types
            .iter()
            .map(|ty| substitute_type(ty, types))
            .collect::<Result<_>>()?;
        if let Some(ty) = &mut syntax.rust_type {
            *ty = substitute_type(ty, types)?;
        }
        if let Some((kind, name)) = syntax.title.split_once(" · ") {
            if matches!(kind, "Get" | "Set")
                && let Some(replacement) = locals.get(name)
            {
                syntax.title = format!("{kind} · {replacement}");
            }
        }
    }
    update_syntax_fragments(node, id, types, locals)?;
    Ok(())
}

fn constraint_check_statement(
    definition: &Definition,
    arguments: &BTreeMap<String, syn::Type>,
    instance: NodeId,
) -> Result<Option<String>> {
    let mut statements = Vec::new();
    for (index, parameter) in definition.type_parameters.iter().enumerate() {
        if parameter.bounds.is_empty() {
            continue;
        }
        let argument = arguments
            .get(&parameter.name)
            .with_context(|| format!("Missing type argument for {}", parameter.name))?;
        let helper = format!("__rbm_constraint_{}_{}", instance.0, index);
        let declaration = format!(
            "#[allow(dead_code)] fn {helper}<__RbmType: {}>() {{}}",
            parameter.bounds.join(" + ")
        );
        let declaration = rewrite_source(&declaration, arguments, &BTreeMap::new())?;
        let statement = format!(
            "{declaration}\nlet _: fn() = {helper}::<{}>;",
            argument.to_token_stream()
        );
        syn::parse_str::<syn::Block>(&format!("{{\n{statement}\n}}"))
            .context("Visual macro type constraint produced invalid Rust")?;
        statements.push(statement);
    }
    Ok((!statements.is_empty()).then(|| statements.join("\n")))
}

fn insert_constraint_check(
    graph: &mut Graph,
    code: String,
    template_name: &str,
    position: [f32; 2],
) -> Result<NodeId> {
    let start = graph
        .nodes
        .iter()
        .find_map(|(&id, node)| (node.kind == Kind::Start).then_some(id))
        .context("Missing Start node")?;
    let start_pin = Pin {
        node: start,
        slot: 0,
    };
    let next = graph
        .links
        .iter()
        .find(|link| link.from == start_pin)
        .copied();
    ensure!(
        graph
            .links
            .iter()
            .filter(|link| link.from == start_pin)
            .count()
            <= 1,
        "Start has more than one execution path"
    );
    let route = next.and_then(|link| {
        let index = graph.routes.iter().position(|route| route.link == link)?;
        Some(graph.routes.remove(index))
    });
    if let Some(link) = next {
        graph.links.retain(|candidate| *candidate != link);
    }

    let mut check = Node::new(Kind::RustStatement);
    check.value = code;
    let check_id = graph.place(check, [position[0] + 190.0, position[1] + 120.0])?;
    graph.notes.insert(
        check_id,
        format!(
            "Generated by Rust Blueprint to enforce the type bounds of visual macro ‘{}’. Keep this statement with the expansion.",
            template_name
        ),
    );
    graph.connect(Link {
        from: start_pin,
        to: Pin {
            node: check_id,
            slot: 0,
        },
    })?;
    if let Some(old_link) = next {
        let replacement = Link {
            from: Pin {
                node: check_id,
                slot: 0,
            },
            to: old_link.to,
        };
        graph.connect(replacement)?;
        if let Some(mut route) = route {
            route.link = replacement;
            graph.routes.push(route);
        }
    }
    Ok(check_id)
}

struct ExpandedMacro {
    graph: Graph,
    selected: BTreeSet<NodeId>,
    remap: BTreeMap<NodeId, NodeId>,
    constraint_check: Option<NodeId>,
}

fn expand_graph(
    original: &Graph,
    definition: &Definition,
    position: [f32; 2],
    arguments: &BTreeMap<String, syn::Type>,
) -> Result<ExpandedMacro> {
    let expected: BTreeSet<_> = definition
        .type_parameters
        .iter()
        .map(|parameter| parameter.name.as_str())
        .collect();
    ensure!(
        arguments.len() == expected.len()
            && arguments
                .keys()
                .all(|name| expected.contains(name.as_str())),
        "Visual macro type arguments do not match its parameters"
    );
    let mut graph = original.clone();
    let inserted_use_start = graph.visual_template_uses.len();
    let (selected, remap) = definition
        .fragment
        .clone()
        .insert_mapped(&mut graph, position)?;
    let instance = selected
        .first()
        .copied()
        .context("Visual macro contains no graph nodes")?;
    let locals = unique_local_names(definition, instance)?;
    for id in remap.values() {
        let node = graph
            .nodes
            .get_mut(id)
            .context("Inserted visual macro node disappeared")?;
        update_node(node, *id, arguments, &locals)?;
    }
    for index in inserted_use_start..graph.visual_template_uses.len() {
        let nested_contract = graph.visual_template_uses[index]
            .constraint_code
            .clone()
            .map(|code| {
                (
                    code,
                    graph.visual_template_uses[index].template_name.clone(),
                )
            });
        if let Some((code, name)) = nested_contract {
            let code = rewrite_source(&code, arguments, &BTreeMap::new())?;
            let check = insert_constraint_check(&mut graph, code, &name, position)?;
            graph.visual_template_uses[index].constraint_check = Some(check);
        }
    }
    let constraint_code = constraint_check_statement(definition, arguments, instance)?;
    let constraint_check = if let Some(statement) = &constraint_code {
        Some(insert_constraint_check(
            &mut graph,
            statement.clone(),
            &definition.name,
            position,
        )?)
    } else {
        None
    };
    let instantiated_ports = |ports: &[MacroPort]| {
        ports
            .iter()
            .filter_map(|port| {
                Some(VisualTemplatePort {
                    name: port.name.clone(),
                    pin: Pin {
                        node: *remap.get(&port.node)?,
                        slot: port.slot,
                    },
                })
            })
            .collect()
    };
    graph.visual_template_uses.push(VisualTemplateUse {
        template_id: definition.id.clone(),
        template_name: definition.name.clone(),
        version: definition.version,
        root: instance,
        nodes: selected.clone(),
        source_nodes: remap.clone(),
        constraint_check,
        constraint_code,
        deferred_latest: None,
        type_arguments: arguments
            .iter()
            .map(|(name, ty)| (name.clone(), ty.to_token_stream().to_string()))
            .collect(),
        input_ports: instantiated_ports(&definition.input_ports),
        output_ports: instantiated_ports(&definition.output_ports),
    });
    graph.validate_saved()?;
    Ok(ExpandedMacro {
        graph,
        selected,
        remap,
        constraint_check,
    })
}

struct BoundaryConnection {
    input: bool,
    name: String,
    external: Pin,
    route: Option<crate::graph::WireRoute>,
}

fn remove_constraint_check(graph: &mut Graph, check: NodeId) -> Result<()> {
    let incoming: Vec<_> = graph
        .links
        .iter()
        .filter(|link| link.to.node == check)
        .copied()
        .collect();
    let outgoing: Vec<_> = graph
        .links
        .iter()
        .filter(|link| link.from.node == check)
        .copied()
        .collect();
    ensure!(
        incoming.len() <= 1 && outgoing.len() <= 1,
        "Generated type check has an unexpected execution shape"
    );
    let route = outgoing
        .first()
        .or_else(|| incoming.first())
        .and_then(|link| {
            graph
                .routes
                .iter()
                .find(|route| route.link == *link)
                .cloned()
        });
    graph
        .links
        .retain(|link| link.from.node != check && link.to.node != check);
    graph
        .routes
        .retain(|route| route.link.from.node != check && route.link.to.node != check);
    if let (Some(from), Some(to)) = (incoming.first(), outgoing.first()) {
        let replacement = Link {
            from: from.from,
            to: to.to,
        };
        graph.connect(replacement)?;
        if let Some(mut route) = route {
            route.link = replacement;
            graph.routes.push(route);
        }
    }
    graph.nodes.remove(&check);
    graph.notes.remove(&check);
    Ok(())
}

fn update_graph_instance(
    original: &Graph,
    usage: &VisualTemplateUse,
    definition: &Definition,
    arguments: &BTreeMap<String, syn::Type>,
) -> Result<ExpandedMacro> {
    ensure!(
        usage.template_id == definition.id && definition.version > usage.version,
        "Selected visual template is not an available newer revision"
    );
    ensure!(
        usage.nodes.contains(&usage.root)
            && usage.nodes.iter().all(|id| original.nodes.contains_key(id)),
        "Visual template use site no longer matches its graph"
    );
    let input_by_pin: BTreeMap<_, _> = usage
        .input_ports
        .iter()
        .map(|port| (port.pin, port.name.as_str()))
        .collect();
    let output_by_pin: BTreeMap<_, _> = usage
        .output_ports
        .iter()
        .map(|port| (port.pin, port.name.as_str()))
        .collect();
    let mut external = Vec::new();
    for link in &original.links {
        let from_inside = usage.nodes.contains(&link.from.node);
        let to_inside = usage.nodes.contains(&link.to.node);
        match (from_inside, to_inside) {
            (false, true) => {
                let name = input_by_pin.get(&link.to).context(
                    "Cannot update: a connected input is outside the template interface",
                )?;
                external.push(BoundaryConnection {
                    input: true,
                    name: (*name).to_owned(),
                    external: link.from,
                    route: original
                        .routes
                        .iter()
                        .find(|route| route.link == *link)
                        .cloned(),
                });
            }
            (true, false) => {
                let name = output_by_pin.get(&link.from).context(
                    "Cannot update: a connected output is outside the template interface",
                )?;
                external.push(BoundaryConnection {
                    input: false,
                    name: (*name).to_owned(),
                    external: link.to,
                    route: original
                        .routes
                        .iter()
                        .find(|route| route.link == *link)
                        .cloned(),
                });
            }
            _ => {}
        }
    }

    let checks_to_remove: BTreeSet<_> = original
        .visual_template_uses
        .iter()
        .filter(|candidate| !candidate.nodes.is_disjoint(&usage.nodes))
        .filter(|candidate| {
            candidate.root == usage.root
                && candidate.template_id == usage.template_id
                && candidate.version == usage.version
                || candidate.nodes.len() < usage.nodes.len()
                    && candidate.nodes.is_subset(&usage.nodes)
        })
        .filter_map(|candidate| candidate.constraint_check)
        .collect();
    let mut graph = original.clone();
    for check in &checks_to_remove {
        remove_constraint_check(&mut graph, *check)?;
    }
    let mut removed = usage.nodes.clone();
    removed.extend(checks_to_remove);
    graph
        .visual_template_uses
        .retain(|candidate| candidate.nodes.is_disjoint(&usage.nodes));
    graph
        .links
        .retain(|link| !removed.contains(&link.from.node) && !removed.contains(&link.to.node));
    graph
        .routes
        .retain(|route| graph.links.contains(&route.link));
    graph.nodes.retain(|id, _| !removed.contains(id));
    graph.notes.retain(|id, _| !removed.contains(id));
    for fold in &mut graph.folds {
        fold.members.retain(|id| !removed.contains(id));
    }
    graph.folds.retain(|fold| !fold.members.is_empty());
    for bookmark in &mut graph.bookmarks {
        if bookmark.node.is_some_and(|node| removed.contains(&node)) {
            bookmark.node = None;
        }
    }

    let mut position = [f32::INFINITY; 2];
    for id in &usage.nodes {
        let node = original
            .nodes
            .get(id)
            .context("Visual template node disappeared")?;
        for (axis, value) in position.iter_mut().enumerate() {
            *value = value.min(node.position[axis]);
        }
    }
    let mut expanded = expand_graph(&graph, definition, position, arguments)?;
    for connection in external {
        let ports = if connection.input {
            &definition.input_ports
        } else {
            &definition.output_ports
        };
        let port = ports
            .iter()
            .find(|port| port.name == connection.name)
            .with_context(|| {
                format!(
                    "Cannot update: connected {} port ‘{}’ was removed",
                    if connection.input { "input" } else { "output" },
                    connection.name
                )
            })?;
        let expanded_node = expanded
            .remap
            .get(&port.node)
            .context("Updated template boundary refers to a missing node")?;
        let boundary = Pin {
            node: *expanded_node,
            slot: port.slot,
        };
        let link = if connection.input {
            Link {
                from: connection.external,
                to: boundary,
            }
        } else {
            Link {
                from: boundary,
                to: connection.external,
            }
        };
        expanded.graph.connect(link).with_context(|| {
            format!(
                "Cannot reconnect updated template port ‘{}’",
                connection.name
            )
        })?;
        if let Some(mut route) = connection.route {
            route.link = link;
            expanded.graph.routes.push(route);
        }
    }
    expanded.graph.validate_saved()?;
    Ok(expanded)
}

impl Editor {
    pub(super) fn expand_visual_macro(
        &mut self,
        definition: Definition,
        position: [f32; 2],
        arguments: &BTreeMap<String, syn::Type>,
    ) -> Result<usize> {
        let path = library_path(self)?;
        let (library, _) = read(&path)?;
        let revision = (definition.id.clone(), definition.version);
        ensure!(
            library
                .macros
                .iter()
                .any(|item| item.id == revision.0 && item.version == revision.1),
            "This visual template revision is no longer available"
        );
        let definitions: BTreeMap<_, _> = library
            .macros
            .iter()
            .map(|item| ((item.id.clone(), item.version), item))
            .collect();
        let depth = template_depth(
            &revision,
            &definitions,
            &mut BTreeSet::new(),
            &mut BTreeMap::new(),
        )?;
        ensure!(
            depth <= MAX_TEMPLATE_EXPANSION_DEPTH,
            "Visual template nesting exceeds the limit of {MAX_TEMPLATE_EXPANSION_DEPTH}"
        );
        let expanded = expand_graph(&self.graph, &definition, position, arguments)?;
        let instance = expanded
            .selected
            .first()
            .copied()
            .context("Visual macro contains no graph nodes")?;
        let count = expanded.selected.len() + usize::from(expanded.constraint_check.is_some());
        self.graph = expanded.graph;
        self.selected = Some(instance);
        self.canvas_state.selection = expanded.selected;
        self.panel.menu = None;
        self.changed();
        self.status = expanded_status(&definition, count);
        Ok(count)
    }
}

#[cfg(test)]
#[path = "visual_macro_tests.rs"]
mod tests;

pub(super) fn actions(editor: &Editor) -> Result<Vec<super::node_catalog::NodeAction>> {
    if editor.document.is_none() {
        return Ok(Vec::new());
    }
    let path = library_path(editor)?;
    let (library, _) = read(&path)?;
    Ok(latest_definitions(&library)
        .into_iter()
        .map(super::node_catalog::NodeAction::visual_macro)
        .collect())
}

fn library_path(editor: &Editor) -> Result<PathBuf> {
    let document = editor
        .document
        .as_ref()
        .context("Open a Rust function first")?;
    let root = editor
        .project
        .as_ref()
        .map(|project| project.workspace_root.clone())
        .or_else(|| document.path.parent().map(PathBuf::from))
        .context("Cannot locate the project for its visual macro library")?;
    Ok(root.join(".rust-blueprint").join("visual-macros.json"))
}

struct TemplateUseSite {
    path: PathBuf,
    function: String,
    occurrence: usize,
    root: NodeId,
    version: u32,
}

fn template_use_sites(editor: &Editor, template_id: &str) -> Result<Vec<TemplateUseSite>> {
    let active_document = editor
        .document
        .as_ref()
        .context("Open a Rust function first")?;
    let root = editor
        .project
        .as_ref()
        .map(|project| project.workspace_root.clone())
        .or_else(|| active_document.path.parent().map(PathBuf::from))
        .context("Cannot locate the project for its visual macro library")?
        .canonicalize()?;
    let active_path = active_document.path.canonicalize()?;
    let active_function = active_document
        .functions
        .items
        .get(editor.function)
        .context("Current function no longer exists")?;
    let active_occurrence = active_document.functions.items[..editor.function]
        .iter()
        .filter(|function| function.name == active_function.name)
        .count();

    let mut paths = editor.files.clone();
    paths.push(active_document.path.clone());
    paths.sort();
    paths.dedup();
    let mut sites = Vec::new();
    for path in paths {
        if !path.extension().is_some_and(|extension| extension == "rs") {
            continue;
        }
        let Ok(canonical) = path.canonicalize() else {
            continue;
        };
        if !canonical.starts_with(&root) {
            continue;
        }
        if canonical == active_path {
            for (name, occurrence, graph) in active_document.template_use_graphs() {
                if name == active_function.name && occurrence == active_occurrence {
                    continue;
                }
                push_template_use_sites(
                    &mut sites,
                    &canonical,
                    name,
                    occurrence,
                    graph,
                    template_id,
                );
            }
        } else if let Ok(document) = super::Document::for_search(&canonical) {
            for (name, occurrence, graph) in document.template_use_graphs() {
                push_template_use_sites(
                    &mut sites,
                    &canonical,
                    name,
                    occurrence,
                    graph,
                    template_id,
                );
            }
        }
    }
    push_template_use_sites(
        &mut sites,
        &active_path,
        &active_function.name,
        active_occurrence,
        &editor.graph,
        template_id,
    );
    sites.sort_by(|left, right| {
        (&left.path, &left.function, left.occurrence, left.root).cmp(&(
            &right.path,
            &right.function,
            right.occurrence,
            right.root,
        ))
    });
    sites.dedup_by(|left, right| {
        left.path == right.path
            && left.function == right.function
            && left.occurrence == right.occurrence
            && left.root == right.root
            && left.version == right.version
    });
    Ok(sites)
}

fn push_template_use_sites(
    sites: &mut Vec<TemplateUseSite>,
    path: &std::path::Path,
    function: &str,
    occurrence: usize,
    graph: &Graph,
    template_id: &str,
) {
    sites.extend(
        graph
            .visual_template_uses
            .iter()
            .filter(|usage| usage.template_id == template_id)
            .map(|usage| TemplateUseSite {
                path: path.to_owned(),
                function: function.to_owned(),
                occurrence,
                root: usage.root,
                version: usage.version,
            }),
    );
}

fn use_for_node(graph: &Graph, node: NodeId) -> Option<&VisualTemplateUse> {
    graph
        .visual_template_uses
        .iter()
        .filter(|usage| usage.nodes.contains(&node))
        .min_by_key(|usage| usage.nodes.len())
}

pub(super) struct TemplateOrigin {
    pub(super) name: String,
    pub(super) version: u32,
    pub(super) definition_node: NodeId,
}

pub(super) fn definition_origin(graph: &Graph, node: NodeId) -> Option<TemplateOrigin> {
    let usage = graph
        .visual_template_uses
        .iter()
        .filter(|usage| {
            usage.constraint_check == Some(node)
                || usage
                    .source_nodes
                    .values()
                    .any(|instance| *instance == node)
        })
        .min_by_key(|usage| usage.nodes.len())?;
    let definition_node = usage
        .source_nodes
        .iter()
        .find(|(_, instance)| **instance == node)
        .map(|(source, _)| *source)
        .or_else(|| {
            usage
                .source_nodes
                .iter()
                .find(|(_, instance)| **instance == usage.root)
                .map(|(source, _)| *source)
        })
        .or_else(|| usage.source_nodes.keys().next().copied())?;
    Some(TemplateOrigin {
        name: usage.template_name.clone(),
        version: usage.version,
        definition_node,
    })
}

pub(super) fn diagnostic_location(graph: &Graph, node: NodeId) -> Option<String> {
    let origin = definition_origin(graph, node)?;
    Some(format!(
        "Visual template ‘{}’ v{} · .rust-blueprint/visual-macros.json · definition node #{}",
        origin.name, origin.version, origin.definition_node.0
    ))
}

fn update_available(usage: &VisualTemplateUse, latest_version: u32) -> bool {
    latest_version > usage.version
        && usage
            .deferred_latest
            .is_none_or(|deferred| deferred < latest_version)
}

fn keep_template_revision(
    graph: &mut Graph,
    usage: &VisualTemplateUse,
    latest_version: u32,
) -> Result<()> {
    ensure!(
        update_available(usage, latest_version),
        "No newer visual template revision to keep aside"
    );
    let current = graph
        .visual_template_uses
        .iter_mut()
        .find(|candidate| {
            candidate.root == usage.root
                && candidate.template_id == usage.template_id
                && candidate.version == usage.version
        })
        .context("Visual template use site disappeared")?;
    current.deferred_latest = Some(latest_version);
    Ok(())
}

fn make_template_local(graph: &mut Graph, usage: &VisualTemplateUse) -> Result<()> {
    let before = graph.visual_template_uses.len();
    graph
        .visual_template_uses
        .retain(|candidate| candidate.nodes.is_disjoint(&usage.nodes));
    ensure!(
        before > graph.visual_template_uses.len(),
        "Visual template use site disappeared"
    );
    if let Some(check) = usage.constraint_check
        && let Some(note) = graph.notes.get_mut(&check)
    {
        *note = format!(
            "Local compile-time type contract copied from visual template ‘{}’ v{}.",
            usage.template_name, usage.version
        );
    }
    Ok(())
}

pub(super) fn outdated_use(editor: &Editor, node: NodeId) -> Option<(String, u32, u32)> {
    let usage = use_for_node(&editor.graph, node)?;
    let (library, _) = read(&library_path(editor).ok()?).ok()?;
    let latest = latest_definitions(&library)
        .into_iter()
        .find(|definition| definition.id == usage.template_id)?;
    update_available(usage, latest.version).then(|| (latest.name, usage.version, latest.version))
}

fn editable(editor: &Editor) -> Result<()> {
    if let Some(reason) = editor
        .document
        .as_ref()
        .and_then(super::Document::read_only_reason)
    {
        anyhow::bail!("Read only. {reason}");
    }
    Ok(())
}

impl Editor {
    pub(super) fn update_visual_template_use(&mut self, node: NodeId) -> Result<()> {
        editable(self)?;
        let usage = use_for_node(&self.graph, node)
            .context("Selected node is not part of a visual template expansion")?
            .clone();
        let (library, _) = read(&library_path(self)?)?;
        let definition = latest_definitions(&library)
            .into_iter()
            .find(|definition| definition.id == usage.template_id)
            .context("Visual template no longer exists in the project library")?;
        ensure!(
            definition.version > usage.version,
            "Visual template is already at its latest version"
        );
        let argument_source = usage
            .type_arguments
            .iter()
            .filter(|(name, _)| {
                definition
                    .type_parameters
                    .iter()
                    .any(|parameter| parameter.name == name.as_str())
            })
            .map(|(name, ty)| format!("{name} = {ty}"))
            .collect::<Vec<_>>()
            .join(", ");
        let arguments = parse_type_arguments(&definition.type_parameters, &argument_source)?;
        let expanded = update_graph_instance(&self.graph, &usage, &definition, &arguments)?;
        let count = expanded.selected.len() + usize::from(expanded.constraint_check.is_some());
        self.graph = expanded.graph;
        self.selected = expanded.selected.first().copied();
        self.canvas_state.selection = expanded.selected;
        self.panel.menu = None;
        self.changed();
        self.status = format!(
            "Updated ‘{}’ from v{} to v{} using {} node(s).",
            definition.name, usage.version, definition.version, count
        );
        Ok(())
    }

    pub(super) fn keep_visual_template_use(&mut self, node: NodeId) -> Result<()> {
        editable(self)?;
        let usage = use_for_node(&self.graph, node)
            .context("Selected node is not part of a visual template expansion")?
            .clone();
        let (library, _) = read(&library_path(self)?)?;
        let latest = latest_definitions(&library)
            .into_iter()
            .find(|definition| definition.id == usage.template_id)
            .context("Visual template no longer exists in the project library")?;
        keep_template_revision(&mut self.graph, &usage, latest.version)?;
        self.changed();
        self.status = format!(
            "Kept ‘{}’ v{}; it will stay pinned while v{} is available.",
            latest.name, usage.version, latest.version
        );
        Ok(())
    }

    pub(super) fn make_visual_template_local(&mut self, node: NodeId) -> Result<()> {
        editable(self)?;
        let usage = use_for_node(&self.graph, node)
            .context("Selected node is not part of a visual template expansion")?
            .clone();
        make_template_local(&mut self.graph, &usage)?;
        self.changed();
        self.status = format!(
            "‘{}’ v{} is now a local copy. Its nodes remain editable.",
            usage.template_name, usage.version
        );
        Ok(())
    }
}

pub(super) fn expanded_status(definition: &Definition, count: usize) -> String {
    let mut status = format!(
        "Expanded visual macro ‘{}’ v{} into {count} node(s).",
        definition.name, definition.version
    );
    let inputs = port_names(&definition.input_ports, &definition.inputs);
    let outputs = port_names(&definition.output_ports, &definition.outputs);
    if !inputs.is_empty() {
        status.push_str(&format!(" Reconnect inputs: {}.", inputs.join(", ")));
    }
    if !outputs.is_empty() {
        status.push_str(&format!(" Reconnect outputs: {}.", outputs.join(", ")));
    }
    status
}

fn port_names(ports: &[MacroPort], legacy: &[String]) -> Vec<String> {
    if ports.is_empty() {
        legacy.to_vec()
    } else {
        ports.iter().map(|port| port.name.clone()).collect()
    }
}

pub(super) fn signature(definition: &Definition) -> String {
    let describe_ports = |ports: &[MacroPort], legacy: &[String]| {
        if ports.is_empty() {
            return port_names(ports, legacy).join(", ");
        }
        ports
            .iter()
            .map(|port| {
                let name = if port.kind == PortKind::Execution {
                    format!("{} · exec", port.name)
                } else {
                    port.type_constraint
                        .as_ref()
                        .map_or_else(|| port.name.clone(), |ty| format!("{}: {ty}", port.name))
                };
                name
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let generics = definition
        .type_parameters
        .iter()
        .map(|parameter| {
            if parameter.bounds.is_empty() {
                parameter.name.clone()
            } else {
                format!("{}: {}", parameter.name, parameter.bounds.join(" + "))
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{} v{} · inputs ({}) → outputs ({}){}",
        definition.name,
        definition.version,
        describe_ports(&definition.input_ports, &definition.inputs),
        describe_ports(&definition.output_ports, &definition.outputs),
        if generics.is_empty() {
            String::new()
        } else {
            format!(" · types <{generics}>")
        }
    )
}

impl Editor {
    pub(super) fn save_visual_macro(&mut self, name: &str, type_parameters: &str) -> Result<()> {
        ensure!(self.document.is_some(), "Open a Rust function first");
        if let Some(reason) = self
            .document
            .as_ref()
            .and_then(super::Document::read_only_reason)
        {
            anyhow::bail!("Read only. {reason}");
        }
        let name = name.trim();
        ensure!(!name.is_empty(), "Enter a visual macro name");
        ensure!(
            name.chars().count() <= 120 && !name.chars().any(char::is_control),
            "Visual macro names must be at most 120 characters and contain no control characters"
        );
        let mut fragment = self.capture_selection()?;
        ensure!(
            !fragment.nodes.is_empty(),
            "Select at least one node to create a visual macro"
        );
        let selected: BTreeSet<_> = fragment.nodes.keys().copied().collect();
        let (input_ports, output_ports) = boundary_ports(&self.graph, &selected)?;
        let inputs = input_ports.iter().map(|port| port.name.clone()).collect();
        let outputs = output_ports.iter().map(|port| port.name.clone()).collect();
        let type_parameters = parse_type_parameters(type_parameters)?;
        let root = self
            .project
            .as_ref()
            .map(|project| project.workspace_root.clone())
            .or_else(|| {
                self.document
                    .as_ref()
                    .and_then(|document| document.path.parent())
                    .map(PathBuf::from)
            })
            .context("Cannot locate the project for its visual macro library")?;
        let path = root.join(".rust-blueprint").join("visual-macros.json");
        let parent = path
            .parent()
            .context("Visual macro library has no parent")?;
        fs::create_dir_all(parent)?;
        let (mut library, before) = read(&path)?;
        let normalized = name.to_lowercase();
        let previous = library
            .macros
            .iter()
            .filter(|item| item.name.to_lowercase() == normalized)
            .max_by_key(|item| item.version);
        let (id, version) = if let Some(previous) = previous {
            (
                previous.id.clone(),
                previous
                    .version
                    .checked_add(1)
                    .context("Visual template version limit reached")?,
            )
        } else {
            (template_id(name), 1)
        };
        fragment
            .visual_template_uses
            .retain(|usage| usage.template_id != id);
        let dependencies = fragment_dependencies(&fragment)
            .into_iter()
            .filter(|dependency| dependency.template_id != id)
            .collect();
        let definition = Definition {
            id: id.clone(),
            version,
            name: name.to_owned(),
            fragment,
            inputs,
            outputs,
            input_ports,
            output_ports,
            type_parameters,
            dependencies,
        };
        library.macros.push(definition.clone());
        validate_library(&library)?;
        let older_uses = if version > 1 {
            template_use_sites(self, &id)?
                .into_iter()
                .filter(|site| site.version < version)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut after = serde_json::to_string_pretty(&library)?;
        after.push('\n');
        let edit = history::FileEdit {
            path,
            before,
            after,
        };
        history::apply_files(std::slice::from_ref(&edit), true)?;
        self.edit_history.record(history::EditTransaction {
            explorer: None,
            graph_before: None,
            graph_after: None,
            files: vec![edit],
            label: if version == 1 {
                "Create visual macro".into()
            } else {
                "Create visual macro revision".into()
            },
        });
        self.status = if version > 1 {
            let details = older_uses
                .iter()
                .take(3)
                .map(|site| {
                    format!(
                        "{}::{}#{} at node {} (v{})",
                        site.path.display(),
                        site.function,
                        site.occurrence + 1,
                        site.root.0,
                        site.version
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let more = older_uses.len().saturating_sub(3);
            format!(
                "Saved ‘{name}’ v{version}. {} use site(s) remain pinned to older versions{}.",
                older_uses.len(),
                if details.is_empty() {
                    String::new()
                } else if more > 0 {
                    format!(": {details}; {more} more")
                } else {
                    format!(": {details}")
                }
            )
        } else if definition.input_ports.is_empty() && definition.output_ports.is_empty() {
            format!("Saved visual macro ‘{name}’ v{version} to the project library.")
        } else {
            format!(
                "Saved visual macro ‘{name}’ v{version}. Its boundary ports will need reconnecting after expansion."
            )
        };
        Ok(())
    }
}
