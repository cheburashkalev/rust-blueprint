use std::collections::{BTreeMap, BTreeSet};

use eframe::egui;

pub(super) const PIN_STORAGE_KEY: &str = "pinned-node-categories-v1";

pub(super) fn category_menu(response: &egui::Response, path: &str, pins: &mut BTreeSet<String>) {
    response
        .clone()
        .on_hover_text(format!("{path}\nRight-click to pin or unpin this category"));
    response.context_menu(|ui| {
        let pinned = pins.contains(path);
        if ui
            .button(if pinned {
                "Unpin category"
            } else {
                "Pin category"
            })
            .clicked()
        {
            if pinned {
                pins.remove(path);
            } else {
                pins.insert(path.to_owned());
            }
            ui.close();
        }
    });
}

pub(super) struct NodeTree<'a, T> {
    modules: BTreeMap<&'a str, Self>,
    items: Vec<(&'a str, T)>,
}

impl<T> Default for NodeTree<'_, T> {
    fn default() -> Self {
        Self {
            modules: BTreeMap::new(),
            items: Vec::new(),
        }
    }
}

impl<'a, T> NodeTree<'a, T> {
    pub(super) fn category(&mut self, name: &'a str) -> &mut Self {
        self.modules.entry(name).or_default()
    }

    pub(super) fn insert(&mut self, path: &'a str, item: T) {
        if let Some((module, rest)) = path.split_once("::") {
            self.modules.entry(module).or_default().insert(rest, item);
        } else {
            self.insert_item(path, item);
        }
    }

    pub(super) fn insert_item(&mut self, label: &'a str, item: T) {
        let index = self.items.partition_point(|(name, _)| *name <= label);
        self.items.insert(index, (label, item));
    }

    pub(super) fn is_empty(&self) -> bool {
        self.modules.is_empty() && self.items.is_empty()
    }

    pub(super) fn show(
        &self,
        ui: &mut egui::Ui,
        searching: bool,
        pins: &mut BTreeSet<String>,
        row: &mut impl FnMut(&mut egui::Ui, &str, &T) -> bool,
    ) -> Option<&T> {
        let pinned: Vec<_> = pins
            .iter()
            .filter_map(|path| {
                let mut branch = self;
                for part in path.split("::") {
                    branch = branch.modules.get(part)?;
                }
                Some((path.clone(), branch))
            })
            .collect();
        let mut selected = None;
        if !pinned.is_empty() {
            ui.strong("Pinned");
            for (path, branch) in pinned {
                let choice = ui
                    .push_id("pinned-categories", |ui| {
                        branch.show_category(ui, (&path, &path), searching, Some(pins), row)
                    })
                    .inner;
                selected = selected.or(choice);
            }
            ui.separator();
        }
        selected.or(self.show_contents(ui, "", searching, Some(pins), row))
    }

    pub(super) fn show_categories(
        &self,
        ui: &mut egui::Ui,
        searching: bool,
        row: &mut impl FnMut(&mut egui::Ui, &str, &T) -> bool,
    ) -> Option<&T> {
        self.show_contents(ui, "", searching, None, row)
    }

    fn show_category(
        &self,
        ui: &mut egui::Ui,
        (label, path): (&str, &str),
        searching: bool,
        mut pins: Option<&mut BTreeSet<String>>,
        row: &mut impl FnMut(&mut egui::Ui, &str, &T) -> bool,
    ) -> Option<&T> {
        let id = ui.make_persistent_id(("node-module", path, searching));
        let mut state =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
        if searching {
            state.set_open(true);
        }
        let mut clicked = false;
        let mut header = state.show_header(ui, |ui| {
            let response = ui.add_sized(
                [ui.available_width(), 24.0],
                egui::Button::new((label, egui::Atom::grow()))
                    .frame_when_inactive(false)
                    .truncate(),
            );
            clicked = response.clicked();
            response
        });
        if clicked && !searching {
            header.toggle();
        }
        let (toggle, response, body) =
            header.body(|ui| self.show_contents(ui, path, searching, pins.as_deref_mut(), row));
        let response = response.inner.union(toggle);
        if let Some(pins) = pins {
            category_menu(&response, path, pins);
        } else {
            response.on_hover_text(path);
        }
        body.and_then(|body| body.inner)
    }

    fn show_contents(
        &self,
        ui: &mut egui::Ui,
        prefix: &str,
        searching: bool,
        mut pins: Option<&mut BTreeSet<String>>,
        row: &mut impl FnMut(&mut egui::Ui, &str, &T) -> bool,
    ) -> Option<&T> {
        // Lay out every sibling after a click so returning to this tree preserves its full size.
        let mut selected = None;
        for (name, module) in &self.modules {
            let path = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}::{name}")
            };
            let choice =
                module.show_category(ui, (name, &path), searching, pins.as_deref_mut(), row);
            selected = selected.or(choice);
        }
        for (name, item) in &self.items {
            if row(ui, name, item) {
                selected = selected.or(Some(item));
            }
        }
        selected
    }
}
