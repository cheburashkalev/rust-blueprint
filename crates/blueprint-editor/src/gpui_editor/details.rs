#[path = "details_arguments.rs"]
mod argument_defaults;

use super::canvas::break_display;
use super::inspector::{Properties, action, checkbox};
use super::{
    Editor,
    document::Document,
    input::{Change, TextInput},
};
use crate::graph::{
    ArgumentEdit, HttpAction, HttpMethod, JsonField, JsonFieldEdit, JsonFieldType, Kind, NodeId, ResponseFormat,
    UserEvent,
};
use gpui::{Context, Entity, Subscription, div, prelude::*, px, rgb};

#[derive(Default)]
pub(super) struct PanelState {
    pub(super) rename_field: Option<super::outline::NameField>,
    pub(super) symbol_name: Option<super::outline::InlineName>,
    pub(super) local_name: Option<super::locals::LocalName>,
    pub(super) local_properties: Option<super::locals::LocalProperties>,
    pub(super) menu: Option<super::action_menu::ActionMenu>,
    pub(super) outline: Option<super::outline::Draft>,
    pub(super) picker: Option<super::picker::Picker>,
    pub(super) signature: Option<super::signature::SignatureState>,
    selected: Option<NodeId>,
    arguments: std::collections::BTreeMap<crate::graph::Pin, argument_defaults::Draft>,
    pub(super) fields: Vec<(Field, Entity<TextInput>, Subscription)>,
    pub(super) extension_fields: Vec<(
        super::extensions::ExtensionKey,
        Entity<TextInput>,
        Subscription,
    )>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Field {
    Value,
    TextValue,
    Member,
    Status,
    /// Keyed by the JSON field name so a cached input survives removals and
    /// reordering of other fields; `None` only while the field has no name yet.
    JsonName(Option<String>),
    ReturnType,
    EventLimit,
    LoopLabel,
    JumpLabel,
    MatchPattern(usize),
}

pub(super) fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .focusable()
        .tab_index(0)
        .focus(|style| style.bg(rgb(0x455064)))
        .px_2()
        .py_1()
        .min_h(px(28.))
        .rounded_sm()
        .cursor_pointer()
        .bg(rgb(0x292c33))
        .hover(|s| s.bg(rgb(0x3b3f49)))
        .child(label.into())
}
pub(super) fn label(value: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .mt_2()
        .text_color(rgb(0xa6aab4))
        .text_size(px(11.))
        .child(value.into())
}

impl Editor {
    fn field(&mut self, field: Field, value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        let cached = self
            .panel
            .fields
            .iter()
            .find(|(key, _, _)| *key == field)
            .map(|(_, input, _)| input.clone());
        if let Some(input) = cached {
            return input;
        }
        let multiline = field == Field::TextValue;
        let input = cx.new(|cx| {
            if multiline {
                TextInput::multiline_property(value, cx)
            } else {
                TextInput::property(value, cx)
            }
        });
        let key = field.clone();
        let subscription = cx.subscribe(&input, move |editor, input, _: &Change, cx| {
            let value = input.read(cx).value().to_owned();
            let Some(id) = editor.selected else { return };
            if key == Field::EventLimit {
                let Ok(limit) = value.trim().parse::<u16>() else {
                    editor.set_status("Event limit must be between 1 and 1024".into());
                    cx.notify();
                    return;
                };
                if !(1..=1024).contains(&limit) {
                    editor.set_status("Event limit must be between 1 and 1024".into());
                    cx.notify();
                    return;
                }
                if let Some(event) = editor.session.graph.user_event.as_mut() {
                    event.dispatch_limit = limit;
                    editor.changed();
                }
                cx.notify();
                return;
            }
            match &key {
                Field::JsonName(name) => {
                    let Some(node) = editor.session.graph.nodes.get(&id) else {
                        return;
                    };
                    let mut fields = node.json_fields.clone();
                    let target = match name {
                        Some(name) => fields.iter_mut().find(|field| &field.name == name),
                        None => fields.first_mut(),
                    };
                    match target {
                        Some(field) => field.name = value,
                        None => {
                            editor.set_status("This JSON field no longer exists".into());
                            cx.notify();
                            return;
                        }
                    }
                    editor.session.graph.apply_json_fields(
                        id,
                        JsonFieldEdit {
                            fields,
                            removed: None,
                        },
                    );
                }
                _ => {
                    let Some(node) = editor.session.graph.nodes.get_mut(&id) else {
                        return;
                    };
                    match key {
                        Field::Value | Field::TextValue => node.value = value,
                        Field::Member => {
                            let name = value.trim();
                            if syn::parse_str::<syn::Ident>(name).is_err() {
                                editor.set_status("Choose a valid field name".into());
                                cx.notify();
                                return;
                            }
                            let Some(syntax) = node.syntax.as_mut() else { return };
                            if syntax.fragments.len() != 2 || syntax.fragments[0] != "("
                                || !syntax.fragments[1].starts_with(").") {
                                return;
                            }
                            syntax.fragments[1] = format!(").{name}");
                            syntax.title = format!("Field · {name}");
                            syntax.rust_type = None;
                        }
                        Field::Status => match value.parse::<u16>() {
                            Ok(status @ 100..=599) => node.http_status = Some(status),
                            _ => {
                                editor.set_status("HTTP status must be between 100 and 599".into());
                                cx.notify();
                                return;
                            }
                        },
                        Field::ReturnType => node.return_type = value,
                        Field::EventLimit => unreachable!(),
                        Field::LoopLabel => node.loop_label = value,
                        Field::JumpLabel => node.set_jump_label(&value),
                        Field::MatchPattern(index) => {
                            let Some(arm) = node.match_arms.get_mut(index) else {
                                return;
                            };
                            arm.pattern = value;
                        }
                        Field::JsonName(_) => {}
                    }
                }
            }
            editor.changed();
            cx.notify();
        });
        self.panel.fields.push((field, input.clone(), subscription));
        input
    }

    /// Drops cached JSON name inputs whose field no longer exists, so a
    /// removal never leaves a stale subscription behind.
    fn sync_json_field_inputs(&mut self, fields: &[JsonField]) {
        self.panel.fields.retain(|(key, _, _)| match key {
            Field::JsonName(Some(name)) => fields.iter().any(|field| &field.name == name),
            _ => true,
        });
    }

    pub(super) fn details(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_rename_field(cx);
        let mut sheet = self.detail_properties(cx);
        self.ownership_rows(&mut sheet, cx);
        self.inspector(sheet, cx)
    }

    fn match_properties(
        &mut self,
        content: &mut Properties,
        id: NodeId,
        node: &crate::graph::Node,
        cx: &mut Context<Self>,
    ) {
        use crate::graph::ArmEdit;
        let group = content.group("Match arms");
        let edit = |name: &'static str,
                    index: usize,
                    caption: &'static str,
                    op: ArmEdit,
                    cx: &mut Context<Self>| {
            action((name, index), caption).on_click(cx.listener(move |editor, _, _, cx| {
                if editor.selected != Some(id) {
                    return;
                }
                match editor.session.graph.edit_arm(id, op) {
                    Ok(()) => {
                        editor.panel.fields.clear();
                        editor.record_change("Edit match arms", Vec::new());
                    }
                    Err(error) => editor.set_status(error.to_string()),
                }
                cx.notify();
            }))
        };
        for (index, arm) in node.match_arms.iter().enumerate() {
            if self.session.graph.links.iter().any(|link| link.from.node == id
                && link.from.slot > node.match_arms.len()) {
                group.row(format!("Pattern {}", index + 1), label(format!("{} · disconnect data to edit", arm.pattern)));
            } else {
                let input = self.field(Field::MatchPattern(index), arm.pattern.clone(), cx);
                group.row(format!("Pattern {}", index + 1), input);
            }
            let mut controls = div().flex().gap_1();
            if index > 0 {
                controls = controls.child(edit(
                    "arm-up",
                    index,
                    "↑",
                    ArmEdit::Swap(index, index - 1),
                    cx,
                ));
            }
            if index + 1 < node.match_arms.len() {
                controls = controls.child(edit(
                    "arm-down",
                    index,
                    "↓",
                    ArmEdit::Swap(index, index + 1),
                    cx,
                ));
            }
            controls = controls.child(edit(
                "arm-remove",
                index,
                "Remove",
                ArmEdit::Remove(index),
                cx,
            ));
            group.columns(
                "Arm order and style".to_owned(),
                edit(
                    "arm-block",
                    index,
                    if arm.block {
                        "Block { … }"
                    } else {
                        "Expression"
                    },
                    ArmEdit::ToggleBlock(index),
                    cx,
                ),
                controls,
            );
        }
        group.row(
            "New pattern",
            edit("arm-add", 0, "+ Add arm", ArmEdit::Add, cx),
        );
        group.value(
            "Order",
            "First match wins. Keep _ last. Replace _ if false to enable a new arm.",
        );
    }

    pub(super) fn edit_node_arguments(&mut self, id: NodeId, edit: ArgumentEdit) -> anyhow::Result<()> {
        self.session.graph.edit_arguments(id, edit)?;
        self.panel.arguments.retain(|pin, _| pin.node != id);
        self.panel.fields.clear();
        self.record_change("Edit arguments", Vec::new());
        Ok(())
    }

    fn detail_properties(&mut self, cx: &mut Context<Self>) -> Properties {
        // An edited field may still need to commit after losing focus.
        self.panel.arguments.retain(|pin, _| self.session.graph.nodes.contains_key(&pin.node));
        if self.panel.selected != self.selected {
            self.panel.local_properties = None;
            self.panel.fields.clear();
            self.panel.extension_fields.clear();
            self.panel.selected = self.selected;
        }
        if self.selected.is_some() {
            self.panel.outline = None;
        } else if self.panel.outline.is_some() {
            return self.outline_form(cx);
        }
        if self.session.document.is_some()
            && self
                .selected
                .and_then(|id| self.session.graph.nodes.get(&id))
                .is_none_or(|node| node.kind.is_signature_node())
        {
            return self.signature(cx);
        }
        let Some((id, node)) = self
            .selected
            .and_then(|id| self.session.graph.nodes.get(&id).cloned().map(|node| (id, node)))
        else {
            return Properties::message("Select a node to edit its properties.");
        };
        if let Some(crate::graph::LocalBinding::Named {
            name,
            rust_type,
            mutable,
            ..
        }) = &node.local_binding
        {
            return self.local_details(id, name, rust_type, *mutable, cx);
        }
        let mut content = Properties::default();
        let break_targets = break_display::is_break(&node).then(|| self.session.graph.break_targets(id)).flatten();
        let break_display = break_targets.as_ref().map(|targets| {
            let wired = self.session.graph.links.iter().any(|link| {
                link.to == crate::graph::Pin { node: id, slot: 1 }
            });
            break_display::Display::new(&node, targets, wired)
        });
        let name = break_display.as_ref().map_or_else(|| node.display_name().into_owned(), |exit| exit.title.clone());
        content.group("Node").value("Name", name);
        if let Some(syntax) = &node.syntax
            && syntax.variadic.is_some()
        {
            let group = content.group("Arguments");
            group.row(
                format!("Inputs: {}", syntax.inputs.len()),
                action(("add-argument", id.0), "Add argument").on_click(cx.listener(
                    move |editor, _, window, cx| {
                        if editor.selected == Some(id) {
                            let result = editor.edit_node_arguments(id, ArgumentEdit::Add);
                            if result.is_ok() {
                                window.focus(&editor.focus, cx);
                            }
                            editor.property_result(result, cx);
                        }
                    },
                )),
            );
        }
        if let Some(syntax) = &node.syntax
            && let Some(name) = syntax.title.strip_prefix("Field · ")
            && syntax.fragments == ["(".to_owned(), format!(").{name}")]
            && syn::parse_str::<syn::Ident>(name).is_ok()
        {
            content.group("Properties").row(
                "Field name",
                self.field(Field::Member, name.to_owned(), cx),
            );
        }
        if let Some(ty)=node.syntax.as_ref().and_then(super::outline::local_alias::cast_type){
            let scope=self.session.document.as_ref().and_then(|d|d.functions.items.get(self.session.function)).map_or(&[][..],|f|f.module_path());
            content.group("Cast").row("Target type",self.rust_type_picker(("cast-target",id.0),ty,None,scope,super::picker::TypeScope::Body,cx,move|e,value,_,cx|{
                if let Some(s)=e.session.graph.nodes.get_mut(&id).and_then(|n|n.syntax.as_mut()){
                    let result=super::outline::local_alias::set_cast(s,value);
                    if result.is_ok(){e.changed();}
                    e.property_result(result,cx);
                }
            }));
        }
        if node.kind == Kind::Print {
            let display = "Display · text";
            let debug = "Debug · structured values";
            content.group("Print").row(
                "Format",
                self.select_option(
                    ("print-format", id.0),
                    if node.print_debug { debug } else { display },
                    vec![(display.into(), false), (debug.into(), true)],
                    cx,
                    move |editor, next, _, cx| {
                        if let Some(print) = editor.session.graph.nodes.get_mut(&id)
                            && print.kind == Kind::Print && print.print_debug != next
                        {
                            print.print_debug = next;
                            editor.changed();
                            cx.notify();
                        }
                    },
                ),
            );
        }
        if let Some(mode) = node.syntax.as_ref().and_then(|s| s.index_mode()) {
            use crate::graph::IndexMode;
            content.group("Index").row(
                "Mode",
                self.select_option(
                    ("index-mode", id.0),
                    mode.label(),
                    [IndexMode::Value, IndexMode::Shared, IndexMode::Mutable]
                        .into_iter()
                        .map(|m| (m.label().to_owned(), m))
                        .collect(),
                    cx,
                    move |editor, next, _, cx| {
                        if next == mode {
                            return;
                        }
                        let result = editor.session.graph.set_index_mode(id, next);
                        if result.is_ok() {
                            editor.changed();
                        }
                        editor.property_result(result, cx);
                    },
                ),
            );
        }
        if let Some(repeat) = node.syntax.as_ref().and_then(|s| s.vec_repeat()) {
            let list = "List · vec![a, b]";
            let repeated = "Repeat · vec![value; count]";
            content.group("vec!").row(
                "Mode",
                self.select_option(
                    ("vec-mode", id.0),
                    if repeat { repeated } else { list },
                    vec![(list.into(), false), (repeated.into(), true)],
                    cx,
                    move |editor, next, _, cx| {
                        if next == repeat {
                            return;
                        }
                        let result = editor.session.graph.set_vec_repeat(id, next);
                        if result.is_ok() {
                            editor.changed();
                        }
                        editor.property_result(result, cx);
                        cx.notify();
                    },
                ),
            );
        }
        if node.kind == Kind::RustSyntax
            && !node.struct_type.is_empty()
            && let Some(syntax) = node
                .syntax
                .as_ref()
                .filter(|syntax| syntax.title.starts_with("Make "))
        {
            let group = content.group("Instance initialization");
            group.value("Type", node.struct_type.clone());
            group.value(
                "Behavior",
                "Each Make node stores its own field values. Connected pins override these values; Default is not required.",
            );
            for (index, name) in syntax.inputs.iter().enumerate() {
                let slot = node.kind.inputs().len() + index;
                let rust_type = syntax
                    .input_types
                    .get(index)
                    .map_or("Rust expression", String::as_str);
                group.argument_row(
                    format!("{name} : {rust_type}"),
                    self.argument_control(crate::graph::Pin { node: id, slot }, cx),
                );
                let status = if self.session
                    .graph
                    .links
                    .iter()
                    .any(|link| link.to == crate::graph::Pin { node: id, slot })
                {
                    "Connected pin overrides the default"
                } else if node.default_at(slot).is_some() {
                    "Default used for this instance"
                } else {
                    "Enter a value or connect a pin"
                };
                group.row(format!("{name} input"), div().min_w_0().child(status));
            }
        }
        let owner = self.selected_local();
        if let Some(owner) = owner {
            if let Some(crate::graph::LocalBinding::Named {
                name, rust_type, ..
            }) = self.session.graph.nodes[&owner].local_binding.as_ref()
            {
                let group = content.group("Variable");
                self.rename_property(group, "Variable name", name);
                if !rust_type.is_empty() {
                    group.value("Declared type", rust_type);
                }
            }
            self.usage_rows(&mut content, owner, cx);
        }
        if let Kind::JsonOp(op) = node.kind {
            use crate::graph::JsonOp;
            let hint = match op {
                JsonOp::Decode => {
                    Some("Success is false for malformed text. A valid JSON null succeeds.")
                }
                JsonOp::Get(_) | JsonOp::As(_) | JsonOp::At => Some(
                    "Check Success before using the value. A missing field, invalid index or type mismatch returns false.",
                ),
                JsonOp::Set | JsonOp::Remove | JsonOp::Append => Some(
                    "Use the JSON output for the updated copy. The original value stays available on its wire.",
                ),
                JsonOp::Merge => Some(
                    "Returns a merged copy. Overwrite defaults to true for duplicate field names.",
                ),
                _ => None,
            };
            if let Some(hint) = hint {
                content.group("Node").value("Description", hint);
            }
        }
        use crate::graph::{LoopKind, RustAction};
        let value_label = match node.kind {
            Kind::Loop(LoopKind::For, _) => "Binding pattern",
            Kind::RustMatch(_) => "Scrutinee if unwired",
            Kind::RustIf | Kind::RustElseIf => "Condition if unwired",
            Kind::JsonOp(op) if op.has_field_name() => "Field name (when unconnected)",
            Kind::HttpAction(HttpAction::AddRoute(_)) | Kind::HttpRoute(_) => "Path",
            Kind::HttpAction(HttpAction::Serve) | Kind::HttpBind => "Listen address",
            Kind::Literal | Kind::Integer | Kind::Text | Kind::Boolean => "Value",
            _ => "Rust / value",
        };
        if let (Some(targets), Some(exit)) = (&break_targets, &break_display) {
            let group = content.group("Flow Control");
            let current = break_display::current_target(&node, targets);
            let read_only = self.session.document.as_ref().and_then(Document::read_only_reason).is_some();
            let options = break_display::target_options(targets, exit.has_saved_value);
            if read_only || options.is_empty() {
                group.value("Target", current);
            } else {
                group.row("Target", self.select_option(("break-target", id.0), &current, options, cx,
                    move |editor, next, _, cx| {
                        if editor.selected != Some(id) {
                            return;
                        }
                        editor.finish_literal(cx);
                        let result = editor.apply_argument(cx).and_then(|()| editor.session.set_break_target(id, next)).map(|changed| {
                            if changed {
                                editor.panel.fields.clear();
                                editor.panel.arguments.retain(|pin, _| pin.node != id);
                                editor.record_change("Change Break target", Vec::new());
                            }
                        });
                        editor.property_result(result, cx);
                    }));
            }
            if let Some(resolved) = &targets.resolved {
                let caption = match resolved.kind {
                    crate::graph::BreakTargetKind::LabeledBlock => "Go to block",
                    crate::graph::BreakTargetKind::Loop(_) => "Go to loop",
                };
                group.control("Navigate to break target", action(("break-go-to", id.0), caption)
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        if editor.selected != Some(id) {
                            return;
                        }
                        let Some(target) = editor.session.graph.break_targets(id).and_then(|targets| targets.resolved) else {
                            return;
                        };
                        editor.finish_literal(cx);
                        editor.canvas_state.selection.clear();
                        editor.clear_comments();
                        editor.selected = Some(target.id);
                        editor.frame_selection();
                        cx.notify();
                    })));
            }
            if !read_only && !exit.supports_value && node.default_at(1).is_some() {
                group.control("Repair imported break value", action(("break-clear-value", id.0), "Clear saved value")
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        if editor.selected != Some(id) {
                            return;
                        }
                        editor.finish_literal(cx);
                        let result = editor.session.clear_break_saved_value(id).map(|changed| {
                            if changed {
                                editor.panel.arguments.retain(|pin, _| pin.node != id);
                                editor.record_change("Clear saved Break value", Vec::new());
                            }
                        });
                        editor.property_result(result, cx);
                    })));
            }
            if let Some(problem) = &exit.diagnostic {
                group.value("Status", problem.clone());
            }
            if self.session.graph.links.iter().any(|link| link.from.node == id) {
                group.value("Legacy link", "An older graph saved an execution link after Break. It is not an exit target.");
            }
        } else if let Some(label) = node.jump_label() {
            content.group("Flow Control").row(
                "Target label",
                self.field(Field::JumpLabel, label.to_owned(), cx),
            );
        } else if node.kind == Kind::RustAction(RustAction::Return(true)) && node.value == "return"
        {
            content.group("Flow Control").value(
                "Exit",
                "Return from this function. The value input is optional for ().",
            );
        } else if matches!(node.kind, Kind::JsonOp(op) if op.has_field_name())
            || (!node.value.is_empty()
                && owner.is_none()
                && !matches!(node.kind, Kind::BreakStruct | Kind::SetMembers))
            || matches!(
                node.kind,
                Kind::Literal
                    | Kind::Integer
                    | Kind::Text
                    | Kind::Boolean
                    | Kind::RustExpr
                    | Kind::RustBlock
                    | Kind::RustStatement
                    | Kind::Loop(LoopKind::For, _)
                    | Kind::RustMatch(_)
                    | Kind::RustIf
                    | Kind::RustElseIf
                    | Kind::HttpAction(HttpAction::AddRoute(_) | HttpAction::Serve)
            )
        {
            content.group("Properties").row(
                value_label,
                self.field(
                    if node.kind == Kind::Text { Field::TextValue } else { Field::Value },
                    node.value.clone(),
                    cx,
                ),
            );
        }
        if let Kind::HttpAction(HttpAction::AddRoute(method)) | Kind::HttpRoute(method) = node.kind
        {
            let methods = HttpMethod::ALL
                .into_iter()
                .map(|m| (m.label().to_owned(), m))
                .collect();
            content.group("HTTP Route").row(
                "Method",
                self.select_option(
                    ("method", id.0),
                    method.label(),
                    methods,
                    cx,
                    move |editor, next, _, cx| {
                        if let Some(node) = editor.session.graph.nodes.get_mut(&id) {
                            node.kind = match node.kind {
                                Kind::HttpRoute(_) => Kind::HttpRoute(next),
                                _ => Kind::HttpAction(HttpAction::AddRoute(next)),
                            };
                        }
                        editor.changed();
                        cx.notify();
                    },
                ),
            );
            let mut handlers = self.session.handlers.clone();
            if !node.http_handler.is_empty() && !handlers.contains(&node.http_handler) {
                handlers.push(node.http_handler.clone());
            }
            handlers.insert(0, String::new());
            content.group("HTTP Route").row(
                "Handler function",
                self.picker(
                    ("handler", id.0),
                    &node.http_handler,
                    handlers,
                    super::picker::InputMode::Handler,
                    cx,
                    move |e, value, _, cx| {
                        if let Some(node) = e.session.graph.nodes.get_mut(&id) {
                            node.http_handler = value.to_owned();
                        }
                        e.changed();
                        cx.notify();
                    },
                ),
            );
        }
        if let Kind::HttpAction(HttpAction::Respond(format)) | Kind::HttpResponse(format) =
            node.kind
        {
            content.group("HTTP Response").row(
                "Status code",
                self.field(
                    Field::Status,
                    node.http_status.unwrap_or(200).to_string(),
                    cx,
                ),
            );
            let formats = [ResponseFormat::Json, ResponseFormat::Text]
                .map(|f| (f.mime().to_owned(), f))
                .to_vec();
            content.group("HTTP Response").row(
                "Response format",
                self.select_option(
                    ("format", id.0),
                    format.mime(),
                    formats,
                    cx,
                    move |editor, next, _, cx| {
                        if let Some(node) = editor.session.graph.nodes.get_mut(&id) {
                            node.kind = match node.kind {
                                Kind::HttpResponse(_) => Kind::HttpResponse(next),
                                _ => Kind::HttpAction(HttpAction::Respond(next)),
                            };
                        }
                        editor.changed();
                        cx.notify();
                    },
                ),
            );
            if format == ResponseFormat::Json {
                content.group("HTTP Response").row(
                    "Body is encoded JSON",
                    checkbox("raw-json", node.http_raw_json).on_click(cx.listener(
                        move |editor, _, _, cx| {
                            if let Some(node) = editor.session.graph.nodes.get_mut(&id) {
                                node.http_raw_json = !node.http_raw_json;
                            }
                            editor.changed();
                            cx.notify();
                        },
                    )),
                );
            }
        }
        if matches!(
            node.kind,
            Kind::HttpJsonObject
                | Kind::HttpJsonRead
                | Kind::HttpAction(HttpAction::MakeJson | HttpAction::ReadJson)
        ) {
            self.sync_json_field_inputs(&node.json_fields);
            let fields = content.group("JSON Fields");
            for (index, field) in node.json_fields.iter().enumerate() {
                let input = self.field(
                    Field::JsonName(Some(field.name.clone())),
                    field.name.clone(),
                    cx,
                );
                let options = JsonFieldType::ALL
                    .into_iter()
                    .map(|k| (k.label().to_owned(), k))
                    .collect();
                let types = self.select_option(
                    ("json-type", index),
                    field.kind.label(),
                    options,
                    cx,
                    move |editor, kind, _, cx| {
                        if let Some(node) = editor.session.graph.nodes.get(&id) {
                            let mut fields = node.json_fields.clone();
                            if let Some(field) = fields.get_mut(index) {
                                field.kind = kind;
                            }
                            editor.session.graph.apply_json_fields(
                                id,
                                JsonFieldEdit {
                                    fields,
                                    removed: None,
                                },
                            );
                            editor.changed();
                            cx.notify();
                        }
                    },
                );
                let row = div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(div().min_w_0().flex_1().child(input))
                    .child(action(("remove-field", index), "×").on_click(cx.listener(
                        move |editor, _, _, cx| {
                            if let Some(node) = editor.session.graph.nodes.get(&id) {
                                let mut fields = node.json_fields.clone();
                                fields.remove(index);
                                editor.session.graph.apply_json_fields(
                                    id,
                                    JsonFieldEdit {
                                        fields,
                                        removed: Some(index),
                                    },
                                );
                                if let Some(node) = editor.session.graph.nodes.get(&id) {
                                    let fields = node.json_fields.clone();
                                    editor.sync_json_field_inputs(&fields);
                                }
                                editor.changed();
                                cx.notify();
                            }
                        },
                    )));
                fields.row(format!("Field {}", index + 1), row);
                fields.row("Type", types);
            }
            fields.control(
                "Add field",
                action("add-json-field", "+ Add field").on_click(cx.listener(
                    move |editor, _, _, cx| {
                        if let Some(node) = editor.session.graph.nodes.get(&id) {
                            let mut fields = node.json_fields.clone();
                            let mut suffix = fields.len() + 1;
                            while fields
                                .iter()
                                .any(|field| field.name == format!("field_{suffix}"))
                            {
                                suffix += 1;
                            }
                            fields.push(JsonField {
                                name: format!("field_{suffix}"),
                                kind: JsonFieldType::Text,
                            });
                            editor.session.graph.apply_json_fields(
                                id,
                                JsonFieldEdit {
                                    fields,
                                    removed: None,
                                },
                            );
                            editor.changed();
                            cx.notify();
                        }
                    },
                )),
            );
        }
        if let Kind::Operator(current) = node.kind {
            let options = crate::graph::Operator::ALL
                .iter()
                .filter_map(|kind| match kind {
                    Kind::Operator(op) if op.is_unary() == current.is_unary() => {
                        Some((op.label().to_owned(), *op))
                    }
                    _ => None,
                })
                .collect();
            content.group("Properties").row(
                "Operation",
                self.select_option(
                    ("operator", id.0),
                    current.label(),
                    options,
                    cx,
                    move |editor, op, _, cx| {
                        match editor.session.graph.set_operator(id, op) {
                            Ok(()) => editor.changed(),
                            Err(error) => editor.set_status(error.to_string()),
                        }
                        cx.notify();
                    },
                ),
            );
        }
        if let Some(function) = &node.function {
            let inferred = self.graph_pin_types();
            let out = crate::graph::Pin { node: id, slot: usize::from(node.kind == Kind::RustCallExec) };
            let returns = super::pin_display::PinViews::new(self, &inferred).get(out, true).and_then(|view| view.data_type().map(str::to_owned))
                .unwrap_or_else(|| function.returns.clone());
            content.group("Function").value("Return type", returns);
            for (index, argument) in function.parameters.iter().enumerate() {
                let pin = crate::graph::Pin { node: id, slot: node.kind.inputs().len() + index };
                let ty = super::pin_display::PinViews::new(self, &inferred).get(pin, false).map(|view| view.type_text().to_owned())
                    .unwrap_or_else(|| argument.rust_type.clone());
                if argument.name == "self" {
                    content.group("Receiver").value("Target", ty);
                    continue;
                }
                content.group("Arguments").argument_row(
                    format!("{} ({ty})", argument.name),
                    self.argument_control(pin, cx),
                );
            }
        }
        let adapter = node.adapter();
        if let Some(action) = &adapter {
            let group = content.group("Conversion");
            group.value("Types", format!("{} → {}", action.source, action.target));
            group.value("Behavior", action.note());
        }
        if let Some(mode) = node.call_evaluation() {
            let group = content.group("Evaluation");
            group.value("When", mode.badge());
            group.value("Effects", "May have side effects");
            group.value("Behavior", mode.explanation());
        }
        if let Some(label) = node.call_switch_label() {
            content.group("Function").row(
                "Call mode",
                action("switch-call-mode", label).on_click(cx.listener(move |editor, _, _, cx| {
                    match editor.session.graph.switch_call_mode(id) {
                        Ok(()) => {
                            editor.panel.fields.clear();
                            editor.changed();
                        }
                        Err(error) => editor.set_status(error.to_string()),
                    }
                    cx.notify();
                })),
            );
        }
        if node.kind == Kind::Start || !node.return_type.is_empty() {
            let output = self.field(Field::ReturnType, node.return_type.clone(), cx);
            content.group("Outputs").row(
                "Return type",
                self.type_choices(output, Some("No return value"), cx),
            );
        }
        if node.kind == Kind::Start {
            let group = content.group("User Event");
            if let Some(settings) = self.session.graph.user_event.as_ref() {
                group.row(
                    "Definition",
                    action("remove-user-event", "Remove user event").on_click(cx.listener(
                        |editor, _, _, cx| {
                            editor.session.graph.user_event = None;
                            editor.panel.fields.clear();
                            editor.changed();
                            cx.notify();
                        },
                    )),
                );
                group.row(
                    "Re-entry",
                    action(("event-reentry", id.0), settings.reentry.label()).on_click(
                        cx.listener(|editor, _, _, cx| {
                            if let Some(event) = editor.session.graph.user_event.as_mut() {
                                event.reentry = event.reentry.next();
                            }
                            editor.changed();
                            cx.notify();
                        }),
                    ),
                );
                group.row(
                    "Dispatch limit",
                    self.field(Field::EventLimit, settings.dispatch_limit.to_string(), cx),
                );
                group.value(
                    "Execution",
                    "Calls run synchronously in Exec order. Reentrant calls follow the selected policy.",
                );
            } else {
                group.row(
                    "Definition",
                    action("make-user-event", "Make user event").on_click(cx.listener(
                        |editor, _, _, cx| {
                            let valid = editor.session.document.as_ref().and_then(|document| {
                                document
                                    .functions
                                    .items
                                    .get(editor.session.function)
                                    .map(|function| {
                                        Document::validate_user_event(function, &document.source)
                                    })
                            });
                            match valid {
                                Some(Ok(())) => {
                                    editor.session.graph.user_event = Some(UserEvent::default());
                                    editor.changed();
                                }
                                Some(Err(error)) => editor.set_status(format!(
                                    "Cannot mark this function as an event · {error:#}"
                                )),
                                None => editor.set_status(
                                    "Open a Rust function before marking it as an event".into(),
                                ),
                            }
                            cx.notify();
                        },
                    )),
                );
                group.value(
                    "Parameters",
                    "Use the function's typed parameters. Events must be safe, synchronous, return (), and use owned or 'static shared inputs.",
                );
            }
        }
        if let Some(label) = match node.kind {
            Kind::Loop(LoopKind::For, _) => Some("Iterable if unwired"),
            Kind::RustAction(RustAction::Return(_)) => Some("Value if unwired"),
            Kind::RustAction(RustAction::Break(_))
                if break_display.as_ref().is_some_and(|exit| exit.supports_value) => Some("Value if unwired"),
            _ => None,
        } {
            content.group("Flow Control").argument_row(
                label,
                self.argument_control(crate::graph::Pin { node: id, slot: 1 }, cx),
            );
        }
        if node.kind == Kind::BreakStruct {
            let group = content.group("Field access");
            for (slot, field) in node.struct_fields.iter().enumerate() {
                let wired = self.session
                    .graph
                    .links
                    .iter()
                    .any(|l| l.from.node == id && l.from.slot == slot);
                let status = if self.session.moved_fields.contains(&(id, field.name.clone())) {
                    "Moved · E0382"
                } else if field.borrow {
                    "Shared borrow"
                } else if crate::project::type_resolution::is_copy(&field.rust_type) {
                    "Copy"
                } else if wired {
                    "Connected · may move"
                } else {
                    "Unused · available here"
                };
                group.value(&field.name, status);
            }
            group.value(
                "Ownership",
                "Only connected fields are read. Check Rust diagnostics for moves on other paths.",
            );
        }
        if let Kind::Sequence(count) = node.kind {
            let group = content.group("Sequence");
            group.value("Order","Connected steps run from top to bottom. A return or jump skips the remaining steps.");
            for (name, caption, next) in [
                ("add-step", "+ Add output", count.saturating_add(1)),
                ("remove-step", "Remove last", count.saturating_sub(1)),
            ] {
                if (1..=32).contains(&next) {
                    group.row(
                        if next > count { "Extend" } else { "Shrink" },
                        action(name, caption).on_click(cx.listener(move |editor, _, _, cx| {
                            if editor.selected != Some(id) {
                                return;
                            }
                            match editor.session.graph.resize_sequence(id, next) {
                                Ok(()) => editor.record_change("Resize Sequence", Vec::new()),
                                Err(error) => editor.set_status(error.to_string()),
                            }
                            cx.notify();
                        })),
                    );
                }
            }
        }
        if let Some(hint) = node.collection_help() {
            let group = content.group("Collection / Variant");
            group.value("Behavior", hint);
            for slot in node.kind.inputs().len()..node.pin_count(false) {
                if let Some((name, _)) = node.pin(slot, false) {
                    group.argument_row(
                        name,
                        self.argument_control(crate::graph::Pin { node: id, slot }, cx),
                    );
                }
            }
        }
        if node.kind == Kind::Operator(crate::graph::Operator::Try) {
            content.group("Flow Control").value(
                "Propagation",
                "Returns early for None or Err. The enclosing function must support ?.",
            );
        }
        if node.kind == Kind::Select {
            let group = content.group("Select");
            group.value("Evaluation","Only the selected alternative runs. Connected pins override these defaults.");
            for (slot, label) in ["Condition", "True", "False"].into_iter().enumerate() {
                group.argument_row(
                    label,
                    self.argument_control(crate::graph::Pin { node: id, slot }, cx),
                );
            }
        }
        if matches!(node.kind, Kind::RustMatch(_)) {
            self.match_properties(&mut content, id, &node, cx);
        }
        if matches!(node.kind, Kind::Loop(_, _)) {
            content.group("Properties").row(
                "Loop label",
                self.field(Field::LoopLabel, node.loop_label.clone(), cx),
            );
        }
        self.extension_fields(id, &mut content, cx);
        let inferred = self.graph_pin_types();
        let views = super::pin_display::PinViews::new(self, &inferred);
        for (out, title) in [(false, "Input Pins"), (true, "Output Pins")] {
            for slot in 0..node.pin_count(out) {
                if break_display.as_ref().is_some_and(|exit| !exit.shows_pin(out, slot)) {
                    continue;
                }
                let pin = crate::graph::Pin { node: id, slot };
                let Some(view) = views.get(pin, out) else { continue };
                let ty = if let Some(action) = &adapter {
                    if out { action.target.clone() } else {
                        node.input_type(slot).unwrap_or(&action.source).to_owned()
                    }
                } else if view.type_text() == "?" {
                    "? · Type undetermined".into()
                } else if inferred.label(pin, out).is_some() {
                    format!("{} · inferred", view.type_text())
                } else {
                    view.type_text().to_owned()
                };
                let name = if slot == 1 && !out
                    && break_display.as_ref().is_some_and(|exit| !exit.supports_value)
                {
                    "Saved value"
                } else {
                    view.name
                };
                content.group(title).value(name, ty);
            }
        }
        content
    }
}
