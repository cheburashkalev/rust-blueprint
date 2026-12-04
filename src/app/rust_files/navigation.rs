use eframe::egui;

use super::{
    Editor, Pane,
    drag::Symbol,
    symbol_ui::RemoveSymbol,
    symbols::{CreateKind, SymbolForm},
};
use crate::{app::panel_ui, graph::Kind};

impl Editor {
    pub(in crate::app) fn rust_file_tabs(&mut self, ui: &mut egui::Ui) {
        let mut activate = None;
        let mut close = None;
        egui::ScrollArea::horizontal()
            .id_salt("rust-document-tabs")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (index, file) in self.rust_files.files.iter().enumerate() {
                        let selected = self.rust_files.active == Some(index);
                        let suffix = if self.rust_file_dirty(index) {
                            " *"
                        } else {
                            ""
                        };
                        ui.push_id(&file.identity, |ui| {
                            egui::Frame::new()
                                .fill(if selected {
                                    egui::Color32::from_gray(56)
                                } else {
                                    egui::Color32::from_gray(39)
                                })
                                .inner_margin(egui::Margin::symmetric(5, 2))
                                .corner_radius(3)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        if ui
                                            .selectable_label(
                                                selected,
                                                format!("{}{suffix}", file.name()),
                                            )
                                            .on_hover_text(file.path.display().to_string())
                                            .clicked()
                                        {
                                            activate = Some(index);
                                        }
                                        if ui
                                            .small_button("×")
                                            .on_hover_text(format!("Close {}", file.name()))
                                            .clicked()
                                        {
                                            close = Some(index);
                                        }
                                    });
                                });
                        });
                    }
                    if ui
                        .small_button("+")
                        .on_hover_text("Open Rust files")
                        .clicked()
                    {
                        activate = Some(self.rust_files.files.len());
                    }
                });
            });
        let result = if let Some(index) = close {
            self.close_rust_file(index)
        } else if let Some(index) = activate {
            if index == self.rust_files.files.len() {
                self.pick_rust_files();
                Ok(())
            } else {
                self.focus_rust_file(index)
            }
        } else {
            Ok(())
        };
        self.report(result);
    }

    pub(in crate::app) fn my_blueprint(&mut self, ui: &mut egui::Ui) {
        panel_ui::panel(ui, |ui| self.blueprint_contents(ui));
    }

    fn blueprint_contents(&mut self, ui: &mut egui::Ui) {
        panel_ui::toolbar(ui, |ui| {
            if self.rust_files.has_file() {
                self.create_symbol_menu(ui);
            } else if ui.button("Open file…").clicked() {
                self.open_quick_open(ui.ctx(), false);
            }
            panel_ui::search(ui, &mut self.rust_files.filter, "Search");
        });
        let filter = self.rust_files.filter.trim().to_lowercase();
        let mut create = None;
        let mut selected = None;
        let mut selected_local = None;
        let mut result_node = None;
        let mut removed = None;
        let mut rename = None;
        let mut type_action = None;

        let active = self.rust_files.active;
        let file = active.map(|index| &self.rust_files.files[index]);
        let scope = file.map(|file| &file.identity);
        let scroll = egui::ScrollArea::vertical()
            .id_salt(("my-blueprint", scope))
            .scroll_source(egui::scroll_area::ScrollSource {
                drag: false,
                ..egui::scroll_area::ScrollSource::ALL
            })
            .auto_shrink([false, true]);
        scroll.show(ui, |ui| {
            let (Some(active), Some(file)) = (active, file) else {
                return;
            };
            let mut groups = std::collections::BTreeMap::<&str, Vec<_>>::new();
            for owner in file.functions.method_targets.keys().filter(|owner| panel_ui::matches(&filter, owner)) {
                groups.entry(owner).or_default();
            }
            let mut free = Vec::new();
            for (index,function) in file.functions.items.iter().enumerate().filter(|(_, f)| panel_ui::matches(&filter, &f.name)) {
                if let Some(owner) = function.owner.as_deref() {
                    groups.entry(owner).or_default().push((index,function));
                } else { free.push((index,function)); }
            }
            if filter.is_empty() || !free.is_empty() || !groups.is_empty() {
                let (add, _) = panel_ui::section(
                    ui,
                    "functions",
                    "FUNCTIONS",
                    true,
                    |ui| ui.small_button("+").on_hover_text("Add function").clicked(),
                    |ui| {
                        let mut row = |ui: &mut egui::Ui, index: usize, function: &crate::project::reverse::Function| {
                            let body_dirty = if file.selected == Some(index) {
                                self.active_rust_edit(active).is_some()
                            } else {
                                file.views.get(&index).is_some_and(|view| {
                                    super::source_changed(&view.graph, &view.baseline)
                                })
                            };
                            let dirty = body_dirty
                                || file.settings.get(&index).is_some_and(|draft| draft.dirty());
                            let response = ui
                                .push_id(index, |ui| {
                                    let icon = if function.has_body() { "f" } else { "f;" };
                                    let (owner, name) = function
                                        .name
                                        .rsplit_once("::")
                                        .unwrap_or(("", &function.name));
                                    let font = egui::TextStyle::Body.resolve(ui.style());
                                    let mut text = egui::text::LayoutJob::default();
                                    text.append(
                                        icon,
                                        0.0,
                                        egui::TextFormat::simple(
                                            font.clone(),
                                            ui.visuals().hyperlink_color,
                                        ),
                                    );
                                    text.append(
                                        name,
                                        6.0,
                                        egui::TextFormat::simple(
                                            font.clone(),
                                            ui.visuals().text_color(),
                                        ),
                                    );
                                    if dirty {
                                        text.append(
                                            " *",
                                            0.0,
                                            egui::TextFormat::simple(
                                                font.clone(),
                                                ui.visuals().text_color(),
                                            ),
                                        );
                                    }
                                    if !function.has_body() {
                                        text.append(
                                            "Signature",
                                            10.0,
                                            egui::TextFormat::simple(
                                                font.clone(),
                                                ui.visuals().weak_text_color(),
                                            ),
                                        );
                                    }
                                    if !owner.is_empty() && (!function.inherent() || function.owner.is_none()) {
                                        text.append(
                                            owner,
                                            10.0,
                                            egui::TextFormat::simple(
                                                font,
                                                ui.visuals().weak_text_color(),
                                            ),
                                        );
                                    }
                                    panel_ui::list_row_with_sense(
                                        ui,
                                        text,
                                        file.selected == Some(index),
                                        egui::Sense::click_and_drag(),
                                    )
                                })
                                .inner
                                .on_hover_text(format!(
                                    "{} · Drag to graph to call",
                                    function.name
                                ));
                            self.drag_symbol(&response, Symbol::Function(index), &function.name);
                            if response.clicked() {
                                selected = Some(index);
                            }
                            response.context_menu(|ui| {
                                if ui.button("Rename…").clicked() {
                                    rename = Some(index);
                                    ui.close();
                                }
                                if let Some(signature) =
                                    self.rust_files.local_call_for(function).filter(|call| call.has_result())
                                    && ui.button("Add function result").clicked()
                                {
                                    result_node = Some(signature.clone());
                                    ui.close();
                                }
                                if ui.button("Delete function").clicked() {
                                    removed = Some(RemoveSymbol::Function(index));
                                    ui.close();
                                }
                            });
                        };
                        for (index, function) in free { row(ui,index,function); }
                        if !groups.is_empty() {
                            ui.indent("function-type-categories", |ui| {
                                for (owner, methods) in groups {
                                    let (add, _) = panel_ui::section(
                                        ui,
                                        ("method-category", &file.identity, owner),
                                        owner,
                                        true,
                                        |ui| file.functions.method_targets.contains_key(owner)
                                            && ui.small_button("+").on_hover_text(format!("Add function to {owner}")).clicked(),
                                        |ui| {
                                            ui.indent(("methods", owner), |ui| {
                                                for (index, function) in methods {
                                                    row(ui, index, function);
                                                }
                                            });
                                        },
                                    );
                                    if add {
                                        type_action = Some(super::types::TypeAction::AddMethod(owner.to_string()));
                                    }
                                }
                            });
                        }
                    },
                );
                if add {
                    create = Some(CreateKind::Function);
                }
            }
            let symbols = self.list_variables_and_macros(ui, &filter);
            create = create.or(symbols.create);
            removed = removed.or(symbols.remove);
            selected_local = symbols.select;
            type_action = self.custom_types_list(ui, &filter).or(type_action.take());
        });
        if let Some(kind) = create {
            self.rust_files.symbol_form = Some(SymbolForm::new(kind));
        }
        if let Some(index) = rename {
            self.rename_function(index);
        } else if let Some(item) = removed {
            self.remove_symbol(item);
        } else if let Some(signature) = result_node {
            self.add_node(Kind::RustFunctionResult, Some(signature));
            self.workspace.open(Pane::Graph);
        } else if let Some(index) = selected {
            self.open_current_function(index);
        } else if let Some(id) = selected_local {
            self.canvas.select_only(Some(id));
            self.canvas.linking = None;
            self.node_menu = None;
            self.workspace.open(Pane::Inspector);
        }
        if let Some(action) = type_action {
            self.apply_type_action(action);
        }
        self.show_symbol_form(ui.ctx());
        self.show_new_custom_type(ui.ctx());
    }
}
