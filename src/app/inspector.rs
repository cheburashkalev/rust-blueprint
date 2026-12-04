use super::{
    Editor, SUBTLE,
    panel_ui::{self, PropertyFilter},
};
use crate::graph::{ArgumentEdit, Assignment, Kind, LocalBinding, LoopKind, NodeId, Operator};
use eframe::egui::{self, RichText};
mod shape;

impl Editor {
    pub(super) fn inspector(&mut self, ui: &mut egui::Ui) {
        panel_ui::panel(ui, |ui| {
            panel_ui::toolbar(ui, |ui| {
                panel_ui::search(ui, &mut self.details_filter, "Search")
            });
            let query = self.details_filter.trim().to_lowercase();
            let filter = PropertyFilter::new(&query);
            egui::ScrollArea::vertical()
                .id_salt("details-properties")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if self.canvas.selected.is_some() {
                        self.clear_type_selection();
                    }
                    if self.custom_type_details(ui, &filter) {
                        return;
                    }
                    let selected = self.canvas.selected.filter(|id| {
                        self.graph
                            .nodes
                            .get(id)
                            .is_some_and(|node| node.kind != Kind::Start)
                    });
                    if let Some(id) = selected {
                        self.node_details(ui, id, &filter);
                    } else if self.function_details(ui, &filter) {
                        if filter.no_matches() {
                            ui.weak("No matching properties");
                        }
                    } else if self.canvas.selected.is_some() {
                        filter.row(ui, "Description", |ui| {
                            ui.label("Entry point of the program.");
                        });
                    } else {
                        ui.label(RichText::new("Select a node or function.").color(SUBTLE));
                    }
                });
        });
    }

    fn node_details(&mut self, ui: &mut egui::Ui, id: NodeId, filter: &PropertyFilter<'_>) {
        let types = self.variable_type_names();
        let inferred = self.inferred_type(id).map(str::to_owned);
        let implicit_tail = self.graph.has_tail_before_return(id);
        let handlers = self.rust_files.http_handlers();
        let Some(node) = self.graph.nodes.get_mut(&id) else {
            return;
        };
        let choices = self.rust_files.choices_for(id, node);
        if !filter.searching() {
            panel_ui::toolbar(ui, |ui| {
                let name = choices.map_or_else(
                    || node.display_name(),
                    |group| format!("{} · {}", group.category, group.ty).into(),
                );
                ui.add(egui::Label::new(RichText::new(name.as_ref()).strong()).truncate())
                    .on_hover_text(format!("{name} · Node #{}", id.0));
            });
        }
        let mut argument_edit = None;
        let mut json_changes = None;
        let mut operator_change = None;
        let mut local_type_changed = false;
        panel_ui::section(
            ui,
            ("node", id, filter.searching()),
            "Properties",
            true,
            |_| {},
            |ui| {
                match node.kind {
                    Kind::JsonOp(op) => {
                        if op.has_field_name() {
                            ui.label("Field name (when unconnected)");
                            ui.text_edit_singleline(&mut node.value);
                        }
                    }
                    Kind::HttpAction(action) => {
                        json_changes = super::http::fields(ui, node, action, &handlers, filter);
                    }
                    Kind::HttpRoute(_)
                    | Kind::HttpResponse(_)
                    | Kind::HttpRouter
                    | Kind::HttpRegister
                    | Kind::HttpBind
                    | Kind::HttpServe
                    | Kind::HttpJsonObject
                    | Kind::HttpJsonRead => {
                        json_changes = super::extensions::fields(ui, node, &self.plugins, filter);
                    }
                    Kind::Integer | Kind::Text => {
                        filter.row(ui, "Value", |ui| text_field(ui, &mut node.value, ""));
                    }
                    Kind::Literal => {
                        literal_fields(ui, &mut node.value, filter);
                    }
                    Kind::Boolean => {
                        filter.row(ui, "Value", |ui| {
                            let mut value = node.value == "true";
                            if ui.checkbox(&mut value, "").changed() {
                                node.value = value.to_string();
                            }
                        });
                    }
                    Kind::RustSyntax if let Some(group) = choices => {
                        filter.row(ui, "Type", |ui| ui.label(&group.ty));
                        filter.row(ui, "Value", |ui| {
                            egui::ComboBox::from_id_salt(("member-value", id))
                                .selected_text(group.selected(node).unwrap_or_default())
                                .show_ui(ui, |ui| group.menu(ui, node));
                        });
                    }
                    Kind::RustSyntax | Kind::RustInvoke | Kind::Println => {
                        if let Some(syntax) = &node.syntax {
                            if syntax.fragments.is_empty() {
                                if syntax.title == "Literal" {
                                    literal_fields(ui, &mut node.value, filter);
                                } else {
                                    filter.row(ui, "Name or path", |ui| {
                                        if syntax.title.starts_with("Get · ") {
                                            ui.label(&node.value);
                                        } else {
                                            text_field(ui, &mut node.value, "");
                                        }
                                    });
                                    if syntax.title.starts_with("Get · ")
                                        && let Some(ty) =
                                            inferred.as_deref().or(syntax.rust_type.as_deref())
                                    {
                                        filter.row(ui, "Type", |ui| ui.label(ty));
                                    }
                                }
                            } else if syntax.variadic.is_none() && !syntax.inputs.is_empty() {
                                filter.row(ui, "Inputs", |ui| {
                                    ui.label(syntax.inputs.join(", "));
                                });
                            }
                        } else if node.kind == Kind::RustInvoke {
                            filter.row(ui, "Call", |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut node.value)
                                        .code_editor()
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(5),
                                );
                            });
                        }
                    }
                    Kind::Variant(variant) => {
                        if let Some(label) = variant.type_hint() {
                            filter.row(ui, label, |ui| {
                                text_field(ui, &mut node.value, "Infer from connections")
                            });
                        } else {
                            description(ui, filter, "Wraps its input in Option::Some.");
                        }
                    }
                    Kind::VariableSet => {
                        description(ui, filter, "Sets the variable when Exec runs.");
                        if let Some(ty) = node
                            .syntax
                            .as_ref()
                            .and_then(|syntax| syntax.rust_type.as_deref())
                        {
                            filter.row(ui, "Type", |ui| ui.label(ty));
                        }
                    }
                    Kind::RustAssign(operator, semicolon) => {
                        filter.row(ui, "Operator", |ui| {
                            let mut selected = operator;
                            egui::ComboBox::from_id_salt(("assignment", id))
                                .width(ui.available_width())
                                .selected_text(operator.symbol())
                                .show_ui(ui, |ui| {
                                    for assignment in Assignment::ALL {
                                        ui.selectable_value(
                                            &mut selected,
                                            assignment,
                                            assignment.symbol(),
                                        );
                                    }
                                });
                            node.kind = Kind::RustAssign(selected, semicolon);
                        });
                    }
                    Kind::Loop(kind, _) => {
                        filter.row(ui, "Loop label", |ui| {
                            text_field(ui, &mut node.loop_label, "'outer")
                        });
                        if kind == LoopKind::For {
                            filter.row(ui, "Binding pattern", |ui| {
                                text_field(ui, &mut node.value, "")
                            });
                        }
                    }
                    Kind::RustLet
                    | Kind::RustLetElse
                    | Kind::RustAction(crate::graph::RustAction::Declaration)
                        if node.local_binding.is_some() =>
                    {
                        if let Some(binding) = &mut node.local_binding {
                            match binding {
                                LocalBinding::Named {
                                    name,
                                    rust_type,
                                    mutable,
                                    by_ref,
                                } => {
                                    filter.row(ui, "Name", |ui| text_field(ui, name, ""));
                                    filter.row(ui, "Type", |ui| {
                                        local_type_changed |=
                                            super::type_picker::picker(ui, rust_type, &types);
                                    });
                                    if (rust_type.is_empty() || rust_type == "_")
                                        && let Some(ty) = &inferred
                                    {
                                        filter.row(ui, "Inferred type", |ui| ui.label(ty));
                                    }
                                    filter.row(ui, "Mutable", |ui| ui.checkbox(mutable, ""));
                                    filter
                                        .row(ui, "Bind by reference", |ui| ui.checkbox(by_ref, ""));
                                }
                                LocalBinding::Pattern(pattern) => {
                                    filter.row(ui, "Binding pattern", |ui| {
                                        text_field(ui, pattern, "")
                                    });
                                }
                            }
                        }
                    }
                    Kind::RustAction(crate::graph::RustAction::FunctionReturn { .. }) => {
                        filter.row(ui, "Return type", |ui| ui.label(&node.return_type));
                        let connected = self
                            .graph
                            .links
                            .iter()
                            .any(|edge| edge.to.node == id && edge.to.slot == 1);
                        filter.row(ui, "Value", |ui| {
                            ui.label(if connected {
                                "Connected"
                            } else if implicit_tail {
                                "Final Rust expression"
                            } else {
                                "Connect a value on the graph"
                            })
                        });
                    }
                    Kind::RustExpr
                    | Kind::RustBlock
                    | Kind::RustStatement
                    | Kind::RustAction(_)
                    | Kind::RustLet
                    | Kind::RustLetElse
                    | Kind::RustIf
                    | Kind::RustElseIf
                    | Kind::RustMatch(_)
                    | Kind::RustLoop => {
                        let connected = self
                            .graph
                            .links
                            .iter()
                            .any(|link| link.to.node == id && link.to.slot == 1);
                        let label = match node.kind {
                            Kind::RustIf | Kind::RustElseIf => "Condition",
                            Kind::RustLoop => "Loop header",
                            Kind::RustMatch(_) => "Scrutinee",
                            Kind::RustLet | Kind::RustLetElse => "Binding pattern",
                            _ => "Rust source",
                        };
                        filter.row(ui, label, |ui| {
                        if connected && matches!(node.kind, Kind::RustIf | Kind::RustElseIf | Kind::RustMatch(_)) {
                            ui.weak("Connected");
                        } else if matches!(node.kind, Kind::RustLet | Kind::RustLetElse)
                            || matches!(node.kind, Kind::RustAction(action) if action.has_value())
                        {
                            text_field(ui, &mut node.value, "");
                        } else {
                            ui.add(egui::TextEdit::multiline(&mut node.value).code_editor()
                                .desired_width(f32::INFINITY).desired_rows(5));
                        }
                    });
                        if matches!(node.kind, Kind::RustMatch(_))
                            && filter.allows("Patterns and guards")
                        {
                            for (i, arm) in node.match_arms.iter_mut().enumerate() {
                                panel_ui::property(ui, &format!("Arm {}", i + 1), |ui| {
                                    text_field(ui, &mut arm.pattern, "")
                                });
                            }
                            if ui.button("Add arm").clicked() {
                                node.match_arms.push(crate::graph::MatchArm {
                                    pattern: "_".into(),
                                    block: true,
                                });
                            }
                        }
                    }
                    Kind::RustFunctionResult | Kind::RustCallExec if node.syntax.is_some() => {
                        description(
                            ui,
                            filter,
                            if node.kind == Kind::RustFunctionResult {
                                "Evaluates the call where its result is used."
                            } else {
                                "Calls the function when execution reaches this node."
                            },
                        );
                        if let Some(syntax) = &node.syntax
                            && !syntax.inputs.is_empty()
                        {
                            filter.row(ui, "Inputs", |ui| {
                                ui.label(syntax.inputs.join(", "));
                            });
                        }
                    }
                    Kind::RustCall | Kind::RustCallExec | Kind::RustFunctionResult => {
                        if node.kind == Kind::RustFunctionResult {
                            description(ui, filter, "Evaluates the call where its result is used.");
                        }
                        if let Some(function) = &mut node.function {
                            let library = self.catalog.library();
                            let modules = &self.graph.modules;
                            let module = crate::docs_ui::module_for(&function.path, modules);
                            if !filter.searching() {
                                crate::docs_ui::function(ui, function, library);
                            }
                            filter.row(ui, "Return type", |ui| {
                                ui.label(&function.returns).on_hover_ui(|ui| {
                                    crate::docs_ui::type_help(
                                        ui,
                                        &function.returns,
                                        library,
                                        module,
                                    );
                                });
                            });
                            let owner = function
                                .path
                                .rsplit_once("::")
                                .map_or("", |(owner, _)| owner);
                            for (slot, param) in function.parameters.iter_mut().enumerate() {
                                let slot = slot + node.kind.inputs().len();
                                if !filter.allows(&param.name) && !filter.allows("Arguments") {
                                    continue;
                                }
                                let connected = self
                                    .graph
                                    .links
                                    .iter()
                                    .any(|edge| edge.to.node == id && edge.to.slot == slot);
                                panel_ui::property(ui, &param.name, |ui| {
                                    ui.add_enabled(
                                        !connected,
                                        egui::TextEdit::singleline(&mut param.value)
                                            .hint_text(if connected {
                                                "Connected pin"
                                            } else {
                                                param.rust_type.as_str()
                                            })
                                            .code_editor()
                                            .desired_width(f32::INFINITY),
                                    )
                                    .on_hover_ui(|ui| {
                                        let ty = if param.name == "self" {
                                            owner
                                        } else {
                                            &param.rust_type
                                        };
                                        crate::docs_ui::type_help(ui, ty, library, module);
                                    });
                                });
                            }
                        }
                    }
                    Kind::Start => description(ui, filter, "Entry point of the program."),
                    Kind::Unit => description(ui, filter, "The Rust unit value ()."),
                    Kind::Print => description(ui, filter, "Writes a value to standard output."),
                    Kind::Branch => {
                        description(ui, filter, "Follows True or False based on the condition.")
                    }
                    Kind::Add => {
                        description(ui, filter, "Adds two i64 values with wrapping arithmetic.")
                    }
                    Kind::Operator(current) => {
                        filter.row(ui, "Operator", |ui| {
                            let mut selected = current;
                            egui::ComboBox::from_id_salt(("operator", id))
                                .width(ui.available_width())
                                .selected_text(current.label())
                                .show_ui(ui, |ui| {
                                    for &kind in Operator::ALL {
                                        if let Kind::Operator(operator) = kind
                                            && operator.is_unary() == current.is_unary()
                                        {
                                            ui.selectable_value(
                                                &mut selected,
                                                operator,
                                                operator.label(),
                                            );
                                        }
                                    }
                                });
                            if current != selected {
                                operator_change = Some(selected);
                            }
                        });
                    }
                    Kind::Less
                    | Kind::Greater
                    | Kind::Equal
                    | Kind::NotEqual
                    | Kind::LessEqual
                    | Kind::GreaterEqual => {
                        if let Some(operator) = node.kind.comparison() {
                            description(ui, filter, &format!("A {operator} B → bool"));
                        }
                    }
                }
                if let Some(syntax) = &mut node.syntax {
                    shape::properties(ui, syntax, &types, filter);
                }
                if let Kind::Loop(_, semi)
                | Kind::RustMatch(semi)
                | Kind::RustAssign(_, semi)
                | Kind::RustAction(
                    crate::graph::RustAction::Return(semi) | crate::graph::RustAction::Break(semi),
                ) = &mut node.kind
                {
                    filter.row(ui, "Trailing semicolon", |ui| ui.checkbox(semi, ""));
                }
                if let Some(syntax) = &node.syntax
                    && let Some(args) = &syntax.variadic
                {
                    let collection = matches!(syntax.title.as_str(), "Tuple" | "Array");
                    filter.row(
                        ui,
                        if collection { "Elements" } else { "Arguments" },
                        |ui| {
                            ui.vertical(|ui| {
                                for (slot, label) in syntax.inputs.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        if args.can_remove(slot, syntax.inputs.len())
                                            && ui
                                                .small_button("−")
                                                .on_hover_text(format!("Remove {label}"))
                                                .clicked()
                                        {
                                            argument_edit = Some(ArgumentEdit::Remove(slot));
                                        }
                                        ui.label(label);
                                    });
                                }
                                if ui
                                    .small_button(if collection {
                                        "+ Element"
                                    } else {
                                        "+ Argument"
                                    })
                                    .clicked()
                                {
                                    argument_edit = Some(ArgumentEdit::Add);
                                }
                            });
                        },
                    );
                }
                if filter.no_matches() {
                    ui.weak("No matching properties");
                }
            },
        );

        if !filter.searching()
            && !node.kind.is_signature_node()
            && ui
                .button(if self.canvas.selection().count() > 1 {
                    "Delete selected nodes"
                } else {
                    "Delete node"
                })
                .clicked()
        {
            self.delete_selected();
        } else if let Some(edit) = argument_edit {
            self.canvas.linking = None;
            let result = self.graph.edit_arguments(id, edit);
            self.report(result);
        } else if let Some(operator) = operator_change {
            let result = self.graph.set_operator(id, operator);
            self.report(result);
        } else if let Some(changes) = json_changes {
            if changes.removed.is_some() {
                self.canvas.linking = None;
            }
            let count = self.graph.apply_json_fields(id, changes);
            if count > 0 {
                self.status = format!("{count} JSON field connections removed");
            }
        }
        if local_type_changed {
            self.refresh_local_variable_types(id);
        }
    }
}

fn literal_fields(ui: &mut egui::Ui, value: &mut String, filter: &PropertyFilter<'_>) {
    let text = syn::parse_str::<syn::LitStr>(value)
        .ok()
        .map(|literal| literal.value());
    let was_text = text.is_some();
    let mut edit_as_text = was_text;
    filter.row(ui, "Type", |ui| {
        egui::ComboBox::from_id_salt("literal-type")
            .width(ui.available_width())
            .selected_text(if edit_as_text { "Text" } else { "Rust literal" })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut edit_as_text, true, "Text");
                ui.selectable_value(&mut edit_as_text, false, "Rust literal");
            });
    });

    if edit_as_text {
        let mut text = text.unwrap_or_else(|| value.clone());
        let changed = filter.row(ui, "Literal value", |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut text)
                    .desired_rows(1)
                    .desired_width(f32::INFINITY),
            )
            .changed()
        });
        if changed == Some(true) || !was_text {
            *value = format!("{text:?}");
        }
    } else {
        if let Some(text) = text {
            *value = if syn::parse_str::<syn::Lit>(&text)
                .is_ok_and(|literal| !matches!(literal, syn::Lit::Str(_)))
            {
                text
            } else {
                "0".into()
            };
        }
        filter.row(ui, "Literal value", |ui| {
            text_field(ui, value, "42, 3.14, 'A'")
        });
    }
}

fn text_field(ui: &mut egui::Ui, value: &mut String, hint: &str) {
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    );
}

fn description(ui: &mut egui::Ui, filter: &PropertyFilter<'_>, text: &str) {
    filter.row(ui, "Description", |ui| {
        ui.label(text);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result};

    #[test]
    fn literal_text_field_edits_text_without_rust_quotes() -> Result<()> {
        let ctx = egui::Context::default();
        let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        let id = editor.graph.add(Kind::Literal, [0.0, 0.0])?;
        editor.canvas.selected = Some(id);
        let draw = |editor: &mut Editor, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 360.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| editor.inspector(ui));
                },
            )
        };
        let position = draw(&mut editor, vec![])
            .shapes
            .into_iter()
            .find_map(|shape| match shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Hello, Rust!" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .context("The field did not display the unquoted text")?;
        draw(
            &mut editor,
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let updated = "A \"quote\" and a newline\n";
        draw(
            &mut editor,
            vec![
                egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                },
                egui::Event::Paste(updated.into()),
            ],
        );
        let stored = syn::parse_str::<syn::LitStr>(&editor.graph.nodes[&id].value)?;
        assert_eq!(stored.value(), updated);
        Ok(())
    }

    #[test]
    fn details_search_keeps_matching_binding_controls_in_the_value_column() -> Result<()> {
        let ctx = egui::Context::default();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut editor = Editor::new(&creation);
        let id = editor.graph.add(Kind::RustLet, [0.0, 0.0])?;
        editor.canvas.selected = Some(id);
        let draw = |editor: &mut Editor, width| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 360.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| editor.inspector(ui));
                },
            )
        };

        let initial = draw(&mut editor, 386.0);
        let label = initial
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Name" => Some(text.pos),
                _ => None,
            })
            .context("Missing binding name label")?;
        let value = initial
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "value" => Some(text.pos),
                _ => None,
            })
            .context("Missing editable binding name")?;
        assert!(
            value.x > label.x + 100.0 && (value.y - label.y).abs() < 8.0,
            "label {label:?}, value {value:?}"
        );

        editor.details_filter = "mutable".into();
        let filtered = draw(&mut editor, 210.0);
        let labels: Vec<_> = filtered
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(labels.contains(&"Mutable"));
        assert!(!labels.contains(&"Name") && !labels.contains(&"Type"));
        Ok(())
    }
}
