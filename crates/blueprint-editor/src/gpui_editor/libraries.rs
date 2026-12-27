use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
};

use anyhow::{Context as _, Result};
use gpui::{AppContext, Context, Entity};

use super::{Editor, input::TextInput};
use crate::{
    dependencies::Dependency,
    project::{
        LibraryIndex,
        cargo_dependencies::{self, CargoLibraryBuild, DependencyEdit, DependencyKind},
    },
    rust_nodes::RustFunction,
};

use blueprint_application::registry;
#[path = "libraries_ui.rs"]
mod ui;

#[derive(Default)]
pub(super) struct Libraries {
    index: LibraryIndex,
    pin_index_version: u64,
    manifest: Option<PathBuf>,
    job: Option<Receiver<Result<CargoLibraryBuild>>>,
    request: Option<Receiver<Result<registry::Reply>>>,
    query: Option<Entity<TextInput>>,
    version: Option<Entity<TextInput>>,
    features: Option<Entity<TextInput>>,
    results: Vec<registry::Package>,
    versions: Vec<registry::Release>,
    selected: Option<String>,
    edit: Option<crate::project::CargoDependency>,
    default_features: bool,
    page: usize,
    total: usize,
    message: String,
}

impl Libraries {
    pub(super) fn pin_index_version(&self) -> u64 {
        self.pin_index_version
    }
    pub(super) fn busy(&self) -> bool {
        self.job.is_some() || self.request.is_some()
    }
    pub(super) fn indexed_traits(
        &self,
    ) -> impl Iterator<Item = (&String, &crate::rust_nodes::Documentation)> + Clone {
        self.index
            .values()
            .flat_map(|library| library.types.iter())
            .filter(|(_, docs)| {
                docs.url
                    .as_deref()
                    .is_some_and(|url| url.contains("/trait."))
            })
    }
    pub(super) fn indexed_types(
        &self,
    ) -> impl Iterator<Item = (&String, &crate::rust_nodes::Documentation)> + Clone {
        self.index.values().flat_map(|library| library.types.iter())
    }

    pub(super) fn indexed_calls(&self) -> impl Iterator<Item = &RustFunction> {
        self.index
            .values()
            .flat_map(|library| library.functions.iter())
    }
}

impl Editor {
    pub(super) fn refresh_libraries(&mut self, cx: &mut Context<Self>) {
        let manifest = self.session.project.as_ref().and_then(|project| {
            let index = self.session.target.map_or(0, |(package, _)| package);
            project.packages.get(index).map(|p| p.manifest_path.clone())
        });
        if manifest != self.libs.manifest {
            self.libs = Libraries {
                manifest,
                default_features: true,
                ..Default::default()
            };
            if self.libs.manifest.is_some() {
                self.start_library_job(None, cx);
            }
        }
    }

    fn start_library_job(&mut self, edit: Option<DependencyEdit>, cx: &mut Context<Self>) {
        if self.libs.job.is_some() {
            return;
        }
        let Some(manifest) = self.libs.manifest.clone() else {
            return;
        };
        let modifying = edit.is_some();
        match cargo_dependencies::manage_dependencies(
            manifest, edit, self.services.command_output, self.services.manifests, self.services.load_library_docs, (),
        ) {
            Ok(job) => {
                if modifying {
                    self.invalidate_checks();
                    self.refresh_node_issues();
                }
                self.libs.job = Some(job);
                self.libs.message =
                    "Resolving dependencies and indexing callable functions…".into();
                self.watch_jobs(cx);
            }
            Err(error) => self.libs.message = format!("{error:#}"),
        }
        cx.notify();
    }

    fn search_libraries(&mut self, page: usize, cx: &mut Context<Self>) {
        let query = self
            .libs
            .query
            .as_ref()
            .map(|q| q.read(cx).value().to_owned())
            .unwrap_or_default();
        self.libs.page = page;
        self.request_library(registry::Request::Search { query, page }, cx);
    }

    fn request_library(&mut self, request: registry::Request, cx: &mut Context<Self>) {
        match request.spawn(self.services.fetch_crates) {
            Ok(job) => {
                self.libs.request = Some(job);
                self.libs.message = "Loading crates.io…".into();
                self.watch_jobs(cx);
            }
            Err(error) => self.libs.message = format!("{error:#}"),
        }
        cx.notify();
    }

    fn choose_library(
        &mut self,
        name: String,
        edit: Option<crate::project::CargoDependency>,
        cx: &mut Context<Self>,
    ) {
        let (version, features, defaults) =
            edit.as_ref()
                .map_or((String::new(), String::new(), true), |d| {
                    (
                        d.req.clone(),
                        d.features.join(", "),
                        d.uses_default_features,
                    )
                });
        self.libs.selected = Some(name.clone());
        self.libs.edit = edit;
        self.libs.default_features = defaults;
        self.libs.version = Some(cx.new(|cx| TextInput::new(version, cx)));
        self.libs.features = Some(cx.new(|cx| TextInput::new(features, cx)));
        self.libs.versions.clear();
        self.request_library(registry::Request::Versions(name), cx);
    }

    fn edit_library(&mut self, remove: bool, cx: &mut Context<Self>) {
        let result = (|| -> Result<DependencyEdit> {
            let package = self.libs.selected.clone().context("Choose a crate")?;
            let dependency = if remove {
                None
            } else {
                Some(Dependency {
                    version: self
                        .libs
                        .version
                        .as_ref()
                        .context("Enter a version")?
                        .read(cx)
                        .value()
                        .trim()
                        .to_owned(),
                    features: self
                        .libs
                        .features
                        .as_ref()
                        .context("Missing features input")?
                        .read(cx)
                        .value()
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                    default_features: self.libs.default_features,
                })
            };
            let edit = self.libs.edit.as_ref();
            Ok(DependencyEdit {
                manifest: self.libs.manifest.clone().context("Open a Cargo project")?,
                kind: edit.map_or(DependencyKind::Normal, |d| {
                    DependencyKind::from_metadata(d.kind.as_deref())
                }),
                target: edit.and_then(|d| d.target.clone()),
                key: edit
                    .and_then(|d| d.rename.clone())
                    .unwrap_or_else(|| package.clone()),
                package,
                dependency,
            })
        })();
        match result {
            Ok(edit) => self.start_library_job(Some(edit), cx),
            Err(error) => {
                self.libs.message = format!("{error:#}");
                cx.notify();
            }
        }
    }

    pub(super) fn poll_libraries(&mut self) -> bool {
        let mut changed = false;
        if let Some(result) = self.libs.job.as_ref().and_then(receive) {
            changed = true;
            self.libs.job = None;
            match result {
                Ok(build) => {
                    self.libs.index = build.index;
                    use std::sync::atomic::{AtomicU64, Ordering};
                    static PIN_INDEX_VERSION: AtomicU64 = AtomicU64::new(1);
                    self.libs.pin_index_version = PIN_INDEX_VERSION.fetch_add(1, Ordering::Relaxed);
                    self.session.project = Some(build.project);
                    self.libs.message = format!(
                        "{} callable functions indexed. {}",
                        self.libs.indexed_calls().count(),
                        build.issues.join("\n")
                    );
                    self.refresh_calls();
                }
                Err(error) => self.libs.message = format!("{error:#}"),
            }
        }
        if let Some(result) = self.libs.request.as_ref().and_then(receive) {
            changed = true;
            self.libs.request = None;
            match result {
                Ok(registry::Reply::Search(results)) => {
                    self.libs.total = results.meta.total;
                    self.libs.results = results.crates;
                    self.libs.message = format!("{} matching crates", self.libs.total);
                }
                Ok(registry::Reply::Versions { name, versions }) => {
                    if self.libs.selected.as_deref() == Some(&name) {
                        self.libs.versions = versions;
                        self.libs.message =
                            "Select a release or enter a version requirement".into();
                    }
                }
                Err(error) => self.libs.message = format!("{error:#}"),
            }
        }
        changed
    }
}

fn receive<T>(receiver: &Receiver<Result<T>>) -> Option<Result<T>> {
    match receiver.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!("Library worker stopped"))),
    }
}
