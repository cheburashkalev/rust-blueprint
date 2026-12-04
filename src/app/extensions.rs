use eframe::egui;

use super::{
    Editor,
    panel_ui::{self, PropertyFilter},
};
use crate::{
    extension::Field,
    graph::{JsonField, JsonFieldEdit, JsonFieldType, Kind, Node, NodeId},
    plugins::Plugins,
    rust_nodes::RustFunction,
};

impl Editor {
    pub(super) fn create_node(
        &mut self,
        kind: Kind,
        position: [f32; 2],
        function: Option<RustFunction>,
    ) -> anyhow::Result<NodeId> {
        let default = self
            .plugins
            .node_descriptions()
            .map(|(_, description)| description)
            .find(|description| description.kind == kind)
            .map(|description| description.default_value.clone());
        let id = self.graph.add(kind, position)?;
        if let Some(node) = self.graph.nodes.get_mut(&id) {
            node.function = function;
            if let Some(default) = default {
                node.value = default;
            }
        }
        Ok(id)
    }

    pub(super) fn plugin_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Plugins", |ui| self.plugin_controls(ui));
    }

    pub(super) fn plugin_controls(&mut self, ui: &mut egui::Ui) {
        if self.plugins.items.is_empty() {
            ui.label("No plugins installed");
        }
        let mut changed = false;
        for plugin in &mut self.plugins.items {
            changed |= ui
                .checkbox(&mut plugin.enabled, &plugin.description.name)
                .changed();
        }
        if changed {
            self.plugins.invalidate();
            self.node_menu = None;
        }
        if ui.button("Reload plugins").clicked() {
            self.plugins = Plugins::load();
            self.node_menu = None;
            ui.close();
        }
    }
}

pub(super) fn fields(
    ui: &mut egui::Ui,
    node: &mut Node,
    plugins: &Plugins,
    filter: &PropertyFilter<'_>,
) -> Option<JsonFieldEdit> {
    let description = plugins
        .node_descriptions()
        .map(|(_, description)| description)
        .find(|description| {
            description.kind == node.kind
                || description.fields.iter().any(|field| match field {
                    Field::Choice { options, .. } => {
                        options.iter().any(|(_, kind)| *kind == node.kind)
                    }
                    Field::Text { .. }
                    | Field::Number { .. }
                    | Field::Help(_)
                    | Field::JsonFields => false,
                })
        });
    let Some(description) = description else {
        ui.label("Install and enable the plugin to edit this node.");
        return None;
    };
    let mut changes = None;
    for field in &description.fields {
        match field {
            Field::Choice { label, options } => {
                filter.row(ui, label, |ui| {
                    let selected = options
                        .iter()
                        .find(|(_, kind)| *kind == node.kind)
                        .map_or("", |(label, _)| label.as_str());
                    egui::ComboBox::from_id_salt(label)
                        .width(ui.available_width())
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            for (label, kind) in options {
                                ui.selectable_value(&mut node.kind, *kind, label);
                            }
                        });
                });
            }
            Field::Text { label, multiline } => {
                filter.row(ui, label, |ui| {
                    let editor = if *multiline {
                        egui::TextEdit::multiline(&mut node.value).desired_rows(4)
                    } else {
                        egui::TextEdit::singleline(&mut node.value)
                    };
                    ui.add(editor.desired_width(f32::INFINITY));
                });
            }
            Field::Number {
                label,
                min,
                max,
                initial,
            } => {
                let mut value = node.http_status.unwrap_or(*initial);
                filter.row(ui, label, |ui| {
                    if ui
                        .add(egui::DragValue::new(&mut value).range(*min..=*max))
                        .changed()
                    {
                        node.http_status = Some(value);
                    }
                });
            }
            Field::JsonFields => {
                let all = filter.allows("JSON fields");
                if all
                    || node
                        .json_fields
                        .iter()
                        .any(|field| filter.allows(&field.name))
                {
                    changes = json_fields(ui, &node.json_fields, filter, all);
                }
            }
            Field::Help(text) => {
                filter.row(ui, "Description", |ui| {
                    ui.label(text);
                });
            }
        }
    }
    changes
}

pub(super) fn json_fields(
    ui: &mut egui::Ui,
    previous: &[JsonField],
    filter: &PropertyFilter<'_>,
    all: bool,
) -> Option<JsonFieldEdit> {
    let mut fields = previous.to_vec();
    let mut removed = None;
    for (index, field) in fields.iter_mut().enumerate() {
        if !all && !filter.allows(&field.name) {
            continue;
        }
        ui.push_id(index, |ui| {
            panel_ui::property_split(
                ui,
                |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut field.name)
                            .hint_text("Key")
                            .desired_width(f32::INFINITY),
                    );
                },
                |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text("Remove JSON field")
                            .clicked()
                        {
                            removed = Some(index);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            egui::ComboBox::from_id_salt("field-type")
                                .width(ui.available_width())
                                .selected_text(field.kind.label())
                                .show_ui(ui, |ui| {
                                    for kind in JsonFieldType::ALL {
                                        ui.selectable_value(&mut field.kind, kind, kind.label());
                                    }
                                });
                        });
                    });
                },
            );
        });
    }
    if let Some(index) = removed {
        fields.remove(index);
    }
    if ui.button("Add field").clicked() {
        let mut index = fields.len() + 1;
        while fields
            .iter()
            .any(|field| field.name == format!("field_{index}"))
        {
            index += 1;
        }
        fields.push(JsonField {
            name: format!("field_{index}"),
            kind: JsonFieldType::Text,
        });
    }
    (fields != previous).then_some(JsonFieldEdit { fields, removed })
}
