use std::{
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use eframe::egui::{self, RichText, vec2};

use super::{Editor, Pane};
use crate::project;

#[derive(Default)]
pub(super) struct Explorer {
    root: Option<PathBuf>,
    folder: Option<PathBuf>,
    listing: Option<Listing>,
    reveal: bool,
    new_folder: Option<NewFolder>,
}

struct NewFolder {
    parent: PathBuf,
    name: String,
    error: String,
    focus: bool,
    rust_module: bool,
}

struct Listing {
    folder: PathBuf,
    entries: io::Result<Vec<Entry>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EntryKind {
    Folder,
    Graph,
    Manifest,
}

struct Entry {
    path: PathBuf,
    label: String,
    kind: EntryKind,
    deletable: bool,
}

impl Explorer {
    pub(super) fn folder_form_open(&self) -> bool {
        self.new_folder.is_some()
    }

    pub(super) fn use_project_root(&mut self) {
        self.root = None;
        self.folder = None;
        self.listing = None;
        self.reveal = false;
    }

    fn browse(&mut self, folder: PathBuf) {
        self.folder = Some(folder);
        self.listing = None;
        self.reveal = false;
    }
}

impl Editor {
    pub(super) fn refresh_explorer_listing(&mut self) {
        self.explorer.listing = None;
    }

    pub(super) fn reveal_active_in_explorer(&mut self) {
        let Some(folder) = self
            .rust_files
            .current_path()
            .or(self.path.as_deref())
            .and_then(Path::parent)
        else {
            return;
        };
        if self
            .explorer_root()
            .is_some_and(|root| folder.starts_with(root))
        {
            if self.explorer.folder.as_deref() != Some(folder) {
                self.explorer.browse(folder.to_path_buf());
            }
            self.explorer.reveal = true;
        }
    }

    pub(super) fn explorer_root(&self) -> Option<PathBuf> {
        self.explorer
            .root
            .clone()
            .or_else(|| {
                self.cargo_project
                    .as_ref()
                    .map(|cargo| cargo.root().to_path_buf())
            })
            .or_else(|| self.path.as_deref()?.parent().map(Path::to_path_buf))
    }

    pub(super) fn explorer_panel(&mut self, ui: &mut egui::Ui) {
        let root = self.explorer_root();
        let mut open_project = false;
        let mut new_file = false;
        let mut new_folder = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Find Rust file…")
                .on_hover_text("Ctrl+P")
                .clicked()
            {
                self.open_quick_open(ui.ctx(), false);
            }
            if self.cargo_project.is_some() && ui.button("New Rust File…").clicked() {
                new_file = true;
            }
            ui.menu_button("Folder", |ui| {
                if ui
                    .add_enabled(root.is_some(), egui::Button::new("New Folder…"))
                    .clicked()
                {
                    new_folder = true;
                    ui.close();
                }
                if ui.button("Open Project…").clicked() {
                    open_project = true;
                    ui.close();
                }
                if ui.button("Refresh folder").clicked() {
                    self.refresh_explorer_listing();
                    self.reload_module_calls();
                    ui.close();
                }
                if self.explorer.root.is_some()
                    && self.cargo_project.is_some()
                    && ui.button("Use Cargo workspace folder").clicked()
                {
                    self.explorer.use_project_root();
                    self.reveal_active_in_explorer();
                    ui.close();
                }
            });
        });
        if open_project {
            self.open_cargo_project();
        }
        let Some(root) = self.explorer_root() else {
            ui.weak("Open or create a Rust Blueprint project to browse its files.");
            return;
        };
        let folder = self
            .explorer
            .folder
            .as_deref()
            .filter(|folder| folder.starts_with(&root) && folder.is_dir())
            .unwrap_or(&root)
            .to_path_buf();
        if new_file {
            self.new_rust_module(folder.clone());
        }
        if new_folder {
            self.explorer.new_folder = Some(NewFolder {
                parent: folder.clone(),
                name: String::new(),
                error: String::new(),
                focus: true,
                rust_module: self
                    .cargo_project
                    .as_ref()
                    .is_some_and(|cargo| folder.starts_with(cargo.root())),
            });
        }
        let mut navigate = None;
        let parent = folder
            .parent()
            .filter(|parent| parent.starts_with(&root) && folder != root);
        let root_name = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy();
        let relative = folder.strip_prefix(&root).unwrap_or(&folder);
        let directory = std::iter::once(root_name)
            .chain(
                relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy()),
            )
            .collect::<Vec<_>>()
            .join(" / ");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if let Some(parent) = parent
                && up_button(ui)
                    .on_hover_text("Go to the parent folder")
                    .clicked()
            {
                navigate = Some(parent.to_path_buf());
            }
            ui.add(egui::Label::new(RichText::new(&directory).strong()).truncate())
                .on_hover_text(folder.display().to_string());
        });
        ui.separator();
        if self
            .explorer
            .listing
            .as_ref()
            .is_none_or(|listing| listing.folder != folder)
        {
            let target = self
                .cargo_project
                .as_ref()
                .map(|cargo| cargo.target_directory());
            self.explorer.listing = Some(Listing {
                entries: read_folder(&folder, target),
                folder,
            });
        }
        let mut open_entry = None;
        let mut connect = None;
        let mut delete = None;
        let mut rename = None;
        let reveal = std::mem::take(&mut self.explorer.reveal);
        if let Some(listing) = &self.explorer.listing {
            match &listing.entries {
                Ok(entries) => {
                    let current = self.rust_files.current_path().or(self.path.as_deref());
                    egui::ScrollArea::vertical()
                        .id_salt(("explorer-entries", &listing.folder))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            for entry in entries {
                                let selected = current == Some(entry.path.as_path());
                                let response = file_row(ui, entry, selected);
                                let can_connect = entry.kind == EntryKind::Graph
                                    && self.cargo_project.is_some()
                                    && entry
                                        .path
                                        .extension()
                                        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"));
                                if can_connect || entry.deletable {
                                    response.context_menu(|ui| {
                                        if entry.deletable && ui.button("Rename…").clicked() {
                                            rename = Some(entry.path.clone());
                                            ui.close();
                                        }
                                        if can_connect && ui.button("Connect as module…").clicked()
                                        {
                                            connect = Some(entry.path.clone());
                                            ui.close();
                                        }
                                        if can_connect && entry.deletable {
                                            ui.separator();
                                        }
                                        if entry.deletable
                                            && ui
                                                .add_enabled(
                                                    self.job.is_none(),
                                                    egui::Button::new(
                                                        if entry.kind == EntryKind::Folder {
                                                            "Delete Folder…"
                                                        } else {
                                                            "Delete File…"
                                                        },
                                                    ),
                                                )
                                                .clicked()
                                        {
                                            delete = Some((entry.kind, entry.path.clone()));
                                            ui.close();
                                        }
                                    });
                                }
                                if selected && reveal {
                                    response.scroll_to_me(None);
                                }
                                if response.clicked() {
                                    if entry.kind == EntryKind::Folder {
                                        navigate = Some(entry.path.clone());
                                    } else {
                                        open_entry = Some((entry.kind, entry.path.clone()));
                                    }
                                }
                            }
                            if entries.is_empty() {
                                ui.weak("No Rust files or folders here.");
                            }
                        });
                }
                Err(error) => {
                    ui.weak(format!("Could not list folder: {error}"));
                }
            }
        }
        if (navigate.is_some() || open_entry.is_some())
            && self.explorer.root.is_none()
            && self.cargo_project.is_none()
        {
            self.explorer.root = Some(root.clone());
        }
        if let Some(path) = rename {
            self.rename_explorer_entry(path);
        } else if let Some(path) = navigate {
            self.explorer.browse(path);
        } else if let Some((kind, path)) = open_entry {
            self.open_explorer_entry(kind, path);
        } else if let Some(path) = connect {
            self.connect_rust_module(path);
        } else if let Some((kind, path)) = delete {
            self.confirm_explorer_delete(kind, &path, root);
        }
    }

    fn confirm_explorer_delete(&mut self, kind: EntryKind, path: &Path, root: PathBuf) {
        let (title, message) = if kind == EntryKind::Folder {
            (
                "Delete folder",
                "Permanently delete this folder and everything inside it? Unsaved edits to those files will be discarded.",
            )
        } else {
            (
                "Delete file",
                "Permanently delete this file and discard any unsaved edits to it?",
            )
        };
        let confirmed = rfd::MessageDialog::new()
            .set_title(title)
            .set_level(rfd::MessageLevel::Warning)
            .set_description(format!("{message}\n\n{}", path.display()))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
            == rfd::MessageDialogResult::Yes;
        if confirmed {
            let result = if kind == EntryKind::Folder {
                self.delete_explorer_folder(path, root)
            } else {
                self.delete_explorer_file(path, root)
            };
            self.report(result);
        }
    }

    fn delete_explorer_file(&mut self, path: &Path, root: PathBuf) -> Result<()> {
        ensure!(self.job.is_none(), "Stop Cargo before deleting files");
        ensure!(
            path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("rs") || ext.eq_ignore_ascii_case("blueprint")
            }) && fs::symlink_metadata(path)?.is_file(),
            "Choose a Rust source or Blueprint file to delete"
        );
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
        {
            let identity = path.canonicalize()?;
            self.delete_source_path(
                |candidate| candidate == identity,
                || {
                    ensure!(
                        path.canonicalize()? == identity,
                        "The file moved during deletion"
                    );
                    fs::remove_file(path)
                        .with_context(|| format!("Could not delete {}", path.display()))
                },
            )?;
            let views = super::rust_files::view_path(&identity);
            if views.is_file() {
                fs::remove_file(&views)
                    .with_context(|| format!("Could not remove {}", views.display()))?;
            }
        } else {
            fs::remove_file(path)
                .with_context(|| format!("Could not delete {}", path.display()))?;
            if self.path.as_deref() == Some(path) {
                self.replace(crate::graph::Graph::empty(), None);
            }
        }
        self.finish_explorer_delete(path, root);
        Ok(())
    }

    fn delete_explorer_folder(&mut self, path: &Path, root: PathBuf) -> Result<()> {
        ensure!(self.job.is_none(), "Stop Cargo before deleting folders");
        let explorer_root = root.canonicalize()?;
        let identity = path.canonicalize()?;
        let parent = path
            .parent()
            .context("Missing parent folder")?
            .canonicalize()?;
        let name = path.file_name().context("Missing folder name")?;
        ensure!(
            fs::symlink_metadata(path)?.is_dir()
                && identity == parent.join(name)
                && identity != explorer_root
                && identity.starts_with(&explorer_root),
            "Choose a regular folder inside the Explorer root"
        );
        let absolute = std::path::absolute(path)?;
        let removed =
            |candidate: &Path| candidate.starts_with(&identity) || candidate.starts_with(&absolute);
        let close_blueprint = self.path.as_ref().is_some_and(|path| {
            path.canonicalize().is_ok_and(|path| removed(&path))
                || std::path::absolute(path).is_ok_and(|path| removed(&path))
        });
        // Stage the folder so a partial cleanup cannot leave files at their old module paths.
        let staged = tempfile::Builder::new()
            .prefix(".rust-blueprint-delete-")
            .tempdir_in(&parent)?;
        let staged_path = staged.path().to_owned();
        ensure!(
            staged_path.parent() == Some(parent.as_path()),
            "Invalid temporary folder location"
        );
        self.delete_source_path(removed, || {
            ensure!(
                path.canonicalize()? == identity && fs::symlink_metadata(path)?.is_dir(),
                "The folder moved during deletion"
            );
            fs::rename(&identity, staged_path.join(name))
                .with_context(|| format!("Could not move {} for deletion", path.display()))
        })?;
        if close_blueprint {
            self.replace(crate::graph::Graph::empty(), None);
        }
        self.finish_explorer_delete(path, root);
        staged.close().with_context(|| {
            format!(
                "Removed {} from the project. Some entries could not be deleted and remain in {}",
                path.display(),
                staged_path.display()
            )
        })
    }

    fn finish_explorer_delete(&mut self, path: &Path, root: PathBuf) {
        if (self.cargo_project.is_none() && self.explorer.root.is_none())
            || self.explorer_root().as_ref() != Some(&root)
        {
            self.explorer.root = Some(root);
        }
        if let Some(folder) = path.parent() {
            self.explorer.browse(folder.to_owned());
        }
        self.status = format!("Deleted {}", path.display());
    }

    pub(super) fn show_folder_form(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.explorer.new_folder.take() else {
            return;
        };
        let mut create = false;
        let modal = egui::Modal::new(egui::Id::new("explorer-new-folder")).show(ctx, |ui| {
            ui.set_width(370.0);
            ui.heading("New Folder");
            let location = form.parent.display().to_string();
            ui.add(egui::Label::new(&location).truncate())
                .on_hover_text(&location);
            let label = ui.label("Folder name");
            let edit = ui
                .add(egui::TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY))
                .labelled_by(label.id);
            if std::mem::take(&mut form.focus) {
                edit.request_focus();
            }
            if edit.changed() {
                form.error.clear();
            }
            if self
                .cargo_project
                .as_ref()
                .is_some_and(|cargo| form.parent.starts_with(cargo.root()))
                && ui
                    .checkbox(&mut form.rust_module, "Create and connect mod.rs")
                    .changed()
            {
                form.error.clear();
            }
            if !form.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &form.error);
            }
            let enter = edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = !form.name.trim().is_empty();
                create = ui.add_enabled(ready, egui::Button::new("Create")).clicked()
                    || (ready && enter);
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
            });
        });
        if modal.should_close() {
            return;
        }
        if create {
            match self.create_explorer_folder(&form.parent, form.name.trim(), form.rust_module) {
                Ok(()) => return,
                Err(error) => form.error = format!("{error:#}"),
            }
        }
        self.explorer.new_folder = Some(form);
    }

    fn create_explorer_folder(
        &mut self,
        parent: &Path,
        name: &str,
        rust_module: bool,
    ) -> Result<()> {
        let name = Path::new(name);
        ensure!(
            name.file_name() == Some(name.as_os_str()),
            "Enter a single folder name"
        );
        let folder = parent.join(name);
        fs::create_dir(&folder)
            .with_context(|| format!("Could not create {}", folder.display()))?;
        if rust_module && let Err(error) = self.create_folder_module(&folder) {
            fs::remove_dir(&folder).with_context(|| {
                format!("Could not remove {} after {error:#}", folder.display())
            })?;
            return Err(error);
        }
        if self.cargo_project.is_none() && self.explorer.root.is_none() {
            self.explorer.root = self.explorer_root();
        }
        self.explorer.browse(folder);
        Ok(())
    }

    fn open_explorer_entry(&mut self, kind: EntryKind, path: PathBuf) {
        match kind {
            EntryKind::Manifest => self.preview_manifest(path),
            EntryKind::Graph
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("rs")) =>
            {
                self.open_rust_path(path);
            }
            EntryKind::Graph => {
                if self.path.as_deref() == Some(path.as_path()) {
                    self.workspace.open(Pane::Graph);
                } else if self.confirm_discard() {
                    match project::open_with(&path, &self.plugins) {
                        Ok(graph) => {
                            self.replace(graph, Some(path));
                            self.reveal_active_in_explorer();
                            self.workspace.open(Pane::Graph);
                        }
                        Err(error) => self.report(Err(error)),
                    }
                }
            }
            EntryKind::Folder => self.explorer.browse(path),
        }
    }
}

fn up_button(ui: &mut egui::Ui) -> egui::Response {
    let icon = egui::Id::new("up-arrow");
    let button = egui::Button::new((egui::Atom::custom(icon, vec2(11.0, 12.0)), "Up"))
        .small()
        .atom_ui(ui);
    if let Some(rect) = button.rect(icon) {
        let center = rect.center();
        let tip = center + vec2(0.0, -4.0);
        let stroke = egui::Stroke::new(1.5_f32, ui.style().interact(&button.response).text_color());
        ui.painter()
            .line_segment([tip, center + vec2(0.0, 4.0)], stroke);
        ui.painter().add(egui::Shape::line(
            vec![center + vec2(-3.5, -0.5), tip, center + vec2(3.5, -0.5)],
            stroke,
        ));
    }
    button.response
}

fn file_row(ui: &mut egui::Ui, entry: &Entry, selected: bool) -> egui::Response {
    ui.push_id(&entry.path, |ui| {
        let icon = egui::Id::new("folder-icon");
        let label = RichText::new(&entry.label);
        let button = match entry.kind {
            EntryKind::Folder => egui::Button::selectable(
                selected,
                (egui::Atom::custom(icon, vec2(14.0, 12.0)), label.strong()),
            ),
            EntryKind::Graph | EntryKind::Manifest => egui::Button::selectable(selected, label),
        };
        let row = button
            .min_size(vec2(ui.available_width(), 24.0))
            .truncate()
            .atom_ui(ui);
        if let Some(rect) = row.rect(icon) {
            let outline = [
                (-6.0, -4.5),
                (-1.8, -4.5),
                (0.0, -2.5),
                (6.0, -2.5),
                (6.0, 4.5),
                (-6.0, 4.5),
            ];
            ui.painter().add(egui::Shape::closed_line(
                outline
                    .into_iter()
                    .map(|(x, y)| rect.center() + vec2(x, y))
                    .collect(),
                egui::Stroke::new(1.5_f32, egui::Color32::from_rgb(211, 166, 103)),
            ));
        }
        row.response
    })
    .inner
    .on_hover_text(entry.path.display().to_string())
}

fn read_folder(folder: &Path, target: Option<&Path>) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let label = name.to_string_lossy();
        let path = entry.path();
        if label.starts_with('.') || label == "target" || target == Some(path.as_path()) {
            continue;
        }
        let file_type = entry.file_type()?;
        let kind = if file_type.is_dir() {
            EntryKind::Folder
        } else if label == "Cargo.toml" {
            EntryKind::Manifest
        } else if path.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("rs") || ext.eq_ignore_ascii_case("blueprint")
        }) {
            EntryKind::Graph
        } else {
            continue;
        };
        entries.push(Entry {
            path,
            label: label.into_owned(),
            kind,
            deletable: kind == EntryKind::Folder
                || (kind == EntryKind::Graph && file_type.is_file()),
        });
    }
    entries.sort_by_key(|entry| (entry.kind, entry.label.to_lowercase()));
    Ok(entries)
}

pub(super) fn rust_paths(root: &Path, target: Option<&Path>) -> io::Result<(Vec<PathBuf>, usize)> {
    let mut paths = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    let mut skipped = 0;
    while let Some(folder) = folders.pop() {
        match read_folder(&folder, target) {
            Ok(entries) => {
                for entry in entries {
                    match entry.kind {
                        EntryKind::Folder => folders.push(entry.path),
                        EntryKind::Graph
                            if entry
                                .path
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("rs")) =>
                        {
                            paths.push(entry.path);
                        }
                        EntryKind::Graph | EntryKind::Manifest => {}
                    }
                }
            }
            Err(error) if folder == root => return Err(error),
            Err(_) => skipped += 1,
        }
    }
    paths.sort_unstable();
    Ok((paths, skipped))
}

#[cfg(test)]
mod tests;
