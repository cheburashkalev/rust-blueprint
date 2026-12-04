use std::collections::btree_map::Entry;

use eframe::egui;

use super::{Editor, TypeDraft};
use crate::{
    app::{
        panel_ui::{self, PropertyFilter},
        type_picker,
    },
    project::custom_types::{TypeBody, TypeField, TypeSettings},
};

impl Editor {
    pub(in crate::app) fn custom_type_details(
        &mut self,
        ui: &mut egui::Ui,
        filter: &PropertyFilter<'_>,
    ) -> bool {
        let Some(path) = self.rust_files.selected_type.clone() else {
            return false;
        };
        let scope = self
            .rust_files
            .active
            .and_then(|active| {
                self.rust_files.files[active]
                    .functions
                    .types
                    .iter()
                    .find(|definition| definition.name == path)
            })
            .map(|definition| definition.scope.clone())
            .unwrap_or_default();
        let choices = self.custom_type_choices(&scope);
        let Some(active) = self.rust_files.active else {
            return false;
        };
        let file = &mut self.rust_files.files[active];
        let Some(definition) = file
            .functions
            .types
            .iter()
            .find(|definition| definition.name == path)
        else {
            self.rust_files.selected_type = None;
            return false;
        };
        panel_ui::toolbar(ui, |ui| {
            ui.strong(&definition.name);
            ui.weak(definition.kind().label());
        });
        let draft = match file.type_drafts.entry(path.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => match definition.settings() {
                Ok(settings) => entry.insert(TypeDraft {
                    original: settings.clone(),
                    edited: settings,
                }),
                Err(error) => {
                    ui.label(format!("{error:#}"));
                    return true;
                }
            },
        };
        if !filter.searching()
            || filter.allows(&path)
            || filter.allows("Name")
            || filter.allows("Type")
            || filter.allows("Fields")
            || filter.allows("Variants")
            || filter.allows("Visibility")
        {
            panel_ui::property(ui, "Name", |ui| {
                ui.label(&draft.edited.name);
            });
            properties(ui, &mut draft.edited, &choices);
        } else {
            ui.weak("No matching properties");
        }
        if let Err(error) = definition.render(&draft.edited) {
            ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
        }
        if draft.dirty() {
            ui.weak("Unsaved changes · Ctrl+S to save");
        }
        true
    }

    pub(in crate::app::rust_files) fn show_new_custom_type(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.rust_files.new_type.take() else {
            return;
        };
        let choices = self.custom_type_choices(&form.scope);
        let mut open = true;
        let mut create = false;
        egui::Window::new(format!("New {}", form.kind.label()))
            .id(egui::Id::new("new-custom-type"))
            .default_width(420.0)
            .collapsible(false)
            .open(&mut open)
            .show(ctx, |ui| {
                panel_ui::property(ui, "Name", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut form.settings.name)
                            .desired_width(f32::INFINITY),
                    );
                });
                egui::ScrollArea::vertical()
                    .max_height(420.0)
                    .show(ui, |ui| properties(ui, &mut form.settings, &choices));
                if !form.error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &form.error);
                }
                create = ui.button("Create").clicked();
            });
        if create {
            match self.create_custom_type(&form) {
                Ok(()) => return,
                Err(error) => form.error = format!("{error:#}"),
            }
        }
        if open {
            self.rust_files.new_type = Some(form);
        }
    }
}

fn properties(ui: &mut egui::Ui, settings: &mut TypeSettings, choices: &[String]) {
    panel_ui::property(ui, "Visibility", |ui| {
        visibility(ui, &mut settings.visibility)
    });
    match &mut settings.body {
        TypeBody::Enum { variants } => {
            let mut remove = None;
            let (add, _) = panel_ui::section(
                ui,
                "enum-variants",
                "Variants",
                true,
                |ui| ui.small_button("+").on_hover_text("Add variant").clicked(),
                |ui| {
                    for (index, variant) in variants.iter_mut().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.horizontal(|ui| {
                                if ui
                                    .small_button("−")
                                    .on_hover_text("Remove variant")
                                    .clicked()
                                {
                                    remove = Some(index);
                                }
                                ui.text_edit_singleline(&mut variant.name);
                            })
                        });
                    }
                },
            );
            if let Some(index) = remove {
                variants.remove(index);
            }
            if add {
                let mut next = variants.len() + 1;
                while variants.iter().any(|v| v.name == format!("Variant{next}")) {
                    next += 1;
                }
                variants.push(crate::project::custom_types::EnumVariant::new(format!(
                    "Variant{next}"
                )));
            }
        }
        TypeBody::Alias { target } => {
            panel_ui::property(ui, "Aliased type", |ui| {
                type_picker::picker(ui, target, choices);
            });
        }
        TypeBody::Structure {
            fields,
            derive_default,
        } => {
            ui.checkbox(derive_default, "Derive Default")
                .on_hover_text("Allow initialization with Default::default()");
            let mut remove = None;
            let (add, _) = panel_ui::section(
                ui,
                "type-fields",
                "Fields",
                true,
                |ui| ui.small_button("+").on_hover_text("Add field").clicked(),
                |ui| {
                    for (index, field) in fields.iter_mut().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.horizontal(|ui| {
                                ui.strong(format!("Field {}", index + 1));
                                if ui.small_button("Remove").clicked() {
                                    remove = Some(index);
                                }
                            });
                            panel_ui::property(ui, "Name", |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut field.name)
                                        .desired_width(f32::INFINITY),
                                );
                            });
                            panel_ui::property(ui, "Type", |ui| {
                                type_picker::picker(ui, &mut field.rust_type, choices);
                            });
                            panel_ui::property(ui, "Visibility", |ui| {
                                visibility(ui, &mut field.visibility)
                            });
                            ui.separator();
                        });
                    }
                },
            );
            if let Some(index) = remove {
                fields.remove(index);
            }
            if add {
                let mut next = fields.len() + 1;
                while fields
                    .iter()
                    .any(|field| field.name == format!("field_{next}"))
                {
                    next += 1;
                }
                fields.push(TypeField::new(format!("field_{next}"), "i64".into()));
            }
        }
    }
}

fn visibility(ui: &mut egui::Ui, visibility: &mut String) {
    let normalized = visibility.replace(' ', "");
    let label = match normalized.as_str() {
        "" => "Private",
        "pub(crate)" => "Crate",
        "pub" => "Public",
        other => other,
    };
    egui::ComboBox::from_id_salt(ui.id().with("visibility"))
        .selected_text(label)
        .show_ui(ui, |ui| {
            for (value, label) in [("", "Private"), ("pub(crate)", "Crate"), ("pub", "Public")] {
                if ui.selectable_label(normalized == value, label).clicked() {
                    *visibility = value.into();
                }
            }
        });
}
