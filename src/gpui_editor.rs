mod action_menu;
mod analyzer;
mod canvas;
mod cursor;
mod clipboard;
mod details;
mod dock;
mod document;
mod extensions;
mod files;
mod input;
mod inspector;
mod layout;
mod libraries;
mod locals;
mod node_catalog;
mod operations;
mod outline;
mod picker;
mod shell;
mod scroll;
mod sidebar;
mod signature;
mod source;
mod symbols;
mod welcome;

use crate::{
    graph::{Graph, NodeId},
    plugins::Plugins,
    project::{self, CargoProject, Problem, RunJob},
    rust_nodes::RustFunction,
};
use anyhow::{Context as _, Result};
use document::Document;
use gpui::{
    App, AppContext, Application, Bounds, Context, Entity, FocusHandle, Focusable, KeyBinding,
    Render, TitlebarOptions, Window, WindowBounds, WindowOptions, actions, prelude::*, px, size,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

actions!(
    blueprint,
    [
        OpenProject,
        NewProject,
        Save,
        Run,
        Check,
        RemoveNode,
        CopyNodes,
        PasteNodes,
        Undo,
        Redo,
        FindFile,
        RenameOutline,
        ClosePopup,
        ConfirmForm,
        Definition,
        HoverInfo
    ]
);

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Console,
    Source,
    Problems,
    Libraries,
}
#[derive(Clone, Copy, PartialEq)]
enum Form {
    Project(project::ProjectKind),
    Handler(bool),
    Find,
    Clone,
}
struct Editor {
    focus: FocusHandle,
    graph: Graph,
    baseline: Graph,
    previous: Graph,
    undo: Vec<Graph>,
    redo: Vec<Graph>,
    selected: Option<NodeId>,
    pan: [f32; 2],
    zoom: f32,
    canvas_state: canvas::CanvasState,
    panel: details::PanelState,
    inspector_state: inspector::InspectorState,
    project: Option<CargoProject>,
    target: Option<(usize, usize)>,
    document: Option<Document>,
    standalone: Option<PathBuf>,
    function: usize,
    tabs: Vec<PathBuf>,
    files: Vec<PathBuf>,
    handlers: Vec<String>,
    calls: Vec<RustFunction>,
    preflight: Vec<(PathBuf, usize, NodeId, String)>,
    node_issues: BTreeMap<NodeId, String>,
    source_view: Option<source::SourceView>,
    source_anchor: Option<usize>,
    watching: bool,
    last_functions: BTreeMap<PathBuf, String>,
    navigation: Vec<(PathBuf, usize, NodeId)>,
    console: String,
    status: String,
    problems: Vec<Problem>,
    job: Option<RunJob>,
    plugins: Plugins,
    tab: Tab,
    floating: BTreeMap<dock::Pane, gpui::WindowHandle<dock::FloatingPane>>,
    restore_panes: bool,
    active_panes: [dock::Pane; 3],
    analyzer: analyzer::Analyzer,
    form: Option<Form>,
    field: Entity<input::TextInput>,
    recent_open: bool,
    welcome: bool,
    clone_loader: Option<std::sync::mpsc::Receiver<Result<PathBuf>>>,
    view_menu: bool,
    settings: Settings,
    libs: libraries::Libraries,
    file_actions: files::Actions,
    sidebar: sidebar::Sidebar,
    standard_loader: Option<
        std::sync::mpsc::Receiver<anyhow::Result<crate::rust_nodes::standard::StandardLibrary>>,
    >,
    standard: Option<crate::rust_nodes::standard::StandardLibrary>,
    bounds: [f32; 2],
}
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    dock: dock::Dock,
    detached: BTreeMap<dock::Pane, dock::Placement>,
    recent: Vec<PathBuf>,
    left_width: f32,
    right_width: f32,
    bottom_height: f32,
    explorer_height: f32,
    left: bool,
    right: bool,
    bottom: bool,
    context_sensitive: bool,
    advanced_rust_nodes: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            dock: Default::default(),
            detached: BTreeMap::new(),
            recent: vec![],
            left_width: 248.,
            right_width: 280.,
            bottom_height: 184.,
            explorer_height: 220.,
            left: true,
            right: true,
            bottom: true,
            context_sensitive: true,
            advanced_rust_nodes: false,
        }
    }
}
impl Settings {
    fn path() -> Option<PathBuf> {
        if cfg!(windows) {
            std::env::var_os("APPDATA").map(PathBuf::from)
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|s| PathBuf::from(s).join(".config")))
        }
        .map(|p| p.join("Rust Blueprint").join("gpui.json"))
    }
    fn load() -> Self {
        let mut s: Self = Self::path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|s| serde_json::from_slice(&s).ok())
            .unwrap_or_else(|| Self {
                recent: Self::legacy_recent().unwrap_or_default(),
                ..Default::default()
            });
        s.recent.retain(|p| CargoProject::is_blueprint_manifest(p));
        s
    }
    fn legacy_recent() -> Option<Vec<PathBuf>> {
        #[derive(Deserialize)]
        struct Entry {
            manifest: PathBuf,
        }
        let path = Self::path()?.parent()?.join("data").join("app.ron");
        let settings: BTreeMap<String, String> =
            ron::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        let entries: Vec<Entry> = ron::from_str(settings.get("recent-cargo-projects-v1")?).ok()?;
        Some(entries.into_iter().map(|entry| entry.manifest).collect())
    }
    fn save(&self) -> Result<()> {
        use std::io::Write;
        let path = Self::path().context("Settings directory unavailable")?;
        let parent = path.parent().context("Missing settings directory")?;
        std::fs::create_dir_all(parent)?;
        let mut f = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(f.as_file_mut(), self)?;
        f.flush()?;
        f.persist(path)?;
        Ok(())
    }
}

pub(super) fn launch() {
    Application::new().run(|cx: &mut App| {
        input::init(cx);
        clipboard::bind_keys(cx);
        picker::init(cx);
        cx.bind_keys([
            KeyBinding::new("enter", ConfirmForm, Some("ProjectForm")),
            KeyBinding::new("f2", RenameOutline, Some("OutlineSymbols && !TextInput")),
            KeyBinding::new("f12", Definition, None),
            KeyBinding::new("ctrl-i", HoverInfo, None),
            KeyBinding::new("ctrl-o", OpenProject, None),
            KeyBinding::new("ctrl-n", NewProject, None),
            KeyBinding::new("ctrl-s", Save, None),
            KeyBinding::new("f5", Run, None),
            KeyBinding::new("ctrl-shift-b", Check, None),
            KeyBinding::new("ctrl-p", FindFile, None),
            KeyBinding::new("escape", ClosePopup, None),
            KeyBinding::new("delete", RemoveNode, Some("Blueprint")),
            KeyBinding::new("ctrl-z", Undo, Some("Blueprint")),
            KeyBinding::new("ctrl-y", Redo, Some("Blueprint")),
        ]);
        let bounds = Bounds::centered(None, size(px(1340.), px(820.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Rust Blueprint".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Maximized(bounds)),
                window_min_size: Some(size(px(900.), px(600.))),
                ..Default::default()
            },
            |window, cx| {
                let editor = cx.new(|cx| Editor::new(window, cx));
                let weak = editor.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    weak.update(cx, |e, cx| {
                        if !e.leave_document() {
                            return false;
                        }
                        e.close_detached(cx);
                        true
                    })
                    .unwrap_or(true)
                });
                editor
            },
        );
        if let Err(error) = opened {
            rfd::MessageDialog::new()
                .set_title("Rust Blueprint")
                .set_description(format!("Could not open the editor: {error:#}"))
                .show();
            cx.quit();
            return;
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        cx.activate(true);
    })
}

impl Editor {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let graph = Graph::demo();
        let focus = cx.focus_handle();
        window.focus(&focus);
        let mut editor = Self {
            focus,
            baseline: graph.clone(),
            previous: graph.clone(),
            graph,
            undo: vec![],
            redo: vec![],
            selected: None,
            pan: [6., 8.],
            zoom: 0.75,
            canvas_state: Default::default(),
            panel: Default::default(),
            inspector_state: Default::default(),
            project: None,
            target: None,
            document: None,
            standalone: None,
            function: 0,
            tabs: vec![],
            files: vec![],
            handlers: vec![],
            calls: vec![],
            preflight: vec![],
            node_issues: BTreeMap::new(),
            source_view: None,
            source_anchor: None,
            watching: false,
            last_functions: Default::default(),
            navigation: vec![],
            console: String::new(),
            status: "Ready".into(),
            problems: vec![],
            job: None,
            plugins: Plugins::load(),
            tab: Tab::Console,
            floating: BTreeMap::new(),
            restore_panes: true,
            active_panes: [
                dock::Pane::Explorer,
                dock::Pane::Details,
                dock::Pane::Console,
            ],
            analyzer: Default::default(),
            form: None,
            field: cx.new(|cx| input::TextInput::new("", cx)),
            recent_open: false,
            welcome: true,
            clone_loader: None,
            view_menu: false,
            settings: Settings::load(),
            libs: Default::default(),
            file_actions: Default::default(),
            sidebar: Default::default(),
            standard_loader: None,
            standard: None,
            bounds: [800., 500.],
        };
        if editor.settings.advanced_rust_nodes {
            editor.reload_standard_catalog(cx);
        }
        editor.watch_jobs(cx);
        editor
    }
    fn set_status(&mut self, status: String) {
        self.status = status;
    }
    fn report(&mut self, result: Result<()>) {
        if let Err(error) = result {
            self.status = format!("{error:#}");
            self.console.push_str(&format!("{}\n", self.status));
            self.show_tab(Tab::Console);
        }
    }
    fn changed(&mut self) {
        self.source_view = None;
        if self.previous != self.graph {
            self.undo
                .push(std::mem::replace(&mut self.previous, self.graph.clone()));
            if self.undo.len() > 32 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        self.refresh_node_issues();
    }
    fn history(&mut self, redo: bool) {
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some(next) = from.pop() {
            to.push(std::mem::replace(&mut self.graph, next));
            self.previous = self.graph.clone();
            self.selected = self.selected.filter(|id| self.graph.nodes.contains_key(id));
            self.canvas_state
                .selection
                .retain(|id| self.graph.nodes.contains_key(id));
            self.canvas_state.context = None;
            self.panel = Default::default();
            self.changed();
        }
    }
    fn set_graph(&mut self, graph: Graph) {
        self.previous = graph.clone();
        self.baseline = graph.clone();
        self.graph = graph;
        self.selected = None;
        self.undo.clear();
        self.redo.clear();
        self.canvas_state = Default::default();
        self.panel = Default::default();
        self.fit();
        self.changed();
    }
    fn fit(&mut self) {
        (self.pan, self.zoom) = layout::fit(&self.graph, self.bounds);
    }
    fn show_form(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |f, cx| f.set_value("", cx));
        self.form = Some(form);
        self.panel.menu = None;
        self.recent_open = false;
        window.focus(&self.field.read(cx).focus_handle(cx));
    }
    fn graph_needs_save(&self) -> bool {
        self.graph != self.baseline
            || self.document.as_ref().is_some_and(|doc| {
                doc.pending_http_output(self.function, &self.graph)
                    .is_some()
            })
    }

    fn has_canvas(&self) -> bool {
        self.document
            .as_ref()
            .map_or(self.project.is_none(), |doc| {
                doc.functions
                    .items
                    .get(self.function)
                    .is_some_and(|f| f.has_body())
            })
    }

    fn live_source(&self) -> Result<String> {
        if let Some(doc) = &self.document {
            if self.graph_needs_save() && self.function < doc.functions.items.len() {
                doc.preview(self.function, &self.graph)
            } else {
                Ok(doc.source.clone())
            }
        } else {
            self.plugins.compile(&self.graph)
        }
    }
    fn watch_jobs(&mut self, cx: &mut Context<Self>) {
        if self.watching {
            return;
        }
        self.watching = true;
        cx.spawn(async move |editor, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                if !editor
                    .update(cx, |e, cx| {
                        let dirty = e.poll_jobs(cx);
                        if dirty {
                            cx.notify();
                        }
                        e.watching = e.job.is_some()
                            || e.libs.busy()
                            || e.file_actions.busy()
                            || e.standard_loader.is_some()
                            || e.clone_loader.is_some()
                            || e.analyzer.busy();
                        e.watching
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
}
