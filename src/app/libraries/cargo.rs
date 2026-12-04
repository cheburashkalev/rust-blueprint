use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError},
};

use anyhow::Result;
use eframe::egui;

use super::{Editor, Picker, Tab};
use crate::{
    dependencies::Dependency,
    project::{
        CargoDependency,
        cargo_dependencies::{self, CargoLibraryBuild, DependencyEdit, DependencyKind},
    },
};

mod automatic;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct CargoLibraries {
    manifest: Option<PathBuf>,
    active_manifest: Option<PathBuf>,
    attempted: Option<PathBuf>,
    editing: Option<DependencyEdit>,
    kind: DependencyKind,
    target: Option<String>,
    job: Option<CargoLibraryJob>,
}

struct CargoLibraryJob {
    manifest: PathBuf,
    updating: bool,
    receiver: Receiver<Result<CargoLibraryBuild>>,
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right
        || left
            .canonicalize()
            .is_ok_and(|left| right.canonicalize().is_ok_and(|right| left == right))
}

impl Editor {
    pub(in crate::app) fn cargo_libraries_busy(&self) -> bool {
        self.libraries.cargo.job.is_some()
    }

    pub(in crate::app) fn cargo_dependencies_updating(&self) -> bool {
        self.libraries
            .cargo
            .job
            .as_ref()
            .is_some_and(|job| job.updating)
    }

    pub(in crate::app) fn invalidate_cargo_libraries(&mut self) {
        self.libraries.cargo.attempted = None;
    }

    pub(super) fn cargo_library_form(&mut self, ui: &mut egui::Ui) {
        let Some(cargo) = &self.cargo_project else {
            return;
        };
        let packages: Vec<_> = cargo
            .packages()
            .iter()
            .map(|package| (package.name.clone(), package.manifest_path.clone()))
            .collect();
        let mut manifest = self
            .libraries
            .cargo
            .manifest
            .clone()
            .and_then(|path| {
                packages
                    .iter()
                    .find(|(_, candidate)| same_path(&path, candidate))
                    .map(|(_, candidate)| candidate.clone())
            })
            .or_else(|| cargo.selected_manifest().map(Path::to_owned))
            .or_else(|| packages.first().map(|(_, path)| path.clone()));
        let enabled = !self.cargo_libraries_busy() && self.job.is_none();
        ui.add_enabled_ui(enabled, |ui| {
            egui::ComboBox::from_id_salt("library-package")
                .selected_text(
                    packages
                        .iter()
                        .find(|(_, path)| Some(path) == manifest.as_ref())
                        .map_or("Choose package", |(name, _)| name),
                )
                .show_ui(ui, |ui| {
                    for (name, path) in &packages {
                        ui.selectable_value(&mut manifest, Some(path.clone()), name)
                            .on_hover_text(path.display().to_string());
                    }
                });
        });
        let Some(manifest) = manifest else {
            ui.weak("This workspace has no packages.");
            return;
        };
        self.select_cargo_library_manifest(&manifest);
        let dependencies = self
            .cargo_project
            .as_ref()
            .and_then(|cargo| {
                cargo
                    .packages()
                    .iter()
                    .find(|package| same_path(&package.manifest_path, &manifest))
            })
            .map(|package| package.dependencies.clone())
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.libraries.tab,
                Tab::Installed,
                "Project dependencies",
            );
            ui.selectable_value(&mut self.libraries.tab, Tab::Browse, "Browse crates.io");
        });
        ui.separator();
        if ui
            .add_enabled(enabled, egui::Button::new("Verify & reindex"))
            .on_hover_text("Reload Cargo.toml, resolve dependencies and index their nodes")
            .clicked()
        {
            self.start_cargo_library_job(manifest.clone(), None, ui.ctx());
        }
        ui.add_enabled_ui(enabled && !self.cargo_libraries_busy(), |ui| {
            match self.libraries.tab {
                Tab::Browse => {
                    if let Some(editing) = &self.libraries.cargo.editing {
                        ui.label(format!(
                            "Editing {} · {}",
                            editing.key,
                            editing.kind.label()
                        ));
                        if ui.small_button("Cancel edit").clicked() {
                            self.libraries.cargo.editing = None;
                            self.libraries.picker = Picker::default();
                        }
                    }
                    let editing = self.libraries.cargo.editing.is_some();
                    ui.add_enabled_ui(!editing, |ui| {
                        egui::ComboBox::from_id_salt("dependency-kind")
                            .selected_text(self.libraries.cargo.kind.label())
                            .show_ui(ui, |ui| {
                                for kind in DependencyKind::ALL {
                                    ui.selectable_value(
                                        &mut self.libraries.cargo.kind,
                                        kind,
                                        kind.label(),
                                    );
                                }
                            });
                        egui::ComboBox::from_id_salt("dependency-target")
                            .selected_text(
                                self.libraries
                                    .cargo
                                    .target
                                    .as_deref()
                                    .unwrap_or("All platforms"),
                            )
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.libraries.cargo.target,
                                    None,
                                    "All platforms",
                                );
                                let targets: std::collections::BTreeSet<_> = dependencies
                                    .iter()
                                    .filter_map(|dependency| dependency.target.clone())
                                    .collect();
                                for target in targets {
                                    ui.selectable_value(
                                        &mut self.libraries.cargo.target,
                                        Some(target.clone()),
                                        target,
                                    );
                                }
                            });
                    });
                    if let Some((name, dependency)) = self.libraries.picker.show(ui) {
                        let original = self
                            .libraries
                            .cargo
                            .editing
                            .as_ref()
                            .filter(|edit| edit.package == name);
                        let edit = DependencyEdit {
                            manifest: manifest.clone(),
                            kind: original.map_or(self.libraries.cargo.kind, |edit| edit.kind),
                            target: original.map_or_else(
                                || self.libraries.cargo.target.clone(),
                                |edit| edit.target.clone(),
                            ),
                            key: original.map_or_else(|| name.clone(), |edit| edit.key.clone()),
                            package: name,
                            dependency: Some(dependency),
                        };
                        self.start_cargo_library_job(manifest.clone(), Some(edit), ui.ctx());
                    }
                }
                Tab::Installed => {
                    if dependencies.is_empty() {
                        ui.weak("No dependencies yet.");
                        if ui.button("Add a library…").clicked() {
                            self.libraries.tab = Tab::Browse;
                        }
                    }
                    for (index, dependency) in dependencies.iter().enumerate() {
                        ui.push_id(index, |ui| {
                            self.cargo_dependency_row(ui, &manifest, dependency)
                        });
                    }
                }
            }
        });
        if self.job.is_some() {
            ui.weak("Stop Cargo before changing dependencies.");
        }
        if self.cargo_libraries_busy() {
            ui.spinner();
        }
        self.library_messages(ui);
    }

    fn cargo_dependency_row(
        &mut self,
        ui: &mut egui::Ui,
        manifest: &Path,
        dependency: &CargoDependency,
    ) {
        let key = dependency.rename.as_deref().unwrap_or(&dependency.name);
        let edit = DependencyEdit {
            manifest: manifest.to_owned(),
            kind: DependencyKind::from_metadata(dependency.kind.as_deref()),
            target: dependency.target.clone(),
            key: key.to_owned(),
            package: dependency.name.clone(),
            dependency: None,
        };
        ui.strong(format!("{key} {}", dependency.req));
        if key != dependency.name {
            ui.weak(format!("Package: {}", dependency.name));
        }
        ui.horizontal(|ui| {
            let registry = dependency.source.as_deref()
                == Some("registry+https://github.com/rust-lang/crates.io-index");
            if ui
                .add_enabled(
                    registry && !self.libraries.picker.is_loading(),
                    egui::Button::new("Edit"),
                )
                .on_disabled_hover_text("Version selection is available for crates.io dependencies")
                .clicked()
            {
                self.libraries.cargo.kind = edit.kind;
                self.libraries.cargo.target = edit.target.clone();
                self.libraries.cargo.editing = Some(edit.clone());
                self.libraries.tab = Tab::Browse;
                self.libraries.picker.choose(
                    dependency.name.clone(),
                    Some(Dependency {
                        version: dependency.req.clone(),
                        features: dependency.features.clone(),
                        default_features: dependency.uses_default_features,
                    }),
                    ui.ctx(),
                );
            }
            if ui.button("Remove").clicked() {
                self.start_cargo_library_job(manifest.to_owned(), Some(edit.clone()), ui.ctx());
            }
        });
        ui.label(format!(
            "{} · Default features: {}{}",
            edit.kind.label(),
            if dependency.uses_default_features {
                "on"
            } else {
                "off"
            },
            if dependency.optional {
                " · Optional"
            } else {
                ""
            }
        ));
        if let Some(target) = &dependency.target {
            ui.weak(target);
        }
        if let Some(path) = &dependency.path {
            ui.weak(path.display().to_string());
        } else if let Some(source) = &dependency.source
            && source.starts_with("git+")
        {
            ui.weak(source);
        }
        if !dependency.features.is_empty() {
            ui.label(format!("Features: {}", dependency.features.join(", ")));
        }
        ui.separator();
    }

    fn start_cargo_library_job(
        &mut self,
        manifest: PathBuf,
        edit: Option<DependencyEdit>,
        ctx: &egui::Context,
    ) {
        if self.cargo_libraries_busy() || self.job.is_some() {
            return;
        }
        let updating = edit.is_some();
        match cargo_dependencies::manage_dependencies(manifest.clone(), edit, ctx.clone()) {
            Ok(job) => {
                self.libraries.cargo.attempted = Some(manifest.clone());
                self.libraries.cargo.job = Some(CargoLibraryJob {
                    manifest,
                    updating,
                    receiver: job,
                });
                self.libraries.issues.clear();
                self.libraries.message =
                    "Resolving dependencies and indexing library documentation…".into();
            }
            Err(error) => self.libraries.message = format!("{error:#}"),
        }
    }

    pub(super) fn poll_cargo_libraries(&mut self) {
        let Some(job) = &self.libraries.cargo.job else {
            return;
        };
        let outcome = match job.receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Cargo dependency worker stopped"))
            }
        };
        let updating = job.updating;
        let current_package = self
            .libraries
            .cargo
            .manifest
            .as_deref()
            .is_some_and(|manifest| same_path(manifest, &job.manifest))
            && self.cargo_project.as_ref().is_some_and(|cargo| {
                cargo
                    .packages()
                    .iter()
                    .any(|package| same_path(&package.manifest_path, &job.manifest))
            });
        self.libraries.cargo.job = None;
        if !current_package {
            return;
        }
        match outcome {
            Ok(build) => {
                let Some(cargo) = &mut self.cargo_project else {
                    return;
                };
                if !same_path(cargo.root(), &build.project.workspace_root) {
                    return;
                }
                cargo.refresh_project(build.project);
                if !self
                    .libraries
                    .cargo
                    .manifest
                    .as_deref()
                    .is_some_and(|manifest| same_path(manifest, &build.manifest))
                {
                    return;
                }
                let nodes: usize = build
                    .index
                    .values()
                    .map(|library| library.functions.len())
                    .sum();
                self.libraries.index = build.index;
                self.libraries.issues = build.issues;
                self.libraries.cargo.editing = None;
                if updating {
                    self.libraries.tab = Tab::Installed;
                }
                self.libraries.message = format!("Cargo.toml refreshed · {nodes} nodes indexed");
                self.status = self.libraries.message.clone();
            }
            Err(error) => {
                self.libraries.message = if updating {
                    "Cargo could not apply these changes"
                } else {
                    "Library indexing failed"
                }
                .into();
                self.libraries.issues = vec![format!("{error:#}")];
                self.report(Err(error));
            }
        }
    }
}
