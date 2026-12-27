use crate::gpui_editor::graphite as theme;
use super::{
    Editor,
    input::{Change, TextInput},
};
use crate::graph::{HttpAction, Kind, Node, OutputType, Pin};
#[cfg(test)]
use crate::graph::Link;
use crate::project::type_resolution::{self, Access};
use gpui::{
    AnyElement, Context, Entity, Focusable, KeyDownEvent, Pixels, Point, ScrollStrategy,
    Subscription, UniformListScrollHandle, Window, anchored, div, prelude::*, px, rgb,
    uniform_list,
};
use std::collections::{BTreeMap, BTreeSet};

#[path = "action_search.rs"]
mod search;

#[path = "action_jobs.rs"]
mod jobs;
use std::sync::Arc;

#[derive(Clone)]
struct Choice {
    info: search::Info,
    category: String,
    title: String,
    search: String,
    tag: &'static str,
    node: Node,
    visual_macro: Option<super::visual_macros::Definition>,
    slot: Option<usize>,
    output_slot: Option<usize>,
    available: bool,
}

#[derive(Default)]
struct Category {
    children: BTreeMap<String, Category>,
    actions: Vec<usize>,
}

#[derive(Clone)]
enum Row {
    Category {
        path: String,
        title: String,
        depth: usize,
        open: bool,
    },
    Action(usize, usize),
}

impl Category {
    fn flatten(
        &self,
        parent: &str,
        depth: usize,
        expanded: &BTreeSet<String>,
        rows: &mut Vec<Row>,
    ) {
        for (title, child) in &self.children {
            let path = if parent.is_empty() {
                title.clone()
            } else {
                format!("{parent}::{title}")
            };
            let open = expanded.contains(&path);
            rows.push(Row::Category {
                path: path.clone(),
                title: title.clone(),
                depth,
                open,
            });
            if open {
                child.flatten(&path, depth + 1, expanded, rows);
            }
        }
        rows.extend(self.actions.iter().map(|id| Row::Action(*id, depth)));
    }
}

pub(super) struct ActionMenu {
    can_paste: bool,
    anchor: Point<Pixels>,
    position: [f32; 2],
    from: Option<Pin>,
    to: Option<Pin>,
    pin_label: Option<String>,
    query: Entity<TextInput>,
    _changes: Subscription,
    choices: Arc<Vec<Choice>>,
    jobs: jobs::Search,
    snapshot: jobs::Snapshot,
    keyboard: Option<String>,
    rows: Vec<Row>,
    expanded: BTreeSet<String>,
    filter: String,
    sensitive: bool,
    active: usize,
    scroll: UniformListScrollHandle,
}

impl ActionMenu {
    fn keep_keyboard_choice(&mut self) {
        if let Some(Row::Action(index, _)) = self.rows.get(self.active) {
            self.keyboard = Some(self.choices[*index].info.key.clone());
        }
    }
    fn restore_keyboard_choice(&mut self) {
        if let Some(key) = &self.keyboard {
            if let Some(i) = self
                .rows
                .iter()
                .position(|r| matches!(r,Row::Action(id,_) if &self.choices[*id].info.key==key))
            {
                self.active = i;
            } else {
                self.keyboard = None;
            }
        }
        self.scroll
            .scroll_to_item(self.active, ScrollStrategy::Center);
    }
    fn refresh(&mut self) {
        self.jobs.cancel();
        let current = self.rows.get(self.active).cloned();
        self.rows = matching_rows(
            &self.choices,
            &self.expanded,
            &self.filter,
            self.sensitive,
            self.from.is_some(),
            self.to.is_some(),
        );
        self.active = self
            .rows
            .iter()
            .position(|row| match (row, &current) {
                (Row::Action(id, _), Some(Row::Action(previous, _))) => id == previous,
                (Row::Category { path, .. }, Some(Row::Category { path: previous, .. })) => {
                    path == previous
                }
                _ => false,
            })
            .unwrap_or_else(|| self.active.min(self.rows.len().saturating_sub(1)));
        self.restore_keyboard_choice();
    }
}

fn matching_rows(
    choices: &[Choice],
    expanded: &BTreeSet<String>,
    filter: &str,
    sensitive: bool,
    from_pin: bool,
    to_pin: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let query = filter.trim();
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut tree = Category::default();
    let mut matches = Vec::new();
    for (index, item) in choices.iter().enumerate() {
        if sensitive
            && (!item.available
                || (from_pin && item.slot.is_none())
                || (to_pin && item.output_slot.is_none()))
        {
            continue;
        }
        if terms.is_empty() {
            let mut branch = &mut tree;
            for part in item.category.split("::") {
                branch = branch.children.entry(part.to_owned()).or_default();
            }
            branch.actions.push(index);
            if item.info.favorite {
                tree.children
                    .entry("★ Favorites".into())
                    .or_default()
                    .actions
                    .push(index);
            }
            if item.info.recent.is_some() {
                tree.children
                    .entry("Recent".into())
                    .or_default()
                    .actions
                    .push(index);
            }
        } else if terms.iter().all(|term| item.search.contains(term)) {
            matches.push((
                (!matches!((query, item.title.as_str()), ("or", "|| Logical OR") | ("and", "&& Logical AND")), item.score(query)),
                &item.title,
                &item.category,
                &item.info.key,
                index,
            ));
        }
    }
    if terms.is_empty() {
        for group in ["★ Favorites", "Recent"] {
            if let Some(mut section) = tree.children.remove(group) {
                if group == "Recent" {
                    section.actions.sort_by_key(|&i| choices[i].info.recent);
                }
                let open = expanded.contains(group);
                rows.push(Row::Category {
                    path: group.into(),
                    title: group.into(),
                    depth: 0,
                    open,
                });
                if open {
                    section.flatten(group, 1, expanded, &mut rows);
                }
            }
        }
        tree.flatten("", 0, expanded, &mut rows);
    } else {
        matches.sort_unstable();
        rows.extend(
            matches
                .into_iter()
                .map(|(_, _, _, _, index)| Row::Action(index, 0)),
        );
    }
    rows
}

impl Choice {
    fn call(f: crate::rust_nodes::RustFunction) -> Self {
        let title = f.path.rsplit("::").next().unwrap_or(&f.path).to_owned();
        Self {
            info: Default::default(),
            search: f.path.to_lowercase(),
            category: "Project::Functions".into(),
            title,
            tag: if f.method { "method" } else { "fn" },
            node: Node::call(f),
            visual_macro: None,
            slot: None,
            output_slot: None,
            available: false,
        }
    }
}

// The palette template spells a projection as (receiver).field; source import
// preserves bare receiver.field and any whitespace/comments. Recognize the
// actual expression instead of relying on the template's exact fragments.
fn plain_field_name(syntax: &crate::graph::RustSyntax) -> Option<String> {
    if syntax.inputs.len() != 1 || syntax.rust_type.is_some() {
        return None;
    }
    let [prefix, suffix] = syntax.fragments.as_slice() else { return None };
    let marker = "__blueprint_field_receiver";
    let syn::Expr::Field(field) = syn::parse_str::<syn::Expr>(&format!("{prefix}{marker}{suffix}")).ok()? else {
        return None;
    };
    let mut base = &*field.base;
    while let syn::Expr::Paren(paren) = base {
        base = &paren.expr;
    }
    if !matches!(base, syn::Expr::Path(path) if path.qself.is_none() && path.path.is_ident(marker)) {
        return None;
    }
    match field.member {
        syn::Member::Named(name) => Some(name.to_string()),
        syn::Member::Unnamed(_) => None,
    }
}

/// Resolve a plain Field node against the available public struct declarations.
/// A qualified owner is never matched to an unrelated type by short name.
fn indexed_field_type<'a>(
    owner: &str,
    member: &str,
    mut declarations: impl Iterator<Item = (&'a String, &'a crate::rust_nodes::Documentation)> + Clone,
) -> Option<String> {
    use quote::ToTokens;
    let syn::Type::Path(ty) = syn::parse_str::<syn::Type>(owner).ok()? else { return None };
    if ty.qself.is_some() { return None }
    let path = ty.path.segments.iter().map(|seg| seg.ident.to_string()).collect::<Vec<_>>().join("::");
    let (qualified, docs) = declarations.clone().find(|(name, _)| name.as_str() == path).or_else(|| {
        if path.contains("::") { return None }
        let mut matches = declarations.clone().filter(|(name, _)| name.rsplit("::").next() == Some(&path));
        let found = matches.next()?;
        matches.next().is_none().then_some(found)
    })?;
    let structure = syn::parse_str::<syn::ItemStruct>(&docs.signature).ok()?;
    // Don't guess substitutions for a generic external struct.
    if !structure.generics.params.is_empty() { return None }
    let field = structure.fields.iter().find(|field| {
        matches!(field.vis, syn::Visibility::Public(_)) && field.ident.as_ref().is_some_and(|name| name == member)
    })?;
    let field_type = field.ty.to_token_stream().to_string();
    if let syn::Type::Path(ty) = &field.ty
        && let Some(name) = ty.path.get_ident()
        && let Some((module, _)) = qualified.rsplit_once("::")
    {
        let candidate = format!("{module}::{name}");
        if declarations.any(|(key, _)| *key == candidate) {
            return Some(candidate);
        }
    }
    Some(field_type)
}

#[derive(Default)]
pub(super) struct FieldPinTypes {
    context: Option<(jobs::Snapshot, u64, bool)>,
    types: BTreeMap<(String, String), Option<String>>,
}

impl Editor {
    fn field_pin_hint(&self, pin: Pin, inferred: &crate::graph::InferredPins) -> Option<String> {
        let receiver = self.session.graph().links.iter().find(|link| link.to == pin)?.from;
        self.field_pin_type(pin, receiver, inferred)
    }

    pub(super) fn field_pin_type(&self, pin: Pin, receiver: Pin, inferred: &crate::graph::InferredPins) -> Option<String> {
        if pin.slot != 0 { return None; }
        let syntax = self.session.graph().nodes.get(&pin.node)?.syntax.as_ref()?;
        let member = plain_field_name(syntax)?;
        let receiver_node = self.session.graph().nodes.get(&receiver.node)?;
        let raw = inferred.label(receiver, true)
            .or_else(|| receiver_node.pin_declared_type(receiver.slot, true))?;
        let context = (self.palette_snapshot(), self.libs.pin_index_version(), self.session.standard.is_some());
        let mut cache = self.field_pin_types.borrow_mut();
        if cache.context.as_ref() != Some(&context) || cache.types.len() >= 1024 {
            cache.context = Some(context);
            cache.types.clear();
        }
        cache.types.entry((raw.into(), member)).or_insert_with_key(|(raw, field)| {
            let owner = type_resolution::resolve(raw, self.current_owner_definition()).ok()?.base;
            if let Some(doc) = &self.session.document
                && let Some(caller) = doc.functions.items.get(self.session.function)
                && let Some(shape) = crate::project::projections::resolve(&owner, None, &doc.functions, caller.module_path())
            {
                return shape.fields.into_iter().find(|f| f.name == *field).map(|f| f.rust_type);
            }
            indexed_field_type(
                &owner,
                field,
                self.libs.indexed_types().chain(self.session.standard.iter().flat_map(|s| s.types.iter())),
            )
        }).clone()
    }

    pub(super) fn action_pin_label(&self, from: Option<Pin>, to: Option<Pin>) -> Option<String> {
        let (pin, output) = from.map(|pin| (pin, true)).or_else(|| to.map(|pin| (pin, false)))?;
        let inferred = self.graph_pin_types();
        let view = super::pin_display::PinViews::new(self, &inferred).get(pin, output)?;
        Some(if view.signal == crate::graph::Signal::Flow {
            view.compact()
        } else {
            if view.type_text() == "?" { "? · Type undetermined".into() } else { view.type_text().to_owned() }
        })
    }

    fn action_choices(&self, from: Option<Pin>, to: Option<Pin>) -> anyhow::Result<Vec<Choice>> {
        let inferred = self.graph_pin_types();
        let collection_expected = to.and_then(|pin| {
            self.session.graph().nodes.get(&pin.node)?.collection_shape()?;
            // Replacing a wire may remove the only evidence for its old type.
            // Always allow the prospective graph to infer from a replacement.
            if self.session.graph().links.iter().any(|link| link.to == pin) { return None; }
            inferred.label(pin, false).filter(|ty| super::semantic_pins::is_concrete(ty))
        });
        let field_hint = from.and_then(|pin| self.field_pin_hint(pin, &inferred));
        let output = from
            .and_then(|p| {
                inferred
                    .label(p, true)
                    .filter(|ty| super::semantic_pins::is_concrete(ty))
                    .or(field_hint.as_deref())
                    .and_then(OutputType::resolved)
                    .or_else(|| OutputType::from_node(self.session.graph().nodes.get(&p.node)?, p.slot))
            })
            .map(|output| {
                let ty = output.label;
                let known = self.session.document.as_ref().is_some_and(|doc| {
                    type_resolution::resolve(ty, self.current_owner_definition()).is_ok_and(
                        |resolved| {
                            doc.functions
                                .types
                                .iter()
                                .any(|t| type_resolution::same_scope(t, &resolved.base))
                        },
                    )
                });
                if known {
                    output.with_inferred_type(Some(ty))
                } else {
                    output
                }
            });
        let http_main = self.session
            .target
            .filter(|(p, _)| {
                self.session.project
                    .as_ref()
                    .is_some_and(|c| c.packages[*p].is_http_api())
            })
            .map(|_| self.session.is_active_entrypoint(self.services.documents, self.session.function));
        let mut choices: Vec<Choice> = self
            .node_catalog()?
            .into_iter()
            .map(|action| {
                let available = match (http_main, action.node.kind) {
                    (Some(main), Kind::HttpAction(action)) => {
                        main == matches!(
                            action,
                            HttpAction::CreateServer | HttpAction::AddRoute(_) | HttpAction::Serve
                        )
                    }
                    _ => true,
                };
                let is_visual_macro = action.visual_macro.is_some();
                let slot = (!is_visual_macro)
                    .then(|| {
                        output.as_ref().and_then(|output| {
                            if action.title == "HashSet · Contains"
                                && output.is_known_slice_receiver()
                            {
                                // Joining from a known collection means member lookup, not
                                // guessing that the collection is an item inside an unknown set.
                                return None;
                            }
                            output.input_on(&action.node).map(|(i, _)| i)
                        })
                    })
                    .flatten();
                let output_slot = (!is_visual_macro)
                    .then(|| to.and_then(|target| self.session.graph().output_slot_to_with_type(target, &action.node, collection_expected)))
                    .flatten();
                let path = action.node.function.as_ref().map_or("", |f| &f.path);
                Choice {
                    info: Default::default(),
                    search: format!("{} {} {} {path}", action.category, action.title, action.tag)
                        .to_lowercase(),
                    category: action.category,
                    title: action.title,
                    tag: action.tag,
                    node: action.node,
                    visual_macro: action.visual_macro,
                    slot,
                    output_slot,
                    available,
                }
            })
            .collect();
        // Offer Get/Set Field for the members of the pin's concrete type. This
        // is universal: it works for any typed pin (self, a parameter, a struct
        // field, a function return) — nothing is special-cased to `self`.
        if from.is_some() {
            choices.extend(self.member_choices(from, output.as_ref(), None)?);
        }
        if let Some(target) = to
            && let Some(ty) = self.session.graph()
                .nodes
                .get(&target.node)
                .and_then(|n| n.input_type(target.slot))
            && let Some(doc) = &self.session.document
            && let Some(caller) = doc.functions.items.get(self.session.function)
            && let Some(shape) = crate::project::projections::resolve(
                ty,
                self.current_owner_definition(),
                &doc.functions,
                caller.module_path(),
            )
            && let Some(node) = shape.make()
            && let Some(slot) = self.session.graph().output_slot_to(target, &node)
        {
            let title = format!("Make {}", shape.name);
            choices.push(Choice {
                info: Default::default(),
                search: format!("make tuple struct создать {title}").to_lowercase(),
                category: "Project::Structures".into(),
                title,
                tag: "struct",
                node,
                visual_macro: None,
                slot: None,
                output_slot: Some(slot),
                available: true,
            });
        }
        if let Some(target) = to {
            for name in self.session.graph().pattern_bindings(target) {
                let node = super::canvas::Symbol::Value {
                    name: name.clone(),
                    ty: None,
                    mutable: false,
                }
                .template(false)?;
                if let Some(slot) = self.session.graph().output_slot_to(target, &node) {
                    choices.push(Choice {
                        info: Default::default(),
                        search: format!("get {name} match for binding переменная").to_lowercase(),
                        category: "Project::Pattern bindings".into(),
                        title: format!("Get {name}"),
                        tag: "get",
                        node,
                        visual_macro: None,
                        slot: None,
                        output_slot: Some(slot),
                        available: true,
                    });
                }
            }
        }
        let mut methods = BTreeMap::new();
        if let Some(doc) = &self.session.document
            && let Some(caller) = doc.functions.items.get(self.session.function)
        {
            for definition in &doc.functions.items {
                let Some(f) = definition.relative_call(caller) else {
                    continue;
                };
                if !definition.visible_from(caller) {
                    let mut item = Choice::call(f);
                    item.info.blocked = Some("Outside the current Rust module’s visibility".into());
                    choices.push(item);
                } else if let Some(owner) = definition.receiver_type() {
                    methods.entry(f.path).or_insert_with(Vec::new).push(owner);
                }
            }
        }
        let resolved = output
            .as_ref()
            .and_then(|o| type_resolution::resolve(o.label, self.current_owner_definition()).ok());
        let access = self
            .receiver_access(from)
            .or_else(|| resolved.as_ref().map(|r| r.access));
        for item in &mut choices {
            if let (Some(output), Some(slot)) = (&output, item.slot) {
                item.info.unresolved = output.unresolved_on(&item.node, slot);
                if let Some(f) = &item.node.function
                    && f.method
                    && slot == item.node.kind.inputs().len()
                {
                    let raw = resolved
                        .as_ref()
                        .map_or(output.label, |ty| ty.base.as_str());
                    let owner = f.receiver_owner().unwrap_or("").trim_start_matches("self::");
                    let matches = methods.get(&f.path).map_or_else(
                        || OutputType::receiver_matches(raw, owner),
                        |owners| {
                            owners
                                .iter()
                                .any(|owner| OutputType::receiver_matches(raw, owner))
                        },
                    );
                    let requires_mut = f
                        .parameters
                        .first()
                        .is_some_and(|arg|matches!(syn::parse_str::<syn::FnArg>(&arg.rust_type),Ok(syn::FnArg::Receiver(receiver)) if matches!(*receiver.ty,syn::Type::Reference(ref r) if r.mutability.is_some())));
                    if !matches {
                        item.info.blocked = Some("Receiver type does not match this impl".into());
                    } else if requires_mut && access != Some(Access::Mutable) {
                        item.info.blocked = Some("Requires a mutable receiver".into());
                    } else if !requires_mut
                        && access == Some(Access::Borrowed)
                        && f.parameters
                            .first()
                            .is_some_and(|p| !p.rust_type.contains('&'))
                        && !type_resolution::is_copy(raw)
                    {
                        item.info.blocked =
                            Some("Cannot move a value out of a shared reference".into());
                    }
                }
            }
            if let (Some(to), Some(slot)) = (to, item.output_slot)
                && let Some(output) = OutputType::from_node(&item.node, slot)
                && let Some(node) = self.session.graph().nodes.get(&to.node)
            {
                item.info.unresolved = output.unresolved_on(node, to.slot);
            }
            item.describe(&self.settings, from.is_some(), to.is_some());
        }
        Ok(choices)
    }

    /// Build Get/Set Field choices for the members available on the pin's
    /// resolved type. Universal: works for any typed pin. The owner declaration
    /// is taken from the current function's `impl` block when the pin is a
    /// `self` receiver, so `Self` and the impl's generics/lifetimes resolve to
    /// the concrete type; for other pins the owner is derived from the pin's
    /// own type. The receiver is never hard-coded — Get/Set Field nodes take
    /// their receiver through a real `Target` input pin that the caller wires
    /// from the originating connection.
    fn member_choices(
        &self,
        from: Option<Pin>,
        output: Option<&OutputType<'_>>,
        access: Option<Access>,
    ) -> anyhow::Result<Vec<Choice>> {
        let Some(document) = self.session.document.as_ref() else {
            return Ok(Vec::new());
        };
        let Some(output) = output else {
            return Ok(Vec::new());
        };
        // The exact action-building logic the editor uses, extracted so it can
        // be tested without a GUI context. The owner declaration supplies the
        // `Self`/generics substitution for method receivers.
        let owner = self.current_owner_definition();
        // Receiver access comes from the real `self` pin when that is the
        // originating connection; otherwise the resolved pin access is used.
        let receiver_access = access
            .or_else(|| self.receiver_access(from))
            .or_else(|| {
                type_resolution::resolve(output.label, owner)
                    .ok()
                    .map(|ty| ty.access)
            })
            .unwrap_or(Access::Owned);
        let receiver_type = type_resolution::resolve(output.label, owner)
            .map(|resolved| resolved.base)
            .unwrap_or_else(|_| output.label.to_owned());
        let Some(caller) = document.functions.items.get(self.session.function) else {
            return Ok(Vec::new());
        };
        let Some(shape) = crate::project::projections::resolve(
            output.label,
            owner,
            &document.functions,
            caller.module_path(),
        ) else {
            return Ok(Vec::new());
        };
        let actions = type_resolution::field_actions(
            output.label,
            owner,
            &document.functions,
            &document.functions.types,
        );
        let fields = shape.projections();
        let mut choices = Vec::new();
        for (field, original) in fields.iter().zip(&shape.fields) {
            // Named members follow the receiver access rules. Tuple positions
            // and declarations outside the type editor use their parsed shape.
            let mut verbs = actions
                .iter()
                .filter(|a| a.field == field.name)
                .map(|a| a.verb)
                .collect::<Vec<_>>();
            if verbs.is_empty() {
                verbs.extend(["Get", "Set"]);
            }
            if receiver_access == Access::Mutable && field.borrow {
                verbs.push("Borrow Mut");
            }
            for verb in verbs {
                if verb == "Set" && receiver_access != Access::Mutable {
                    continue;
                }
                let title = format!("{verb} Field · {}", field.name);
                let mut node = if verb == "Borrow Mut" {
                    let mut get =
                        Node::field_get(&field.name, &format!("&mut {}", original.rust_type));
                    if let Some(s) = get.syntax.as_mut() {
                        s.title = title.clone();
                        s.fragments = vec!["(&mut (".into(), format!(").{})", field.name)];
                    }
                    get
                } else if verb == "Get" {
                    let mut get = Node::field_get(&field.name, &field.rust_type);
                    if field.borrow
                        && let Some(s) = get.syntax.as_mut()
                    {
                        s.fragments = vec!["(&(".into(), format!(").{})", field.name)];
                    }
                    get
                } else {
                    Node::field_set(&field.name, &original.rust_type)
                };
                node.struct_type.clone_from(&receiver_type);
                // The receiver is the first syntax input, which follows the kind's
                // built-in inputs. A non-`None` slot lets the action pass the
                // Context Sensitive filter and gives the connection a target.
                let slot = Some(node.kind.inputs().len());
                choices.push(Choice {
                    info: Default::default(),
                    search: format!("Project::Fields {} field {}", verb, field.name).to_lowercase(),
                    category: "Project::Fields".to_owned(),
                    title,
                    tag: "field",
                    node,
                    visual_macro: None,
                    slot,
                    output_slot: None,
                    available: true,
                });
            }
        }
        if !fields.is_empty() {
            let title = format!("Break {}", shape.name);
            let mut node = Node::break_struct(output.label, fields.clone());
            node.value = shape.name.clone();
            choices.push(Choice {
                info: Default::default(),
                search: format!("Project::Structures break {title}").to_lowercase(),
                category: "Project::Structures".into(),
                title,
                tag: "struct",
                node,
                visual_macro: None,
                slot: Some(0),
                output_slot: None,
                available: true,
            });

            if receiver_access == Access::Mutable {
                let title = format!("Set Members {}", shape.name);
                let mut node = Node::set_members(output.label, shape.fields);
                node.value = shape.name.clone();
                choices.push(Choice {
                    info: Default::default(),
                    search: format!("Project::Structures set members {title}").to_lowercase(),
                    category: "Project::Structures".into(),
                    title,
                    tag: "struct",
                    node,
                    visual_macro: None,
                    slot: Some(1),
                    output_slot: None,
                    available: true,
                });
            }
        }
        choices.retain(|choice| {
            choice
                .slot
                .is_some_and(|slot| output.accepts_slot(&choice.node, slot))
        });
        Ok(choices)
    }

    pub(super) fn draggable_fields(&self) -> Vec<super::canvas::Symbol> {
        use super::canvas::Symbol;
        let mut rows = Vec::new();
        let mut add = |pin: Pin, receiver: &Node, name: &str, access: Option<Access>| {
            let Some(output) = OutputType::from_node(receiver, pin.slot) else {
                return;
            };
            let Ok(choices) = self.member_choices(Some(pin), Some(&output), access) else {
                return;
            };
            for get in choices
                .iter()
                .filter(|a| a.tag == "field" && a.node.kind == Kind::RustSyntax)
            {
                let write = choices.iter().find(|a| {
                    a.tag == "field"
                        && a.node.kind == Kind::VariableSet
                        && a.node.value == get.node.value
                });
                rows.push(Symbol::Field {
                    name: format!("{name}.{}", get.node.value),
                    source: pin,
                    receiver_type: output.label.into(),
                    read: Box::new(get.node.clone()),
                    write: write.map(|a| Box::new(a.node.clone())),
                });
            }
        };
        for (&id, node) in &self.session.graph().nodes {
            if node.kind == Kind::Start {
                for (index, arg) in node.entry_inputs.iter().enumerate() {
                    add(
                        Pin {
                            node: id,
                            slot: index + 1,
                        },
                        node,
                        &arg.name,
                        None,
                    );
                }
            } else if let Some(
                binding @ crate::graph::LocalBinding::Named {
                    name,
                    rust_type,
                    mutable,
                    ..
                },
            ) = &node.local_binding
                && !rust_type.is_empty()
                && let Some(symbol) = Symbol::local(binding)
                && let Ok(read) = symbol.template(false)
            {
                let access = type_resolution::resolve(rust_type, self.current_owner_definition())
                    .ok()
                    .map(|ty| match ty.access {
                        Access::Owned if *mutable => Access::Mutable,
                        other => other,
                    });
                add(Pin { node: id, slot: 0 }, &read, name, access);
            }
        }
        rows
    }

    /// The declaration that owns the current function's `Self`, when it is a
    /// method. Resolves `Self`/generics against this declaration.
    pub(super) fn current_owner_definition(
        &self,
    ) -> Option<&crate::project::custom_types::TypeDefinition> {
        let document = self.session.document.as_ref()?;
        let function = document.functions.items.get(self.session.function)?;
        let owner_name = function.owner.as_ref()?;
        let owner_last = type_resolution::base_last_segment(owner_name);
        document.functions.types.iter().find(|t| {
            type_resolution::base_last_segment(&t.name) == owner_last
                && type_resolution::same_scope(t, owner_last)
        })
    }

    /// The access mode of the `self` receiver when the originating pin is it.
    fn receiver_access(&self, from: Option<Pin>) -> Option<Access> {
        let document = self.session.document.as_ref()?;
        let function = document.functions.items.get(self.session.function)?;
        if let Some(input) = function.entry_inputs.first()
            && input.name == "self"
            && from.is_some_and(|pin| {
                self.session.graph()
                    .nodes
                    .get(&pin.node)
                    .is_some_and(|node| node.kind == Kind::Start && pin.slot == 1)
            })
        {
            return Some(if input.rust_type.contains("mut") {
                Access::Mutable
            } else if input.rust_type.starts_with('&') {
                Access::Borrowed
            } else {
                Access::Owned
            });
        }
        let pin = from?;
        let node = self.session.graph().nodes.get(&pin.node)?;
        let syntax = node.syntax.as_ref()?;
        let name = syntax
            .title
            .strip_prefix("Get · ")
            .filter(|_| node.kind == Kind::RustSyntax && syntax.fragments.is_empty())?;
        let mutable = self.session.graph().nodes.values().any(|node| {
            matches!(
                &node.local_binding,
                Some(crate::graph::LocalBinding::Named {
                    name: local,
                    mutable: true,
                    ..
                }) if local == name
            )
        });
        Some(if mutable {
            Access::Mutable
        } else {
            Access::Owned
        })
    }

    pub(super) fn open_palette(
        &mut self,
        anchor: Point<Pixels>,
        from: Option<Pin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette_for(anchor, from, None, window, cx);
    }

    pub(super) fn open_input_palette(
        &mut self,
        anchor: Point<Pixels>,
        to: Pin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette_for(anchor, None, Some(to), window, cx);
    }

    fn open_palette_for(
        &mut self,
        anchor: Point<Pixels>,
        from: Option<Pin>,
        to: Option<Pin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.session.has_canvas() {
            return;
        }
        let choices = match self.action_choices(from, to) {
            Ok(items) => items,
            Err(e) => {
                self.report(Err(e));
                return;
            }
        };
        let query = cx.new(|cx| TextInput::new("", cx).with_placeholder("Search actions…"));
        let changes = cx.subscribe(&query, |e, input, _: &Change, cx| {
            if let Some(m) = &mut e.panel.menu {
                m.filter = input.read(cx).value().to_lowercase();
                m.active = 0;
                m.rows.clear();
                m.search();
                if e.searching_actions() {
                    e.watch_jobs(cx);
                }
                cx.notify();
            }
        });
        let pin_label = self.action_pin_label(from, to);
        let mut menu = ActionMenu {
            can_paste: from.is_none() && to.is_none() && super::clipboard::has_nodes(cx),
            position: self.canvas_position(anchor),
            anchor,
            from,
            to,
            pin_label,
            query,
            _changes: changes,
            choices: Arc::new(choices),
            jobs: Default::default(),
            snapshot: self.palette_snapshot(),
            keyboard: None,
            rows: vec![],
            expanded: ["★ Favorites".to_owned(), "Recent".to_owned()]
                .into_iter()
                .collect(),
            filter: String::new(),
            sensitive: self.settings.context_sensitive,
            active: 0,
            scroll: UniformListScrollHandle::new(),
        };
        menu.refresh();
        window.focus(&menu.query.read(cx).focus_handle(cx), cx);
        self.panel.menu = Some(menu);
        cx.notify();
    }

    fn choose_action(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_stale() {
            self.panel.menu = None;
            window.focus(&self.focus, cx);
            self.status = "Document changed. Open the action menu again.".into();
            cx.notify();
            return;
        }
        let field_hint = self.panel.menu.as_ref().and_then(|menu| menu.from).and_then(|from| {
            self.field_pin_hint(from, &self.graph_pin_types())
        });
        let Some(menu) = &mut self.panel.menu else {
            return;
        };
        match menu.rows.get(row) {
            Some(Row::Category { path, open, .. }) => {
                if *open {
                    menu.expanded.remove(path);
                } else {
                    menu.expanded.insert(path.clone());
                }
                menu.active = row;
                menu.keyboard = None;
                menu.refresh();
                window.focus(&menu.query.read(cx).focus_handle(cx), cx);
            }
            Some(Row::Action(index, _)) => {
                let item = menu.choices[*index].clone();
                if let Some(reason) = &item.info.blocked {
                    self.status = reason.clone();
                    menu.active = row;
                    cx.notify();
                    return;
                }
                let key = item.info.key.clone();
                if let Some(definition) = item.visual_macro {
                    let position = menu.position;
                    if !definition.type_parameters.is_empty() {
                        self.panel.menu = None;
                        self.pending_visual_macro = Some((definition, position, key));
                        self.show_form(
                            crate::gpui_editor::Form::InstantiateVisualMacro,
                            window,
                            cx,
                        );
                        cx.notify();
                        return;
                    }
                    match self.expand_visual_macro(
                        definition,
                        position,
                        &std::collections::BTreeMap::new(),
                    ) {
                        Ok(_) => {
                            self.settings.note_action(key);
                            if let Err(error) = self.save_action_preferences() {
                                self.report(Err(error));
                            }
                            self.panel.menu = None;
                            window.focus(&self.focus, cx);
                        }
                        Err(error) => self.report(Err(error)),
                    }
                    cx.notify();
                    return;
                }
                let result = self.session.place_node(
                    item.node.clone(),
                    menu.position,
                    menu.from.zip(item.slot),
                    menu.to.zip(item.output_slot),
                    field_hint.as_deref(),
                );
                match result {
                    Ok(id) => {
                        self.selected = Some(id);
                        self.canvas_state.selection.clear();
                        self.panel.menu = None;
                        self.changed();
                        self.settings.note_action(key);
                        if let Err(error) = self.save_action_preferences() {
                            self.report(Err(error));
                        }
                        window.focus(&self.focus, cx);
                    }
                    Err(e) => self.report(Err(e)),
                }
            }
            None => {}
        }
        cx.notify();
    }

    fn toggle_action_star(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.panel.menu else {
            return;
        };
        let Some(Row::Action(index, _)) = menu.rows.get(row) else {
            return;
        };
        let item = &mut Arc::make_mut(&mut menu.choices)[*index];
        item.info.favorite = !item.info.favorite;
        if item.info.favorite {
            self.settings.favorite_actions.insert(item.info.key.clone());
        } else {
            self.settings.favorite_actions.remove(&item.info.key);
        }
        menu.active = row;
        menu.keep_keyboard_choice();
        menu.refresh();
        menu.scroll
            .scroll_to_item(menu.active, ScrollStrategy::Center);
        window.focus(&menu.query.read(cx).focus_handle(cx), cx);
        if let Err(error) = self.save_action_preferences() {
            self.report(Err(error));
        }
        cx.notify();
    }

    fn menu_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = &mut self.panel.menu else {
            return;
        };
        match event.keystroke.key.as_str() {
            "f4" => {
                let row = m.active;
                self.toggle_action_star(row, window, cx);
                cx.stop_propagation();
                return;
            }
            "down" => m.active = (m.active + 1).min(m.rows.len().saturating_sub(1)),
            "up" => m.active = m.active.saturating_sub(1),
            "enter" => {
                let row = m.active;
                self.choose_action(row, window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        m.keep_keyboard_choice();
        m.scroll.scroll_to_item(m.active, ScrollStrategy::Center);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn action_popup(&self, w: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.panel.menu.as_ref()?;
        let viewport = w.viewport_size();
        let heading = m
            .pin_label
            .as_ref()
            .map(|s| format!("Actions for {s}"))
            .unwrap_or_else(|| "All Actions for this Blueprint".into());
        let toggle = div()
            .id("context-sensitive")
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .child(
                div()
                    .w(px(13.))
                    .h(px(13.))
                    .flex()
                    .justify_center()
                    .items_center()
                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                    .border_1()
                    .border_color(rgb(theme::EDGE))
                    .bg(rgb(if m.sensitive { theme::STRONG_ACCENT } else { theme::SUBTLE }))
                    .child(if m.sensitive { "✓" } else { "" }),
            )
            .child("Context Sensitive")
            .on_click(cx.listener(|e, _, w, cx| {
                if let Some(m) = &mut e.panel.menu {
                    m.sensitive = !m.sensitive;
                    m.keep_keyboard_choice();
                    m.search();
                    m.scroll.scroll_to_item(m.active, ScrollStrategy::Top);
                    w.focus(&m.query.read(cx).focus_handle(cx), cx);
                    e.settings.context_sensitive = m.sensitive;
                    if e.searching_actions() {
                        e.watch_jobs(cx);
                    }
                    let result = e.save_action_preferences();
                    e.report(result);
                    cx.notify();
                }
            }));
        let mut popup = div()
            .id("graph-actions")
            .occlude()
            .flex()
            .flex_col()
            .w(px(390.).min(viewport.width - px(12.)))
            .h(px(435.).min(viewport.height - px(12.)))
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .shadow_lg()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(theme::EDGE))
            .bg(rgb(theme::CARD))
            .text_color(rgb(theme::TEXT))
            .text_size(px(12.))
            .on_mouse_down_out(cx.listener(|e, _, w, cx| {
                e.panel.menu = None;
                w.focus(&e.focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(Self::menu_key))
            .child(
                div()
                    .h(px(32.))
                    .flex_shrink_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(rgb(theme::SUBTLE))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(heading))
                    .child(toggle),
            )
            .child(div().flex_shrink_0().px_2().py_1().child(m.query.clone()));
        if m.can_paste && m.filter.is_empty() {
            let at = m.position;
            popup = popup.child(
                div()
                    .id("paste-at-pointer")
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(26.))
                    .px_2()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::ACCENT_HOVER)))
                    .child("Paste nodes here")
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::QUIET))
                            .child("Ctrl+V"),
                    )
                    .on_click(cx.listener(move |e, _, w, cx| {
                        let result = e.paste_nodes(at, w, cx);
                        e.report(result);
                        cx.notify();
                    })),
            );
        }
        if let Some(Row::Action(index, _)) = m.rows.get(m.active) {
            let item = &m.choices[*index];
            let message = item.info.blocked.as_ref().unwrap_or(&item.info.hint);
            popup = popup.child(
                div()
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .truncate()
                    .text_color(rgb(if item.available { theme::BODY } else { theme::WARNING }))
                    .child(message.clone()),
            );
        }
        if m.rows.is_empty() {
            popup = popup.child(
                div()
                    .p_3()
                    .text_color(rgb(theme::QUIET))
                    .child(if m.jobs.pending() {
                        "Searching…"
                    } else {
                        if self.settings.advanced_rust_nodes {
                            "No matches. Try Workspace → Rebuild standard catalog."
                        } else {
                            "No matches. Enable Advanced Rust nodes in Workspace."
                        }
                    }),
            );
        } else {
            popup = popup.child(
                super::scroll::ScrollArea::list(
                    "menu-scroll",
                    uniform_list(
                        "action-results",
                        m.rows.len(),
                        cx.processor(|e, range: std::ops::Range<usize>, _, cx| {
                            let Some(m) = &e.panel.menu else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|i| {
                                    let row = m.rows.get(i)?;
                                    let (name, tag, depth, color) = match row {
                                        Row::Category {
                                            title, depth, open, ..
                                        } => (
                                            title.as_str(),
                                            if *open { "▾" } else { "▸" },
                                            *depth,
                                            theme::BODY,
                                        ),
                                        Row::Action(id, depth) => {
                                            let c = &m.choices[*id];
                                            (
                                                c.title.as_str(),
                                                c.tag,
                                                *depth,
                                                match c.tag {
                                                    "HTTP" => 0x85c8cf,
                                                    "flow" => 0xd8b6a2,
                                                    "value" => 0x91cdae,
                                                    "macro" => 0xb4a0d4,
                                                    _ => 0x97c3e1,
                                                },
                                            )
                                        }
                                    };
                                    let mut line = div()
                                        .id(("action-result", i))
                                        .w_full()
                                        .h(px(25.))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .pr_2()
                                        .pl(px(9. + depth as f32 * 14.))
                                        .cursor_pointer()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .when(i == m.active, |d| d.bg(rgb(theme::ACCENT_BG)))
                                        .hover(|d| d.bg(rgb(theme::HOVER)))
                                        .child(
                                            div()
                                                .w(px(if matches!(row, Row::Action(..)) {
                                                    42.
                                                } else {
                                                    14.
                                                }))
                                                .flex_shrink_0()
                                                .text_size(px(11.))
                                                .text_color(rgb(color))
                                                .child(tag),
                                        )
                                        .when_some(
                                            match row {
                                                Row::Action(id, _) => Some(*id),
                                                _ => None,
                                            },
                                            |line, id| {
                                                let c = &m.choices[id];
                                                let text = if let Some(reason) = &c.info.blocked {
                                                    format!("{reason} · {}", c.info.hint)
                                                } else {
                                                    c.info.hint.clone()
                                                };
                                                line.tooltip(move |_, cx| {
                                                    cx.new(|_| super::canvas::Hint(text.clone()))
                                                        .into()
                                                })
                                                .child(
                                                    div()
                                                        .id(("star-action", i))
                                                        .min_w(px(16.))
                                                        .text_color(rgb(if c.info.favorite {
                                                            theme::WARNING
                                                        } else {
                                                            theme::MUTED
                                                        }))
                                                        .child(if c.info.favorite {
                                                            "★"
                                                        } else {
                                                            "☆"
                                                        })
                                                        .tooltip(|_, cx| {
                                                            cx.new(|_| {
                                                                super::canvas::Hint(
                                                                    "Toggle favorite · F4".into(),
                                                                )
                                                            })
                                                            .into()
                                                        })
                                                        .on_click(cx.listener(
                                                            move |e, _, w, cx| {
                                                                cx.stop_propagation();
                                                                e.toggle_action_star(i, w, cx);
                                                            },
                                                        )),
                                                )
                                                .when(!c.available, |line| {
                                                    line.text_color(rgb(0xad9688))
                                                })
                                            },
                                        )
                                        .child(
                                            div().min_w(px(0.)).truncate().child(name.to_owned()),
                                        );
                                    if let Row::Action(id, _) = row
                                        && (!m.filter.is_empty() || !m.choices[*id].available)
                                    {
                                        line = line.child(div().flex_1()).child(
                                            div()
                                                .max_w(px(150.))
                                                .truncate()
                                                .text_color(rgb(theme::QUIET))
                                                .text_size(px(10.))
                                                .child(
                                                    m.choices[*id]
                                                        .info
                                                        .blocked
                                                        .clone()
                                                        .unwrap_or_else(|| {
                                                            m.choices[*id].category.clone()
                                                        }),
                                                ),
                                        );
                                    }
                                    Some(line.on_click(
                                        cx.listener(move |e, _, w, cx| e.choose_action(i, w, cx)),
                                    ))
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .size_full(),
                    Some(m.scroll.clone()),
                )
                .axis(gpui::Axis::Vertical)
                .min_h_0()
                .flex_1(),
            );
        }
        Some(
            anchored()
                .position(m.anchor)
                .snap_to_window_with_margin(px(5.))
                .child(popup)
                .into_any_element(),
        )
    }
}

#[cfg(all(test, windows))]
#[path = "action_acceptance.rs"]
mod acceptance;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Graph;

    #[test]
    fn field_lookup_recognizes_source_projections_and_palette_templates() {
        let mut syntax = crate::graph::RustSyntax {
            title: "Field · code".into(),
            inputs: vec!["Receiver".into()],
            input_types: Vec::new(),
            fragments: Vec::new(),
            variadic: None,
            rust_type: None,
        };
        for (before, after) in [("", ".code"), ("(", ").code"), ("", " /* from Rust */ . code")] {
            syntax.fragments = vec![before.into(), after.into()];
            assert_eq!(plain_field_name(&syntax).as_deref(), Some("code"));
        }
        for (before, after) in [("", ".code()"), ("!", ".code"), ("", ".nested.code"), ("", ".0")] {
            syntax.fragments = vec![before.into(), after.into()];
            assert_eq!(plain_field_name(&syntax), None);
        }
    }

    #[test]
    fn external_field_resolves_to_the_public_type_in_its_own_module() {
        use crate::rust_nodes::Documentation;
        let documentation = |signature: &str| Documentation {
            signature: signature.to_owned(),
            ..Default::default()
        };
        let mut types = BTreeMap::from([
            (
                "crossterm::event::KeyEvent".into(),
                documentation("pub struct KeyEvent { pub code: KeyCode, private: bool }"),
            ),
            ("crossterm::event::KeyCode".into(), documentation("pub enum KeyCode { Down }")),
            ("other::KeyCode".into(), documentation("pub enum KeyCode { Home }")),
        ]);
        let ty = indexed_field_type("crossterm::event::KeyEvent", "code", types.iter());
        assert_eq!(ty.as_deref(), Some("crossterm::event::KeyCode"));
        let method = |path: &str| {
            crate::rust_nodes::RustFunction::from_signature(
                path.to_owned(),
                &syn::parse_quote!(fn is_down(&self) -> bool),
            ).map(Node::call)
        };
        let output = ty.as_deref().and_then(OutputType::resolved);
        assert!(method("crossterm::event::KeyCode::is_down").as_ref().is_some_and(|node| {
            output.as_ref().and_then(|out| out.input_on(node)) == Some((1, "self"))
        }));
        assert!(method("other::KeyCode::is_down").as_ref().is_some_and(|node| {
            output.as_ref().and_then(|out| out.input_on(node)).is_none()
        }));
        assert_eq!(indexed_field_type("crossterm::event::KeyEvent", "private", types.iter()), None);
        assert_eq!(indexed_field_type("other::KeyEvent", "code", types.iter()), None);
        types.insert("other::KeyEvent".into(), documentation("pub struct KeyEvent { pub code: i64 }"));
        assert_eq!(indexed_field_type("KeyEvent", "code", types.iter()), None);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn slice_iter_method_from_actions() -> anyhow::Result<()> {
        use crate::graph::NodeId;
        use anyhow::Context as _;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        std::fs::write(
            &path,
            "struct Matrix2<T: Default + Clone>{values:Vec<T>} impl<T:Default+Clone> Matrix2<T>{pub fn iter(&self)->std::slice::Iter<'_, T> {}}",
        )?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            move |cx, handle| {
                handle.update(cx,|e,_,_|->anyhow::Result<()>{
                    e.install_document(super::super::document::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?,Some(0))?;
                    let mut from=Pin{node:NodeId(0),slot:1};
                    for (query,title) in [("values","Get Field · values"),(".iter()","Iterate by Reference")] {
                        let choices=e.action_choices(Some(from),None)?;
                        let rows=matching_rows(&choices,&BTreeSet::new(),query,true,true,false);
                        let choice=rows.iter().find_map(|row|match row {
                            Row::Action(i,_) if choices[*i].title==title=>Some(&choices[*i]),
                            _=>None
                        }).with_context(||format!("missing {title}"))?;
                        let node=e.session.fixture_graph_mut().place(choice.node.clone(),[200.,100.])?;
                        e.session.fixture_graph_mut().connect(Link{from,to:Pin{node,slot:choice.slot.ok_or_else(|| anyhow::anyhow!("Missing choice data"))?}})?;
                        from=Pin{node,slot:0};
                    }
                    let ret=*e.session.graph().nodes.iter().find(|(_,n)|!n.return_type.is_empty()).context("Return")?.0;
                    e.session.fixture_graph_mut().connect(Link{from,to:Pin{node:ret,slot:1}})?;
                    let (mut code,_)=e.session.document.as_ref().ok_or_else(|| anyhow::anyhow!("Missing choice data"))?.render_function(0,e.session.graph())?;
                    code.push_str("fn main(){let m=Matrix2{values:vec![1,2,3]}; assert_eq!(m.iter().copied().sum::<i32>(),6);}");
                    std::fs::write(&path,&code)?;
                    super::super::document::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?;
                    let exe=dir.path().join("check.exe");
                    let result=std::process::Command::new("rustc").arg(&path).arg("-o").arg(&exe).output()?;
                    assert!(result.status.success(),"{code} {}",String::from_utf8_lossy(&result.stderr));
                    assert!(std::process::Command::new(exe).status()?.success());
                    Ok(())
                })??;
                Ok(())
            },
        )
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn dimensions_alias_context_menu() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        std::fs::write(
            &path,
            "struct Vec2<T>{pub x:T,pub y:T} type Dimensions=Vec2<usize>; struct Matrix2<T:Default+Clone>(Vec<T>); impl<T:Default+Clone> Matrix2<T>{fn new(dimensions:&Dimensions)->Self {}}",
        )?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            move |cx, handle| {
                handle.update(cx, |e, _, _| -> anyhow::Result<()> {
                    e.install_document(super::super::document::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?, Some(0))?;
                    let from = Pin {
                        node: crate::graph::NodeId(0),
                        slot: 1,
                    };
                    let choices = e.action_choices(Some(from), None)?;
                    for name in ["x", "y"] {
                        let rows =
                            matching_rows(&choices, &BTreeSet::new(), name, true, true, false);
                        let Some(Row::Action(i, _)) = rows.first() else {
                            anyhow::bail!("missing {name}")
                        };
                        let c = &choices[*i];
                        assert_eq!(c.title, format!("Get Field · {name}"));
                        assert!(
                            !choices
                                .iter()
                                .any(|v| v.title == format!("Set Field · {name}"))
                        );
                        assert_eq!(
                            c.node.syntax.as_ref().ok_or_else(|| anyhow::anyhow!("Missing choice data"))?.rust_type.as_deref(),
                            Some("usize")
                        );
                        let node = e.session.fixture_graph_mut().place(c.node.clone(), [220., 100.])?;
                        e.session.fixture_graph_mut().connect(Link {
                            from,
                            to: Pin {
                                node,
                                slot: c.slot.ok_or_else(|| anyhow::anyhow!("Missing choice data"))?,
                            },
                        })?;
                    }
                    Ok(())
                })??;
                Ok(())
            },
        )
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn pin_types_show_external_fields_and_both_picker_directions() -> anyhow::Result<()> {
        use anyhow::Context as _;
        use crate::rust_nodes::{Documentation, standard::StandardLibrary};
        use gpui::{AnyWindowHandle, WindowOptions, point};
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("main.rs");
        std::fs::write(&source, concat!(
            "fn key(e: crossterm::event::KeyEvent) -> crossterm::event::KeyCode { e.code }\n",
            "fn main() { let e = crossterm::event::KeyEvent { code: crossterm::event::KeyCode::Down }; ",
            "assert_eq!(key(e), crossterm::event::KeyCode::Down); println!(\"pin type smoke: Down\"); }\n",
        ))?;
        super::super::run_window_test(
            |cx| cx.open_window(
                WindowOptions { show: false, focus: false, ..Default::default() },
                |w, cx| cx.new(|cx| Editor::new(w, cx)),
            ),
            move |cx, handle| {
                let (field, receiver) = handle.update(cx, |editor, _, _| -> anyhow::Result<_> {
                    editor.install_document(super::super::document::Document::open_with(&blueprint_infrastructure::storage::Disk, &source)?, Some(0))?;
                    editor.session.standard = Some(StandardLibrary {
                        functions: vec![],
                        types: BTreeMap::from([
                            ("crossterm::event::KeyEvent".into(), Documentation {
                                signature: "pub struct KeyEvent { pub code: KeyCode }".into(),
                                ..Default::default()
                            }),
                            ("crossterm::event::KeyCode".into(), Documentation {
                                signature: "pub enum KeyCode { Down }".into(),
                                ..Default::default()
                            }),
                        ]),
                    });
                    let ptr = |(node, _): (&crate::graph::NodeId, &Node), slot| Pin { node: *node, slot };
                    let field = editor.session.graph().nodes.iter()
                        .find(|(_, node)| node.syntax.as_ref().and_then(plain_field_name).as_deref() == Some("code"))
                        .map(|item| ptr(item, 0)).context("Field output")?;
                    let target = editor.session.graph().nodes.iter().find(|(_, node)| !node.return_type.is_empty())
                        .map(|item| ptr(item, 1)).context("typed Return input")?;
                    let receiver = Pin { node: field.node, slot: 0 };
                    let inferred = editor.session.graph().inferred_pins()?;
                    let views = super::super::pin_display::PinViews::new(editor, &inferred);
                    for (pin, output) in [(field, true), (target, false)] {
                        let view = views.get(pin, output).context("pin view")?;
                        assert_eq!(view.type_text(), "crossterm::event::KeyCode");
                        assert!(view.tooltip().contains("KeyCode"));
                    }
                    assert_eq!(editor.action_pin_label(Some(field), None).as_deref(), Some("crossterm::event::KeyCode"));
                    assert_eq!(views.get(receiver, false).context("Field receiver")?.type_text(), "crossterm::event::KeyEvent");
                    assert_eq!(editor.action_pin_label(None, Some(receiver)).as_deref(), Some("crossterm::event::KeyEvent"));
                    let mut edited = editor.session.graph().clone();
                    let syntax = edited.nodes.get_mut(&field.node).and_then(|n| n.syntax.as_mut()).context("Field syntax")?;
                    syntax.fragments = vec!["(".into(), ").code".into()];
                    let (code, _) = editor.session.document.as_ref().context("document")?.render_function(0, &edited)?;
                    assert_ne!(code, std::fs::read_to_string(&source)?, "the graph change must exercise code generation");
                    std::fs::write(&source, code)?;
                    Ok((field, receiver))
                })??;
                let window: AnyWindowHandle = handle.into();
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                handle.update(cx, |e, w, cx| e.open_palette(point(px(50.), px(75.)), Some(field), w, cx))?;
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                assert_eq!(handle.read(cx)?.panel.menu.as_ref().and_then(|m| m.pin_label.as_deref()), Some("crossterm::event::KeyCode"));
                handle.update(cx, |e, w, cx| e.open_input_palette(point(px(50.), px(75.)), receiver, w, cx))?;
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                assert_eq!(handle.read(cx)?.panel.menu.as_ref().and_then(|m| m.pin_label.as_deref()), Some("crossterm::event::KeyEvent"));
                let stub = dir.path().join("external.rs");
                let rlib = dir.path().join("libcrossterm.rlib");
                std::fs::write(&stub, "pub mod event { #[derive(Debug, PartialEq)] pub enum KeyCode { Down } pub struct KeyEvent { pub code: KeyCode } }")?;
                let rustc = |args: &[&std::ffi::OsStr]| -> anyhow::Result<()> {
                    let result = std::process::Command::new("rustc").args(args).output()?;
                    anyhow::ensure!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
                    Ok(())
                };
                rustc(&["--crate-type=rlib".as_ref(), "--crate-name=crossterm".as_ref(), stub.as_os_str(), "-o".as_ref(), rlib.as_os_str()])?;
                let external = format!("crossterm={}", rlib.display());
                let executable = dir.path().join("scratch.exe");
                rustc(&["--edition=2024".as_ref(), "--extern".as_ref(), external.as_ref(), source.as_os_str(), "-o".as_ref(), executable.as_os_str()])?;
                let run = std::process::Command::new(executable).output()?;
                assert!(run.status.success());
                assert!(String::from_utf8(run.stdout)?.contains("pin type smoke: Down"));
                Ok(())
            },
        )
    }




    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows editor and saved Snake copy"]
    fn native_collection_inputs_on_saved_snake() -> anyhow::Result<()> {
        use anyhow::Context as _;
        use gpui::{AnyWindowHandle, AppContext, WindowOptions,point};
        if std::env::var_os("BLUEPRINT_COLLECTION_SAVED_COPY").is_none(){return Ok(())}
        let path=std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .join("target/collection-inputs-check/snake-copy/src/main.rs").canonicalize()?;
        super::super::run_window_test(
            |cx|cx.open_window(WindowOptions {show:false,focus:false,..Default::default()},|w,cx| cx.new(|cx|Editor::new(w,cx))),
            move |cx,handle| {
                handle.update(cx,|e,w,cx| -> anyhow::Result<()> {
                    let doc=super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                    let i=doc.functions.items.iter().position(|f|f.name=="main").context("main")?;
                    e.install_document(doc,Some(i))?;
                    let id=e.session.graph().nodes.iter().find(|(_,n)| n.name()=="Make Vec" && n.input_defaults.get(&0).is_some_and(|v|v=="209"))
                        .map(|(&id,_)|id).context("saved body Vec")?;
                    let p=Pin{node:id,slot:0};
                    wait_for_collection_label(e,cx,p,"i64")?;
                    let inferred=e.graph_pin_types();
                    let views=super::super::pin_display::PinViews::new(e,&inferred);
                    for (slot,name) in [(0,"Item 1"),(1,"Item 2")] {
                        let pin=Pin{node:id,slot};
                        let view=views.get(pin,false).context("canvas/details item")?;
                        assert_eq!(view.name,name);
                        assert_eq!(view.type_text(),"i64");
                        assert_eq!(e.action_pin_label(None,Some(pin)).as_deref(),Some("i64"));
                    }
                    e.selected=Some(id);
                    let _=e.details(cx);
                    e.open_input_palette(point(px(55.),px(90.)),p,w,cx);
                    let menu=e.panel.menu.as_ref().context("item palette")?;
                    assert_eq!(menu.pin_label.as_deref(),Some("i64"));
                    assert!(menu.choices.iter().any(|c|c.node.kind==Kind::Integer && c.output_slot.is_some()));
                    assert!(menu.choices.iter().any(|c|c.node.kind==Kind::Boolean && c.output_slot.is_none()));
                    assert_eq!(e.session.live_source()?.as_bytes(),std::fs::read(&path)?);
                    assert_eq!(e.session.graph().nodes[&id].input_defaults[&0],"209");
                    assert_eq!(e.session.graph().nodes[&id].input_defaults[&1],"210");
                    Ok(())
                })??;
                let window:AnyWindowHandle=handle.into();
                window.update(cx,|_,w,cx|w.draw(cx).clear(cx))?;
                Ok(())
            }
        )
    }

    #[cfg(windows)]
    fn wait_for_collection_label(e:&mut Editor,cx:&mut Context<Editor>,pin:Pin,want:&str) -> anyhow::Result<()> {
        let limit=std::time::Instant::now()+std::time::Duration::from_secs(65);
        // The existing Empty String normalizer may invalidate the first semantic job.
        for _ in 0..3 {
            e.refresh_pin_analysis(cx);
            while e.pin_analysis_busy() {
                e.poll_pin_analysis();
                anyhow::ensure!(std::time::Instant::now()<limit,"analyzer timeout");
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            if e.graph_pin_types().label(pin,false)==Some(want) {return Ok(())}
        }
        anyhow::bail!("expected {want}, input {:?}, output {:?}",e.graph_pin_types().label(pin,false),
            e.graph_pin_types().label(Pin{node:pin.node,slot:0},true))
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses GPUI, rust-analyzer and a scratch Cargo project"]
    fn native_collection_inputs_for_new_builder_and_alias() -> anyhow::Result<()> {
        use anyhow::Context as _;
        use gpui::{AppContext,WindowOptions,point};
        let dir=tempfile::tempdir()?;
        let text="type Body = Vec<i64>;\nfn main() { let body: Body = ::std::vec::Vec::from([1_i64, 2_i64]); println!(\"{:?}\", body); }\n";
        crate::project::write_project(text,dir.path(),&Default::default())?;
        let path=dir.path().join("src/main.rs").canonicalize()?;
        super::super::run_window_test(
            |cx|cx.open_window(WindowOptions {show:false,focus:false,..Default::default()},|w,cx|cx.new(|cx|Editor::new(w,cx))),
            move |cx,handle| {
                let code=handle.update(cx,|e,w,cx| -> anyhow::Result<String> {
                    let doc=super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                    let main=doc.functions.items.iter().position(|f|f.name=="main").context("main")?;
                    e.install_document(doc,Some(main))?;
                    let old=e.session.graph().nodes.iter().find(|(_,n)|n.name()=="Make Vec").map(|(&id,_)|id).context("imported Vec")?;
                    assert_eq!(e.session.graph().nodes[&old].pin_count(false),2);
                    wait_for_collection_label(e,cx,Pin{node:old,slot:1},"i64")?;
                    assert_eq!(e.session.live_source()?.as_bytes(),std::fs::read(&path)?);
                    let initial=e.session.graph().links.iter().find(|l|l.from.node==old && l.from.slot==0)
                        .map(|l|l.to).context("body initializer link")?;
                    assert_eq!(e.session.graph().nodes[&initial.node].input_type(initial.slot),Some("Body"));
                    e.open_input_palette(point(px(55.),px(90.)),initial,w,cx);
                    let menu=e.panel.menu.as_mut().context("Value menu")?;
                    menu.filter="make vec".into(); menu.refresh();
                    let row=menu.rows.iter().position(|r|matches!(r,Row::Action(i,_) if menu.choices[*i].title=="Make Vec"))
                        .context("Vec action")?;
                    e.choose_action(row,w,cx);
                    let id=e.selected.context("fresh Vec")?;
                    assert_ne!(old,id);
                    wait_for_collection_label(e,cx,Pin{node:id,slot:0},"i64")?;
                    assert!(e.session.live_source().is_err());
                    let vals=&mut e.session.fixture_graph_mut().nodes.get_mut(&id).context("Vec")?.input_defaults;
                    vals.insert(0,"209".into()); vals.insert(1,"210".into());
                    e.record_change("Fill vector",Vec::new());
                    e.session.fixture_graph_mut().edit_arguments(id,crate::graph::ArgumentEdit::Add)?;
                    e.record_change("Add item",Vec::new());
                    let third=Pin{node:id,slot:2};
                    wait_for_collection_label(e,cx,third,"i64")?;
                    e.open_input_palette(point(px(55.),px(90.)),third,w,cx);
                    let menu=e.panel.menu.as_mut().context("third item popup")?;
                    menu.filter="integer".into(); menu.refresh();
                    let row=menu.rows.iter().position(|r|matches!(r,Row::Action(i,_) if menu.choices[*i].node.kind==Kind::Integer))
                        .context("Integer producer")?;
                    e.choose_action(row,w,cx);
                    let num=e.selected.context("Integer")?;
                    e.session.fixture_graph_mut().nodes.get_mut(&num).context("number")?.value="7".into();
                    e.record_change("Set value",Vec::new());
                    let code=e.session.live_source()?;
                    assert!(!code.contains("unreachable!()"));
                    e.session.fixture_graph_mut().edit_arguments(id,crate::graph::ArgumentEdit::Remove(2))?;
                    e.record_change("Remove item",Vec::new());
                    assert!(e.session.graph().nodes[&id].pin(2,false).is_none());
                    e.history(false);
                    wait_for_collection_label(e,cx,third,"i64")?;
                    assert_eq!(e.session.live_source()?,code);
                    Ok(code)
                })??;
                let src=path.with_file_name("generated.rs");
                std::fs::write(&src,code)?;
                let exe=dir.path().join("items.exe");
                let built=std::process::Command::new("rustc").arg("--edition=2024").arg(&src).arg("-o").arg(&exe).output()?;
                assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
                let run=std::process::Command::new(exe).output()?;
                assert!(run.status.success());
                assert_eq!(String::from_utf8(run.stdout)?.trim(),"[209, 210, 7]");
                Ok(())
            }
        )
    }


    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI Value-pin palette"]
    fn empty_string_from_set_value_menu_is_typed_and_compiles() -> anyhow::Result<()> {
        use anyhow::Context as _;
        use gpui::{AnyWindowHandle, AppContext, WindowOptions, point};
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("main.rs");
        std::fs::write(&source,
            r#"fn main() {
    let mut frame: String = "before".to_owned();
    println!("{}", frame);
    frame = "replacement".to_owned();
    println!("{}", frame.len());
}
"#,
        )?;
        super::super::run_window_test(
            |cx| cx.open_window(WindowOptions {show:false, focus:false, ..Default::default()},
                |w,cx| cx.new(|cx|Editor::new(w,cx))),
            move |cx,handle| {
                handle.update(cx, |e,w,cx| -> anyhow::Result<()> {
                    e.install_document(super::super::document::Document::open_with(&blueprint_infrastructure::storage::Disk, &source)?,Some(0))?;
                    let set = e.session.graph().nodes.iter().find(|(_,n)| n.kind == Kind::VariableSet
                        && n.syntax.as_ref().is_some_and(|s|s.title.ends_with("frame")))
                        .map(|(&id,_)|id).context("Set frame")?;
                    let to=Pin{node:set,slot:1};
                    e.session.fixture_graph_mut().links.retain(|l|l.to!=to);
                    e.record_change("Disconnect test replacement",Vec::new());
                    e.open_input_palette(point(px(50.),px(75.)),to,w,cx);
                    let menu=e.panel.menu.as_mut().context("Value actions")?;
                    menu.filter="string::new".into();
                    menu.refresh();
                    let row=menu.rows.iter().position(|r|matches!(r,Row::Action(id,_)
                        if menu.choices[*id].title=="Empty String")).context("find Empty String")?;
                    e.choose_action(row,w,cx);
                    assert!(e.panel.menu.is_none(),"action selected");
                    let id=e.selected.context("selected new node")?;
                    let node=&e.session.graph().nodes[&id];
                    assert_eq!(node.name(),"Empty String");
                    assert_eq!(node.pin_count(false),0);
                    assert_eq!(node.pin_declared_type(0,true),Some("String"));
                    assert!(node.value.is_empty());
                    assert!(e.session.graph().links.contains(&Link{from:Pin{node:id,slot:0},to}));
                    assert!(!e.session.node_issues.contains_key(&id));
                    let code=e.session.live_source()?;
                    assert!(code.contains("::std::string::String::new()"),"{code}");
                    std::fs::write(&source, code)?;
                    Ok(())
                })??;
                let window:AnyWindowHandle=handle.into();
                window.update(cx,|_,w,cx|w.draw(cx).clear(cx))?;
                let path=dir.path().join("scratch.exe");
                let build=std::process::Command::new("rustc").arg("--edition=2024").arg(&source).arg("-o").arg(&path).output()?;
                assert!(build.status.success(),"{}",String::from_utf8_lossy(&build.stderr));
                let run=std::process::Command::new(path).output()?;
                assert!(run.status.success());
                assert_eq!(String::from_utf8(run.stdout)?.lines().collect::<Vec<_>>(),["before","0"]);
                Ok(())
            }
        )
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn focused_search_and_enter_insert_at_pointer() -> anyhow::Result<()> {
        use anyhow::Context as _;
        use gpui::{
            AnyWindowHandle, App, Bounds, Keystroke, WindowBounds, WindowHandle, WindowOptions,
            point, size,
        };
        use std::{cell::Cell, rc::Rc};
        fn begin(
            cx: &mut App,
            handle: WindowHandle<Editor>,
            click: Point<Pixels>,
        ) -> anyhow::Result<WindowHandle<Editor>> {
            let window: AnyWindowHandle = handle.into();
            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
            handle.update(cx, |e, w, cx| e.open_palette(click, None, w, cx))?;
            window.update(cx, |_, w, cx| -> anyhow::Result<()> {
                w.draw(cx).clear(cx);
                for key in ["i", "n", "t", "e", "g", "e", "r"] {
                    w.dispatch_keystroke(Keystroke::parse(key)?, cx);
                }
                Ok(())
            })??;
            Ok(handle)
        }
        fn finish(
            cx: &mut App,
            handle: WindowHandle<Editor>,
            click: Point<Pixels>,
        ) -> anyhow::Result<()> {
            let e = handle.read(cx)?;
            let menu = e.panel.menu.as_ref().context("action menu did not open")?;
            assert_eq!(menu.anchor, click);
            assert_eq!(menu.query.read(cx).value(), "integer");
            let expected = e.canvas_position(click);
            let enter = Keystroke::parse("enter")?;
            AnyWindowHandle::from(handle).update(cx, |_, w, cx| {
                w.draw(cx).clear(cx);
                w.dispatch_keystroke(enter, cx)
            })?;
            let e = handle.read(cx)?;
            assert!(e.panel.menu.is_none());
            let node = &e.session.graph().nodes[&e.selected.context("no node selected after Enter")?];
            assert_eq!((node.kind, node.position), (Kind::Integer, expected));
            handle.update(cx, |e, w, cx| -> anyhow::Result<()> {
                let integer = e.selected.context("missing integer")?;
                let from = Pin {
                    node: integer,
                    slot: 0,
                };
                e.settings.context_sensitive = true;
                e.open_palette(click, Some(from), w, cx);
                choose(e, Kind::Print, "print", w, cx)?;
                let print = e.selected.context("missing print")?;
                let to = Pin {
                    node: print,
                    slot: 1,
                };
                assert_eq!(e.session.graph().links, [Link { from, to }]);
                e.session.fixture_graph_mut().links.clear();
                e.open_input_palette(click, to, w, cx);
                choose(e, Kind::Integer, "integer", w, cx)?;
                let other = e.selected.context("missing second integer")?;
                assert_ne!(other, integer);
                assert_eq!(
                    e.session.graph().links,
                    [Link {
                        from: Pin {
                            node: other,
                            slot: 0
                        },
                        to
                    }]
                );
                Ok(())
            })??;
            Ok(())
        }
        fn choose(
            e: &mut Editor,
            kind: Kind,
            query: &str,
            w: &mut Window,
            cx: &mut Context<Editor>,
        ) -> anyhow::Result<()> {
            let menu = e.panel.menu.as_mut().context("no pin menu")?;
            menu.filter = query.into();
            menu.refresh();
            let row = menu
                .rows
                .iter()
                .position(
                    |row| matches!(row, Row::Action(id, _) if menu.choices[*id].node.kind == kind),
                )
                .context("missing compatible action")?;
            e.choose_action(row, w, cx);
            anyhow::ensure!(e.panel.menu.is_none(), "connection failed");
            Ok(())
        }
        let result = Rc::new(Cell::new(None));
        let finished = result.clone();
        gpui_platform::application().run(move |cx| {
            let click = point(px(620.), px(370.));
            let preview = std::env::var_os("BP06_PREVIEW").is_some();
            super::super::input::init(cx);
            let handle = cx.open_window(
                WindowOptions {
                    show: preview,
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(1100.), px(760.)),
                    ))),
                    ..Default::default()
                },
                |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.welcome = false;
                        e.settings = Default::default();
                        e.set_graph(Graph::empty());
                        e
                    })
                },
            );
            cx.spawn(async move |cx| {
                let opened = handle.await;
                let started = cx.update(|cx| opened.and_then(|h| begin(cx, h, click)));
                if preview {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(4))
                        .await;
                }
                cx.update(|cx| {
                    cx.defer(move |cx| {
                        finished.set(Some(started.and_then(|h| finish(cx, h, click))));
                        cx.quit();
                    })
                });
            })
            .detach();
        });
        result
            .take()
            .context("editor closed before completing the test")?
    }

    fn choice(path: &str, slot: Option<usize>) -> Choice {
        let (module, name) = path.rsplit_once("::").unwrap_or(("Functions", path));
        Choice {
            info: Default::default(),
            category: module.into(),
            title: name.into(),
            search: format!("fn {path}").to_lowercase(),
            tag: "fn",
            slot,
            output_slot: None,
            available: true,
            node: Node::new(Kind::Print),
            visual_macro: None,
        }
    }

    #[test]
    #[ignore = "manual action search CPU measurement"]
    fn large_action_catalog_search_timings() {
        for count in [100, 600, 1000, 5000] {
            let choices = (0..count)
                .map(|index| choice(&format!("Functions::worker_{index}"), None))
                .collect::<Vec<_>>();
            let expanded = BTreeSet::new();
            for query in ["worker".to_owned(), format!("worker_{}", count / 2)] {
                let search = || {
                    std::hint::black_box(matching_rows(
                        &choices, &expanded, &query, true, false, false,
                    ));
                };
                search();
                let mut samples = Vec::with_capacity(21);
                for _ in 0..21 {
                    let start = std::time::Instant::now();
                    search();
                    samples.push(start.elapsed().as_secs_f64() * 1000.);
                }
                samples.sort_by(f64::total_cmp);
                println!(
                    "action search n={count} query={query} median={:.3}ms p95={:.3}ms",
                    samples[10], samples[19]
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "manual native GPUI action palette and draw measurement"]
    fn large_action_catalog_window_search_timings() -> anyhow::Result<()> {
        use crate::gpui_editor::{input, run_window_test, shortcuts};
        use anyhow::Context as _;
        use gpui::{Bounds, WindowBounds, WindowOptions, point, px, size};
        use std::time::{Duration, Instant};

        const COUNT: usize = 5000;
        let choices = Arc::new(
            (0..COUNT)
                .map(|index| choice(&format!("Functions::worker_{index}"), None))
                .collect::<Vec<_>>(),
        );
        run_window_test(
            |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                cx.open_window(
                    WindowOptions {
                        show: true,
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(1280.), px(800.)),
                        ))),
                        ..Default::default()
                    },
                    |w, cx| {
                        cx.new(|cx| {
                            let mut editor = Editor::new(w, cx);
                            editor.welcome = false;
                            editor.settings = Default::default();
                            editor.set_graph(Graph::empty());
                            editor
                        })
                    },
                )
            },
            move |cx, handle| {
                handle.update(cx, |editor, window, cx| -> anyhow::Result<()> {
                    editor.open_palette(point(px(520.), px(360.)), None, window, cx);
                    let menu = editor
                        .panel
                        .menu
                        .as_mut()
                        .context("action menu did not open")?;
                    menu.choices = choices.clone();
                    menu.refresh();
                    Ok(())
                })??;
                gpui::AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| window.draw(cx).clear(cx))?;

                for (query, expected) in [("worker", COUNT), ("worker_2500", 1)] {
                    let mut sample = || -> anyhow::Result<f64> {
                        let started = Instant::now();
                        handle
                            .update(cx, |editor, _, _| -> anyhow::Result<()> {
                                let menu = editor
                                    .panel
                                    .menu
                                    .as_mut()
                                    .context("action menu closed during search")?;
                                menu.filter = query.into();
                                menu.search();

                                let deadline = Instant::now() + Duration::from_secs(5);
                                while editor.searching_actions() && Instant::now() < deadline {
                                    editor.poll_actions();
                                    std::thread::yield_now();
                                }
                                anyhow::ensure!(
                                    !editor.searching_actions(),
                                    "action search timed out for `{query}`"
                                );
                                let menu = editor
                                    .panel
                                    .menu
                                    .as_ref()
                                    .context("action menu closed before drawing results")?;
                                let rows = menu
                                    .rows
                                    .iter()
                                    .filter(|row| matches!(row, Row::Action(..)))
                                    .count();
                                anyhow::ensure!(
                                    rows == expected,
                                    "`{query}` returned {rows} rows, expected {expected}"
                                );
                                Ok(())
                            })??;
                        gpui::AnyWindowHandle::from(handle)
                            .update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                        Ok(started.elapsed().as_secs_f64() * 1000.)
                    };

                    sample()?;
                    let mut values = (0..21)
                        .map(|_| sample())
                        .collect::<anyhow::Result<Vec<_>>>()?;
                    values.sort_by(f64::total_cmp);
                    println!(
                        "action palette + draw n={COUNT} query={query} median={:.3}ms p95={:.3}ms max={:.3}ms",
                        values[10], values[19], values[20]
                    );
                }
                Ok(())
            },
        )
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "manual Windows working-set profile for the action catalog"]
    fn large_action_catalog_memory_profile() -> anyhow::Result<()> {
        use crate::gpui_editor::{input, run_window_test, shortcuts};
        use anyhow::Context as _;
        use gpui::{AnyWindowHandle, Bounds, WindowBounds, WindowOptions, point, px, size};
        use std::time::{Duration, Instant};

        let count = std::env::var("RUST_BLUEPRINT_ACTION_COUNT")
            .unwrap_or_else(|_| "100".into())
            .parse::<usize>()?;
        anyhow::ensure!(
            [100, 600, 1000, 5000].contains(&count),
            "RUST_BLUEPRINT_ACTION_COUNT must be 100, 600, 1000, or 5000"
        );
        let choices = Arc::new(
            (0..count)
                .map(|index| choice(&format!("Functions::worker_{index}"), None))
                .collect::<Vec<_>>(),
        );

        run_window_test(
            |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(1280.), px(800.)),
                        ))),
                        ..Default::default()
                    },
                    |w, cx| {
                        cx.new(|cx| {
                            let mut editor = Editor::new(w, cx);
                            editor.welcome = false;
                            editor.settings = Default::default();
                            editor.set_graph(Graph::empty());
                            editor
                        })
                    },
                )
            },
            move |cx, handle| {
                handle.update(cx, |editor, window, cx| -> anyhow::Result<()> {
                    editor.open_palette(point(px(520.), px(360.)), None, window, cx);
                    let menu = editor
                        .panel
                        .menu
                        .as_mut()
                        .context("action menu did not open")?;
                    menu.choices = choices;
                    menu.filter = "worker".into();
                    menu.search();
                    Ok(())
                })??;

                handle.update(cx, |editor, _, _| -> anyhow::Result<()> {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while editor.searching_actions() && Instant::now() < deadline {
                        editor.poll_actions();
                        std::thread::yield_now();
                    }
                    anyhow::ensure!(
                        !editor.searching_actions(),
                        "action search timed out with {count} choices"
                    );
                    let rows = editor
                        .panel
                        .menu
                        .as_ref()
                        .context("action menu closed before memory profile")?
                        .rows
                        .iter()
                        .filter(|row| matches!(row, Row::Action(..)))
                        .count();
                    anyhow::ensure!(rows == count, "expected {count} rows, got {rows}");
                    Ok(())
                })??;

                AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                println!(
                    "action catalog memory hold n={count}; catalog and {count} search results retained for 15 seconds"
                );
                std::thread::sleep(Duration::from_secs(15));
                Ok(())
            },
        )
    }

    #[test]
    fn nested_categories_and_search_reach_actions_after_the_first_eighty() {
        let mut choices = (0..100)
            .map(|i| choice(&format!("Functions::app::print_{i}"), None))
            .collect::<Vec<_>>();
        choices.push(choice("Functions::app::print", None));
        let mut expanded = BTreeSet::new();
        assert!(matches!(
            matching_rows(&choices, &expanded, "", true, false, false).as_slice(),
            [Row::Category {
                depth: 0,
                open: false,
                ..
            }]
        ));
        expanded.extend(["Functions".into(), "Functions::app".into()]);
        assert!(matches!(
            matching_rows(&choices, &expanded, "", true, false, false).last(),
            Some(Row::Action(100, 2))
        ));
        assert!(matches!(
            matching_rows(&choices, &expanded, "print", true, false, false).first(),
            Some(Row::Action(100, 0))
        ));
        assert!(matches!(
            matching_rows(&choices, &expanded, "app print_99", true, false, false).as_slice(),
            [Row::Action(99, 0)]
        ));
    }

    #[test]
    fn rank_is_stable_and_disambiguates_overlapping_names() {
        let mut choices = vec![
            choice("Libraries::z::read", None),
            choice("Libraries::a::read", None),
            choice("Libraries::m::read", None),
        ];
        let ranked = |items: &[Choice]| {
            matching_rows(items, &BTreeSet::new(), "read", true, false, false)
                .into_iter()
                .filter_map(|r| {
                    if let Row::Action(i, _) = r {
                        Some(i)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ranked(&choices), [1, 2, 0]);
        choices[0].info.recent = Some(0);
        choices[2].info.favorite = true;
        assert_eq!(ranked(&choices), [2, 0, 1]);
        choices[2].info.unresolved = true;
        assert_eq!(ranked(&choices), [0, 1, 2]);
        choices[0].available = false;
        assert_eq!(ranked(&choices), [1, 2]);
    }

    #[test]
    fn preferences_are_bounded_and_old_settings_load_without_history() -> anyhow::Result<()> {
        let mut settings: crate::gpui_editor::Settings = serde_json::from_str("{}")?;
        assert!(settings.favorite_actions.is_empty() && settings.recent_actions.is_empty());
        for i in 0..20 {
            settings.note_action(i.to_string());
        }
        settings.note_action("14".into());
        assert_eq!(settings.recent_actions.len(), 12);
        assert_eq!(&settings.recent_actions[..2], ["14", "19"]);
        assert_eq!(
            settings
                .recent_actions
                .iter()
                .collect::<BTreeSet<_>>()
                .len(),
            12
        );
        Ok(())
    }

    #[test]
    fn context_filters_both_scope_and_compatible_inputs() {
        let mut choices = vec![
            choice("scope::take", Some(2)),
            choice("scope::skip", None),
            choice("scope::other", Some(1)),
        ];
        choices[2].available = false;
        let expanded = BTreeSet::new();
        assert!(matches!(
            matching_rows(&choices, &expanded, "scope", true, true, false).as_slice(),
            [Row::Action(0, 0)]
        ));
        assert_eq!(
            matching_rows(&choices, &expanded, "scope", true, false, false).len(),
            2
        );
        assert_eq!(
            matching_rows(&choices, &expanded, "scope", false, true, false).len(),
            3
        );
    }
}
