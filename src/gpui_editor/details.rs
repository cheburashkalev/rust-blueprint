use super::inspector::{Properties, action, checkbox};
use super::{
    Editor,
    input::{Change, TextInput},
};
use crate::graph::{
    HttpAction, HttpMethod, JsonField, JsonFieldEdit, JsonFieldType, Kind, NodeId, ResponseFormat,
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
    pub(super) fields: Vec<(Field, Entity<TextInput>, Subscription)>,
    pub(super) extension_fields: Vec<(
        super::extensions::ExtensionKey,
        Entity<TextInput>,
        Subscription,
    )>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Value,
    Status,
    JsonName(usize),
    ReturnType,
    Argument(usize),
    LoopLabel,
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
        if let Some((_, input, _)) = self.panel.fields.iter().find(|(key, _, _)| *key == field) {
            return input.clone();
        }
        let input = cx.new(|cx| TextInput::property(value, cx));
        let subscription = cx.subscribe(&input, move |editor, input, _: &Change, cx| {
            let value = input.read(cx).value().to_owned();
            let Some(id) = editor.selected else { return };
            match field {
                Field::JsonName(index) => {
                    let Some(node) = editor.graph.nodes.get(&id) else {
                        return;
                    };
                    let mut fields = node.json_fields.clone();
                    if let Some(field) = fields.get_mut(index) {
                        field.name = value;
                    }
                    editor.graph.apply_json_fields(
                        id,
                        JsonFieldEdit {
                            fields,
                            removed: None,
                        },
                    );
                }
                _ => {
                    let Some(node) = editor.graph.nodes.get_mut(&id) else {
                        return;
                    };
                    match field {
                        Field::Value => node.value = value,
                        Field::Status => match value.parse::<u16>() {
                            Ok(status @ 100..=599) => node.http_status = Some(status),
                            _ => {
                                editor.set_status("HTTP status must be between 100 and 599".into());
                                cx.notify();
                                return;
                            }
                        },
                        Field::Argument(index) => {
                            if let Some(argument) = node
                                .function
                                .as_mut()
                                .and_then(|function| function.parameters.get_mut(index))
                            {
                                argument.value = value;
                            }
                        }
                        Field::ReturnType => node.return_type = value,
                        Field::LoopLabel => node.loop_label = value,
                        Field::JsonName(_) => unreachable!(),
                    }
                }
            }
            editor.changed();
            cx.notify();
        });
        self.panel.fields.push((field, input.clone(), subscription));
        input
    }

    pub(super) fn details(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_rename_field(cx);
        let sheet = self.detail_properties(cx);
        self.inspector(sheet, cx)
    }

    fn detail_properties(&mut self, cx: &mut Context<Self>) -> Properties {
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
        if self.document.is_some()
            && self
                .selected
                .and_then(|id| self.graph.nodes.get(&id))
                .is_none_or(|node| node.kind.is_signature_node())
        {
            return self.signature(cx);
        }
        let Some((id, node)) = self
            .selected
            .and_then(|id| self.graph.nodes.get(&id).cloned().map(|node| (id, node)))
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
        content.group("Node").value("Name", node.display_name());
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
        let value_label = match node.kind {
            Kind::JsonOp(op) if op.has_field_name() => "Field name (when unconnected)",
            Kind::HttpAction(HttpAction::AddRoute(_)) | Kind::HttpRoute(_) => "Path",
            Kind::HttpAction(HttpAction::Serve) | Kind::HttpBind => "Listen address",
            Kind::Literal | Kind::Integer | Kind::Text | Kind::Boolean => "Value",
            _ => "Rust / value",
        };
        if matches!(node.kind, Kind::JsonOp(op) if op.has_field_name())
            || !node.value.is_empty()
            || matches!(
                node.kind,
                Kind::Literal
                    | Kind::Integer
                    | Kind::Text
                    | Kind::Boolean
                    | Kind::RustExpr
                    | Kind::RustBlock
                    | Kind::RustStatement
                    | Kind::HttpAction(HttpAction::AddRoute(_) | HttpAction::Serve)
            )
        {
            content.group("Properties").row(
                value_label,
                self.field(Field::Value, node.value.clone(), cx),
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
                        if let Some(node) = editor.graph.nodes.get_mut(&id) {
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
            let mut handlers = self.handlers.clone();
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
                        if let Some(node) = e.graph.nodes.get_mut(&id) {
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
                        if let Some(node) = editor.graph.nodes.get_mut(&id) {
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
                            if let Some(node) = editor.graph.nodes.get_mut(&id) {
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
            let fields = content.group("JSON Fields");
            for (index, field) in node.json_fields.iter().enumerate() {
                let input = self.field(Field::JsonName(index), field.name.clone(), cx);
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
                        if let Some(node) = editor.graph.nodes.get(&id) {
                            let mut fields = node.json_fields.clone();
                            if let Some(field) = fields.get_mut(index) {
                                field.kind = kind;
                            }
                            editor.graph.apply_json_fields(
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
                            if let Some(node) = editor.graph.nodes.get(&id) {
                                let mut fields = node.json_fields.clone();
                                fields.remove(index);
                                editor.graph.apply_json_fields(
                                    id,
                                    JsonFieldEdit {
                                        fields,
                                        removed: Some(index),
                                    },
                                );
                                editor.panel.fields.clear();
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
                        if let Some(node) = editor.graph.nodes.get(&id) {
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
                            editor.graph.apply_json_fields(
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
                        match editor.graph.set_operator(id, op) {
                            Ok(()) => editor.changed(),
                            Err(error) => editor.set_status(error.to_string()),
                        }
                        cx.notify();
                    },
                ),
            );
        }
        if let Some(function) = &node.function {
            content
                .group("Function")
                .value("Return type", function.returns.clone());
            for (index, argument) in function.parameters.iter().enumerate() {
                content.group("Arguments").row(
                    format!("{} ({})", argument.name, argument.rust_type),
                    self.field(Field::Argument(index), argument.value.clone(), cx),
                );
            }
        }
        if node.other_call_mode().is_some() {
            content.group("Function").row(
                "Call mode",
                action("switch-call-mode", "Switch mode").on_click(cx.listener(
                    move |editor, _, _, cx| {
                        match editor.graph.switch_call_mode(id) {
                            Ok(()) => {
                                editor.panel.fields.clear();
                                editor.changed();
                            }
                            Err(error) => editor.set_status(error.to_string()),
                        }
                        cx.notify();
                    },
                )),
            );
        }
        if node.kind == Kind::Start || !node.return_type.is_empty() {
            let output = self.field(Field::ReturnType, node.return_type.clone(), cx);
            content.group("Outputs").row(
                "Return type",
                self.type_choices(output, Some("No return value"), cx),
            );
        }
        if matches!(node.kind, Kind::Loop(_, _) | Kind::RustLoop) {
            content.group("Properties").row(
                "Loop label",
                self.field(Field::LoopLabel, node.loop_label.clone(), cx),
            );
        }
        self.extension_fields(id, &mut content, cx);
        for (out, title) in [(false, "Input Pins"), (true, "Output Pins")] {
            for slot in 0..node.pin_count(out) {
                if let Some((name, signal)) = node.pin(slot, out) {
                    content.group(title).value(name, format!("{signal:?}"));
                }
            }
        }
        content
    }
}
