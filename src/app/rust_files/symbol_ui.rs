use eframe::egui;

use super::{
    Editor,
    drag::Symbol,
    symbols::{CreateKind, SymbolEdit, SymbolForm, local_name},
};
use crate::{
    app::panel_ui,
    graph::{LocalBinding, NodeId},
    project::reverse::MemberKind,
};

#[derive(Clone, Copy)]
pub(super) enum RemoveSymbol {
    Function(usize),
    Member(usize),
    Local(NodeId),
}

#[derive(Default)]
pub(super) struct SymbolActions {
    pub(super) create: Option<CreateKind>,
    pub(super) remove: Option<RemoveSymbol>,
    pub(super) select: Option<NodeId>,
}

impl Editor {
    pub(super) fn create_symbol_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("+ Add", |ui| {
            for kind in [
                crate::project::custom_types::TypeKind::Structure,
                crate::project::custom_types::TypeKind::Enum,
                crate::project::custom_types::TypeKind::Alias,
            ] {
                if ui.button(kind.label()).clicked() {
                    self.begin_custom_type(kind);
                    ui.close();
                }
            }
            ui.separator();
            if self.is_http_project() && ui.button("HTTP handler").clicked() {
                self.rust_files.symbol_form = Some(SymbolForm::new(CreateKind::HttpHandler));
                ui.close();
            }
            for kind in [
                CreateKind::Function,
                CreateKind::Local,
                CreateKind::Constant,
                CreateKind::Static,
                CreateKind::Macro,
            ] {
                let enabled = kind != CreateKind::Local
                    || (self.rust_files.function_name().is_some()
                        && !self.rust_files.signature_only());
                if ui
                    .add_enabled(enabled, egui::Button::new(kind.label()))
                    .clicked()
                {
                    self.rust_files.symbol_form = Some(SymbolForm::new(kind));
                    ui.close();
                }
            }
        });
    }

    pub(super) fn list_variables_and_macros(
        &self,
        ui: &mut egui::Ui,
        filter: &str,
    ) -> SymbolActions {
        let Some(active) = self.rust_files.active else {
            return SymbolActions::default();
        };
        let file = &self.rust_files.files[active];
        let mut actions = SymbolActions::default();
        for (macros, title) in [(true, "MACROS"), (false, "VARIABLES")] {
            let mut members = file
                .functions
                .members
                .iter()
                .enumerate()
                .filter(|(_, member)| {
                    (member.kind == MemberKind::Macro) == macros
                        && panel_ui::matches(filter, &member.name)
                })
                .peekable();
            if !filter.is_empty() && members.peek().is_none() {
                continue;
            }
            let (add, _) = panel_ui::section(
                ui,
                title,
                title,
                true,
                |ui| {
                    if macros {
                        ui.small_button("+")
                            .on_hover_text("Add macro")
                            .clicked()
                            .then_some(CreateKind::Macro)
                    } else {
                        ui.menu_button("+", |ui| {
                            for kind in [CreateKind::Constant, CreateKind::Static] {
                                if ui.button(kind.label()).clicked() {
                                    ui.close();
                                    return Some(kind);
                                }
                            }
                            None
                        })
                        .inner
                        .flatten()
                    }
                },
                |ui| {
                    for (index, member) in members {
                        let detail = member.rust_type.as_deref().unwrap_or("macro_rules!");
                        let marker = match member.kind {
                            MemberKind::Macro => "macro!",
                            MemberKind::Constant => "const",
                            MemberKind::Static => "static",
                        };
                        let (response, remove) = ui
                            .push_id(index, |ui| {
                                removable_row(ui, marker, &member.name, detail, false)
                            })
                            .inner;
                        self.drag_symbol(&response, Symbol::Member(index), &member.name);
                        if remove {
                            actions.remove = Some(RemoveSymbol::Member(index));
                        }
                    }
                },
            );
            actions.create = add.or(actions.create);
        }
        if file.selected.is_some() && !self.rust_files.signature_only() {
            let mut locals = self
                .graph
                .nodes
                .iter()
                .filter_map(|(&id, node)| {
                    let name = local_name(node).filter(|name| panel_ui::matches(filter, name))?;
                    let ty = match &node.local_binding {
                        Some(LocalBinding::Named { rust_type, .. })
                            if !rust_type.is_empty() && rust_type != "_" =>
                        {
                            rust_type.as_str()
                        }
                        _ => self
                            .inferred_type(id)
                            .unwrap_or_else(|| self.inference_status()),
                    };
                    Some((id, name, ty))
                })
                .peekable();
            if filter.is_empty() || locals.peek().is_some() {
                let (add, _) = panel_ui::section(
                    ui,
                    "locals",
                    "LOCAL VARIABLES",
                    true,
                    |ui| {
                        ui.small_button("+")
                            .on_hover_text("Add local variable")
                            .clicked()
                    },
                    |ui| {
                        for (id, name, ty) in locals {
                            let (response, remove) = ui
                                .push_id(id, |ui| {
                                    removable_row(
                                        ui,
                                        "•",
                                        &name,
                                        ty,
                                        self.canvas.selected == Some(id),
                                    )
                                })
                                .inner;
                            if ty == "Unknown"
                                && let Some(error) = self.rust_files.inference.error.as_deref()
                            {
                                response.clone().on_hover_text(error);
                            }
                            self.drag_symbol(&response, Symbol::Local(id), &name);
                            if remove {
                                actions.remove = Some(RemoveSymbol::Local(id));
                            }
                            if response.clicked() {
                                actions.select = Some(id);
                            }
                        }
                    },
                );
                if add {
                    actions.create = Some(CreateKind::Local);
                }
            }
        }
        actions
    }

    pub(super) fn remove_symbol(&mut self, item: RemoveSymbol) {
        let result = match item {
            RemoveSymbol::Function(index) => self.edit_symbol(SymbolEdit::DeleteFunction(index)),
            RemoveSymbol::Member(index) => self.edit_symbol(SymbolEdit::DeleteMember(index)),
            RemoveSymbol::Local(id) => self.delete_local(id),
        };
        self.report(result);
    }

    pub(super) fn show_symbol_form(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.rust_files.symbol_form.take() else {
            return;
        };
        let mut open = true;
        let mut create = false;
        let types = self.variable_type_names();
        egui::Window::new(form.owner.as_ref().map_or_else(
            || format!("New {}", form.kind.label()),
            |owner| format!("New function on {owner}"),
        ))
        .id(egui::Id::new("new-rust-symbol"))
        .default_width(330.0)
        .open(&mut open)
        .collapsible(false)
        .show(ctx, |ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY));
            match form.kind {
                CreateKind::HttpHandler => {
                    ui.checkbox(&mut form.json_request, "Read a JSON request body");
                }
                CreateKind::Function => {
                    if form.owner.is_some() {
                        ui.label("Receiver");
                        if let Some(next) = receiver_choice(ui, form.receiver) {
                            form.receiver = next;
                        }
                    }
                    ui.checkbox(
                        &mut form.crate_visible,
                        "Callable from other modules in this crate",
                    );
                }
                CreateKind::Local | CreateKind::Constant | CreateKind::Static => {
                    ui.label("Type");
                    let constant = form.kind != CreateKind::Local;
                    let previous_default =
                        crate::app::type_picker::initial_value(&form.ty, constant);
                    if crate::app::type_picker::picker(ui, &mut form.ty, &types)
                        && form.value == previous_default
                    {
                        form.value = crate::app::type_picker::initial_value(&form.ty, constant);
                    }
                    if crate::app::type_picker::needs_lazy_initialization(&form.ty) {
                        match form.kind {
                            CreateKind::Static => {
                                ui.weak("Initialized on first use with LazyLock.");
                            }
                            CreateKind::Constant => {
                                ui.weak("Hash maps require a local or static variable.");
                            }
                            CreateKind::Local
                            | CreateKind::HttpHandler
                            | CreateKind::Function
                            | CreateKind::Macro => {}
                        }
                    }
                    ui.label("Initial value");
                    ui.add(
                        egui::TextEdit::singleline(&mut form.value).desired_width(f32::INFINITY),
                    );
                    if form.kind == CreateKind::Local {
                        ui.checkbox(&mut form.mutable, "Mutable");
                    }
                }
                CreateKind::Macro => {
                    ui.label("Rules");
                    ui.add(
                        egui::TextEdit::multiline(&mut form.value)
                            .code_editor()
                            .desired_rows(5)
                            .desired_width(f32::INFINITY),
                    );
                }
            }
            if !form.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &form.error);
            }
            create = ui.button("Create").clicked();
        });
        if create {
            match self.edit_symbol(SymbolEdit::Create(&form)) {
                Ok(()) => return,
                Err(error) => form.error = format!("{error:#}"),
            }
        }
        if open {
            self.rust_files.symbol_form = Some(form);
        }
    }
}

fn removable_row(
    ui: &mut egui::Ui,
    marker: &str,
    name: &str,
    kind: &str,
    selected: bool,
) -> (egui::Response, bool) {
    let mut remove = false;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut text = egui::text::LayoutJob::default();
    let color = match kind {
        "bool" => egui::Color32::from_rgb(202, 96, 103),
        "f32" | "f64" => egui::Color32::from_rgb(184, 216, 101),
        "& str" | "&str" | "String" => egui::Color32::from_rgb(209, 135, 201),
        _ => ui.visuals().hyperlink_color,
    };
    text.append(marker, 0.0, egui::TextFormat::simple(font.clone(), color));
    text.append(
        kind,
        5.0,
        egui::TextFormat::simple(font, ui.visuals().weak_text_color()),
    );
    let response =
        panel_ui::list_row_with_detail(ui, name, text, selected, egui::Sense::click_and_drag())
            .on_hover_text(format!("{kind} · {name} · Drag to graph"));
    response.context_menu(|ui| {
        if ui.button("Delete").clicked() {
            remove = true;
            ui.close();
        }
    });
    (response, remove)
}

pub(super) fn receiver_choice(ui: &mut egui::Ui, current: &str) -> Option<&'static str> {
    let mut selected = None;
    egui::ComboBox::from_id_salt("method-receiver")
        .selected_text(if current.is_empty() {
            "None (associated function)"
        } else {
            current
        })
        .show_ui(ui, |ui| {
            for (value, label) in [
                ("&self", "&self"),
                ("&mut self", "&mut self"),
                ("self", "self"),
                ("", "None (associated function)"),
            ] {
                if ui.selectable_label(current == value, label).clicked() {
                    selected = Some(value);
                }
            }
        });
    selected
}
