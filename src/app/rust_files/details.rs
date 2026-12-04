use std::{borrow::Cow, collections::btree_map::Entry};

use eframe::egui;
use quote::ToTokens;

use super::{Editor, document::SettingsDraft};
use crate::app::panel_ui::{self, PropertyFilter};
use crate::app::type_picker;
use crate::project::reverse::FunctionSettings;

enum InputEdit {
    Remove(usize),
    Move(usize, usize),
}

impl Editor {
    pub(in crate::app) fn function_details(
        &mut self,
        ui: &mut egui::Ui,
        filter: &PropertyFilter<'_>,
    ) -> bool {
        let Some(file_index) = self.rust_files.active else {
            return false;
        };
        let choices = if egui::Popup::is_any_open(ui.ctx()) {
            let mut choices = self.variable_type_names();
            if self
                .rust_files
                .current_function()
                .is_some_and(|f| f.can_choose_main_runtime())
            {
                choices.push("Result<(), Box<dyn std::error::Error>>".into());
            }
            if self
                .rust_files
                .current_function()
                .is_some_and(|f| f.owner.is_some())
            {
                choices.push("Self".into());
            }
            choices
        } else {
            Vec::new()
        };
        let file = &mut self.rust_files.files[file_index];
        let Some(index) = file.selected else {
            return false;
        };
        let function = &file.functions.items[index];
        let draft = match file.settings.entry(index) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => match function.settings(&file.source) {
                Ok(settings) => entry.insert(SettingsDraft {
                    original: settings.clone(),
                    edited: settings,
                }),
                Err(error) => {
                    ui.label(error.to_string());
                    return true;
                }
            },
        };
        if !filter.searching() {
            panel_ui::toolbar(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&function.name).strong()).truncate())
                    .on_hover_text(&function.name);
            });
        }
        ui.push_id((&file.identity, index), |ui| {
            if function.can_choose_main_runtime() && filter.allows("Runtime") {
                panel_ui::property(ui, "Runtime", |ui| {
                    egui::ComboBox::from_id_salt("main-runtime")
                        .selected_text(if draft.edited.tokio_main { "Tokio" } else { "Synchronous" })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut draft.edited.tokio_main, false, "Synchronous");
                            ui.selectable_value(&mut draft.edited.tokio_main, true, "Tokio")
                                .on_hover_text("Uses #[tokio::main]. Enable tokio features macros and rt-multi-thread in Libraries.");
                        });
                });
            }
            if function.inherent() && (filter.allows("Receiver") || filter.allows("Inputs")) {
                let current = draft
                    .edited
                    .inputs
                    .first()
                    .filter(|input| {
                        matches!(
                            syn::parse_str::<syn::FnArg>(input),
                            Ok(syn::FnArg::Receiver(_))
                        )
                    })
                    .map(String::as_str)
                    .unwrap_or("");
                let has_receiver = !current.is_empty();
                if let Some(next) = panel_ui::property(ui, "Receiver", |ui| {
                    super::symbol_ui::receiver_choice(ui, current)
                }) {
                    if has_receiver {
                        draft.edited.inputs.remove(0);
                    }
                    if !next.is_empty() {
                        draft.edited.inputs.insert(0, next.into());
                    }
                }
            }
            let all_inputs = filter.allows("Inputs")
                || filter.allows("Input name")
                || filter.allows("Input type");
            if all_inputs || draft.edited.inputs.iter().any(|input| filter.allows(input)) {
                let (add, _) = panel_ui::section(
                    ui,
                    ("inputs", filter.searching()),
                    "Inputs",
                    true,
                    |ui| ui.small_button("+").on_hover_text("Add input").clicked(),
                    |ui| {
                        edit_inputs(
                            ui,
                            &mut draft.edited,
                            filter,
                            all_inputs,
                            function.inherent(),
                            &choices,
                        )
                    },
                );
                if add {
                    let mut n = 1;
                    let used = draft.edited.entry_inputs().unwrap_or_default();
                    let mut name = "value".to_owned();
                    while used.iter().any(|pin| pin.name == name) {
                        n += 1;
                        name = format!("value_{n}");
                    }
                    draft.edited.inputs.push(format!("{name}: i64"));
                    ui.ctx().request_repaint();
                }
            }
            if filter.allows("Return type") || filter.allows("Outputs") {
                panel_ui::section(
                    ui,
                    ("outputs", filter.searching()),
                    "Outputs",
                    true,
                    |_| {},
                    |ui| {
                        panel_ui::property(ui, "Return type", |ui| {
                            if type_picker::type_list(
                                ui,
                                &mut draft.edited.output,
                                &choices,
                                Some("No return value"),
                                true,
                            ) {
                                if function.has_body()
                                    && let Ok(output) = draft.edited.return_type()
                                    && let Err(error) = self.graph.set_function_output(output)
                                {
                                    self.status = error.to_string();
                                }
                                ui.ctx().request_repaint();
                            }
                        });
                        if let Err(error) = draft.edited.return_type() {
                            ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                        }
                    },
                );
            }
            if filter.allows("Documentation") {
                panel_ui::section(
                    ui,
                    ("documentation", filter.searching()),
                    "Documentation",
                    true,
                    |_| {},
                    |ui| {
                        panel_ui::property(ui, "Comment", |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut draft.edited.documentation)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(4),
                            );
                        });
                    },
                );
            }
        });
        match draft.edited.entry_inputs() {
            Ok(inputs) => {
                let disconnected = self.graph.set_entry_inputs(inputs);
                if disconnected > 0 {
                    self.canvas.linking = None;
                    self.node_menu = None;
                    self.status = format!("Removed {disconnected} incompatible input links");
                }
            }
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
            }
        }
        true
    }

    pub(in crate::app) fn trait_signature(&self, ui: &mut egui::Ui) {
        let Some(file) = self
            .rust_files
            .active
            .map(|index| &self.rust_files.files[index])
        else {
            return;
        };
        let Some(index) = file.selected else {
            return;
        };
        let settings = if let Some(draft) = file.settings.get(&index) {
            Cow::Borrowed(&draft.edited)
        } else {
            match file.functions.items[index].settings(&file.source) {
                Ok(settings) => Cow::Owned(settings),
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                    return;
                }
            }
        };
        ui.add_space(8.0);
        ui.label(egui::RichText::new("Trait signature").strong());
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .id_salt("trait-signature")
            .show(ui, |ui| {
                if ui.available_width() >= 400.0 {
                    ui.columns(2, |columns| {
                        input_card(&mut columns[0], &settings);
                        output_card(&mut columns[1], &settings);
                    });
                } else {
                    input_card(ui, &settings);
                    ui.add_space(8.0);
                    output_card(ui, &settings);
                }
            });
    }
}

fn field(ui: &mut egui::Ui, text: &mut String, hint: &str) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(text)
            .font(egui::TextStyle::Monospace)
            .desired_width(f32::INFINITY)
            .hint_text(hint),
    )
}

fn input_parts(input: &str) -> Option<(&str, &str)> {
    if let Ok(syn::FnArg::Typed(arg)) = syn::parse_str::<syn::FnArg>(input) {
        let colon = arg.colon_token.span.byte_range();
        return Some((input[..colon.start].trim(), input[colon.end..].trim()));
    }
    // Keep an unfinished pattern editable while the user is renaming it.
    let (pattern, ty) = input.split_once(':')?;
    (pattern.trim() != "self" && !ty.starts_with(':')).then_some((pattern.trim(), ty.trim()))
}

fn edit_inputs(
    ui: &mut egui::Ui,
    settings: &mut FunctionSettings,
    filter: &PropertyFilter<'_>,
    show_all: bool,
    separate_receiver: bool,
    choices: &[String],
) {
    let count = settings.inputs.len();
    let has_receiver = settings.inputs.first().is_some_and(|input| {
        matches!(
            syn::parse_str::<syn::FnArg>(input),
            Ok(syn::FnArg::Receiver(_))
        )
    });
    let movable_start = usize::from(has_receiver);
    let mut action = None;
    for (index, input) in settings.inputs.iter_mut().enumerate() {
        if (separate_receiver && has_receiver && index == 0) || (!show_all && !filter.allows(input))
        {
            continue;
        }
        ui.push_id(index, |ui| {
            ui.horizontal(|ui| {
                let height = ui.spacing().interact_size.y;
                let width =
                    (ui.available_width() - 32.0 - ui.spacing().item_spacing.x * 2.0).max(60.0);
                let name_width = width * 0.43;
                if let Some((pattern, ty)) = input_parts(input) {
                    let (mut pattern, mut ty) = (pattern.to_owned(), ty.to_owned());
                    let renamed = ui
                        .add_sized(
                            [name_width, height],
                            egui::TextEdit::singleline(&mut pattern).hint_text("Name"),
                        )
                        .changed();
                    let retyped = ui
                        .allocate_ui_with_layout(
                            egui::vec2(width - name_width, height),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| type_picker::type_list(ui, &mut ty, choices, None, true),
                        )
                        .inner;
                    if renamed || retyped {
                        *input = format!("{pattern}: {ty}");
                    }
                } else {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, height),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| field(ui, input, "Rust parameter"),
                    );
                }
                ui.menu_button("...", |ui| {
                    if ui
                        .add_enabled(index > movable_start, egui::Button::new("Move up"))
                        .clicked()
                    {
                        action = Some(InputEdit::Move(index, index - 1));
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            index >= movable_start && index + 1 < count,
                            egui::Button::new("Move down"),
                        )
                        .clicked()
                    {
                        action = Some(InputEdit::Move(index, index + 1));
                        ui.close();
                    }
                    if ui.button("Remove input").clicked() {
                        action = Some(InputEdit::Remove(index));
                        ui.close();
                    }
                })
                .response
                .on_hover_text("Input actions");
            });
        });
    }
    if action.is_some() {
        ui.ctx().request_repaint();
    }
    match action {
        Some(InputEdit::Remove(index)) => {
            settings.inputs.remove(index);
        }
        Some(InputEdit::Move(from, to)) => settings.inputs.swap(from, to),
        None => {}
    }
    if count == usize::from(separate_receiver && has_receiver) {
        ui.weak("No inputs");
    }
}

fn input_card(ui: &mut egui::Ui, settings: &FunctionSettings) {
    egui::Frame::group(ui.style())
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("Inputs");
            if settings.inputs.is_empty() {
                ui.weak("No inputs");
            }
            for input in &settings.inputs {
                if let Some((name, ty)) = input_parts(input) {
                    signature_row(ui, name, ty);
                } else if let Ok(syn::FnArg::Receiver(receiver)) =
                    syn::parse_str::<syn::FnArg>(input)
                {
                    signature_row(
                        ui,
                        "self",
                        &receiver.ty.to_token_stream().to_string().replace("& ", "&"),
                    );
                } else {
                    ui.label(egui::RichText::new(input).monospace());
                }
            }
        });
}

fn output_card(ui: &mut egui::Ui, settings: &FunctionSettings) {
    egui::Frame::group(ui.style())
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("Return");
            match settings.return_type() {
                Ok(Some(ty)) => signature_row(ui, "Value", ty),
                Ok(None) => {
                    ui.weak("No return value");
                }
                Err(_) => {
                    ui.weak("Enter a valid return type in Details");
                }
            }
        });
}

fn signature_row(ui: &mut egui::Ui, name: &str, ty: &str) {
    ui.horizontal_wrapped(|ui| {
        let (pin, _) = ui.allocate_exact_size(
            egui::vec2(9.0, ui.text_style_height(&egui::TextStyle::Body)),
            egui::Sense::hover(),
        );
        ui.painter()
            .circle_filled(pin.center(), 3.0, ui.visuals().hyperlink_color);
        ui.label(if name.is_empty() { "New input" } else { name });
        if !ty.is_empty() {
            ui.weak(egui::RichText::new(ty).monospace());
        }
    });
}
