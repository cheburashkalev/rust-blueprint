use std::{
    collections::BTreeSet,
    sync::mpsc::{Receiver, TryRecvError},
};

use anyhow::Result;
use eframe::egui;
use semver::VersionReq;

use super::registry::{PAGE_SIZE, Release, Reply, Request, SearchResults};
use crate::dependencies::Dependency;

#[derive(Default)]
pub(super) struct Picker {
    query: String,
    searched: String,
    page: usize,
    results: Option<SearchResults>,
    selection: Option<Selection>,
    editing: Option<Dependency>,
    job: Option<Receiver<Result<Reply>>>,
    message: String,
}

struct Selection {
    name: String,
    versions: Vec<Release>,
    selected: usize,
    features: BTreeSet<String>,
    default_features: bool,
}

impl Picker {
    pub(super) fn poll(&mut self) {
        let Some(job) = &self.job else {
            return;
        };
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("crates.io request stopped")),
        };
        self.job = None;
        self.message.clear();
        match result {
            Ok(Reply::Search(results)) => self.results = Some(results),
            Ok(Reply::Versions { name, versions }) => {
                if versions.is_empty() {
                    self.message = format!("{name} has no selectable releases");
                    return;
                }
                let existing = self.editing.take();
                let requirement = existing
                    .as_ref()
                    .and_then(|dep| VersionReq::parse(&dep.version).ok());
                let selected = requirement
                    .as_ref()
                    .and_then(|req| {
                        versions
                            .iter()
                            .position(|release| req.matches(&release.version))
                    })
                    .or_else(|| {
                        versions
                            .iter()
                            .position(|release| release.version.pre.is_empty())
                    })
                    .unwrap_or_default();
                let features = existing
                    .as_ref()
                    .map_or_else(BTreeSet::new, |dep| dep.features.iter().cloned().collect());
                self.selection = Some(Selection {
                    name,
                    versions,
                    selected,
                    features,
                    default_features: existing.is_none_or(|dep| dep.default_features),
                });
            }
            Err(error) => self.message = format!("{error:#}"),
        }
    }

    pub(super) fn choose(
        &mut self,
        name: String,
        existing: Option<Dependency>,
        ctx: &egui::Context,
    ) {
        self.selection = None;
        self.editing = existing;
        self.request(Request::Versions(name), "Loading releases…", ctx);
    }

    pub(super) fn is_loading(&self) -> bool {
        self.job.is_some()
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) -> Option<(String, Dependency)> {
        let mut result = None;
        ui.add_enabled_ui(!self.is_loading(), |ui| {
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("Search crates.io by name or keyword")
                        .desired_width((ui.available_width() - 70.0).clamp(60.0, 360.0)),
                );
                let submit = ui
                    .add_enabled(!self.query.trim().is_empty(), egui::Button::new("Search"))
                    .clicked();
                if submit
                    || (field.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        && !self.query.trim().is_empty())
                {
                    self.searched = self.query.trim().to_owned();
                    self.search(1, ui.ctx());
                }
            });

            if let Some(results) = &self.results {
                let mut choice = None;
                let mut page = self.page;
                ui.push_id(self.page, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("crate-results")
                        .max_height(160.0)
                        .show(ui, |ui| {
                            for package in &results.crates {
                                if ui.button(&package.id).clicked() {
                                    choice = Some(package.id.clone());
                                }
                                if let Some(description) = &package.description {
                                    ui.label(description);
                                }
                                ui.separator();
                            }
                        });
                });
                if results.crates.is_empty() {
                    ui.label("No packages found");
                } else {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(page > 1, egui::Button::new("Previous"))
                            .clicked()
                        {
                            page -= 1;
                        }
                        ui.label(format!("Page {}", self.page));
                        if ui
                            .add_enabled(
                                self.page.saturating_mul(PAGE_SIZE) < results.meta.total,
                                egui::Button::new("Next"),
                            )
                            .clicked()
                        {
                            page = self.page.saturating_add(1);
                        }
                    });
                }
                if let Some(name) = choice {
                    self.choose(name, None, ui.ctx());
                } else if page != self.page {
                    self.search(page, ui.ctx());
                }
            }

            if let Some(selection) = &mut self.selection {
                ui.separator();
                result = selection.show(ui);
            }
        });
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        result
    }

    fn search(&mut self, page: usize, ctx: &egui::Context) {
        self.results = None;
        self.selection = None;
        self.page = page;
        self.request(
            Request::Search {
                query: self.searched.clone(),
                page,
            },
            "Searching crates.io…",
            ctx,
        );
    }

    fn request(&mut self, request: Request, message: &str, ctx: &egui::Context) {
        match request.spawn(ctx.clone()) {
            Ok(job) => {
                self.job = Some(job);
                self.message = message.into();
            }
            Err(error) => self.message = format!("{error:#}"),
        }
    }
}

impl Selection {
    fn show(&mut self, ui: &mut egui::Ui) -> Option<(String, Dependency)> {
        ui.strong(&self.name);
        let release = self.versions.get(self.selected)?;
        let previous = self.selected;
        egui::ComboBox::from_id_salt("crate-release")
            .selected_text(release.version.to_string())
            .show_ui(ui, |ui| {
                for (index, release) in self.versions.iter().enumerate() {
                    ui.selectable_value(&mut self.selected, index, release.version.to_string());
                }
            });
        let release = self.versions.get(self.selected)?;
        if previous != self.selected {
            self.features
                .retain(|name| release.features.contains_key(name));
        }
        ui.checkbox(&mut self.default_features, "Enable default features");
        egui::ScrollArea::vertical()
            .id_salt("crate-features")
            .max_height(130.0)
            .show(ui, |ui| {
                for (name, includes) in &release.features {
                    if name == "default" {
                        continue;
                    }
                    let mut checked = self.features.contains(name);
                    let checkbox = ui.checkbox(&mut checked, name);
                    if !includes.is_empty() {
                        checkbox.clone().on_hover_text(includes.join(", "));
                    }
                    if checkbox.changed() {
                        if checked {
                            self.features.insert(name.clone());
                        } else {
                            self.features.remove(name);
                        }
                    }
                }
            });
        ui.button("Add or update").clicked().then(|| {
            (
                self.name.clone(),
                Dependency {
                    version: format!("={}", release.version),
                    features: self
                        .features
                        .iter()
                        .filter(|name| release.features.contains_key(*name))
                        .cloned()
                        .collect(),
                    default_features: self.default_features,
                },
            )
        })
    }
}
