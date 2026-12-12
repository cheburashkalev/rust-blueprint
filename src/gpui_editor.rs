mod action_menu;
mod analyzer;
mod checks;
mod canvas;
mod clipboard;
mod cursor;
mod details;
mod dock;
mod document;
mod extensions;
mod extract;
mod files;
mod find;
mod history;
mod input;
mod inspector;
mod layout;
mod libraries;
mod locals;
mod local_usage;
mod node_catalog;
mod operations;
mod ownership;
mod outline;
mod picker;
mod problems;
mod references;
mod scroll;
mod shell;
mod shortcuts;
mod sidebar;
mod signature;
mod source;
mod symbols;
mod welcome;

use crate::{
    graph::{Graph, Kind, Node, NodeId},
    plugins::Plugins,
    project::{self, CargoProject, Problem, RunJob},
    rust_nodes::RustFunction,
};
use anyhow::{Context as _, Result};
use document::Document;
use gpui::{
    App, AppContext, Bounds, Context, Entity, FocusHandle, Focusable, KeyBinding, Render,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, prelude::*, px, size,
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
        NextDiagnostic,
        CollapseSelection,
        ExpandSelection,
        RemoveNode,
        CopyNodes,
        PasteNodes,
        DuplicateNodes,
        AddComment,
        AddBookmark,
        ViewBookmarks,
        ViewBack,
        ViewForward,
        NodeNote,
        FrameSelection,
        FrameGraph,
        Undo,
        Redo,
        FindFile,
        FindGraph,
        FindProject,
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
    References,
    Libraries,
}
#[derive(Clone, Copy, PartialEq)]
enum Form {
    Project(project::ProjectKind),
    Handler(bool),
    Extract,
    Find,
    Clone,
}
struct Editor {
    focus: FocusHandle,
    graph: Graph,
    baseline: Graph,
    /// Graph as of the last history checkpoint; `changed()` compares against
    /// it to decide whether a new transaction must be recorded.
    previous: Graph,
    /// File edits (`path`, `before`, `after`) performed since the last
    /// checkpoint, merged into the transaction `changed()` records.
    /// Unified chronological history of graph and source edits.
    edit_history: history::History,
    graph_histories: history::GraphHistories,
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
    ownership: Vec<ownership::Conflict>,
    moved_fields: std::collections::BTreeSet<(NodeId,String)>,
    problem: problems::Focus,
    source_view: Option<source::SourceView>,
    source_anchor: Option<usize>,
    watching: bool,
    last_functions: BTreeMap<PathBuf, String>,
    navigation: Vec<(PathBuf, usize, NodeId)>,
    console: String,
    graph_references: Vec<references::GraphReference>,
    find: find::State,
    reference_query: Option<String>,
    reference_type: Option<references::TypeIdentity>,
    status: String,
    problems: Vec<Problem>,
    extract: extract::State,
    checks: checks::Checks,
    job: Option<RunJob>,
    plugins: Plugins,
    tab: Tab,
    floating: BTreeMap<dock::Pane, gpui::WindowHandle<dock::FloatingPane>>,
    opening_panes: std::collections::BTreeSet<dock::Pane>,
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
    favorite_actions: std::collections::BTreeSet<String>,
    recent_actions: Vec<String>,
    #[cfg(test)]
    #[serde(skip)]
    action_test_path: Option<PathBuf>,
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
            favorite_actions: Default::default(),
            recent_actions: Vec::new(),
            #[cfg(test)]
            action_test_path: None,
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
        let path = Self::path().context("Settings directory unavailable")?;
        self.save_to(&path)
    }
    fn save_to(&self,path:&std::path::Path)->Result<()> {
        use std::io::Write;
        let parent = path.parent().context("Missing settings directory")?;
        std::fs::create_dir_all(parent)?;
        let mut f = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(f.as_file_mut(), self)?;
        f.flush()?;
        f.persist(path)?;
        Ok(())
    }
}

// The platform must pump events while the window is being created.
#[cfg(all(test, windows))]
fn run_window_test<V: gpui::Render + 'static>(
    open: impl FnOnce(&mut App) -> gpui::Task<Result<gpui::WindowHandle<V>>> + 'static,
    check: impl FnOnce(&mut App, gpui::WindowHandle<V>) -> Result<()> + 'static,
) -> Result<()> {
    let result = std::rc::Rc::new(std::cell::Cell::new(None));
    let output = result.clone();
    gpui_platform::application().run(move |cx| {
        let window = open(cx);
        cx.spawn(async move |cx| {
            let opened = window.await;
            cx.update(|cx| {
                output.set(Some(opened.and_then(|handle| check(cx, handle))));
                cx.quit();
            });
        })
        .detach();
    });
    result.take().context("GPUI closed before the test ran")?
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "interactive empty canvas for the BP00 recording, close the window to finish"]
fn bp00_interactive_canvas() {
    gpui_platform::application().run(|cx| {
        input::init(cx);
        shortcuts::bind(cx);
        picker::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |w, cx| {
                cx.new(|cx| {
                    let mut editor = Editor::new(w, cx);
                    editor.welcome = false;
                    editor.settings = Default::default();
                    editor.set_graph(Graph::empty());
                    editor.pan = [25., 50.];
                    editor
                })
            },
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

pub(super) fn launch() {
    gpui_platform::application().run(|cx: &mut App| {
        input::init(cx);
        shortcuts::bind(cx);
        picker::init(cx);
        let bounds = Bounds::centered(None, size(px(1340.), px(820.)), cx);
        // `open_window` schedules the window build on the main thread, so its
        // result must not be `block_on`ed here: that would run before the
        // platform message loop starts draining and deadlock. Instead the build
        // closure reports failure into the editor (which then shows the dialog
        // and quits), and the task is detached.
        cx.open_window(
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
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|_cx, _window_id| {
            if _cx.windows().is_empty() {
                _cx.quit()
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
        window.focus(&focus, cx);
        let mut editor = Self {
            focus,
            baseline: graph.clone(),
            previous: graph.clone(),
            edit_history: history::History::new(),
            graph_histories: Default::default(),
            graph,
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
            ownership: Vec::new(),
            moved_fields: Default::default(),
            problem: Default::default(),
            source_view: None,
            source_anchor: None,
            watching: false,
            last_functions: Default::default(),
            navigation: vec![],
            console: String::new(),
            graph_references: Vec::new(),
            find: Default::default(),
            reference_query: None,
            reference_type: None,
            status: "Ready".into(),
            problems: vec![],
            extract: Default::default(),
            checks: Default::default(),
            job: None,
            plugins: Plugins::load(),
            tab: Tab::Console,
            floating: BTreeMap::new(),
            opening_panes: Default::default(),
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
        self.record_change("Edit", Vec::new());
    }
    fn record_change(&mut self, label: &str, files: Vec<history::FileEdit>) {
        self.find.close();
        self.source_view = None;
        self.maintain_folds();
        self.graph.prune_routes();
        let graph_changed = self.previous != self.graph;
        if graph_changed && let Some(reason) = self.document.as_ref().and_then(Document::read_only_reason) {
            self.graph = self.previous.clone();
            self.selected = self.selected.filter(|id| self.graph.nodes.contains_key(id));
            self.canvas_state.selection.retain(|id| self.graph.nodes.contains_key(id));
            self.status = format!("Read only. {reason}");
            return;
        }
        if graph_changed || !files.is_empty() {
            let graph_before =
                graph_changed.then(|| std::mem::replace(&mut self.previous, self.graph.clone()));
            let transaction = history::EditTransaction {
                explorer: None,
                graph_after: graph_changed.then(|| self.graph.clone()),
                graph_before,
                files,
                label: label.into(),
            };
            self.edit_history.record(transaction);
            self.invalidate_checks();
        }
        self.checks.local_error = self.graph.validate().err().map(|e| e.to_string());
        self.refresh_node_issues();
    }
    /// Applies the most recent (or next) transaction: rewrites the files it
    /// touched and restores the graph it captured. Returns `Err` when a file
    /// could not be written (the history is left consistent for a retry).
    fn history(&mut self, redo: bool) {
        if let Some(reason) = self.document.as_ref().and_then(Document::read_only_reason) {
            self.status = format!("Read only. {reason}");
            return;
        }
        let transaction = match self.edit_history.apply(redo) {
            Ok(Some(transaction)) => transaction,
            Ok(None) => return,
            Err(error) => {
                self.report(Err(error));
                return;
            }
        };
        self.source_view = None;
        let graph = if redo {
            transaction.redo_graph()
        } else {
            transaction.undo_graph()
        };
        if let Some(graph) = graph {
            self.previous = graph.clone();
            self.clear_comments();
            self.graph = graph;
        }
        self.validate_scope();
        self.selected = self.selected.filter(|id| self.graph.nodes.contains_key(id));
        self.canvas_state
            .selection
            .retain(|id| self.graph.nodes.contains_key(id));
        self.canvas_state.context = None;
        self.panel = Default::default();
        if let Some(change) = &transaction.explorer {
            let target = if redo { &change.after } else { &change.before };
            if let Some((path, index)) = target
                && let Err(error) = self.show_explorer_change(change, redo, path, Some(*index))
            {
                let rollback = self.edit_history.apply(!redo);
                self.report(Err(match rollback {
                    Ok(_) => error,
                    Err(failure) => error.context(format!("Rollback failed. {failure:#}")),
                }));
                return;
            }
        } else if !transaction.files.is_empty() {
            self.reload_documents_after_history();
        }
        self.invalidate_checks();
        self.checks.local_error = self.graph.validate().err().map(|e| e.to_string());
        self.refresh_node_issues();
        let label = transaction.label;
        let remaining = if redo {
            self.edit_history.can_undo()
        } else {
            self.edit_history.can_redo()
        };
        self.set_status(format!(
            "{} {label}{}",
            if redo { "Redid" } else { "Undid" },
            if remaining { "" } else { " (history empty)" }
        ));
    }
    /// Re-reads every open document from disk after history rewrote files.
    fn reload_documents_after_history(&mut self) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        let path = document.path.clone();
        let index = self.function;
        match document::Document::open(&path) {
            Ok(fresh) => {
                self.function = index;
                // Sync the analyzer with the *freshly reloaded* document's own
                // source and revision, not the pre-undo buffer, so analysis
                // reflects what history just wrote to disk.
                let source = fresh.source.clone();
                let revision = fresh.revision().value();
                if let Ok(saved) = fresh.select_graph(index) {
                    self.baseline = saved;
                }
                self.document = Some(fresh);
                let _ = self.analyzer.sync(&path, &source, revision);
            }
            Err(error) => {
                self.console
                    .push_str(&format!("Failed to reload {}: {error:#}\n", path.display()));
            }
        }
        self.refresh_project_symbols();
        self.refresh_calls();
    }
    fn set_graph(&mut self, graph: Graph) {
        self.problem = Default::default();
        self.extract = Default::default();
        if self.form == Some(Form::Extract) {self.form=None;}
        self.previous = graph.clone();
        self.baseline = graph.clone();
        self.graph = graph;
        self.selected = None;
        self.edit_history.clear();
        self.canvas_state = Default::default();
        self.panel = Default::default();
        self.fit();
        self.changed();
    }
    fn fit(&mut self) {
        (self.pan, self.zoom) = self.folded_fit().unwrap_or_else(||layout::fit(&self.graph, self.bounds));
    }
    fn frame_selection(&mut self) {
        if let Some(id)=self.selected && self.selected_fold().is_none(){self.reveal_fold_member(id);}
        if let Some(i)=self.selected_frame(){
            let f=&self.graph.frames[i];
            if let Some(camera)=layout::fit_boxes(std::iter::once((f.position,f.size)),self.bounds){
                (self.pan,self.zoom)=camera;
            }
            return;
        }
        let mut selection = self.canvas_state.selection.clone();
        selection.extend(self.selected);
        if let Some(camera) = layout::fit_nodes(
            selection.iter().filter_map(|id| self.graph.nodes.get(id)),
            self.bounds,
        ) {
            (self.pan, self.zoom) = camera;
        }
    }
    fn show_form(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        self.extract = Default::default();
        self.field.update(cx, |f, cx| f.set_value("", cx));
        self.form = Some(form);
        self.panel.menu = None;
        self.recent_open = false;
        window.focus(&self.field.read(cx).focus_handle(cx), cx);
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

    /// The concrete Rust type to show for a pin, resolving `Self`/generics
    /// against the owning declaration. This is the single source of semantic
    /// truth used by the canvas label, the connection check and the context
    /// menu, so a `self` pin reads `&NewStruct<'a>` instead of "Rust".
    pub(super) fn pin_display_type(
        &self,
        node: &Node,
        slot: usize,
        output: bool,
    ) -> Option<String> {
        let owner = self.current_owner_definition();
        let raw = if output {
            crate::graph::OutputType::from_node(node, slot).map(|o| o.label.to_owned())
        } else if node.pin(slot, false).is_some_and(|(name, _)| name == "Target")
            && !node.struct_type.is_empty()
        {
            Some(node.struct_type.clone())
        } else {
            let parameter = slot.checked_sub(node.kind.inputs().len());
            parameter.and_then(|index| {
                node.function.as_ref().and_then(|f| f.parameters.get(index))
                    .map(|arg| arg.rust_type.clone())
                    .or_else(|| node.syntax.as_ref()?.input_types.get(index).cloned())
            }).filter(|ty| !ty.is_empty())
                .or_else(|| node.pin(slot, false).map(|(label, _)| label.to_owned()))
        }?;
        // Prefer the resolved rust_type when the node carries one (entry
        // inputs, syntax pins, function returns) so generics survive.
        let raw = node
            .entry_input(slot)
            .filter(|_| output && node.kind == Kind::Start)
            .map(|input| input.rust_type.clone())
            .unwrap_or(raw);
        // Build the `Self` replacement from the current method's owner plus the
        // impl block's generic arguments, so `&Self` in `impl<'a> NewStruct<'a>`
        // displays as `&NewStruct<'a>`.
        let self_replacement = self.self_replacement_path();
        crate::project::type_resolution::display_type(&raw, owner, self_replacement.as_deref())
    }

    /// The path `Self` should expand to for the current method: the owner type
    /// with its own generic arguments, e.g. `NewStruct<'a>`. Using the
    /// declaration's generics (not the method's `scoped_generics`) keeps the
    /// displayed parameters aligned with the type's parameter list.
    fn self_replacement_path(&self) -> Option<String> {
        let owner = self.current_owner_definition()?;
        Some(owner.display_name())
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
                            || e.extract.busy()
                            || e.find.busy()
                            || e.searching_actions()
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
