use super::{AddSymbol, Editor};
use crate::{gpui_editor::dock::Pane, graph::NodeId, project::reverse::MemberKind};
use anyhow::{Context as _, Result, bail};
use gpui::{Context, Div, MouseButton, Stateful, Window, div, prelude::*, px, rgb};

#[derive(Clone, PartialEq, Eq)]
pub(in crate::gpui_editor) enum ContextTarget {
    Function(usize),
    Local(NodeId),
    Member {
        key: String,
        kind: AddSymbol,
    },
    Type {
        key: String,
        kind: crate::project::custom_types::TypeKind,
    },
}

#[derive(Clone, Copy)]
enum ContextAction {
    AddConstant,
    Open,
    AddNode,
    Get,
    Set,
    FindReferences,
    Rename,
    MakeNode(usize),
    BreakNode,
    Delete,
    ConfirmDelete,
}

impl Editor {
    pub(super) fn context_row(
        &self,
        row: Stateful<Div>,
        target: ContextTarget,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let right_target = target.clone();
        let row = row.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |editor, _, _, cx| {
                editor.sidebar.confirm_delete_type = false;
                editor.sidebar.outline_context = Some(right_target.clone());
                editor.sidebar.outline_menu = None;
                cx.stop_propagation();
                cx.notify();
            }),
        );
        if self.sidebar.outline_context.as_ref() != Some(&target) {
            return row;
        }
        let menu = self.context_menu(target, cx);
        row.relative().child(
            div().absolute().left_0().top(px(24.)).child(
                gpui::deferred(gpui::anchored().anchor(gpui::Anchor::TopLeft).child(menu))
                    .with_priority(2),
            ),
        )
    }

    fn context_menu(&self, target: ContextTarget, cx: &mut Context<Self>) -> Div {
        let mut actions: Vec<(String, ContextAction)> = Vec::new();
        match target.clone() {
            ContextTarget::Function(index) if self.session.is_active_entrypoint(self.services.documents, index) => {
                actions.extend([
                    ("Open graph".into(), ContextAction::Open),
                    ("Find references".into(), ContextAction::FindReferences),
                ]);
            }
            ContextTarget::Function(_) => {
                actions.extend([
                    ("Open graph".into(), ContextAction::Open),
                    ("Add call node".into(), ContextAction::AddNode),
                    ("Find references".into(), ContextAction::FindReferences),
                    ("Rename".into(), ContextAction::Rename),
                ]);
            }
            ContextTarget::Local(id) => {
                actions.push(("Get node".into(), ContextAction::Get));
                if self.session.graph.nodes.get(&id).is_some_and(|node| {
                    matches!(
                        &node.local_binding,
                        Some(crate::graph::LocalBinding::Named { mutable: true, .. })
                    )
                }) {
                    actions.push(("Set node".into(), ContextAction::Set));
                }
                actions.extend([
                    ("Find references".into(), ContextAction::FindReferences),
                    ("Rename".into(), ContextAction::Rename),
                ]);
            }
            ContextTarget::Member { key: _, kind } => {
                if kind == AddSymbol::Trait {
                    actions.push(("Edit trait".into(), ContextAction::Open));
                } else if kind == AddSymbol::Macro {
                    actions.push(("Edit macro".into(), ContextAction::Open));
                    actions.push(("Add macro node".into(), ContextAction::AddNode));
                } else {
                    actions.push(("Get node".into(), ContextAction::Get));
                }
                actions.extend([
                    ("Find references".into(), ContextAction::FindReferences),
                    ("Rename".into(), ContextAction::Rename),
                ]);
            }
            ContextTarget::Type { key, kind } => {
                actions.push(("Edit type".into(), ContextAction::Open));
                if matches!(kind,crate::project::custom_types::TypeKind::Structure|crate::project::custom_types::TypeKind::Enum){
                    actions.push(("Add associated constant".into(),ContextAction::AddConstant));
                }
                if let Some(definition) = self.session
                    .document
                    .as_ref()
                    .and_then(|document| document.functions.types.iter().find(|ty| ty.name == key))
                {
                    if let Some(caller) = self.session
                        .document
                        .as_ref()
                        .and_then(|document| document.functions.items.get(self.session.function))
                        && caller.has_body()
                        && definition.scope == caller.module_path()
                    {
                        let constructors = definition.constructors();
                        for (index, constructor) in constructors.iter().enumerate() {
                            let title = if constructors.len() == 1 {
                                "Add Make node".to_owned()
                            } else {
                                format!("Add {}", constructor.title)
                            };
                            actions.push((title, ContextAction::MakeNode(index)));
                        }
                        if kind == crate::project::custom_types::TypeKind::Structure
                            && definition.generics().params.is_empty()
                            && definition.settings().is_ok_and(|settings| {
                                matches!(
                                    settings.body,
                                    crate::project::custom_types::TypeBody::Structure { fields, .. }
                                        if !fields.is_empty()
                                )
                            })
                        {
                            actions.push(("Add Break node".into(), ContextAction::BreakNode));
                        }
                    }
                }
                actions.extend([
                    ("Find references".into(), ContextAction::FindReferences),
                    ("Rename".into(), ContextAction::Rename),
                ]);
            }
        }

        if matches!(
            target,
            ContextTarget::Type { .. }
                | ContextTarget::Member {
                    kind: AddSymbol::Trait,
                    ..
                }
        ) {
            if self.sidebar.confirm_delete_type {
                actions = vec![("Confirm delete".into(), ContextAction::ConfirmDelete)];
            } else {
                let label = if matches!(target, ContextTarget::Type { .. }) {
                    "Delete type…"
                } else {
                    "Delete trait…"
                };
                actions.push((label.into(), ContextAction::Delete));
            }
        }
        let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
        let popup_bounds = bounds.clone();
        let outside_bounds = popup_bounds.clone();
        let mut menu = div()
            .occlude()
            .w(px(184.))
            .p_1()
            .bg(rgb(0x242527))
            .rounded_md()
            .border_1()
            .border_color(rgb(0x4e5054))
            .shadow_md()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(
                cx.listener(move |editor, event: &gpui::MouseDownEvent, _, cx| {
                    if !outside_bounds.get().contains(&event.position) {
                        editor.sidebar.outline_context = None;
                        cx.notify();
                    }
                }),
            );

        for (index, (label, action)) in actions.into_iter().enumerate() {
            let action_target = target.clone();
            menu = menu.child(
                div()
                    .id(("outline-context-action", index))
                    .h(px(25.))
                    .px_2()
                    .flex()
                    .items_center()
                    .text_color(rgb(0xe2e5e9))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x354b60)))
                    .child(label)
                    .on_click(cx.listener(move |editor, _, window, cx| {
                        editor.sidebar.outline_context = None;
                        let result = editor.context_action(&action_target, action, window, cx);
                        editor.report(result);
                        cx.notify();
                    })),
            );
        }
        menu.on_children_prepainted(move |children, _, _| {
            if let Some(bounds) = children.first() {
                popup_bounds.set(*bounds);
            }
        })
    }

    fn context_action(
        &mut self,
        target: &ContextTarget,
        action: ContextAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        match action {
            ContextAction::Delete => {
                self.sidebar.confirm_delete_type = true;
                self.sidebar.outline_context = Some(target.clone());
                return Ok(());
            }
            ContextAction::ConfirmDelete => {
                let doc = self.session.document.as_ref().context("Open a Rust file")?;
                let removing_active = matches!(target, ContextTarget::Member {key, kind: AddSymbol::Trait}
                    if doc.functions.items.get(self.session.function).is_some_and(|f|
                        f.is_trait_declaration() && f.owner.as_deref() == Some(key.as_str())));
                if removing_active && self.session.graph_needs_save() {
                    bail!("Save the active method before deleting its trait");
                }
                let reopen = removing_active.then(|| doc.path.clone());
                let source = remove_declaration(&doc.source, target)?;
                self.save_outline_source(source)?;
                if let Some(path) = reopen {
                    self.install_document(crate::gpui_editor::document::Document::open_with(self.services.documents, &path)?, None)?;
                }
                self.panel.outline = None;
                self.panel.symbol_name = None;
                self.sidebar.confirm_delete_type = false;
                return Ok(());
            }
            ContextAction::AddConstant => {
                let ContextTarget::Type{key,..}=target else {bail!("Select a type")};
                return self.begin_impl_constant(key,None,cx);
            }
            ContextAction::Open => return self.open_context_target(target, cx),
            ContextAction::AddNode => return self.add_context_node(target),
            ContextAction::Get => return self.add_context_variable(target, false),
            ContextAction::Set => return self.add_context_variable(target, true),
            ContextAction::FindReferences => return self.find_context_references(target, cx),
            ContextAction::Rename => match target {
                ContextTarget::Local(id) => {
                    self.select_local(*id, true);
                    let name = self.session.graph.nodes[id]
                        .local_binding
                        .as_ref()
                        .and_then(|binding| match binding {
                            crate::graph::LocalBinding::Named { name, .. } => Some(name.clone()),
                            _ => None,
                        })
                        .context("Variable no longer exists")?;
                    return self.start_local_name(*id, name, true, window, cx);
                }
                ContextTarget::Function(index) => {
                    let function = self.session
                        .document
                        .as_ref()
                        .and_then(|doc| doc.functions.items.get(*index))
                        .context("Function no longer exists")?;
                    return self.start_symbol_name(
                        AddSymbol::Function,
                        function.name.clone(),
                        true,
                        window,
                        cx,
                    );
                }
                ContextTarget::Member { key, kind } => {
                    return self.start_symbol_name(*kind, key.clone(), true, window, cx);
                }
                ContextTarget::Type { key, kind } => {
                    return self.start_symbol_name(
                        AddSymbol::Type(*kind),
                        key.clone(),
                        true,
                        window,
                        cx,
                    );
                }
            },
            ContextAction::MakeNode(index) => return self.add_type_constructor(target, index),
            ContextAction::BreakNode => return self.add_break_type_node(target),
        }
    }

    fn open_context_target(
        &mut self,
        target: &ContextTarget,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        match target {
            ContextTarget::Function(index) => {
                let doc = self.session.document.as_ref().context("Open a Rust file")?;
                if self.session.function == *index {
                    self.select_outline_properties();
                    self.panel.outline = None;
                    Ok(())
                } else {
                    let path = doc.path.clone();
                    self.open_source(&path, Some(*index))
                }
            }
            ContextTarget::Local(id) => {
                self.select_local(*id, true);
                Ok(())
            }
            ContextTarget::Member {
                key,
                kind: AddSymbol::Trait,
            } => self.select_trait(key, cx),
            ContextTarget::Member { key, kind } => self.begin_member(key, *kind, cx),
            ContextTarget::Type { key, .. } => self.select_outline_type(key, cx),
        }
    }

    fn add_context_node(&mut self, target: &ContextTarget) -> Result<()> {
        let document = self.session.document.as_ref().context("Open a Rust file")?;
        let caller = document
            .functions
            .items
            .get(self.session.function)
            .context("Select a function with a body")?;
        let symbol = match target {
            ContextTarget::Function(index) => {
                let function = document
                    .functions
                    .items
                    .get(*index)
                    .context("Function no longer exists")?;
                crate::gpui_editor::canvas::Symbol::Call(
                    function
                        .call_from(caller)
                        .context("Function is not available from this scope")?,
                )
            }
            ContextTarget::Member {
                key,
                kind: AddSymbol::Macro,
            } => {
                let member = document
                    .functions
                    .members
                    .iter()
                    .find(|member| member.name == *key && member.kind == MemberKind::Macro)
                    .context("Macro no longer exists")?;
                crate::gpui_editor::canvas::Symbol::member(member, caller, &document.source)
                    .context("Macro is not available from this scope")?
            }
            ContextTarget::Type { .. } => bail!("This type action does not create a call node"),
            _ => bail!("This symbol cannot be added as a node"),
        };
        let node = symbol.template(false)?;
        let position = self.canvas_position(self.canvas_center());
        let id = self.session.graph.place(node, position)?;
        self.selected = Some(id);
        self.canvas_state.selection.clear();
        self.changed();
        self.reveal_pane(Pane::Blueprint);
        Ok(())
    }

    fn add_context_variable(&mut self, target: &ContextTarget, set: bool) -> Result<()> {
        let symbol = match target {
            ContextTarget::Local(id) => self.session
                .graph
                .nodes
                .get(id)
                .and_then(|node| node.local_binding.as_ref())
                .and_then(crate::gpui_editor::canvas::Symbol::local)
                .context("Variable no longer exists")?,
            ContextTarget::Member { key, kind } => {
                let document = self.session.document.as_ref().context("Open a Rust file")?;
                let caller = document
                    .functions
                    .items
                    .get(self.session.function)
                    .context("Select a function with a body")?;
                let member = document
                    .functions
                    .members
                    .iter()
                    .find(|member| member.name == *key && AddSymbol::from(member.kind) == *kind)
                    .context("Variable no longer exists")?;
                crate::gpui_editor::canvas::Symbol::member(member, caller, &document.source)
                    .context("Variable is not available from this scope")?
            }
            _ => bail!("This symbol is not a variable"),
        };
        let node = symbol.template(set)?;
        let position = self.canvas_position(self.canvas_center());
        let id = self.session.graph.place(node, position)?;
        self.selected = Some(id);
        self.canvas_state.selection.clear();
        self.changed();
        self.reveal_pane(Pane::Blueprint);
        Ok(())
    }

    fn find_context_references(
        &mut self,
        target: &ContextTarget,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let document = self.session.document.as_ref().context("Open a Rust file")?;
        let source = self.session.live_source()?;
        let parsed = crate::project::reverse::Functions::parse(&source)?;
        let query_label = match target {
            ContextTarget::Function(index) => parsed
                .items
                .get(*index)
                .map(|function| function.name.clone())
                .context("Function no longer exists")?,
            ContextTarget::Member { key, .. } | ContextTarget::Type { key, .. } => key.clone(),
            ContextTarget::Local(id) => self.session
                .graph
                .nodes
                .get(id)
                .and_then(|node| node.local_binding.as_ref())
                .and_then(|binding| match binding {
                    crate::graph::LocalBinding::Named { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .context("Variable no longer exists")?,
        };
        let offset = match target {
            ContextTarget::Function(index) => parsed
                .items
                .get(*index)
                .map(|function| function.name_offset)
                .context("Function no longer exists")?,
            ContextTarget::Member {
                key,
                kind: AddSymbol::Trait,
            } => parsed
                .traits
                .iter()
                .find(|t| t.name == *key)
                .map(|t| t.name_offset)
                .context("Trait no longer exists")?,
            ContextTarget::Member { key, kind } => parsed
                .members
                .iter()
                .find(|member| member.name == *key && AddSymbol::from(member.kind) == *kind)
                .map(|member| member.name_offset)
                .context("Symbol no longer exists")?,
            ContextTarget::Type { key, .. } => parsed
                .types
                .iter()
                .find(|ty| ty.name == *key)
                .map(|ty| ty.name_offset)
                .context("Type no longer exists")?,
            ContextTarget::Local(id) => {
                let spans = document.source_spans(self.session.function, &self.session.graph)?;
                let name = self.session.graph.nodes[id]
                    .local_binding
                    .as_ref()
                    .and_then(|binding| match binding {
                        crate::graph::LocalBinding::Named { name, .. } => Some(name.as_str()),
                        _ => None,
                    })
                    .context("Variable no longer exists")?;
                super::rename::local_offset(&source, &spans, *id, name)?
            }
        };
        self.session.analyzer.request(
            &document.path,
            source,
            offset,
            super::super::analyzer::Query::References,
            document.revision().value(),
        )?;
        self.graph_references.clear();
        self.reference_query = Some(query_label);
        self.reference_type = match target {
            ContextTarget::Type { key, kind }
                if *kind == crate::project::custom_types::TypeKind::Structure =>
            {
                parsed.types.iter().find(|ty| ty.name == *key).map(|ty| {
                    super::super::references::TypeIdentity {
                        name: ty.name.clone(),
                        scope: ty.scope.clone(),
                    }
                })
            }
            _ => None,
        };
        self.show_tab(super::super::Tab::References);
        self.watch_jobs(cx);
        Ok(())
    }

    fn add_type_constructor(&mut self, target: &ContextTarget, index: usize) -> Result<()> {
        let ContextTarget::Type { key, .. } = target else {
            bail!("This action requires a type")
        };
        let document = self.session.document.as_ref().context("Open a Rust file")?;
        let caller = document
            .functions
            .items
            .get(self.session.function)
            .context("Select a function with a body")?;
        let definition = document
            .functions
            .types
            .iter()
            .find(|ty| ty.name == *key)
            .context("Type no longer exists")?;
        anyhow::ensure!(
            caller.has_body() && definition.scope == caller.module_path(),
            "Type constructors are only available in the declaring module"
        );
        let syntax = definition
            .constructors()
            .get(index)
            .cloned()
            .context("Type constructor is no longer available")?;
        let mut node = crate::graph::Node::new(crate::graph::Kind::RustSyntax);
        node.syntax = Some(syntax);
        node.struct_type = definition.path_from(caller.module_path());
        let id = self.session
            .graph
            .place(node, self.canvas_position(self.canvas_center()))?;
        self.selected = Some(id);
        self.canvas_state.selection.clear();
        self.changed();
        self.reveal_pane(Pane::Blueprint);
        Ok(())
    }

    fn add_break_type_node(&mut self, target: &ContextTarget) -> Result<()> {
        let ContextTarget::Type { key, .. } = target else {
            bail!("This action requires a type")
        };
        let document = self.session.document.as_ref().context("Open a Rust file")?;
        let caller = document
            .functions
            .items
            .get(self.session.function)
            .context("Select a function with a body")?;
        anyhow::ensure!(caller.has_body(), "Select a function with a body");
        let definition = document
            .functions
            .types
            .iter()
            .find(|ty| ty.name == *key)
            .context("Type no longer exists")?;
        let type_name = definition.path_from(caller.module_path());
        let fields = crate::project::projections::resolve(
            &type_name,
            None,
            &document.functions,
            caller.module_path(),
        )
        .context("No accessible fields")?
        .projections();
        let mut node = crate::graph::Node::break_struct(&type_name, fields);
        node.value.clone_from(&type_name);
        let id = self.session
            .graph
            .place(node, self.canvas_position(self.canvas_center()))?;
        self.selected = Some(id);
        self.canvas_state.selection.clear();
        self.changed();
        self.reveal_pane(Pane::Blueprint);
        Ok(())
    }
}

fn remove_declaration(source: &str, target: &ContextTarget) -> Result<String> {
    let parsed = super::Functions::parse(source)?;
    let ranges: Vec<_> = match target {
        ContextTarget::Type { key, kind } => parsed
            .types
            .iter()
            .filter(|t| t.name == *key && t.kind() == *kind)
            .map(|t| t.range.clone())
            .collect(),
        ContextTarget::Member {
            key,
            kind: AddSymbol::Trait,
        } => parsed
            .traits
            .iter()
            .filter(|t| t.name == *key)
            .map(|t| t.range.clone())
            .collect(),
        _ => bail!("Select a type or trait"),
    };
    let [range] = ranges.as_slice() else {
        bail!("Missing or ambiguous declaration")
    };
    let mut updated = source.to_owned();
    updated.replace_range(range.clone(), "");
    syn::parse_file(&updated)?;
    Ok(updated)
}

#[test]
fn delete_declaration_only_in_selected_module() -> Result<()> {
    use crate::project::custom_types::TypeKind;
    let source =
        "type A = bool; mod api { #[allow(dead_code)] type A = u8; trait Task {} } fn main() {}";
    let target = ContextTarget::Type {
        key: "api::A".into(),
        kind: TypeKind::Alias,
    };
    let updated = remove_declaration(source, &target)?;
    assert_eq!(
        updated,
        source.replace("#[allow(dead_code)] type A = u8;", "")
    );
    assert!(remove_declaration(&updated, &target).is_err());
    let target = ContextTarget::Member {
        key: "api::Task".into(),
        kind: AddSymbol::Trait,
    };
    assert_eq!(
        remove_declaration(&updated, &target)?,
        updated.replace("trait Task {}", "")
    );
    Ok(())
}
