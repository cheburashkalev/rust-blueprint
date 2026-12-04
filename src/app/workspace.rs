use eframe::egui::{self, RichText};
use egui_dock::{DockArea, DockState, NodeIndex, Style, SurfaceIndex, TabViewer};
use serde::{Deserialize, Serialize};

use super::{Editor, SUBTLE};

mod layout;
use layout::{Edge, default_layout, dock_pane, open_pane};

const STORAGE_KEY: &str = "workspace-dock-v2";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(super) enum Pane {
    Graph,
    Palette,
    Inspector,
    Console,
    Source,
    Libraries,
    Plugins,
    CargoProject,
    MyBlueprint,
    Problems,
}

impl Pane {
    const ALL: [Self; 10] = [
        Self::Graph,
        Self::Palette,
        Self::Inspector,
        Self::Console,
        Self::Source,
        Self::Problems,
        Self::Libraries,
        Self::Plugins,
        Self::CargoProject,
        Self::MyBlueprint,
    ];

    const fn title(self) -> &'static str {
        match self {
            Self::Graph => "Graph",
            Self::Palette => "Node palette",
            Self::Inspector => "Details",
            Self::Console => "Console",
            Self::Source => "Rust source",
            Self::Libraries => "Libraries",
            Self::Plugins => "Plugins",
            Self::CargoProject => "Explorer",
            Self::MyBlueprint => "My Blueprint",
            Self::Problems => "Problems",
        }
    }
}

pub(super) struct Workspace {
    state: Option<DockState<Pane>>,
    pending: Vec<LayoutChange>,
}

enum LayoutChange {
    Open(Pane),
    Dock(Pane, Edge),
}

impl Workspace {
    pub(super) fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut state = storage
            .and_then(|storage| eframe::get_value(storage, STORAGE_KEY))
            .unwrap_or_else(default_layout);
        repair_split_fractions(&mut state);
        Self {
            state: Some(state),
            pending: Vec::new(),
        }
    }

    pub(super) fn save(&self, storage: &mut dyn eframe::Storage) {
        if let Some(layout) = &self.state {
            eframe::set_value(storage, STORAGE_KEY, layout);
        }
    }

    pub(super) fn open(&mut self, pane: Pane) {
        if let Some(state) = &mut self.state {
            open_pane(state, pane);
        } else {
            self.pending.push(LayoutChange::Open(pane));
        }
    }

    pub(super) fn menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("View", |ui| {
            for pane in Pane::ALL {
                let open = self
                    .state
                    .as_ref()
                    .is_some_and(|state| state.find_tab(&pane).is_some());
                if ui.selectable_label(open, pane.title()).clicked() {
                    self.open(pane);
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("Reset layout").clicked() {
                self.state = Some(default_layout());
                ui.close();
            }
        });
    }
}

fn repair_split_fractions(state: &mut DockState<Pane>) {
    for (_, node) in state.iter_all_nodes_mut() {
        if let egui_dock::Node::Horizontal(split) | egui_dock::Node::Vertical(split) = node
            && !(0.0..=1.0).contains(&split.fraction)
        {
            split.fraction = 0.5;
        }
    }
}

impl Editor {
    pub(super) fn draw_workspace(&mut self, ctx: &egui::Context) {
        let mut state = self.workspace.state.take().unwrap_or_else(default_layout);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                if !ui.available_rect_before_wrap().is_positive() {
                    return;
                }
                let style = Style::from_egui(ui.style().as_ref());
                DockArea::new(&mut state)
                    .style(style)
                    .show_leaf_close_all_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .show_inside(ui, &mut Viewer(self));
            });
        // egui_dock divides the drag delta by the pane extent, which can be zero during resize.
        repair_split_fractions(&mut state);
        for change in self.workspace.pending.drain(..) {
            match change {
                LayoutChange::Open(pane) => open_pane(&mut state, pane),
                LayoutChange::Dock(pane, edge) => dock_pane(&mut state, pane, edge),
            }
            ctx.request_repaint();
        }
        self.workspace.state = Some(state);
        self.show_symbol_drag_preview(ctx);
    }

    fn graph_panel(&mut self, ui: &mut egui::Ui) {
        let signature_only = self.rust_files.signature_only();
        if (self.rust_files.has_file() || self.cargo_project.is_some())
            && self.rust_files.function_name().is_none()
        {
            ui.weak(if self.rust_files.has_file() {
                "This file has no functions to display."
            } else {
                "Open a Rust file to view its graphs."
            });
            return;
        }
        ui.horizontal(|ui| {
            let (errors, warnings) = self.problem_counts();
            let file_name = self
                .rust_files
                .current_path()
                .or(self.path.as_deref())
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str())
                .unwrap_or("Untitled blueprint");
            let name = self
                .rust_files
                .function_name()
                .map(|function| format!("{file_name}  ›  {function}"))
                .or_else(|| self.path.as_ref().map(|_| format!("{file_name}  ›  Graph")))
                .unwrap_or_else(|| "Graph".into());
            let dirty = if self.rust_files.has_file() || self.graph == self.baseline {
                ""
            } else {
                " *"
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if errors + warnings > 0
                    && ui
                        .button(format!("Errors {errors} · Warnings {warnings}"))
                        .clicked()
                {
                    self.workspace.open(Pane::Problems);
                }
                if !signature_only {
                    self.canvas.zoom_button(ui, true);
                    if ui
                        .button(format!("Fit · {:.0}%", self.canvas.zoom * 100.0))
                        .on_hover_text("Fit graph to the canvas")
                        .clicked()
                    {
                        self.canvas.fit_graph();
                    }
                    self.canvas.zoom_button(ui, false);
                    let add = ui.button("+ Node").on_hover_text("Add a node to the graph");
                    if add.clicked() {
                        self.canvas.menu_request = Some(crate::canvas::NodeMenuRequest {
                            node: None,
                            from: self.canvas.linking.take(),
                            screen: add.rect.left_bottom(),
                            position: self.canvas.spawn_point(self.graph.nodes.len()),
                        });
                    }
                    if ui
                        .button("Arrange")
                        .on_hover_text("Arrange nodes from left to right and fit the graph")
                        .clicked()
                    {
                        self.canvas.arrange(&mut self.graph);
                    }
                }
                if self.rust_files.function_name().is_some()
                    && ui
                        .button(if signature_only {
                            "Edit signature"
                        } else {
                            "Details"
                        })
                        .on_hover_text("Edit the function signature and documentation")
                        .clicked()
                {
                    self.canvas.select_only(None);
                    self.workspace.open(Pane::Inspector);
                }
                if self.rust_files.has_file()
                    && ui
                        .button("Functions")
                        .on_hover_text("Find a function in this file · Ctrl+Shift+O")
                        .clicked()
                {
                    self.open_quick_open(ui.ctx(), true);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    self.method_back_button(ui);
                    let title = format!("{name}{dirty}");
                    ui.add(egui::Label::new(RichText::new(&title).strong()).truncate())
                        .on_hover_text(title);
                });
            });
        });
        if signature_only {
            self.trait_signature(ui);
            return;
        }
        if self.canvas.linking.is_some() {
            ui.weak("Select an input, or click empty space to add a node. Esc cancels.");
        }
        let section = self.rust_files.function_name().unwrap_or("Graph");
        let problems = self.node_problems();
        let choices = self.rust_files.graph_choices(&self.graph);
        let (response, result) = self.canvas.show(
            ui,
            &mut self.graph,
            crate::canvas::PinHints {
                library: self.catalog.library(),
                types: Some(self.rust_files.inferred_types()),
            },
            section,
            &problems,
            &choices,
        );
        self.report(result);
        if let Some(id) = self.canvas.definition_request.take() {
            let result = self.open_call_definition(id, ui.ctx());
            self.report(result);
            return;
        }
        self.accept_symbol_drop(&response);
        self.show_node_menu(ui);
    }

    fn console_panel(&self, ui: &mut egui::Ui) {
        ui.add(egui::Label::new(RichText::new(&self.status).color(SUBTLE)).truncate());
        ui.separator();
        let mut text = self.console.as_str();
        egui::ScrollArea::both()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
            });
    }
}

struct Viewer<'a>(&'a mut Editor);

impl TabViewer for Viewer<'_> {
    type Tab = Pane;

    fn title(&mut self, tab: &mut Pane) -> egui::WidgetText {
        tab.title().into()
    }

    fn id(&mut self, tab: &mut Pane) -> egui::Id {
        egui::Id::new(("workspace-pane", *tab))
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Pane) {
        match tab {
            Pane::Graph => self.0.graph_panel(ui),
            Pane::Palette => self.0.palette(ui),
            Pane::Inspector => self.0.inspector(ui),
            Pane::Source if self.0.problem_source.is_some() => self.0.problem_source_panel(ui),
            Pane::Console => self.0.console_panel(ui),
            Pane::Source => self.0.live_source_panel(ui),
            Pane::Problems => self.0.problems_panel(ui),
            Pane::Libraries => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if self.0.cargo_project.is_none() && self.0.rust_files.has_file() {
                        ui.weak("Open a Cargo project to view its dependencies.");
                    } else {
                        self.0.library_form(ui);
                    }
                });
            }
            Pane::Plugins => self.0.plugin_controls(ui),
            Pane::CargoProject => self.0.explorer_panel(ui),
            Pane::MyBlueprint => self.0.my_blueprint(ui),
        }
    }

    fn context_menu(&mut self, ui: &mut egui::Ui, tab: &mut Pane, _: SurfaceIndex, _: NodeIndex) {
        ui.menu_button("Dock to", |ui| {
            for (label, edge) in [
                ("Left", Edge::Left),
                ("Right", Edge::Right),
                ("Top", Edge::Top),
                ("Bottom", Edge::Bottom),
            ] {
                if ui.button(label).clicked() {
                    self.0
                        .workspace
                        .pending
                        .push(LayoutChange::Dock(*tab, edge));
                    ui.close();
                }
            }
        });
    }

    fn scroll_bars(&self, _: &Pane) -> [bool; 2] {
        [false; 2]
    }
}

#[cfg(test)]
mod tests;
