use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use super::{Editor, Pane};
use crate::{
    graph::{Graph, NodeId},
    project::SourceLocation,
};

mod analyzer;
mod definition;
mod details;
mod document;
mod drag;
mod graph_views;
mod http;
mod inference;
pub(super) use graph_views::view_path;
mod modules;
mod navigation;
mod removal;
mod rename;
mod symbol_ui;
mod symbols;
#[cfg(test)]
mod tests;
mod types;
use document::{FunctionView, RustFile, identity, source_changed};

pub(super) fn matches_compiled_graph(graph: &Graph, compiled: &Graph) -> bool {
    graph.modules == compiled.modules
        && graph.http_port == compiled.http_port
        && !source_changed(graph, compiled)
        && graph.nodes.iter().all(|(id, node)| {
            compiled.nodes.get(id).is_some_and(|old| {
                old.json_fields == node.json_fields
                    && old.http_status == node.http_status
                    && old.entry_inputs == node.entry_inputs
            })
        })
}

#[derive(Default)]
pub(super) struct RustFiles {
    pub(super) http_problems: Vec<http::GraphProblem>,
    analyzer: Option<analyzer::Session>,
    inference: inference::Inference,
    definition: definition::Navigation,
    rename: Option<rename::RenameForm>,
    files: Vec<RustFile>,
    active: Option<usize>,
    filter: String,
    symbol_form: Option<symbols::SymbolForm>,
    new_type: Option<types::NewType>,
    selected_type: Option<String>,
    variable_drop: Option<drag::VariableDrop>,
    module_form: Option<modules::ModuleForm>,
    module_catalog: modules::ModuleCatalog,
}

impl RustFiles {
    pub(super) fn has_file(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn current_path(&self) -> Option<&Path> {
        self.active.map(|index| self.files[index].path.as_path())
    }

    pub(super) fn current_identity(&self) -> Option<&Path> {
        self.active.map(|i| self.files[i].identity.as_path())
    }

    pub(super) fn shows_location(&self, location: &SourceLocation) -> bool {
        self.active.is_some_and(|index| {
            let file = &self.files[index];
            location.matches_file(&file.path, &file.identity)
        })
    }

    pub(super) fn function_name(&self) -> Option<&str> {
        self.current_function()
            .map(|function| function.name.as_str())
    }

    fn current_function(&self) -> Option<&crate::project::reverse::Function> {
        let file = &self.files[self.active?];
        file.selected
            .and_then(|index| file.functions.items.get(index))
    }

    pub(super) fn signature_only(&self) -> bool {
        self.current_function()
            .is_some_and(|function| !function.has_body())
    }

    pub(super) fn open_paths(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|file| file.path.as_path())
    }

    pub(super) fn current_functions(&self) -> &[crate::project::reverse::Function] {
        self.active
            .map_or(&[], |index| self.files[index].functions.items.as_slice())
    }

    pub(super) fn module_calls(&self) -> &[crate::rust_nodes::RustFunction] {
        &self.module_catalog.calls
    }

    pub(super) fn local_calls(&self) -> impl Iterator<Item = &crate::rust_nodes::RustFunction> {
        self.current_functions()
            .iter()
            .filter_map(|function| self.local_call_for(function))
    }

    fn local_call_for<'a>(
        &self,
        function: &'a crate::project::reverse::Function,
    ) -> Option<&'a crate::rust_nodes::RustFunction> {
        self.current_function()
            .filter(|current| current.has_body() && current.same_module(function))?;
        function.local_call()
    }
}

impl Editor {
    pub(super) fn open_rust_path(&mut self, path: PathBuf) {
        self.open_rust_files(vec![path]);
    }

    pub(super) fn open_current_function(&mut self, index: usize) {
        self.rust_files.selected_type = None;
        if let Some(active) = self.rust_files.active {
            let result = self.focus_rust_function(active, Some(index));
            if result.is_ok() {
                self.refresh_module_calls();
                self.canvas.select_only(None);
                self.workspace.open(Pane::Graph);
            }
            self.report(result);
        }
    }

    pub(super) fn pick_rust_files(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Open files from a Rust Blueprint project")
            .add_filter("Rust source", &["rs"]);
        if let Some(path) = self.rust_files.current_path().and_then(Path::parent) {
            dialog = dialog.set_directory(path);
        }
        if let Some(paths) = dialog.pick_files() {
            self.open_rust_files(paths);
        }
    }

    pub(super) fn open_rust_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty()
            || (!self.rust_files.has_file()
                && self.cargo_project.is_none()
                && !self.confirm_discard())
        {
            return;
        }
        let mut opened = None;
        let mut errors = Vec::new();
        for path in paths {
            match self.load_rust_file(path) {
                Ok(index) => {
                    opened.get_or_insert(index);
                }
                Err(error) => errors.push(format!("{error:#}")),
            }
        }
        if let Some(index) = opened {
            let result = self.focus_rust_file(index);
            if let Err(error) = result {
                errors.push(format!("{error:#}"));
            }
            self.workspace.open(Pane::MyBlueprint);
            self.workspace.open(Pane::Graph);
        }
        if !errors.is_empty() {
            self.report(Err(anyhow::anyhow!(errors.join("\n"))));
        }
    }

    fn load_rust_file(&mut self, path: PathBuf) -> Result<usize> {
        let key = identity(&path)?;
        self.check_source_project(&key)?;
        if let Some(index) = self
            .rust_files
            .files
            .iter()
            .position(|file| file.identity == key)
        {
            return Ok(index);
        }
        let mut file = RustFile::open(path, key)?;
        if let Some(index) = file.selected {
            let initial = file.view(index)?;
            file.views.insert(index, initial);
        }
        let index = self.rust_files.files.len();
        self.rust_files.files.push(file);
        Ok(index)
    }

    fn focus_rust_file(&mut self, index: usize) -> Result<()> {
        self.focus_rust_function(index, self.rust_files.files[index].selected)?;
        let path = self.rust_files.files[index].path.clone();
        let cargo = self.attach_cargo_for_source(&path);
        self.report(cargo);
        self.refresh_module_calls();
        self.reveal_active_in_explorer();
        self.workspace.open(Pane::Graph);
        Ok(())
    }

    pub(super) fn open_problem_graph(
        &mut self,
        location: &SourceLocation,
        source: &str,
        offset: usize,
    ) -> Result<bool> {
        let index = self.load_rust_file(location.path.clone())?;
        let file = &self.rust_files.files[index];
        ensure!(
            file.source == source,
            "The open graph refers to a different revision of this source file"
        );
        let function = file
            .functions
            .items
            .iter()
            .position(|function| function.item_range.contains(&offset));
        let Some(function) = function else {
            return Ok(false);
        };
        self.focus_rust_function(index, Some(function))?;
        self.refresh_module_calls();
        if let Some(node) = self.active_problem_node(location) {
            self.canvas.focus_node(node);
        } else if !self.rust_files.signature_only() {
            self.canvas.fit_graph();
        }
        self.reveal_active_in_explorer();
        self.workspace.open(Pane::MyBlueprint);
        self.workspace.open(Pane::Graph);
        Ok(true)
    }

    pub(super) fn active_problem_node(&self, location: &SourceLocation) -> Option<NodeId> {
        let index = self.rust_files.active?;
        let file = &self.rust_files.files[index];
        let id = file.problem_node(location)?;
        if self.active_rust_edit(index).is_some()
            || file
                .selected
                .and_then(|f| file.settings.get(&f))
                .is_some_and(document::SettingsDraft::dirty)
        {
            return None;
        }
        self.graph.nodes.contains_key(&id).then_some(id)
    }

    fn focus_rust_function(&mut self, file_index: usize, function: Option<usize>) -> Result<()> {
        self.problem_source = None;
        self.clear_manifest_preview();
        if self.rust_files.active == Some(file_index)
            && self.rust_files.files[file_index].selected == function
        {
            return Ok(());
        }
        self.rust_files.definition.cancel();
        self.rust_files.inference.invalidate();
        self.rust_files.selected_type = None;
        self.rust_files.new_type = None;
        let file = &mut self.rust_files.files[file_index];
        let view = function.map(|index| file.view(index)).transpose()?;
        if !self.rust_files.has_file() {
            self.libraries = Default::default();
            if self.cargo_project.is_none() && self.job.is_none() {
                self.console.clear();
            }
        }
        self.park_rust_view();
        self.rust_files.symbol_form = None;
        let file = &mut self.rust_files.files[file_index];
        if self.rust_files.active != Some(file_index) {
            self.rust_files.filter.clear();
        }
        self.rust_files.active = Some(file_index);
        file.selected = function;
        if let Some(view) = view {
            self.graph = view.graph;
            self.baseline = view.baseline;
            self.canvas = view.canvas;
        } else {
            self.graph = Graph::empty();
            self.baseline = self.graph.clone();
            self.canvas = Default::default();
        }
        self.path = None;
        self.node_menu = None;
        self.rust_files.variable_drop = None;
        self.status = format!("Opened {}", file.path.display());
        if self.rust_files.signature_only() {
            self.workspace.open(Pane::Inspector);
        }
        Ok(())
    }

    fn park_rust_view(&mut self) {
        if let Some(file) = self.rust_files.active
            && let Some(function) = self.rust_files.files[file].selected
        {
            self.canvas.linking = None;
            self.canvas.menu_request = None;
            let view = FunctionView {
                graph: std::mem::replace(&mut self.graph, Graph::empty()),
                baseline: std::mem::replace(&mut self.baseline, Graph::empty()),
                canvas: std::mem::take(&mut self.canvas),
            };
            self.rust_files.files[file].views.insert(function, view);
        }
    }

    fn close_rust_file(&mut self, index: usize) -> Result<()> {
        if self.rust_file_dirty(index)
            && !Self::confirm_discard_changes("Discard unsaved changes to this Rust file?")
        {
            return Ok(());
        }
        let view = self.keep_clean_graph_view(index);
        self.remove_rust_tabs(&[index])?;
        view
    }

    fn remove_rust_tabs(&mut self, indices: &[usize]) -> Result<()> {
        if indices.is_empty() {
            return Ok(());
        }
        if let Some(active) = self.rust_files.active
            && indices.binary_search(&active).is_ok()
        {
            let next = (active + 1..self.rust_files.files.len())
                .chain((0..active).rev())
                .find(|index| indices.binary_search(index).is_err());
            if let Some(next) = next {
                self.focus_rust_file(next)?;
            } else {
                self.rust_files.active = None;
                self.graph = Graph::empty();
                self.baseline = self.graph.clone();
                self.canvas = Default::default();
                self.node_menu = None;
                self.rust_files.symbol_form = None;
            }
        }
        self.rust_files.variable_drop = None;
        for &index in indices.iter().rev() {
            self.rust_files.files.remove(index);
        }
        self.rust_files.active = self
            .rust_files
            .active
            .map(|active| active - indices.partition_point(|&index| index < active));
        self.refresh_module_calls();
        Ok(())
    }

    pub(super) fn rust_changes_pending(&self) -> bool {
        self.rust_files
            .files
            .iter()
            .enumerate()
            .any(|(index, _)| self.rust_file_dirty(index))
    }

    fn rust_file_dirty(&self, index: usize) -> bool {
        self.rust_files.files[index].dirty() || self.active_rust_edit(index).is_some()
    }

    fn active_rust_edit(&self, index: usize) -> Option<&Graph> {
        (self.rust_files.active == Some(index)
            && self.rust_files.files[index].selected.is_some()
            && source_changed(&self.graph, &self.baseline))
        .then_some(&self.graph)
    }

    pub(super) fn rust_source_preview(
        &self,
    ) -> Option<(&Path, Result<super::source::Preview<'_>>)> {
        let index = self.rust_files.active?;
        let file = &self.rust_files.files[index];
        Some((&file.path, file.preview(self.active_rust_edit(index))))
    }

    pub(super) fn select_source_function(&mut self, index: usize) -> Result<()> {
        let file = self.rust_files.active.context("No active Rust file")?;
        self.focus_rust_function(file, Some(index))?;
        self.refresh_module_calls();
        Ok(())
    }

    pub(super) fn save_rust(&mut self, all: bool) -> Result<()> {
        ensure!(self.job.is_none(), "Stop Cargo before saving changes");
        let active = self.rust_files.active.context("Open a Rust file first")?;
        for index in 0..self.rust_files.files.len() {
            if !all && index != active {
                continue;
            }
            if self.rust_file_dirty(index) {
                let graph = self.active_rust_edit(index).cloned();
                let file = &mut self.rust_files.files[index];
                file.save(graph.as_ref())?;
                if let Some(problems) = &mut self.problems {
                    problems.retain(|problem| {
                        problem.location.as_ref().is_none_or(|location| {
                            !location.matches_file(&file.path, &file.identity)
                        })
                    });
                }
                if index == active {
                    if let Some(function) = file.selected {
                        self.graph
                            .set_entry_inputs(file.functions.items[function].entry_inputs.clone());
                    }
                    self.baseline = self.graph.clone();
                }
            }
            self.write_graph_views(index, false)?;
            self.status = format!("Saved {}", self.rust_files.files[index].path.display());
        }
        self.reload_module_calls();
        Ok(())
    }
}
