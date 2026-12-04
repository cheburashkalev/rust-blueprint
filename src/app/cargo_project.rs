use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use eframe::egui;

use super::{Editor, Pane};
use crate::{
    graph::Graph,
    project::{self, CargoProject},
};

pub(super) struct OpenCargoProject {
    project: CargoProject,
    selection: Option<(usize, usize)>,
    source: Option<Source>,
}

struct Source {
    path: PathBuf,
    text: String,
}

impl OpenCargoProject {
    pub(super) fn root(&self) -> &Path {
        &self.project.workspace_root
    }

    pub(super) fn target_directory(&self) -> &Path {
        &self.project.target_directory
    }

    pub(super) fn module_roots(&self) -> impl Iterator<Item = &Path> {
        self.selection.into_iter().flat_map(|(p, t)| {
            let targets = &self.project.packages[p].targets;
            std::iter::once(targets[t].src_path.as_path()).chain(
                targets
                    .iter()
                    .enumerate()
                    .filter(move |(i, _)| *i != t)
                    .map(|(_, target)| target.src_path.as_path()),
            )
        })
    }

    pub(super) fn target_sources(&self) -> impl Iterator<Item = &Path> {
        self.project.packages.iter().flat_map(|package| {
            package
                .targets
                .iter()
                .map(|target| target.src_path.as_path())
        })
    }

    pub(super) fn refresh_target_selection(&mut self) {
        if let Some((p, t)) = self.selection {
            let targets = &self.project.packages[p].targets;
            if !targets[t].src_path.is_file() {
                self.selection = targets
                    .iter()
                    .position(|target| target.src_path.is_file())
                    .map(|t| (p, t));
            }
        }
    }

    fn select_for_source(&mut self, source: &Path, manifest: &Path) -> bool {
        let Some(p) = self
            .project
            .packages
            .iter()
            .position(|package| same_path(&package.manifest_path, manifest))
        else {
            return same_path(&self.root().join("Cargo.toml"), manifest);
        };
        let package = &self.project.packages[p];
        if let Some(t) = package
            .targets
            .iter()
            .position(|target| same_path(&target.src_path, source))
        {
            self.selection = Some((p, t));
        } else if self.selection.is_none_or(|(current, _)| current != p) {
            self.selection = self.project.preferred_target(&package.manifest_path);
        }
        self.refresh_target_selection();
        true
    }
    pub(super) fn action(&self) -> &'static str {
        match self.selection {
            Some((p, t)) if self.project.packages[p].targets[t].run_flag().is_some() => "Run",
            _ => "Check",
        }
    }

    pub(super) fn run(&self, ctx: &egui::Context) -> Result<project::RunJob> {
        let (p, t) = self.selection.context("Select a Cargo target first")?;
        let package = &self.project.packages[p];
        let target = &package.targets[t];
        project::run_cargo(
            package.command(target)?,
            self.root().to_owned(),
            self.project.self_run_target(target),
            ctx.clone(),
        )
    }

    pub(super) fn check(&self, ctx: &egui::Context) -> Result<project::RunJob> {
        project::check_cargo(
            self.project.check_command(),
            self.root().to_owned(),
            ctx.clone(),
        )
    }

    pub(super) fn has_target(&self) -> bool {
        self.selection.is_some()
    }

    pub(super) fn packages(&self) -> &[project::CargoPackage] {
        &self.project.packages
    }

    pub(super) fn selected_manifest(&self) -> Option<&Path> {
        self.selection
            .map(|(p, _)| self.project.packages[p].manifest_path.as_path())
    }

    pub(super) fn refresh_project(&mut self, project: CargoProject) {
        let selected = self
            .selection
            .map(|(p, t)| self.project.packages[p].targets[t].src_path.clone());
        self.selection = selected
            .and_then(|path| {
                project
                    .packages
                    .iter()
                    .enumerate()
                    .find_map(|(p, package)| {
                        package
                            .targets
                            .iter()
                            .position(|target| target.src_path == path)
                            .map(|t| (p, t))
                    })
            })
            .or_else(|| project.preferred_target(&project.workspace_root.join("Cargo.toml")));
        self.project = project;
        if let Some(source) = &mut self.source
            && let Ok(text) = fs::read_to_string(&source.path)
        {
            source.text = text;
        }
    }

    pub(super) fn source(&self) -> Option<(&Path, &str)> {
        self.source
            .as_ref()
            .map(|source| (source.path.as_path(), source.text.as_str()))
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right
        || left
            .canonicalize()
            .is_ok_and(|left| right.canonicalize().is_ok_and(|right| left == right))
}

impl Editor {
    pub(super) fn source_manifest(source: &Path) -> Result<PathBuf> {
        std::path::absolute(source)?
            .ancestors()
            .skip(1)
            .map(|dir| dir.join("Cargo.toml"))
            .find(|candidate| candidate.is_file())
            .context("Open a .rs file belonging to a Rust Blueprint project.")
    }

    pub(super) fn check_source_project(&self, source: &Path) -> Result<()> {
        let manifest = Self::source_manifest(source)?;
        if self.cargo_project.as_ref().is_some_and(|cargo| {
            cargo
                .packages()
                .iter()
                .any(|p| same_path(&p.manifest_path, &manifest))
        }) {
            return Ok(());
        }
        CargoProject::open_blueprint(&manifest).map(|_| ())
    }

    pub(super) fn attach_cargo_for_source(&mut self, source: &Path) -> Result<()> {
        let manifest = Self::source_manifest(source)?;
        if let Some(cargo) = &mut self.cargo_project
            && cargo.select_for_source(source, &manifest)
        {
            return Ok(());
        }
        let project = CargoProject::open_blueprint(&manifest)?;
        self.explorer.use_project_root();
        let selection = project.preferred_target(&manifest);
        let mut cargo = OpenCargoProject {
            project,
            selection,
            source: None,
        };
        cargo.select_for_source(source, &manifest);
        self.recent_projects.remember(&cargo.project);
        self.cargo_project = Some(cargo);
        self.invalidate_cargo_libraries();
        Ok(())
    }

    pub(super) fn cargo_targets_menu(&mut self, ui: &mut egui::Ui) {
        let Some(cargo) = &mut self.cargo_project else {
            return;
        };
        let mut changed = false;
        ui.menu_button("Cargo target", |ui| {
            for (p, package) in cargo.project.packages.iter().enumerate() {
                ui.menu_button(format!("{} {}", package.name, package.version), |ui| {
                    for (t, target) in package.targets.iter().enumerate() {
                        if !target.src_path.is_file() {
                            continue;
                        }
                        if ui
                            .selectable_label(
                                cargo.selection == Some((p, t)),
                                format!("{} · {}", target.name, target.kind.join(", ")),
                            )
                            .clicked()
                        {
                            cargo.selection = Some((p, t));
                            changed = true;
                            ui.close();
                        }
                    }
                });
            }
        });
        if changed {
            self.refresh_module_calls();
        }
    }

    pub(super) fn preview_manifest(&mut self, path: PathBuf) {
        self.problem_source = None;
        if let Some(cargo) = &mut self.cargo_project {
            match fs::read_to_string(&path)
                .with_context(|| format!("Could not read {}", path.display()))
            {
                Ok(text) => {
                    cargo.source = Some(Source { path, text });
                    self.workspace.open(Pane::Source);
                }
                Err(error) => self.report(Err(error)),
            }
        } else {
            self.open_cargo_manifest(&path);
        }
    }
    pub(super) fn clear_manifest_preview(&mut self) {
        if let Some(cargo) = &mut self.cargo_project {
            cargo.source = None;
        }
    }

    pub(super) fn open_cargo_project(&mut self) {
        let Some(manifest) = rfd::FileDialog::new()
            .set_title("Open Rust Blueprint project - Select Cargo.toml")
            .add_filter("Cargo manifest", &["toml"])
            .set_file_name("Cargo.toml")
            .pick_file()
        else {
            return;
        };
        self.open_cargo_manifest(&manifest);
    }

    pub(super) fn open_cargo_manifest(&mut self, manifest: &Path) {
        if !self.rust_files.has_file() && !self.confirm_discard() {
            return;
        }
        let result = self.load_cargo_manifest(manifest);
        self.report(result);
    }

    pub(super) fn load_cargo_manifest(&mut self, manifest: &Path) -> Result<()> {
        let manifest = std::path::absolute(manifest)?;
        anyhow::ensure!(
            manifest.is_file(),
            "Cargo.toml was not found at {}",
            manifest.display()
        );
        let project = CargoProject::open_blueprint(&manifest)?;
        let selection = project.preferred_target(&manifest);
        let source_path = selection.map(|(p, t)| project.packages[p].targets[t].src_path.clone());
        if !self.rust_files.has_file() {
            self.replace(Graph::empty(), None);
        }
        self.job = None;
        self.problems = None;
        self.problem_source = None;
        self.compiled_problems = None;
        self.console = format!("Opened {}\n", manifest.display());
        self.status = "Cargo project opened".into();
        self.recent_projects.remember(&project);
        self.cargo_project = Some(OpenCargoProject {
            project,
            selection,
            source: None,
        });
        self.invalidate_cargo_libraries();
        self.explorer.use_project_root();
        self.workspace.open(Pane::Graph);
        if let Some(path) = source_path {
            self.open_rust_files(vec![path]);
        }
        Ok(())
    }
}
