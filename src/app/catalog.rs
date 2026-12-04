use std::{
    fs,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

use anyhow::{Context, Result};
use eframe::egui::{self, RichText};

use super::{Editor, SUBTLE, node_tree::NodeTree};
use crate::{
    graph::Kind,
    rust_nodes::{self, RustFunction, standard::StandardLibrary},
};

pub(super) enum Catalog {
    Loading(Receiver<Result<StandardLibrary>>),
    Ready(StandardLibrary),
    Failed(String),
}

impl Catalog {
    pub(super) fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new()
            .name("rust-catalog".into())
            .spawn(move || {
                if tx.send(rust_nodes::standard::load()).is_ok() {
                    ctx.request_repaint();
                }
            }) {
            Ok(_) => Self::Loading(rx),
            Err(error) => Self::Failed(error.to_string()),
        }
    }

    pub(super) fn library(&self) -> Option<&StandardLibrary> {
        if let Self::Ready(library) = self {
            Some(library)
        } else {
            None
        }
    }

    pub(super) fn poll(&mut self) {
        if let Self::Loading(receiver) = self {
            match receiver.try_recv() {
                Ok(Ok(functions)) => *self = Self::Ready(functions),
                Ok(Err(error)) => *self = Self::Failed(format!("{error:#}")),
                Err(TryRecvError::Disconnected) => {
                    *self = Self::Failed("Rust catalog worker disconnected".into())
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }
}

impl Editor {
    pub(super) fn function_palette(&mut self, ui: &mut egui::Ui, query: &str) {
        if self.http_canvas().is_some() {
            let selected = function_group(
                ui,
                "PROJECT FUNCTIONS",
                self.rust_files.local_calls(),
                query,
                &mut self.pinned_categories,
            );
            if let Some(function) = selected {
                self.choose_function_node(function, ui.ctx());
            }
            return;
        }
        self.catalog.poll();
        if self.cargo_libraries_busy() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Indexing project libraries…");
            });
        }
        if self.library_index_issue_count() > 0
            && ui.button("Library indexing issues · Details…").clicked()
        {
            self.open_libraries();
        }
        let mut selected = function_group(
            ui,
            "PROJECT MODULES",
            self.rust_files
                .local_calls()
                .chain(self.rust_files.module_calls()),
            query,
            &mut self.pinned_categories,
        );
        for module in &self.graph.modules {
            selected = selected.or_else(|| {
                function_group(
                    ui,
                    &module.name,
                    &module.functions,
                    query,
                    &mut self.pinned_categories,
                )
            });
        }
        for (name, library) in &self.libraries.index {
            selected = selected.or_else(|| {
                function_group(
                    ui,
                    name,
                    &library.functions,
                    query,
                    &mut self.pinned_categories,
                )
            });
        }
        ui.add_space(8.0);
        match &self.catalog {
            Catalog::Loading(_) => {
                ui.label("Indexing Rust standard library…");
            }
            Catalog::Failed(error) => {
                ui.label(error);
                if ui.button("Reload std").clicked() {
                    self.catalog = Catalog::new(ui.ctx().clone());
                }
            }
            Catalog::Ready(library) => {
                selected = selected.or_else(|| {
                    function_group(
                        ui,
                        "STANDARD LIBRARY",
                        &library.functions,
                        query,
                        &mut self.pinned_categories,
                    )
                });
            }
        }
        if let Some(function) = selected {
            self.choose_function_node(function, ui.ctx());
        }
    }

    pub(super) fn add_node(&mut self, kind: Kind, function: Option<RustFunction>) {
        let point = self.canvas.spawn_point(self.graph.nodes.len());
        match self.create_node(kind, point, function) {
            Ok(id) => {
                self.canvas.select_only(Some(id));
            }
            Err(error) => self.report(Err(error)),
        }
    }

    pub(super) fn import_rust(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Rust source", &["rs"])
            .pick_file()
        else {
            return;
        };
        let name = path.file_name().map_or_else(
            || "Rust module".into(),
            |s| s.to_string_lossy().into_owned(),
        );
        let result = fs::read_to_string(&path)
            .context("Could not read Rust source")
            .and_then(|source| rust_nodes::import(name, &source, self.graph.modules.len()));
        match result {
            Ok(module) => {
                self.status = format!(
                    "Imported {} functions from {}",
                    module.functions.len(),
                    module.name
                );
                self.graph.modules.push(module);
                self.search.clear();
            }
            Err(error) => self.report(Err(error)),
        }
    }
}

fn function_group<'a>(
    ui: &mut egui::Ui,
    name: &str,
    functions: impl IntoIterator<Item = &'a RustFunction>,
    query: &str,
    pins: &mut std::collections::BTreeSet<String>,
) -> Option<RustFunction> {
    let matching = functions
        .into_iter()
        .filter(|f| f.path.to_lowercase().contains(query));
    let mut tree = NodeTree::default();
    for function in matching {
        let path = if function.path.starts_with("blueprint_module_") {
            function
                .path
                .split_once("::")
                .map_or(function.path.as_str(), |(_, path)| path)
        } else {
            &function.path
        };
        tree.insert(path, function);
    }
    if tree.is_empty() {
        return None;
    }
    ui.label(RichText::new(name).size(11.0).color(SUBTLE).strong());
    ui.push_id(("function-group", name), |ui| {
        tree.show(ui, !query.is_empty(), pins, &mut |ui, label, function| {
            ui.push_id(&function.path, |ui| {
                super::node_badge::button(ui, label, (Kind::RustCallExec, Some(function)))
                    .on_hover_ui(|ui| {
                        ui.set_max_width(440.0);
                        crate::docs_ui::function(ui, function, None);
                    })
                    .clicked()
            })
            .inner
        })
        .map(|function| (*function).clone())
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct MemoryStorage(BTreeMap<String, String>);

    impl eframe::Storage for MemoryStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }

        fn flush(&mut self) {}
    }

    #[test]
    fn module_categories_support_search_and_pins_survive_reopening() -> Result<()> {
        let ctx = egui::Context::default();
        let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        ctx.style_mut(|style| style.animation_time = 0.0);
        let function = |path: &str| -> Result<_> {
            RustFunction::from_signature(path.into(), &syn::parse_str("fn read() -> i64")?)
                .context("Missing fixture function")
        };
        editor.catalog = Catalog::Ready(StandardLibrary {
            functions: vec![
                RustFunction::from_signature(
                    "std::io::Read::read".into(),
                    &syn::parse_str("fn read(&mut self) -> i64")?,
                )
                .context("Missing fixture method")?,
                function("std::fs::read")?,
            ],
            types: BTreeMap::new(),
        });
        let draw = |editor: &mut Editor, query, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320.0, 500.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.function_palette(ui, query);
                        editor.show_node_menu(ui);
                    });
                },
            )
        };
        let find = |output: &egui::FullOutput, label: &str| -> Result<_> {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .with_context(|| format!("Missing category or node {label}"))
        };
        let click_with = |pos, button| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let click = |pos| click_with(pos, egui::PointerButton::Primary);
        let first = draw(&mut editor, "", vec![]);
        assert!(find(&first, "io").is_err());
        for name in ["std", "io", "Read", "read"] {
            let output = draw(&mut editor, "", vec![]);
            if name == "read" {
                find(&output, "method")?;
            }
            let pos = find(&output, name)?;
            draw(&mut editor, "", click(pos));
        }
        assert!(
            editor.canvas.selected.is_none(),
            "Selecting a callable should ask for its mode first"
        );
        let modes = draw(&mut editor, "", vec![]);
        let pos = find(&modes, "Method · Exec")?;
        draw(&mut editor, "", click(pos));
        let selected = editor.canvas.selected.context("No call was inserted")?;
        assert_eq!(editor.graph.nodes[&selected].kind, Kind::RustCallExec);
        assert_eq!(
            editor.graph.nodes[&selected]
                .function
                .as_ref()
                .context("Missing call signature")?
                .path,
            "std::io::Read::read"
        );

        let matches = draw(&mut editor, "std::fs::read", vec![]);
        find(&matches, "fn")?;
        assert!(find(&matches, "Read").is_err());
        let pos = find(&matches, "read")?;
        draw(&mut editor, "std::fs::read", click(pos));
        let modes = draw(&mut editor, "std::fs::read", vec![]);
        let pos = find(&modes, "Function value")?;
        draw(&mut editor, "std::fs::read", click(pos));
        let selected = editor
            .canvas
            .selected
            .context("No search result was inserted")?;
        assert_eq!(
            editor.graph.nodes[&selected]
                .function
                .as_ref()
                .context("Missing call signature")?
                .path,
            "std::fs::read"
        );
        assert_eq!(editor.graph.nodes[&selected].kind, Kind::RustFunctionResult);

        let output = draw(&mut editor, "std::fs::read", vec![]);
        let pos = find(&output, "fs")?;
        draw(
            &mut editor,
            "std::fs::read",
            click_with(pos, egui::PointerButton::Secondary),
        );
        let menu = draw(&mut editor, "std::fs::read", vec![]);
        let pos = find(&menu, "Pin category")?;
        draw(&mut editor, "std::fs::read", click(pos));
        let pinned = draw(&mut editor, "", vec![]);
        assert!(find(&pinned, "std::fs")?.y < find(&pinned, "std")?.y);

        let mut storage = MemoryStorage::default();
        eframe::App::save(&mut editor, &mut storage);
        let mut creation = eframe::CreationContext::_new_kittest(ctx.clone());
        creation.storage = Some(&storage);
        let mut reopened = Editor::new(&creation);
        reopened.catalog = editor.catalog;
        ctx.style_mut(|style| style.animation_time = 0.0);
        let output = draw(&mut reopened, "", vec![]);
        let pos = find(&output, "std::fs")?;
        draw(
            &mut reopened,
            "",
            click_with(pos, egui::PointerButton::Secondary),
        );
        let menu = draw(&mut reopened, "", vec![]);
        let pos = find(&menu, "Unpin category")?;
        draw(&mut reopened, "", click(pos));
        let output = draw(&mut reopened, "", vec![]);
        assert!(find(&output, "std::fs").is_err());
        assert!(find(&output, "std").is_ok());
        Ok(())
    }
}
