use std::path::{Path, PathBuf};

use eframe::egui;

use super::{CargoLibraries, DependencyKind, Editor, Picker, same_path};

impl Editor {
    pub(in crate::app::libraries) fn sync_cargo_libraries(&mut self, ctx: &egui::Context) {
        let Some(cargo) = &self.cargo_project else {
            if self.libraries.cargo.manifest.is_some() {
                self.libraries.cargo = CargoLibraries::default();
                self.libraries.index.clear();
                self.libraries.message.clear();
                self.libraries.issues.clear();
            }
            return;
        };
        let Some(active) = cargo
            .selected_manifest()
            .or_else(|| {
                cargo
                    .packages()
                    .first()
                    .map(|package| package.manifest_path.as_path())
            })
            .map(Path::to_owned)
        else {
            return;
        };
        if self
            .libraries
            .cargo
            .active_manifest
            .as_deref()
            .is_none_or(|previous| !same_path(previous, &active))
        {
            self.libraries.cargo.active_manifest = Some(active.clone());
            self.select_cargo_library_manifest(&active);
        }
        let Some(manifest) = self.libraries.cargo.manifest.clone() else {
            return;
        };
        if self.cargo_libraries_busy()
            || self.job.is_some()
            || self
                .libraries
                .cargo
                .attempted
                .as_deref()
                .is_some_and(|previous| same_path(previous, &manifest))
        {
            return;
        }
        // Remember failures too: retry through Verify & reindex, rather than on every frame.
        self.libraries.cargo.attempted = Some(manifest.clone());
        let dependencies = self
            .cargo_project
            .as_ref()
            .and_then(|cargo| {
                cargo
                    .packages()
                    .iter()
                    .find(|package| same_path(&package.manifest_path, &manifest))
            })
            .is_some_and(|package| !package.dependencies.is_empty());
        if dependencies {
            self.start_cargo_library_job(manifest, None, ctx);
        }
    }

    pub(super) fn select_cargo_library_manifest(&mut self, manifest: &Path) {
        if self
            .libraries
            .cargo
            .manifest
            .as_deref()
            .is_some_and(|previous| same_path(previous, manifest))
        {
            self.libraries.cargo.manifest = Some(manifest.to_owned());
            return;
        }
        self.libraries.cargo.manifest = Some(PathBuf::from(manifest));
        self.libraries.cargo.attempted = None;
        self.libraries.cargo.editing = None;
        self.libraries.cargo.target = None;
        self.libraries.cargo.kind = DependencyKind::Normal;
        self.libraries.picker = Picker::default();
        self.libraries.index.clear();
        self.libraries.message.clear();
        self.libraries.issues.clear();
    }
}
