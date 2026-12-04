use super::{Editor, Pane, theme::TOOLBAR};
use crate::{graph::Graph, project};
use eframe::egui::{self, Color32, RichText};

const ACCENT: Color32 = Color32::from_rgb(106, 182, 255);

impl Editor {
    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui) {
        if self.rust_files.has_file() || self.cargo_project.is_some() {
            self.rust_file_tabs(ui);
            ui.separator();
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Rust Blueprint").strong().size(15.0));
            ui.separator();
            ui.menu_button("File", |ui| {
                self.cargo_project_actions(ui);
                ui.separator();
                if ui
                    .button("Open Rust files…")
                    .on_hover_text("Ctrl+O · Select files from a Rust Blueprint project")
                    .clicked()
                {
                    ui.close();
                    self.pick_rust_files();
                }
                if ui.button("New blueprint graph").clicked() {
                    ui.close();
                    if self.confirm_discard() {
                        self.replace(Graph::empty(), None);
                    }
                }
                if ui.button("Open blueprint…").clicked() {
                    ui.close();
                    if self.confirm_discard()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("Rust Blueprint", &["blueprint"])
                            .pick_file()
                    {
                        match project::open_with(&path, &self.plugins) {
                            Ok(graph) if crate::http_api::graph::needs_server(&graph) => {
                                if let Some(parent) = path.parent() {
                                    match project::migrate_http_project(
                                        &path,
                                        parent,
                                        &self.plugins,
                                    ) {
                                        Ok(manifest) => {
                                            let result = self.load_cargo_manifest(&manifest);
                                            self.report(result);
                                        }
                                        Err(error) => self.report(Err(error)),
                                    }
                                }
                            }
                            Ok(graph) => self.replace(graph, Some(path)),
                            Err(error) => self.report(Err(error)),
                        }
                    }
                }
                if self.rust_files.has_file() {
                    for (label, all, shortcut) in [
                        ("Save Rust file", false, "Ctrl+S"),
                        ("Save all Rust files", true, "Ctrl+Shift+S"),
                    ] {
                        if ui
                            .add_enabled(
                                self.job.is_none(),
                                egui::Button::new(label).shortcut_text(shortcut),
                            )
                            .clicked()
                        {
                            ui.close();
                            let result = self.save_rust(all);
                            self.report(result);
                        }
                    }
                } else if self.cargo_project.is_none() {
                    for (name, save_as) in [("Save", false), ("Save as…", true)] {
                        if ui.button(name).clicked() {
                            ui.close();
                            let result = self.save(save_as);
                            self.report(result);
                        }
                    }
                    if ui.button("Import Rust functions as nodes…").clicked() {
                        ui.close();
                        self.import_rust();
                    }
                }
                if ui.button("Load legacy API sample").clicked() {
                    ui.close();
                    if self.confirm_discard() {
                        match crate::http_api::graph::api_demo() {
                            Ok(graph) => self.replace(graph, None),
                            Err(error) => self.report(Err(error)),
                        }
                    }
                }
                let sample = self
                    .plugins
                    .enabled()
                    .find(|plugin| ui.button(&plugin.description.sample).clicked());
                if let Some(plugin) = sample {
                    ui.close();
                    if self.confirm_discard() {
                        match plugin.sample() {
                            Ok(graph) => self.replace(graph, None),
                            Err(error) => self.report(Err(error)),
                        }
                    }
                }
                if ui.button("Load sample").clicked() {
                    ui.close();
                    if self.confirm_discard() {
                        self.replace(Graph::demo(), None);
                    }
                }
            });
            ui.menu_button("Edit", |ui| {
                for (redo, label, shortcut) in [
                    (false, "Undo graph edit", "Ctrl+Z"),
                    (true, "Redo graph edit", "Ctrl+Shift+Z"),
                ] {
                    if ui
                        .add_enabled(
                            self.canvas.can_step_history(redo),
                            egui::Button::new(label).shortcut_text(shortcut),
                        )
                        .clicked()
                    {
                        self.step_graph_history(redo);
                        ui.close();
                    }
                }
            });
            self.plugin_menu(ui);
            self.workspace.menu(ui);
            ui.menu_button("Project Settings", |ui| {
                if ui.button("Explorer").clicked() {
                    self.workspace.open(Pane::CargoProject);
                    ui.close();
                }
                if ui.button("Libraries…").clicked() {
                    self.open_libraries();
                    ui.close();
                }
                ui.separator();
                if ui.button("Open Project…").clicked() {
                    ui.close();
                    self.open_cargo_project();
                }
                self.cargo_targets_menu(ui);
                if let Some(status) = self.analyzer_status() {
                    ui.separator();
                    ui.label(format!("rust-analyzer · {status}"));
                    if ui.button("Restart language server").clicked() {
                        self.restart_analyzer();
                        ui.ctx().request_repaint();
                        ui.close();
                    }
                }
                if (self.is_http_project()
                    || (self.cargo_project.is_none() && !self.rust_files.has_file()))
                    && ui
                        .add_enabled(
                            self.job.is_none(),
                            egui::Button::new("Export Cargo project…"),
                        )
                        .clicked()
                {
                    ui.close();
                    if let Some(parent) = rfd::FileDialog::new().pick_folder() {
                        let result = if let Some(cargo) = &self.cargo_project {
                            let root = cargo.root().to_owned();
                            self.save_rust(true)
                                .and_then(|()| self.keep_clean_graph_views())
                                .and_then(|()| project::export_cargo_project(&root, &parent))
                        } else {
                            self.plugins.compile(&self.graph).and_then(|code| {
                                project::export(&code, &parent, &self.plugins.setup(&self.graph)?)
                            })
                        };
                        match result {
                            Ok(path) => {
                                self.status = "Cargo project exported".into();
                                self.console = format!("Exported to {}", path.display());
                                self.workspace.open(Pane::Console);
                            }
                            Err(error) => self.report(Err(error)),
                        }
                    }
                }
            });
        });
        ui.separator();
        egui::Frame::new()
            .fill(TOOLBAR)
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(egui::Button::new("Quick Open…").shortcut_text("Ctrl+P"))
                        .clicked()
                    {
                        self.open_quick_open(ui.ctx(), false);
                    }
                    if ui
                        .button("Browse files…")
                        .on_hover_text("Choose Rust files from disk · Ctrl+O")
                        .clicked()
                    {
                        self.pick_rust_files();
                    }
                    let save_enabled = self.job.is_none()
                        && (self.cargo_project.is_none() || self.rust_files.has_file());
                    if ui
                        .add_enabled(save_enabled, egui::Button::new("Save"))
                        .on_hover_text("Save the current document · Ctrl+S")
                        .clicked()
                    {
                        let result = self.save(false);
                        self.report(result);
                    }
                    ui.separator();
                    let run = egui::Button::new(
                        RichText::new(if self.job.is_some() {
                            "Stop"
                        } else {
                            self.cargo_project
                                .as_ref()
                                .map_or("▶  Run", |cargo| cargo.action())
                        })
                        .strong()
                        .color(Color32::from_rgb(15, 24, 36)),
                    )
                    .fill(ACCENT)
                    .min_size(egui::vec2(90.0, 30.0));
                    let enabled = self.job.is_some()
                        || self
                            .cargo_project
                            .as_ref()
                            .map_or(!self.rust_files.has_file(), |cargo| cargo.has_target());
                    if ui
                        .add_enabled(enabled && !self.cargo_dependencies_updating(), run)
                        .on_disabled_hover_text(if self.cargo_dependencies_updating() {
                            "Wait for the dependency update to finish"
                        } else {
                            "Open a Cargo project and select a target to run Rust files"
                        })
                        .clicked()
                    {
                        if self.job.is_some() {
                            self.stop();
                        } else {
                            self.run(ui.ctx());
                        }
                    }
                    if self.cargo_project.is_some()
                        && ui
                            .add_enabled(
                                self.job.is_none() && !self.cargo_dependencies_updating(),
                                egui::Button::new("Check Workspace"),
                            )
                            .on_hover_text("Check all Cargo packages and targets · Ctrl+Shift+B")
                            .clicked()
                    {
                        self.check_workspace(ui.ctx());
                    }
                    if ui
                        .button("Fit graph")
                        .on_hover_text("Frame all nodes")
                        .clicked()
                    {
                        self.canvas.fit_graph();
                        self.workspace.open(Pane::Graph);
                    }
                });
            });
    }

    pub(super) fn palette(&mut self, ui: &mut egui::Ui) {
        if self.rust_files.signature_only() {
            ui.weak("Select a function with a body to add nodes.");
            return;
        }
        if (self.rust_files.has_file() || self.cargo_project.is_some())
            && self.rust_files.function_name().is_none()
        {
            ui.weak("Select a function in My Blueprint to add nodes.");
            return;
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Find a node…")
                .desired_width(f32::INFINITY),
        );
        let query = self.search.to_lowercase();
        egui::ScrollArea::vertical().show(ui, |ui| {
            self.node_palette(ui, &query);
            self.function_palette(ui, &query);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{ArgumentEdit, Graph, Kind, Link, NodeId, Pin};
    use anyhow::{Context, Result};

    #[test]
    fn palette_literal_can_be_used_as_a_println_format() -> Result<()> {
        let ctx = egui::Context::default();
        let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        editor.graph = Graph::empty();
        editor.search = "literal".into();
        let draw = |editor: &mut Editor, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320.0, 360.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| editor.palette(ui));
                },
            )
        };
        let row = draw(&mut editor, vec![])
            .shapes
            .into_iter()
            .find_map(|shape| match shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Literal" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .context("The palette did not offer Literal")?;
        draw(
            &mut editor,
            vec![
                egui::Event::PointerMoved(row),
                egui::Event::PointerButton {
                    pos: row,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: row,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let literal = editor.canvas.selected.context("Literal was not inserted")?;
        let println = editor.graph.add(Kind::Println, [0.0, 0.0])?;
        editor.graph.edit_arguments(println, ArgumentEdit::Add)?;
        let pin = |node, slot| Pin { node, slot };
        editor.graph.connect(Link {
            from: pin(NodeId(0), 0),
            to: pin(println, 0),
        })?;
        editor.graph.connect(Link {
            from: pin(literal, 0),
            to: pin(println, 1),
        })?;

        let output = crate::compiler::generate(&editor.graph)?;
        assert!(output.contains(r#"println!("Hello, Rust!");"#), "{output}");
        Ok(())
    }
}
