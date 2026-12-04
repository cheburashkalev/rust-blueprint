use std::path::PathBuf;

use eframe::egui;

use crate::{canvas::Canvas, graph::Graph, plugins::Plugins, project};

mod cargo_project;
mod catalog;
mod explorer;
mod extensions;
mod http;
mod inspector;
mod libraries;
mod node_badge;
mod node_menu;
mod node_tree;
mod panel_ui;
mod panels;
mod problems;
mod project_actions;
mod quick_open;
mod running;
mod rust_files;
mod source;
mod theme;
mod type_picker;
mod workspace;
use catalog::Catalog;
use workspace::{Pane, Workspace};

use theme::SUBTLE;

pub struct Editor {
    graph: Graph,
    baseline: Graph,
    canvas: Canvas,
    path: Option<PathBuf>,
    cargo_project: Option<cargo_project::OpenCargoProject>,
    recent_projects: project_actions::RecentProjects,
    new_project: Option<project_actions::NewProject>,
    rust_files: rust_files::RustFiles,
    explorer: explorer::Explorer,
    quick_open: quick_open::QuickOpen,
    search: String,
    details_filter: String,
    catalog: Catalog,
    plugins: Plugins,
    libraries: libraries::Libraries,
    node_menu: Option<node_menu::NodeMenu>,
    pinned_categories: std::collections::BTreeSet<String>,
    status: String,
    console: String,
    problems: Option<std::collections::BTreeSet<project::Problem>>,
    problem_source: Option<problems::ProblemSource>,
    compiled_problems: Option<problems::CompiledProblems>,
    workspace: Workspace,
    job: Option<project::RunJob>,
}

impl Editor {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::configure(&cc.egui_ctx);
        let graph = Graph::demo();
        Self {
            baseline: graph.clone(),
            graph,
            canvas: Canvas::default(),
            path: None,
            cargo_project: None,
            recent_projects: project_actions::RecentProjects::load(cc.storage),
            new_project: None,
            rust_files: rust_files::RustFiles::default(),
            explorer: explorer::Explorer::default(),
            quick_open: quick_open::QuickOpen::default(),
            search: String::new(),
            details_filter: String::new(),
            catalog: Catalog::new(cc.egui_ctx.clone()),
            plugins: Plugins::load(),
            libraries: libraries::Libraries::default(),
            node_menu: None,
            pinned_categories: cc
                .storage
                .and_then(|storage| eframe::get_value(storage, node_tree::PIN_STORAGE_KEY))
                .unwrap_or_default(),
            status: "Ready".into(),
            console: "Run the sample graph to print 42.".into(),
            problems: None,
            problem_source: None,
            compiled_problems: None,
            workspace: Workspace::load(cc.storage),
            job: None,
        }
    }

    fn replace(&mut self, graph: Graph, path: Option<PathBuf>) {
        let views = self.keep_clean_graph_views();
        self.job = None;
        self.problems = None;
        self.problem_source = None;
        self.compiled_problems = None;
        self.cargo_project = None;
        self.rust_files = rust_files::RustFiles::default();
        self.baseline = graph.clone();
        self.graph = graph;
        self.path = path;
        self.canvas = Canvas::default();
        self.node_menu = None;
        self.libraries = libraries::Libraries::default();
        self.status = "Ready".into();
        self.report(views);
    }

    fn confirm_discard(&self) -> bool {
        let dirty = if self.rust_files.has_file() {
            self.rust_changes_pending()
        } else {
            self.graph != self.baseline
        };
        !dirty || Self::confirm_discard_changes("Discard unsaved graph changes?")
    }

    fn confirm_discard_changes(message: &str) -> bool {
        rfd::MessageDialog::new()
            .set_title("Unsaved changes")
            .set_description(message)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
            == rfd::MessageDialogResult::Yes
    }

    fn save(&mut self, choose_path: bool) -> anyhow::Result<()> {
        if self.rust_files.has_file() || self.cargo_project.is_some() {
            return self.save_rust(choose_path);
        }
        let path = if choose_path || self.path.is_none() {
            rfd::FileDialog::new()
                .add_filter("Rust Blueprint", &["blueprint"])
                .set_file_name("main.blueprint")
                .save_file()
        } else {
            self.path.clone()
        };
        if let Some(path) = path {
            project::save(&self.graph, &path)?;
            self.baseline = self.graph.clone();
            self.status = format!("Saved {}", path.display());
            self.path = Some(path);
        }
        Ok(())
    }

    fn report(&mut self, result: anyhow::Result<()>) {
        if let Err(error) = result {
            self.status = error.to_string();
            self.console = format!("{error:#}");
            self.workspace.open(Pane::Console);
        }
    }

    fn delete_selected(&mut self) {
        let nodes: std::collections::BTreeSet<_> = self
            .canvas
            .selection()
            .filter(|id| {
                self.graph
                    .nodes
                    .get(id)
                    .is_some_and(|n| !n.kind.is_signature_node())
            })
            .collect();
        if nodes.is_empty() {
            return;
        }
        self.graph.nodes.retain(|id, _| !nodes.contains(id));
        self.graph
            .links
            .retain(|link| !nodes.contains(&link.from.node) && !nodes.contains(&link.to.node));
        self.canvas.select_only(None);
        self.canvas.linking = None;
    }
}

impl eframe::App for Editor {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.canvas.observe_graph(&self.graph);
        self.poll_run();
        self.poll_method(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.confirm_discard() {
                let result = self.keep_clean_graph_views();
                self.report(result);
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
        if self.new_project.is_none()
            && !self.module_form_open()
            && !self.explorer.folder_form_open()
            && !self.rename_open()
        {
            self.quick_open_shortcuts(ctx);
            if !self.quick_open.is_open() {
                self.editor_shortcuts(ctx);
            }
        }
        self.poll_libraries(ctx);
        self.update_local_types(ctx);
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| self.toolbar(ui));
        self.draw_workspace(ctx);
        self.show_quick_open(ctx);
        self.show_new_project(ctx);
        self.show_module_form(ctx);
        self.show_folder_form(ctx);
        self.show_rename(ctx);
        self.canvas.observe_graph(&self.graph);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.workspace.save(storage);
        self.recent_projects.save(storage);
        eframe::set_value(storage, node_tree::PIN_STORAGE_KEY, &self.pinned_categories);
    }
}

impl Editor {
    fn step_graph_history(&mut self, redo: bool) {
        if self.canvas.step_history(&mut self.graph, redo) {
            self.node_menu = None;
            self.status = if redo {
                "Redid graph edit"
            } else {
                "Undid graph edit"
            }
            .into();
        }
    }

    fn editor_shortcuts(&mut self, ctx: &egui::Context) {
        if !ctx.wants_keyboard_input()
            && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z))
        {
            self.step_graph_history(ctx.input(|i| i.modifiers.shift));
        } else if !ctx.wants_keyboard_input()
            && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Y))
        {
            self.step_graph_history(true);
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
            let all = self.rust_files.has_file() && ctx.input(|i| i.modifiers.shift);
            let result = self.save(all);
            self.report(result);
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::O)) {
            self.pick_rust_files();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            self.run(ctx);
        }
        if self.cargo_project.is_some()
            && ctx
                .input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::B))
        {
            self.check_workspace(ctx);
        }
        if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Delete)) {
            self.delete_selected();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.canvas.linking = None;
            self.node_menu = None;
        }
    }
}
