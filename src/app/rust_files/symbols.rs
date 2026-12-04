use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};
use quote::ToTokens;

use super::Editor;
use crate::{
    graph::{Graph, Kind, Link, NodeId, RustAction, Signal},
    project::reverse::{Functions, MemberKind},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CreateKind {
    Function,
    HttpHandler,
    Local,
    Constant,
    Static,
    Macro,
}

impl CreateKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Function => "Function",
            Self::HttpHandler => "HTTP handler",
            Self::Local => "Local variable",
            Self::Constant => "Module constant",
            Self::Static => "Static variable",
            Self::Macro => "Macro",
        }
    }
}

pub(super) struct SymbolForm {
    pub kind: CreateKind,
    pub owner: Option<String>,
    pub receiver: &'static str,
    pub name: String,
    pub ty: String,
    pub value: String,
    pub mutable: bool,
    pub crate_visible: bool,
    pub json_request: bool,
    pub error: String,
}

impl SymbolForm {
    pub fn new(kind: CreateKind) -> Self {
        Self {
            kind,
            owner: None,
            receiver: "&self",
            name: String::new(),
            ty: "i64".into(),
            value: if kind == CreateKind::Macro {
                "() => { () };".into()
            } else {
                "0".into()
            },
            mutable: false,
            crate_visible: false,
            json_request: true,
            error: String::new(),
        }
    }
}

pub(super) enum SymbolEdit<'a> {
    Create(&'a SymbolForm),
    DeleteFunction(usize),
    DeleteMember(usize),
    CreateType(&'a [String], &'a crate::project::custom_types::TypeSettings),
    DeleteType(&'a str),
}

impl Editor {
    pub(in crate::app) fn refresh_local_variable_types(&mut self, id: NodeId) {
        let Some(crate::graph::LocalBinding::Named {
            name,
            rust_type,
            by_ref,
            ..
        }) = self
            .graph
            .nodes
            .get(&id)
            .and_then(|node| node.local_binding.as_ref())
        else {
            return;
        };
        let name = name.clone();
        let ambiguous = self
            .graph
            .nodes
            .values()
            .filter(|node| local_name(node).as_deref() == Some(&name))
            .count()
            > 1;
        let ty = (!ambiguous && !by_ref && !rust_type.is_empty()).then(|| rust_type.clone());
        let mut affected = BTreeSet::from([id]);
        for (&id, node) in &mut self.graph.nodes {
            let Some(syntax) = &mut node.syntax else {
                continue;
            };
            if (node.kind == Kind::RustSyntax
                && syntax.title == format!("Get · {name}")
                && node.value == name)
                || (node.kind == Kind::VariableSet
                    && syntax.fragments.first() == Some(&format!("{name} = ")))
            {
                syntax.rust_type.clone_from(&ty);
                affected.insert(id);
            }
        }
        let invalid: BTreeSet<_> = self
            .graph
            .links
            .iter()
            .enumerate()
            .filter_map(|(index, &link)| {
                ((affected.contains(&link.from.node) || affected.contains(&link.to.node))
                    && self.graph.check_link(link).is_err())
                .then_some(index)
            })
            .collect();
        let mut index = 0;
        self.graph.links.retain(|_| {
            let keep = !invalid.contains(&index);
            index += 1;
            keep
        });
        self.canvas.linking = None;
        self.node_menu = None;
        if !invalid.is_empty() {
            self.status = format!("Removed {} incompatible variable links", invalid.len());
        }
    }

    pub(in crate::app) fn variable_type_names(&self) -> Vec<String> {
        let mut choices: BTreeSet<String> = crate::app::type_picker::VALUE_TYPES
            .iter()
            .map(|ty| (*ty).into())
            .collect();
        let libraries = self
            .libraries
            .index
            .values()
            .map(|library| &library.types)
            .chain(self.catalog.library().map(|library| &library.types));
        for types in libraries {
            for (name, docs) in types {
                if !docs.signature.contains('<')
                    && ["struct ", "enum ", "type "]
                        .iter()
                        .any(|keyword| docs.signature.contains(keyword))
                {
                    choices.insert(name.clone());
                }
            }
        }
        if let Some(active) = self.rust_files.active {
            let file = &self.rust_files.files[active];
            if let Ok(source) = syn::parse_file(&file.source) {
                let mut items = source.items.as_slice();
                for part in self
                    .rust_files
                    .current_function()
                    .map_or(&[][..], |function| function.module_path())
                {
                    let nested = items.iter().find_map(|item| match item {
                        syn::Item::Mod(module) if module.ident == part.as_str() => {
                            module.content.as_ref().map(|(_, items)| items.as_slice())
                        }
                        _ => None,
                    });
                    items = nested.unwrap_or(&[]);
                }
                for item in items {
                    let named = match item {
                        syn::Item::Struct(item) => Some((&item.ident, &item.generics)),
                        syn::Item::Enum(item) => Some((&item.ident, &item.generics)),
                        syn::Item::Type(item) => Some((&item.ident, &item.generics)),
                        _ => None,
                    };
                    if let Some((name, generics)) = named
                        && generics.params.is_empty()
                    {
                        choices.insert(name.to_string());
                    }
                }
            }
        }
        for node in self.graph.nodes.values() {
            for input in &node.entry_inputs {
                if !input.rust_type.is_empty() {
                    choices.insert(input.rust_type.clone());
                }
            }
            if let Some(crate::graph::LocalBinding::Named { rust_type, .. }) = &node.local_binding
                && !rust_type.is_empty()
            {
                choices.insert(rust_type.clone());
            }
        }
        choices.into_iter().collect()
    }

    pub(super) fn edit_symbol(&mut self, edit: SymbolEdit<'_>) -> Result<()> {
        if let SymbolEdit::DeleteFunction(index) = edit {
            self.check_http_deletion(index)?;
        }
        let active = self.rust_files.active.context("Open a Rust file first")?;
        let mut http_views = self.http_view_snapshots(active);
        let file = &self.rust_files.files[active];
        let excluded = match edit {
            SymbolEdit::DeleteFunction(index) => Some(index),
            _ => None,
        };
        let mut draft = file.render_excluding(self.active_rust_edit(active), excluded)?;
        let symbols = Functions::parse(&draft)?;
        let newline = if draft.contains("\r\n") { "\r\n" } else { "\n" };
        let mut selected = file.selected;
        match edit {
            SymbolEdit::Create(form) => {
                let name = syn::parse_str::<syn::Ident>(&form.name)
                    .context("Enter a valid Rust identifier")?;
                let qualified = name.to_string();
                let bare = qualified.trim_start_matches("r#");
                let same_name = |name: &str| name.trim_start_matches("r#") == bare;
                match form.kind {
                    CreateKind::Function if form.owner.is_some() => {
                        let owner = form.owner.as_ref().context("Select a type")?;
                        let target = symbols
                            .method_targets
                            .get(owner)
                            .context("The selected type has changed")?;
                        ensure!(
                            !symbols
                                .items
                                .iter()
                                .any(|function| function.owner.as_ref() == Some(owner)
                                    && function.inherent()
                                    && function.name.rsplit("::").next().is_some_and(same_name)),
                            "A function named {name} already exists on {owner}"
                        );
                        let visibility = if form.crate_visible {
                            "pub(crate) "
                        } else {
                            ""
                        };
                        target.insert(
                            &mut draft,
                            &format!("{visibility}fn {name}({})", form.receiver),
                            newline,
                        )?;
                        selected = Some(
                            symbols
                                .items
                                .partition_point(|f| f.item_range.start < target.end_position()),
                        );
                    }
                    CreateKind::Function | CreateKind::HttpHandler => {
                        ensure!(
                            !symbols.items.iter().any(|item| same_name(&item.name))
                                && !symbols
                                    .members
                                    .iter()
                                    .any(|item| item.kind != MemberKind::Macro
                                        && same_name(&item.name)),
                            "A module item named {name} already exists"
                        );
                        let visibility = if form.crate_visible {
                            "pub(crate) "
                        } else {
                            ""
                        };
                        if form.kind == CreateKind::HttpHandler {
                            let (mut graph, args) = if form.json_request {
                                (Graph::http_echo()?, "body: String")
                            } else {
                                (Graph::http_health()?, "")
                            };
                            let body = crate::compiler::generate_body(&graph)?;
                            let canvas = crate::canvas::Canvas::arrange_imported(&mut graph);
                            http_views.push((qualified, graph, canvas.saved_view()));
                            draft.push_str(&format!("{newline}{newline}pub(crate) async fn {name}({args}) -> axum::response::Response {{\n{body}}}{newline}"));
                        } else {
                            draft.push_str(&format!(
                                "{newline}{newline}{visibility}fn {name}() {{}}{newline}"
                            ));
                        }
                        selected = Some(symbols.items.len());
                    }
                    CreateKind::Local | CreateKind::Constant | CreateKind::Static => {
                        let ty = form.ty.trim();
                        let value = form.value.trim();
                        syn::parse_str::<syn::Type>(ty).context("Enter a valid Rust type")?;
                        syn::parse_str::<syn::Expr>(value).context("Enter a valid initializer")?;
                        match form.kind {
                            CreateKind::Local => {
                                let function = selected
                                    .and_then(|index| symbols.items.get(index))
                                    .context("Select a function first")?;
                                ensure!(
                                    !self.graph.nodes.values().any(|node| local_name(node)
                                        .is_some_and(|name| same_name(&name))),
                                    "A local binding named {name} already exists"
                                );
                                let mutable = if form.mutable { "mut " } else { "" };
                                function.insert_local(
                                    &mut draft,
                                    &format!("let {mutable}{name}: {ty} = {value};"),
                                )?;
                            }
                            CreateKind::Constant | CreateKind::Static => {
                                let lazy = crate::app::type_picker::needs_lazy_initialization(ty);
                                ensure!(
                                    form.kind != CreateKind::Constant || !lazy,
                                    "Hash maps require runtime initialization. Create a local or static variable."
                                );
                                ensure!(
                                    !symbols.items.iter().any(|item| same_name(&item.name))
                                        && !symbols
                                            .members
                                            .iter()
                                            .any(|item| item.kind != MemberKind::Macro
                                                && same_name(&item.name)),
                                    "A module item named {name} already exists"
                                );
                                let keyword = if form.kind == CreateKind::Constant {
                                    "const"
                                } else {
                                    "static"
                                };
                                if lazy {
                                    draft.push_str(&format!(
                                        "{newline}{newline}static {name}: std::sync::LazyLock<{ty}> = std::sync::LazyLock::new(|| {value});{newline}"
                                    ));
                                } else {
                                    draft.push_str(&format!(
                                        "{newline}{newline}{keyword} {name}: {ty} = {value};{newline}"
                                    ));
                                }
                            }
                            CreateKind::Function | CreateKind::HttpHandler | CreateKind::Macro => {
                                unreachable!()
                            }
                        }
                    }
                    CreateKind::Macro => {
                        ensure!(!symbols.members.iter().any(|item| item.kind == MemberKind::Macro && same_name(&item.name)),
                            "A macro named {name} already exists");
                        let rules = form.value.trim();
                        ensure!(!rules.is_empty(), "Add a macro rule");
                        let rules = rules.replace("\r\n", "\n").replace('\n', newline);
                        let item = format!(
                            "macro_rules! {name} {{{newline}    {rules}{newline}}}{newline}{newline}"
                        );
                        syn::parse_str::<syn::ItemMacro>(&item)
                            .context("Invalid macro definition")?;
                        let position = symbols.first_item.unwrap_or(draft.len());
                        draft.insert_str(position, &format!("{newline}{item}"));
                    }
                }
            }
            SymbolEdit::DeleteFunction(index) => {
                let function = symbols.items.get(index).context("Missing Rust function")?;
                draft.replace_range(function.item_range.clone(), "");
                selected = selected.and_then(|current| {
                    if symbols.items.len() == 1 {
                        None
                    } else if current > index
                        || (current == index && index + 1 == symbols.items.len())
                    {
                        Some(current - 1)
                    } else {
                        Some(current)
                    }
                });
            }
            SymbolEdit::DeleteMember(index) => {
                let member = symbols.members.get(index).context("Missing Rust item")?;
                draft.replace_range(member.range.clone(), "");
            }
            SymbolEdit::CreateType(scope, settings) => {
                draft = crate::project::custom_types::insert(&draft, scope, settings)?;
            }
            SymbolEdit::DeleteType(name) => {
                let definition = symbols
                    .types
                    .iter()
                    .find(|definition| definition.name == name)
                    .context("Missing type declaration")?;
                draft.replace_range(definition.range.clone(), "");
            }
        }
        let symbols = Functions::parse(&draft)?;
        let file = &mut self.rust_files.files[active];
        let fallback = file.replace_draft(draft, symbols, selected)?;
        file.restore_http_snapshots(http_views);
        let view = selected
            .and_then(|index| file.views.remove(&index))
            .or(fallback);
        if let Some(view) = view {
            self.graph = view.graph;
            self.baseline = view.baseline;
            self.canvas = view.canvas;
        } else {
            self.graph = Graph::empty();
            self.baseline = self.graph.clone();
            self.canvas = Default::default();
        }
        self.node_menu = None;
        self.rust_files.variable_drop = None;
        self.status = "Rust file modified".into();
        if matches!(edit, SymbolEdit::Create(form) if matches!(form.kind, CreateKind::Function | CreateKind::HttpHandler))
        {
            self.clear_type_selection();
            self.workspace.open(super::Pane::Graph);
            if matches!(edit, SymbolEdit::Create(form) if form.owner.is_some()) {
                self.canvas.select_only(None);
                self.details_filter.clear();
                self.workspace.open(super::Pane::Inspector);
            }
        }
        Ok(())
    }

    pub(super) fn delete_local(&mut self, id: NodeId) -> Result<()> {
        ensure!(
            self.graph.nodes.get(&id).and_then(local_name).is_some(),
            "Missing local variable"
        );
        let before = reachable(&self.graph);
        let previous = self
            .graph
            .links
            .iter()
            .find(|link| link.to.node == id && link.to.slot == 0)
            .copied();
        let next = self
            .graph
            .links
            .iter()
            .find(|link| link.from.node == id && link.from.slot == 0)
            .copied();
        let mut graph = self.graph.clone();
        graph.nodes.remove(&id);
        graph
            .links
            .retain(|link| link.from.node != id && link.to.node != id);
        if let (Some(previous), Some(next)) = (previous, next) {
            graph.connect(Link {
                from: previous.from,
                to: next.to,
            })?;
        }
        let after = reachable(&graph);
        graph
            .nodes
            .retain(|id, _| !before.contains(id) || after.contains(id));
        graph.links.retain(|link| {
            graph.nodes.contains_key(&link.from.node) && graph.nodes.contains_key(&link.to.node)
        });
        self.graph = graph;
        self.canvas.select_only(
            self.canvas
                .selected
                .filter(|id| self.graph.nodes.contains_key(id)),
        );
        self.canvas.linking = None;
        self.node_menu = None;
        Ok(())
    }
}

pub(super) fn local_name(node: &crate::graph::Node) -> Option<String> {
    if let Some(binding) = &node.local_binding {
        return Some(match binding {
            crate::graph::LocalBinding::Named { name, .. } => name.clone(),
            crate::graph::LocalBinding::Pattern(pattern) => pattern.clone(),
        });
    }
    if !matches!(
        node.kind,
        Kind::RustLet | Kind::RustLetElse | Kind::RustAction(RustAction::Declaration)
    ) {
        return None;
    }
    let syn::Stmt::Local(local) =
        syn::parse_str(&format!("{};", node.value.trim_end_matches(';'))).ok()?
    else {
        return None;
    };
    let pattern = match local.pat {
        syn::Pat::Type(typed) => *typed.pat,
        pattern => pattern,
    };
    Some(match pattern {
        syn::Pat::Ident(binding) => binding.ident.to_string(),
        pattern => pattern.to_token_stream().to_string(),
    })
}

fn reachable(graph: &Graph) -> BTreeSet<NodeId> {
    let mut visited = BTreeSet::new();
    let mut pending: Vec<_> = graph
        .nodes
        .iter()
        .filter_map(|(&id, node)| (node.kind == Kind::Start).then_some(id))
        .collect();
    while let Some(id) = pending.pop() {
        if visited.insert(id) {
            for edge in &graph.links {
                let flow = graph.nodes[&edge.from.node]
                    .pin(edge.from.slot, true)
                    .is_some_and(|(_, signal)| signal == Signal::Flow);
                if flow && edge.from.node == id {
                    pending.push(edge.to.node);
                } else if !flow && edge.to.node == id {
                    pending.push(edge.from.node);
                }
            }
        }
    }
    visited
}
