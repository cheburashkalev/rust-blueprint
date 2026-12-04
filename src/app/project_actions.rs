use std::path::PathBuf;

use eframe::egui;
use serde::{Deserialize, Serialize};

use super::Editor;
use crate::project::{self, CargoProject, ProjectKind};

const RECENT_KEY: &str = "recent-cargo-projects-v1";
const RECENT_LIMIT: usize = 12;

#[derive(Default)]
pub(super) struct RecentProjects(Vec<RecentProject>);

#[derive(Serialize, Deserialize)]
struct RecentProject {
    name: String,
    manifest: PathBuf,
}

impl RecentProjects {
    pub(super) fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut entries: Vec<RecentProject> = storage
            .and_then(|storage| eframe::get_value(storage, RECENT_KEY))
            .unwrap_or_default();
        entries.retain(|entry| CargoProject::is_blueprint_manifest(&entry.manifest));
        Self(entries)
    }

    pub(super) fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, RECENT_KEY, &self.0);
    }

    pub(super) fn remember(&mut self, project: &CargoProject) {
        let manifest = project.workspace_root.join("Cargo.toml");
        let name = project
            .packages
            .iter()
            .find(|package| package.manifest_path == manifest)
            .map(|package| package.name.clone())
            .unwrap_or_else(|| {
                project
                    .workspace_root
                    .file_name()
                    .unwrap_or(project.workspace_root.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            });
        self.0.retain(|entry| entry.manifest != manifest);
        self.0.insert(0, RecentProject { name, manifest });
        self.0.truncate(RECENT_LIMIT);
    }
}

pub(super) struct NewProject {
    name: String,
    parent: Option<PathBuf>,
    kind: ProjectKind,
    error: String,
    focus_name: bool,
}

impl Editor {
    pub(super) fn cargo_project_actions(&mut self, ui: &mut egui::Ui) {
        if ui.button("New Project…").clicked() {
            ui.close();
            self.new_project = Some(NewProject {
                name: String::new(),
                parent: None,
                kind: ProjectKind::Binary,
                error: String::new(),
                focus_name: true,
            });
        }
        if ui.button("Open Project…").clicked() {
            ui.close();
            self.open_cargo_project();
        }
        let recent = ui
            .menu_button("Recent Projects", |ui| {
                if self.recent_projects.0.is_empty() {
                    ui.weak("No projects opened yet.");
                }
                self.recent_projects.0.iter().find_map(|entry| {
                    ui.button(&entry.name)
                        .on_hover_text(entry.manifest.display().to_string())
                        .clicked()
                        .then(|| entry.manifest.clone())
                })
            })
            .inner
            .flatten();
        if let Some(manifest) = recent {
            ui.close();
            self.open_cargo_manifest(&manifest);
        }
    }

    pub(super) fn show_new_project(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.new_project.take() else {
            return;
        };
        let mut action = ProjectAction::None;
        let modal = egui::Modal::new(egui::Id::new("new-cargo-project")).show(ctx, |ui| {
            ui.set_width(430.0);
            ui.heading("New Project");
            ui.add_space(6.0);
            let name_label = ui.label("Package name");
            let name = ui
                .add(
                    egui::TextEdit::singleline(&mut form.name)
                        .hint_text("my-project")
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(name_label.id);
            if std::mem::take(&mut form.focus_name) {
                name.request_focus();
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut form.kind, ProjectKind::Binary, "Application");
                ui.selectable_value(&mut form.kind, ProjectKind::Library, "Library");
                ui.selectable_value(&mut form.kind, ProjectKind::HttpApi, "HTTP API");
            });
            ui.add_space(4.0);
            ui.label("Parent folder");
            ui.horizontal(|ui| {
                if ui.button("Browse…").clicked() {
                    action = ProjectAction::Browse;
                }
                if let Some(parent) = &form.parent {
                    let path = parent.display().to_string();
                    ui.add(egui::Label::new(&path).truncate())
                        .on_hover_text(&path);
                } else {
                    ui.weak("Choose where to create the project.");
                }
            });
            if let Some(parent) = &form.parent
                && !form.name.trim().is_empty()
            {
                let path = parent.join(form.name.trim()).display().to_string();
                ui.add(egui::Label::new(egui::RichText::new(&path).weak()).truncate())
                    .on_hover_text(&path);
            }
            if !form.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &form.error);
            }
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = form.parent.is_some() && !form.name.trim().is_empty();
                if ui.add_enabled(ready, egui::Button::new("Create")).clicked() {
                    action = ProjectAction::Create;
                }
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
            });
        });
        if modal.should_close() {
            return;
        }
        match action {
            ProjectAction::Browse => {
                let mut dialog = rfd::FileDialog::new().set_title("Choose project parent folder");
                if let Some(parent) = form.parent.clone().or_else(|| self.explorer_root()) {
                    dialog = dialog.set_directory(parent);
                }
                if let Some(parent) = dialog.pick_folder() {
                    form.parent = Some(parent);
                    form.error.clear();
                }
            }
            ProjectAction::Create => {
                if let Some(parent) = &form.parent
                    && (self.rust_files.has_file() || self.confirm_discard())
                {
                    match project::create_cargo_project(parent, form.name.trim(), form.kind) {
                        Ok(manifest) => {
                            let result = self.load_cargo_manifest(&manifest).map_err(|error| {
                                error.context(format!(
                                    "Project created at {} but could not be opened",
                                    manifest.display()
                                ))
                            });
                            self.report(result);
                            return;
                        }
                        Err(error) => form.error = format!("{error:#}"),
                    }
                }
            }
            ProjectAction::None => {}
        }
        self.new_project = Some(form);
    }
}

enum ProjectAction {
    None,
    Browse,
    Create,
}

#[cfg(test)]
#[path = "project_actions_tests.rs"]
mod tests;
