use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use eframe::egui;

use super::Editor;
use crate::{
    project::rust_modules::{ModuleTree, declaration},
    rust_nodes::RustFunction,
};

const FILE_TEMPLATE: &str = "pub(crate) fn run() {\n}\n";

#[derive(Default)]
pub(super) struct ModuleCatalog {
    pub(super) trees: BTreeMap<PathBuf, ModuleTree>,
    pub(super) calls: Vec<RustFunction>,
}

pub(super) struct ModuleForm {
    file: ModuleFile,
    parent: Option<PathBuf>,
    error: String,
    focus: bool,
}

enum ModuleFile {
    New { folder: PathBuf, name: String },
    Existing(PathBuf),
}

impl Editor {
    pub(in crate::app) fn refresh_module_calls(&mut self) {
        let inline = self
            .rust_files
            .current_function()
            .map(|func| func.module_path().to_vec());
        let catalog = &mut self.rust_files.module_catalog;
        catalog.calls.clear();
        if let (Some(cargo), Some(active), Some(inline)) =
            (&self.cargo_project, self.rust_files.active, inline)
        {
            let source = &self.rust_files.files[active].identity;
            let roots: Vec<_> = cargo.module_roots().collect();
            catalog
                .trees
                .retain(|path, _| roots.contains(&path.as_path()));
            for root in roots {
                let tree = catalog
                    .trees
                    .entry(root.to_owned())
                    .or_insert_with(|| ModuleTree::read(root, cargo.root()));
                if let Some(calls) = tree.calls_from(source, &inline) {
                    catalog.calls = calls;
                    break;
                }
            }
        }
    }

    pub(in crate::app) fn reload_module_calls(&mut self) {
        self.rust_files.inference.invalidate();
        self.rust_files.module_catalog.trees.clear();
        self.refresh_module_calls();
    }

    pub(in crate::app) fn create_folder_module(&mut self, folder: &Path) -> Result<()> {
        let Some(cargo) = &self.cargo_project else {
            return Ok(());
        };
        if !folder
            .canonicalize()?
            .starts_with(cargo.root().canonicalize()?)
        {
            return Ok(());
        }
        let directory = folder.parent().context("Missing module folder")?;
        let parent = self
            .module_parents(None, Some(directory))
            .into_iter()
            .next()
            .context("Open a Rust crate to connect the new module folder")?;
        self.apply_module_file(
            &ModuleFile::New {
                folder: folder.to_owned(),
                name: "mod.rs".into(),
            },
            Some(&parent),
        )?;
        self.refresh_module_calls();
        Ok(())
    }

    pub(in crate::app) fn new_rust_module(&mut self, folder: PathBuf) {
        self.open_module_form(
            ModuleFile::New {
                folder,
                name: String::new(),
            },
            true,
        );
    }

    pub(in crate::app) fn connect_rust_module(&mut self, path: PathBuf) {
        self.open_module_form(ModuleFile::Existing(path), false);
    }

    pub(in crate::app) fn module_form_open(&self) -> bool {
        self.rust_files.module_form.is_some()
    }

    fn open_module_form(&mut self, file: ModuleFile, focus: bool) {
        let parent = self.parents_for_module_file(&file).into_iter().next();
        self.rust_files.module_form = Some(ModuleForm {
            file,
            parent,
            error: String::new(),
            focus,
        });
    }

    fn parents_for_module_file(&self, file: &ModuleFile) -> Vec<PathBuf> {
        match file {
            ModuleFile::New { folder, .. } => self.module_parents(None, Some(folder)),
            ModuleFile::Existing(path) => {
                let directory = if path.file_name().is_some_and(|name| name == "mod.rs") {
                    path.parent().and_then(Path::parent)
                } else {
                    path.parent()
                };
                self.module_parents(Some(path), directory)
            }
        }
    }

    fn module_parents(&self, child: Option<&Path>, directory: Option<&Path>) -> Vec<PathBuf> {
        let Some(cargo) = &self.cargo_project else {
            return Vec::new();
        };
        let local = directory
            .map(|directory| directory.join("mod.rs"))
            .filter(|path| path.is_file());
        let flat = directory
            .map(|directory| directory.with_extension("rs"))
            .filter(|path| path.is_file());
        let mut parents = Vec::new();
        for path in local
            .as_deref()
            .into_iter()
            .chain(
                cargo
                    .module_roots()
                    .filter(|root| root.parent() == directory),
            )
            .chain(flat.as_deref())
            .chain(self.rust_files.current_path())
            .chain(cargo.module_roots())
            .chain(self.rust_files.open_paths())
        {
            if Some(path) != child
                && path.starts_with(cargo.root())
                && !parents.iter().any(|p: &PathBuf| p == path)
            {
                parents.push(path.to_owned());
            }
        }
        parents
    }

    pub(in crate::app) fn show_module_form(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.rust_files.module_form.take() else {
            return;
        };
        let existing = matches!(form.file, ModuleFile::Existing(_));
        let parents = self.parents_for_module_file(&form.file);
        let mut submit = false;
        let modal = egui::Modal::new(egui::Id::new("rust-module-file")).show(ctx, |ui| {
            ui.set_width(430.0);
            ui.heading(if existing {
                "Connect as module"
            } else {
                "New Rust File"
            });
            match &mut form.file {
                ModuleFile::New { folder, name } => {
                    let location = folder.display().to_string();
                    ui.add(egui::Label::new(&location).truncate())
                        .on_hover_text(&location);
                    let label = ui.label("File name");
                    let edit = ui
                        .add(
                            egui::TextEdit::singleline(name)
                                .hint_text("utils.rs")
                                .desired_width(f32::INFINITY),
                        )
                        .labelled_by(label.id);
                    if std::mem::take(&mut form.focus) {
                        edit.request_focus();
                    }
                }
                ModuleFile::Existing(path) => {
                    let location = path.display().to_string();
                    ui.add(egui::Label::new(&location).truncate())
                        .on_hover_text(&location);
                }
            }
            ui.label("Parent Rust file");
            let root = self.cargo_project.as_ref().map(|cargo| cargo.root());
            let label = |path: &Path| {
                root.and_then(|root| path.strip_prefix(root).ok())
                    .unwrap_or(path)
                    .display()
                    .to_string()
            };
            let selected = form
                .parent
                .as_deref()
                .map(label)
                .unwrap_or_else(|| "Unconnected".into());
            egui::ComboBox::from_id_salt("module-parent")
                .selected_text(selected)
                .width(340.0)
                .show_ui(ui, |ui| {
                    if !existing {
                        ui.selectable_value(&mut form.parent, None, "Unconnected");
                    }
                    for parent in parents {
                        let name = label(&parent);
                        ui.selectable_value(&mut form.parent, Some(parent), name);
                    }
                });
            if !form.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &form.error);
            }
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = match &form.file {
                    ModuleFile::New { name, .. } => !name.trim().is_empty(),
                    ModuleFile::Existing(_) => form.parent.is_some(),
                };
                submit = ui
                    .add_enabled(
                        ready,
                        egui::Button::new(if existing { "Connect" } else { "Create" }),
                    )
                    .clicked();
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
            });
        });
        if modal.should_close() {
            return;
        }
        if submit {
            match self.apply_module_file(&form.file, form.parent.as_deref()) {
                Ok(path) => {
                    self.open_rust_path(path);
                    self.refresh_explorer_listing();
                    return;
                }
                Err(error) => form.error = format!("{error:#}"),
            }
        }
        self.rust_files.module_form = Some(form);
    }

    fn apply_module_file(&mut self, file: &ModuleFile, parent: Option<&Path>) -> Result<PathBuf> {
        let cargo = self
            .cargo_project
            .as_ref()
            .context("Open a Cargo project first")?;
        let workspace = cargo.root().canonicalize()?;
        let (path, is_new) = match file {
            ModuleFile::New { folder, name } => (new_path(folder, name.trim())?, true),
            ModuleFile::Existing(path) => (path.clone(), false),
        };
        let directory = path
            .parent()
            .context("Missing Rust file folder")?
            .canonicalize()?;
        let child = if is_new {
            directory.join(path.file_name().context("Missing Rust file name")?)
        } else {
            path.canonicalize()?
        };
        ensure!(
            child.starts_with(&workspace),
            "Choose a Rust file inside this Cargo workspace"
        );
        let item = if let Some(parent) = parent {
            let parent_source = parent.canonicalize()?;
            ensure!(
                parent_source.starts_with(&workspace),
                "Choose a parent inside this Cargo workspace"
            );
            let is_root = cargo.module_roots().any(|root| {
                root == parent || root.canonicalize().is_ok_and(|root| root == parent_source)
            });
            let owner = self.load_rust_file(parent.to_owned())?;
            let owner_file = &self.rust_files.files[owner];
            let item = declaration(&parent_source, is_root, &child, &owner_file.disk_source)?;
            if owner_file.source != owner_file.disk_source {
                declaration(&parent_source, is_root, &child, &owner_file.source)?;
            }
            item.map(|item| (owner, item))
        } else {
            None
        };
        if is_new {
            let mut file = tempfile::NamedTempFile::new_in(&directory)?;
            if !child.file_name().is_some_and(|name| name == "mod.rs") {
                file.write_all(FILE_TEMPLATE.as_bytes())?;
            }
            file.persist_noclobber(&child)
                .with_context(|| format!("Could not create {}", path.display()))?;
        }
        if let Some((owner, item)) = item
            && let Err(error) = self.rust_files.files[owner].append_saved_item(&item)
        {
            if is_new {
                fs::remove_file(&child).with_context(|| {
                    format!("Could not remove {} after {error:#}", path.display())
                })?;
            }
            return Err(error);
        }
        self.rust_files.module_catalog.trees.clear();
        Ok(path)
    }
}

fn new_path(folder: &Path, name: &str) -> Result<PathBuf> {
    let name = Path::new(name);
    ensure!(
        matches!(name.components().collect::<Vec<_>>().as_slice(), [Component::Normal(part)] if *part == name.as_os_str()),
        "Enter a file name without a folder"
    );
    let mut path = folder.join(name);
    match name.extension() {
        Some(ext) => ensure!(ext == "rs", "Choose a .rs file"),
        None => {
            path.set_extension("rs");
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        graph::{Kind, Link, Pin},
        project::{self, CargoProject, ProjectKind},
    };

    #[test]
    fn connecting_new_and_existing_modules_makes_cross_file_calls_runnable() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let manifest =
            project::create_cargo_project(temp.path(), "module-test", ProjectKind::Binary)?;
        let src = manifest.with_file_name("src");
        let main = src.join("main.rs");
        fs::write(&main, "fn main() { println!(\"{}\", 0); }\n")?;
        let shared = src.join("shared");
        fs::create_dir(&shared)?;
        let arithmetic = shared.join("arithmetic.rs");
        fs::write(
            &arithmetic,
            "pub(crate) fn times(x: i64) -> i64 { x * 2 }\nfn private() {}\n",
        )?;
        let ctx = egui::Context::default();
        let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
        editor.load_cargo_manifest(&manifest)?;
        let draft = editor
            .graph
            .nodes
            .values_mut()
            .find(|node| node.value == "0")
            .context("Missing initial argument")?;
        draft.value = "7".into();
        let helpers = src.join("helpers");
        fs::create_dir(&helpers)?;
        editor.create_folder_module(&helpers)?;
        let module = helpers.join("mod.rs");
        assert!(module.is_file());
        let nested = helpers.join("nested");
        fs::create_dir(&nested)?;
        editor.create_folder_module(&nested)?;
        let nested_module = nested.join("mod.rs");
        assert!(fs::read_to_string(&module)?.contains("mod nested;"));
        editor.new_rust_module(nested.clone());
        let form = editor
            .rust_files
            .module_form
            .take()
            .context("Missing new file form")?;
        assert_eq!(form.parent.as_deref(), Some(nested_module.as_path()));
        let helper = editor.apply_module_file(
            &ModuleFile::New {
                folder: nested,
                name: "helper.rs".into(),
            },
            form.parent.as_deref(),
        )?;
        editor.apply_module_file(&ModuleFile::Existing(arithmetic.clone()), Some(&main))?;
        editor.apply_module_file(&ModuleFile::Existing(arithmetic), Some(&main))?;
        assert!(helper.is_file());
        let saved_parent = fs::read_to_string(&main)?;
        assert!(saved_parent.contains("mod helpers;"));
        assert!(fs::read_to_string(&nested_module)?.contains("mod helper;"));
        assert_eq!(saved_parent.matches("mod arithmetic;").count(), 1);
        assert!(saved_parent.contains(r#"println!("{}", 0)"#));
        editor.open_rust_path(helper);
        assert_eq!(editor.rust_files.function_name(), Some("run"));
        editor.open_rust_path(main);
        assert!(editor.graph.nodes.values().any(|node| node.value == "7"));
        assert!(
            editor
                .rust_files
                .module_calls()
                .iter()
                .any(|function| function.path == "crate::helpers::nested::helper::run")
        );
        let call = editor
            .rust_files
            .module_calls()
            .iter()
            .find(|function| function.path == "crate::arithmetic::times")
            .context("Missing connected module function")?
            .clone();
        assert!(
            !editor
                .rust_files
                .module_calls()
                .iter()
                .any(|function| function.path.ends_with("::private"))
        );
        let number = editor.create_node(Kind::Integer, [0.0, 0.0], None)?;
        editor
            .graph
            .nodes
            .get_mut(&number)
            .context("Missing literal")?
            .value = "21".into();
        let call = editor.create_node(Kind::RustFunctionResult, [0.0, 0.0], Some(call))?;
        let print = editor
            .graph
            .nodes
            .iter()
            .find_map(|(&id, node)| (node.name() == "Macro · println!").then_some(id))
            .context("Missing println!")?;
        let pin = |node, slot| Pin { node, slot };
        editor.graph.connect(Link {
            from: pin(number, 0),
            to: pin(call, 0),
        })?;
        editor.graph.connect(Link {
            from: pin(call, 0),
            to: pin(print, 2),
        })?;
        editor.save_rust(false)?;
        let cargo = CargoProject::open(&manifest)?;
        let (p, t) = cargo
            .preferred_target(&manifest)
            .context("Missing application target")?;
        let package = &cargo.packages[p];
        let output = package.command(&package.targets[t])?.output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout)?.trim(), "42");
        Ok(())
    }
}
