use std::sync::mpsc::{Receiver, TryRecvError};

use anyhow::Result;
use eframe::egui;

use super::{Editor, Pane};
use crate::{
    dependencies::{CargoSetup, Dependency},
    project::{self, LibraryBuild, LibraryIndex},
};

mod cargo;
mod picker;
mod registry;
use picker::Picker;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Browse,
    Installed,
}

#[derive(Default)]
pub(super) struct Libraries {
    pub index: LibraryIndex,
    tab: Tab,
    picker: Picker,
    message: String,
    issues: Vec<String>,
    job: Option<Receiver<Result<LibraryBuild>>>,
    cargo: cargo::CargoLibraries,
}

impl Editor {
    pub(super) fn open_libraries(&mut self) {
        self.workspace.open(Pane::Libraries);
        if self.cargo_project.is_some() {
            return;
        }
        if self.libraries.job.is_none() {
            self.libraries.tab =
                if self.graph.cargo.dependencies.is_empty() && self.graph.plugin_id().is_none() {
                    Tab::Browse
                } else {
                    Tab::Installed
                };
        }
    }

    pub(super) fn poll_libraries(&mut self, ctx: &egui::Context) {
        self.libraries.picker.poll();
        self.poll_cargo_libraries();
        self.sync_cargo_libraries(ctx);
        let Some(job) = &self.libraries.job else {
            return;
        };
        let outcome = match job.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Cargo dependency worker stopped"))
            }
        };
        self.libraries.job = None;
        match outcome {
            Ok(build) => {
                let dependencies = build.setup.dependencies.iter().count();
                let nodes: usize = build
                    .index
                    .values()
                    .map(|library| library.functions.len())
                    .sum();
                self.graph.cargo = build.setup;
                self.libraries.index = build.index;
                self.libraries.issues = build.documentation_errors;
                self.libraries.tab = Tab::Installed;
                self.libraries.message =
                    format!("{dependencies} dependencies resolved · {nodes} nodes indexed");
                self.status = self.libraries.message.clone();
            }
            Err(error) => {
                self.libraries.message = "Cargo could not apply these changes".into();
                self.libraries.issues = vec![format!("{error:#}")];
                self.report(Err(error));
            }
        }
    }

    pub(super) fn library_index_issue_count(&self) -> usize {
        self.libraries.issues.len()
    }

    pub(super) fn library_form(&mut self, ui: &mut egui::Ui) {
        if self.cargo_project.is_some() {
            self.cargo_library_form(ui);
            return;
        }
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.libraries.tab,
                Tab::Installed,
                "Project dependencies",
            );
            ui.selectable_value(&mut self.libraries.tab, Tab::Browse, "Browse crates.io");
        });
        ui.separator();
        ui.add_enabled_ui(self.libraries.job.is_none(), |ui| {
            match self.libraries.tab {
                Tab::Browse => {
                    if let Some((name, dependency)) = self.libraries.picker.show(ui) {
                        self.add_library(name, dependency, ui.ctx());
                    }
                }
                Tab::Installed => self.installed(ui),
            }
        });
        self.library_messages(ui);
    }

    fn library_messages(&self, ui: &mut egui::Ui) {
        if !self.libraries.message.is_empty() {
            ui.separator();
            ui.label(&self.libraries.message);
        }
        if !self.libraries.issues.is_empty() {
            egui::ScrollArea::vertical()
                .id_salt("dependency-errors")
                .max_height(135.0)
                .show(ui, |ui| {
                    for issue in &self.libraries.issues {
                        ui.add(egui::Label::new(issue).wrap().selectable(true));
                    }
                });
        }
    }

    fn installed(&mut self, ui: &mut egui::Ui) {
        let setup = match self.plugins.setup(&self.graph) {
            Ok(setup) => setup,
            Err(error) => {
                ui.label(format!("{error:#}"));
                return;
            }
        };
        if setup.dependencies.is_empty() {
            ui.label("No project dependencies");
            return;
        }
        if ui
            .add_enabled(
                !self.graph.cargo.dependencies.is_empty(),
                egui::Button::new("Verify & reindex"),
            )
            .clicked()
        {
            self.start_library_job(self.graph.cargo.clone(), ui.ctx());
        }
        let mut remove = None;
        egui::ScrollArea::vertical()
            .id_salt("installed-crates")
            .max_height(320.0)
            .show(ui, |ui| {
                for (name, dependency) in setup.dependencies.iter() {
                    let explicit = self
                        .graph
                        .cargo
                        .dependencies
                        .iter()
                        .find(|(key, _)| *key == name)
                        .map(|(_, dep)| dep);
                    let resolved = setup
                        .cargo_lock
                        .as_ref()
                        .and_then(|lock| lock.versions.get(name));
                    ui.push_id(name, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(format!(
                                "{name} {}",
                                resolved.unwrap_or(&dependency.version)
                            ));
                            if let Some(explicit) = explicit {
                                if ui
                                    .add_enabled(
                                        !self.libraries.picker.is_loading(),
                                        egui::Button::new("Edit"),
                                    )
                                    .clicked()
                                {
                                    self.libraries.tab = Tab::Browse;
                                    self.libraries.picker.choose(
                                        name.to_owned(),
                                        Some(explicit.clone()),
                                        ui.ctx(),
                                    );
                                }
                                if ui.small_button("Remove").clicked() {
                                    remove = Some(name.to_owned());
                                }
                            } else {
                                ui.label("Required by plugin");
                            }
                        });
                        if resolved.is_none() {
                            ui.label("Version will be resolved by Cargo");
                        }
                        let defaults = if dependency.default_features {
                            "on"
                        } else {
                            "off"
                        };
                        ui.label(format!("Default features: {defaults}"));
                        if !dependency.features.is_empty() {
                            ui.label(format!(
                                "Additional features: {}",
                                dependency.features.join(", ")
                            ));
                        }
                        ui.separator();
                    });
                }
            });
        if let Some(name) = remove {
            let mut setup = self.graph.cargo.clone();
            setup.dependencies.remove(&name);
            self.start_library_job(setup, ui.ctx());
        }
    }

    fn add_library(&mut self, name: String, dependency: Dependency, ctx: &egui::Context) {
        let mut setup = self.graph.cargo.clone();
        match setup.dependencies.insert(name, dependency) {
            Ok(()) => self.start_library_job(setup, ctx),
            Err(error) => self.libraries.message = format!("{error:#}"),
        }
    }

    fn start_library_job(&mut self, setup: CargoSetup, ctx: &egui::Context) {
        if self.libraries.job.is_some() {
            return;
        }
        match project::index_dependencies(setup, ctx.clone()) {
            Ok(job) => {
                self.libraries.job = Some(job);
                self.libraries.issues.clear();
                self.libraries.message =
                    "Resolving dependencies and indexing library documentation…".into();
            }
            Err(error) => self.libraries.message = format!("{error:#}"),
        }
    }
}
