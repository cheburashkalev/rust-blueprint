use super::{Editor, RustFile, document::persist_checked_source};
use anyhow::{Context, Result, bail, ensure};
use eframe::egui;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
};

mod analyzer;
mod commit;
mod paths;
#[cfg(test)]
mod tests;

struct Edit {
    path: PathBuf,
    before: String,
    after: String,
}

enum Target {
    Function(PathBuf, usize),
    Type(PathBuf, String),
    Path(PathBuf),
}

pub(super) struct RenameForm {
    target: Target,
    original: String,
    name: String,
    error: String,
    focus: bool,
    pending: Option<mpsc::Receiver<Result<Vec<Edit>>>>,
}

impl RenameForm {
    fn new(target: Target, name: &str) -> Self {
        Self {
            target,
            original: name.into(),
            name: name.into(),
            error: String::new(),
            focus: true,
            pending: None,
        }
    }
}

impl Editor {
    pub(in crate::app) fn rename_open(&self) -> bool {
        self.rust_files.rename.is_some()
    }

    pub(super) fn rename_function(&mut self, index: usize) {
        if let Some(file) = self.rust_files.active.map(|i| &self.rust_files.files[i])
            && let Some(function) = file.functions.items.get(index)
        {
            self.rust_files.rename = Some(RenameForm::new(
                Target::Function(file.identity.clone(), index),
                leaf(&function.name),
            ));
        }
    }

    pub(super) fn rename_type(&mut self, path: String) {
        if let Some(file) = self.rust_files.active.map(|i| &self.rust_files.files[i]) {
            let name = leaf(&path).to_owned();
            self.rust_files.rename = Some(RenameForm::new(
                Target::Type(file.identity.clone(), path),
                &name,
            ));
        }
    }

    pub(in crate::app) fn rename_explorer_entry(&mut self, path: PathBuf) {
        if let Some(name) = path.file_name().and_then(|s| s.to_str()).map(str::to_owned) {
            self.rust_files.rename = Some(RenameForm::new(Target::Path(path), &name));
        }
    }

    pub(in crate::app) fn show_rename(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.rust_files.rename.take() else {
            return;
        };
        let mut submit = false;
        let mut cancel = false;
        egui::Modal::new("rename-symbol-or-path".into()).show(ctx, |ui| {
            ui.set_min_width(310.0);
            ui.heading(format!("Rename {}", form.original));
            if form.pending.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Finding references…");
                });
            } else {
                let response = ui.text_edit_singleline(&mut form.name);
                if std::mem::take(&mut form.focus) {
                    response.request_focus();
                }
                if self.rust_changes_pending() {
                    ui.label("Open Rust changes will be saved before renaming.");
                }
                if !form.error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &form.error);
                }
                let valid = !form.name.trim().is_empty()
                    && form.name.trim() != form.original
                    && self.job.is_none();
                submit = valid && ui.input(|i| i.key_pressed(egui::Key::Enter));
                submit |= ui.add_enabled(valid, egui::Button::new("Rename")).clicked();
            }
            cancel =
                ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
        });
        if cancel {
            return;
        }
        let result = (|| -> Result<bool> {
            if let Some(rx) = &form.pending {
                match rx.try_recv() {
                    Ok(result) => {
                        form.pending = None;
                        self.commit_rename(result?, None)?;
                        return Ok(true);
                    }
                    Err(mpsc::TryRecvError::Empty) => return Ok(false),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        form.pending = None;
                        bail!("Rename worker stopped");
                    }
                }
            }
            if !submit {
                return Ok(false);
            }
            self.start_rename(&mut form, ctx)
        })();
        match result {
            Ok(true) => {
                if let Target::Type(_, key) = form.target
                    && self.rust_files.selected_type.as_ref() == Some(&key)
                {
                    let mut renamed = key;
                    renamed.truncate(renamed.len() - form.original.len());
                    renamed.push_str(form.name.trim());
                    self.rust_files.selected_type = Some(renamed);
                }
                self.status = format!("Renamed {} to {}", form.original, form.name.trim());
            }
            other => {
                if let Err(error) = other {
                    form.error = format!("{error:#}");
                }
                self.rust_files.rename = Some(form);
            }
        }
    }

    fn start_rename(&mut self, form: &mut RenameForm, ctx: &egui::Context) -> Result<bool> {
        ensure!(self.job.is_none(), "Stop Cargo before renaming");
        let name = form.name.trim();
        if !matches!(form.target, Target::Path(_)) {
            syn::parse_str::<syn::Ident>(name).context("Enter a valid Rust identifier")?;
        }
        if self.rust_changes_pending() {
            self.save_rust(true)?;
        }
        if let Target::Path(path) = &form.target {
            let (new, edits) = paths::plan(self, path, name)?;
            self.commit_rename(edits, Some((&path.canonicalize()?, &new)))?;
            return Ok(true);
        }
        let active = self.rust_files.active.context("Open a Rust file first")?;
        let file = &self.rust_files.files[active];
        let (path, offset) = match &form.target {
            Target::Function(path, index) => {
                let item = file
                    .functions
                    .items
                    .get(*index)
                    .context("Function no longer exists")?;
                ensure!(
                    !file
                        .functions
                        .items
                        .iter()
                        .any(|f| f.module_path() == item.module_path()
                            && f.owner == item.owner
                            && leaf(&f.name) == name),
                    "This function name already exists"
                );
                (path, item.name_offset)
            }
            Target::Type(path, key) => {
                let item = file
                    .functions
                    .types
                    .iter()
                    .find(|t| t.name == *key)
                    .context("Type no longer exists")?;
                ensure!(
                    !file
                        .functions
                        .types
                        .iter()
                        .any(|t| t.scope == item.scope && leaf(&t.name) == name),
                    "This type name already exists"
                );
                (path, item.name_offset)
            }
            Target::Path(_) => bail!("Expected a Rust declaration"),
        };
        ensure!(
            *path == file.identity
                && file
                    .source
                    .get(offset..)
                    .is_some_and(|s| s.starts_with(&form.original)),
            "The selected declaration changed"
        );
        ensure!(
            fs::read_to_string(path)? == file.source,
            "Source changed on disk. Reopen the file before renaming."
        );
        let (path, source, name, ctx) = (
            path.to_owned(),
            file.source.clone(),
            name.to_owned(),
            ctx.clone(),
        );
        let (tx, rx) = mpsc::channel();
        let session = self.analyzer_snapshot(&ctx)?;
        std::thread::Builder::new()
            .name("rust-rename".into())
            .spawn(move || {
                let result = analyzer::plan(&session, &path, &source, offset, &name);
                let _ = tx.send(result);
                ctx.request_repaint();
            })?;
        form.pending = Some(rx);
        Ok(false)
    }
}

fn leaf(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}
