use anyhow::{Context, Result};
use eframe::egui;

use super::{Editor, Pane, symbols::SymbolEdit};
use crate::{
    app::panel_ui,
    project::custom_types::{TypeKind, TypeSettings},
};

mod details;
#[cfg(test)]
mod tests;

pub(super) struct NewType {
    kind: TypeKind,
    scope: Vec<String>,
    settings: TypeSettings,
    error: String,
}

pub(super) struct TypeDraft {
    pub original: TypeSettings,
    pub edited: TypeSettings,
}

impl TypeDraft {
    pub fn dirty(&self) -> bool {
        self.original != self.edited
    }
}

pub(super) enum TypeAction {
    Create(TypeKind),
    Select(String),
    AddMethod(String),
    Rename(String),
    Delete(String),
}

impl Editor {
    fn custom_type_choices(&self, scope: &[String]) -> Vec<String> {
        let mut choices: std::collections::BTreeSet<_> =
            self.variable_type_names().into_iter().collect();
        if let Some(file) = self
            .rust_files
            .active
            .and_then(|active| self.rust_files.files.get(active))
        {
            for definition in &file.functions.types {
                let name = definition
                    .name
                    .rsplit("::")
                    .next()
                    .unwrap_or(&definition.name);
                choices.remove(name);
            }
            choices.extend(
                file.functions
                    .types
                    .iter()
                    .map(|definition| definition.path_from(scope)),
            );
        }
        choices.into_iter().collect()
    }

    pub(super) fn begin_custom_type(&mut self, kind: TypeKind) {
        let scope = self
            .rust_files
            .current_function()
            .map_or(&[][..], |function| function.module_path())
            .to_vec();
        self.rust_files.new_type = Some(NewType {
            kind,
            scope,
            settings: TypeSettings::new(kind),
            error: String::new(),
        });
    }

    pub(in crate::app) fn clear_type_selection(&mut self) {
        self.rust_files.selected_type = None;
    }

    pub(super) fn custom_types_list(&self, ui: &mut egui::Ui, query: &str) -> Option<TypeAction> {
        let file = self.rust_files.files.get(self.rust_files.active?)?;
        let definitions: Vec<_> = file
            .functions
            .types
            .iter()
            .filter(|definition| panel_ui::matches(query, &definition.name))
            .collect();
        if !query.is_empty() && definitions.is_empty() {
            return None;
        }
        let mut action = None;
        let (created, _) = panel_ui::section(
            ui,
            "custom-types",
            "TYPES",
            true,
            |ui| {
                ui.menu_button("+", |ui| {
                    for kind in [TypeKind::Structure, TypeKind::Enum, TypeKind::Alias] {
                        if ui.button(kind.label()).clicked() {
                            ui.close();
                            return Some(kind);
                        }
                    }
                    None
                })
                .inner
                .flatten()
            },
            |ui| {
                for definition in definitions {
                    let dirty = file
                        .type_drafts
                        .get(&definition.name)
                        .is_some_and(TypeDraft::dirty);
                    let label = format!("{}{}", definition.name, if dirty { " *" } else { "" });
                    let badge = match definition.kind() {
                        TypeKind::Structure => "struct",
                        TypeKind::Enum => "enum",
                        TypeKind::Alias => "type",
                    };
                    let response = ui.add(
                        egui::Button::selectable(
                            self.rust_files.selected_type.as_ref() == Some(&definition.name),
                            (label, egui::Atom::grow()),
                        )
                        .right_text(egui::RichText::new(badge).monospace().small())
                        .min_size(egui::vec2(ui.available_width(), 22.0))
                        .truncate(),
                    );
                    if response.clicked() {
                        action = Some(TypeAction::Select(definition.name.clone()));
                    }
                    response.context_menu(|ui| {
                        if ui.button("Rename…").clicked() {
                            action = Some(TypeAction::Rename(definition.name.clone()));
                            ui.close();
                        }
                        if matches!(definition.kind(), TypeKind::Structure | TypeKind::Enum)
                            && ui.button("Add function...").clicked()
                        {
                            action = Some(TypeAction::AddMethod(definition.name.clone()));
                            ui.close();
                        }
                        if ui.button("Delete declaration").clicked() {
                            action = Some(TypeAction::Delete(definition.name.clone()));
                            ui.close();
                        }
                    });
                }
            },
        );
        created.map(TypeAction::Create).or(action)
    }

    pub(super) fn apply_type_action(&mut self, action: TypeAction) {
        match action {
            TypeAction::Rename(path) => self.rename_type(path),
            TypeAction::AddMethod(owner) => {
                let mut form =
                    super::symbols::SymbolForm::new(super::symbols::CreateKind::Function);
                form.owner = Some(owner);
                self.rust_files.symbol_form = Some(form);
            }
            TypeAction::Create(kind) => self.begin_custom_type(kind),
            TypeAction::Select(path) => {
                self.rust_files.selected_type = Some(path);
                self.canvas.select_only(None);
                self.details_filter.clear();
                self.workspace.open(Pane::Inspector);
            }
            TypeAction::Delete(path) => {
                let result = self.edit_symbol(SymbolEdit::DeleteType(&path));
                if result.is_ok() {
                    self.rust_files.selected_type = None;
                }
                self.report(result);
            }
        }
    }

    fn create_custom_type(&mut self, form: &NewType) -> Result<()> {
        self.rust_files.active.context("Open a Rust file first")?;
        self.edit_symbol(SymbolEdit::CreateType(&form.scope, &form.settings))?;
        let path = form
            .scope
            .iter()
            .map(String::as_str)
            .chain([form.settings.name.trim()])
            .collect::<Vec<_>>()
            .join("::");
        self.apply_type_action(TypeAction::Select(path));
        Ok(())
    }
}
