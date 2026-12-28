mod action_menu;
use blueprint_application::analysis as analyzer;
mod breakpoints;
mod canvas;
mod pin_display;
mod pin_palette;
mod semantic_pins;
#[cfg(test)]
mod empty_string_tests;
mod checks;
mod clipboard;
mod cursor;
mod details;
mod dock;
mod graphite;
#[cfg(all(test, windows))]
mod graphite_tests;
mod workbench;
use blueprint_application::document;
mod event_graph;
mod extensions;
mod extract;
mod files;
mod find;
use blueprint_application::history;
mod input;
mod inspector;
mod layout;
mod libraries;
mod local_usage;
mod locals;
mod node_catalog;
mod operations;
mod outline;
mod ownership;
mod picker;
mod problems;
mod references;
mod result_ui;
mod scroll;
mod shell;
mod shortcuts;
mod sidebar;
mod signature;
mod source;
mod console;
use blueprint_application::symbols;
mod trace_view;
mod visual_macros;
mod welcome;
mod new_project;
mod clone_repository;

use crate::{
    graph::{Graph, Kind, NodeId},
    project::{
        self, CargoAction, CargoProject, CargoTestScope,
    },
};
use anyhow::{Context as _, Result};
use document::Document;
#[cfg(test)]
use project::Problem;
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
        DebugRun,
        DebugStepInto,
        DebugStepOver,
        DebugStepOut,
        DebugPause,
        DebugStop,
        ToggleBreakpoint,
        ClearProjectBreakpoints,
        Check,
        NextDiagnostic,
        ToggleDrawer,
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
        ArrangeGraph,
        ArrangeSelected,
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

use blueprint_application::execution::{DebugStopHistoryEntry, preferences::ExecutionPreferences};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Console,
    Trace,
    Source,
    Problems,
    References,
    Libraries,
}
#[derive(Clone, Copy, PartialEq)]
enum Form {
    CargoConfiguration,
    GenerateTest,
    Handler(bool),
    Extract,
    VisualMacro,
    InstantiateVisualMacro,
    Find,
}
struct Editor {
    services: blueprint_application::ports::Services,
    session: blueprint_application::session::EditorSession,
    focus: FocusHandle,
    selected: Option<NodeId>,
    pan: [f32; 2],
    zoom: f32,
    canvas_state: canvas::CanvasState,
    field_pin_types: std::cell::RefCell<action_menu::FieldPinTypes>,
    panel: details::PanelState,
    inspector_state: inspector::InspectorState,
    ownership: Vec<ownership::Conflict>,
    problem: problems::Focus,
    problem_panel: problems::Panel,
    source_panel_state: source::Panel,
    source_view: Option<source::SourceView>,
    source_anchor: Option<usize>,
    source_cursor_line: Option<usize>,
    watching: bool,
    console: String,
    console_panel: console::Panel,
    console_focus: gpui::FocusHandle,
    _console_keys: gpui::Subscription,
    unsaved_dialog: rfd::MessageDialog,
    references: references::Panel,
    find: find::State,
    status: String,
    extract: extract::State,
    trace_selection_sequence: Option<u64>,
    trace_expanded_watches: std::collections::BTreeSet<(u64, String, Vec<usize>)>,
    debug_pane: trace_view::DebugPane,
    recorded_frame_selection: Option<(u64, i64, i64)>,
    adapter_install: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    debug_history_expanded: bool,
    data_flow_breakpoints_open: bool,
    data_flow_trace_open: bool,
    data_flow_trace_scroll: gpui::ScrollHandle,
    data_flow_scroll: gpui::ScrollHandle,
    data_flow_breakpoint_scroll: gpui::ScrollHandle,
    selected_debug_stop_sequence: Option<u64>,
    explicit_debug_overlay_stop: Option<u64>,
    debug_hover_watch: Option<breakpoints::GraphWatch>,
    trace_paused_events: std::collections::VecDeque<project::tracing::TraceEvent>,
    trace_view_paused: bool,
    history_scroll: trace_view::HistoryScroll,
    breakpoint_scroll: gpui::ScrollHandle,
    saved_watch_scroll: gpui::ScrollHandle,
    call_stack_scroll: gpui::ScrollHandle,
    execution_trace_scroll: gpui::ScrollHandle,
    trace_panel_width: std::rc::Rc<std::cell::Cell<f32>>,
    trace_instance_filter: Option<u64>,
    trace_task_filter: Option<u64>,
    trace_debug_object_filter: Option<u64>,
    trace_await_resumes_only: bool,
    trace_all_events: bool,
    trace_workbench: trace_view::TraceWorkbench,
    trace_history_full_noted: bool,
    breakpoint_edit: Option<breakpoints::EditDraft>,
    breakpoint_menu: Option<trace_view::BreakpointMenu>,
    watch_expression_input: Entity<input::TextInput>,
    tab: Tab,
    floating: BTreeMap<dock::Pane, gpui::WindowHandle<dock::FloatingPane>>,
    opening_panes: std::collections::BTreeSet<dock::Pane>,
    restore_panes: bool,
    active_panes: [dock::Pane; 3],
    form: Option<Form>,
    field: Entity<input::TextInput>,
    macro_type_parameters: Entity<input::TextInput>,
    cargo_config_features: Entity<input::TextInput>,
    cargo_config_cargo_arguments: Entity<input::TextInput>,
    cargo_config_program_arguments: Entity<input::TextInput>,
    cargo_config_working_directory: Entity<input::TextInput>,
    cargo_config_test_filter: Entity<input::TextInput>,
    test_arguments: Vec<TestArgumentInput>,
    test_expected: Option<Entity<input::TextInput>>,
    test_target: Option<(PathBuf, usize, String)>,
    cargo_config_action: CargoAction,
    cargo_config_test_scope: CargoTestScope,
    pending_visual_macro: Option<(visual_macros::Definition, [f32; 2], String)>,
    recent_open: bool,
    welcome: bool,
    start: welcome::Start,
    new_project: Option<new_project::NewProjectPage>,
    clone_page: Option<clone_repository::ClonePage>,
    view_menu: bool,
    settings: Settings,
    libs: libraries::Libraries,
    file_actions: files::Actions,
    sidebar: sidebar::Sidebar,
    standard_loader: Option<
        std::sync::mpsc::Receiver<anyhow::Result<crate::rust_nodes::standard::StandardLibrary>>,
    >,
    bounds: [f32; 2],
}

struct TestArgumentInput {
    name: String,
    rust_type: String,
    field: Entity<input::TextInput>,
}
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    dock: dock::Dock,
    detached: BTreeMap<dock::Pane, dock::Placement>,
    recent: Vec<PathBuf>,
    pinned_projects: std::collections::BTreeSet<PathBuf>,
    opened_at: BTreeMap<PathBuf, std::time::SystemTime>,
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
            pinned_projects: Default::default(),
            opened_at: Default::default(),
            left_width: graphite::LEFT_DEFAULT,
            right_width: graphite::RIGHT_DEFAULT,
            bottom_height: 184.,
            explorer_height: graphite::EXPLORER_DEFAULT,
            left: true,
            right: true,
            bottom: false,
            context_sensitive: true,
            favorite_actions: Default::default(),
            recent_actions: Vec::new(),
            #[cfg(test)]
            action_test_path: None,
            advanced_rust_nodes: false,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct SettingsFile {
    #[serde(flatten)]
    ui: Settings,
    #[serde(flatten)]
    execution: ExecutionPreferences,
}

#[derive(Serialize)]
struct SettingsFileRef<'a> {
    #[serde(flatten)]
    ui: &'a Settings,
    #[serde(flatten)]
    execution: &'a ExecutionPreferences,
}

impl SettingsFile {
    fn load(services: blueprint_application::ports::Services) -> Self {
        let store = services.settings;
        let mut settings: Self = store.load().ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| Self {
                ui: Settings {
                    recent: store.legacy_recent().unwrap_or_default(),
                    ..Default::default()
                },
                ..Default::default()
            });
        settings.ui.recent.retain(|p| CargoProject::is_blueprint_manifest_with(p, services.manifests));
        settings.ui.prune_recents();
        settings
    }

    #[cfg(test)]
    fn save_to(&self, path: &std::path::Path) -> Result<()> {
        blueprint_infrastructure::storage::save_settings_to(path, &serde_json::to_vec(&SettingsFileRef {
            ui: &self.ui, execution: &self.execution,
        })?)
    }
}

impl Editor {
    fn save_settings(&self) -> Result<()> {
        self.services.settings.save(&serde_json::to_vec(&SettingsFileRef {
            ui: &self.settings,
            execution: &self.session.execution_preferences,
        })?)
    }
}

#[cfg(test)]
mod cargo_configuration_settings_tests {
    use super::*;

    #[test]
    fn legacy_flat_execution_settings_are_read_and_written_without_changing_keys() -> Result<()> {
        let raw = serde_json::json!({
            "left_width": 351.0,
            "breakpoints": {"next_id": 12, "breakpoints": [{
                "id": 11, "path": "src/main.rs", "line": 3, "enabled": true,
                "anchor": {"line":"run()","before":"fn main()","after":"}"},
                "resolved_line": 99, "adapter_message": "temporary",
                "hit_condition": ">= 2"
            }]},
            "graph_watches": [{
                "id": 15, "path": "src/main.rs",
                "target": {"function_name":"main","occurrence":0,"node":42},
                "slot":0,"name":"Index","expression":"v42"
            }],
            "expression_watches": [{"id":16,"expression":"v42 * 2"}],
            "next_watch_id": 17,
            "dap_adapter": "adapter/codelldb.exe",
            "cargo_configurations": []
        });
        let loaded: SettingsFile = serde_json::from_value(raw)?;
        assert_eq!(loaded.ui.left_width, 351.0);
        let point = &loaded.execution.breakpoints.all()[0];
        assert_eq!(point.hit_condition.as_deref(), Some(">= 2"));
        assert_eq!(point.resolved_line, None);
        assert_eq!(point.adapter_message, None);
        assert!(!loaded.execution.graph_watches[0].output);
        assert_eq!(loaded.execution.next_watch_id, 17);
        let encoded = serde_json::to_value(SettingsFileRef {
            ui: &loaded.ui, execution: &loaded.execution,
        })?;
        assert_eq!(encoded["expression_watches"][0]["expression"], "v42 * 2");
        assert_eq!(encoded["dap_adapter"], "adapter/codelldb.exe");
        assert!(encoded.get("ui").is_none() && encoded.get("execution").is_none());
        assert!(encoded["breakpoints"]["breakpoints"][0].get("resolved_line").is_none());
        let legacy_without_debug: SettingsFile = serde_json::from_str(r#"{"left_width":380.0}"#)?;
        assert_eq!(legacy_without_debug.execution.next_watch_id, 1);
        assert_eq!(legacy_without_debug.ui.right_width, Settings::default().right_width);
        Ok(())
    }
    #[test]
    fn graph_pin_watches_round_trip_in_user_settings() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("gpui.json");
        let watch = breakpoints::GraphWatch {
            id: 7,
            path: directory.path().join("src/lib.rs"),
            target: breakpoints::GraphTarget {
                function_name: "calculate".into(),
                occurrence: 1,
                node: NodeId(42),
            },
            slot: 2,
            output: true,
            trace_node: None,
            trace_only: false,
            type_name: None,
            name: "Add · Output".into(),
            expression: "v42".into(),
        };
        let mut settings = SettingsFile::default();
        settings.execution.graph_watches.push(watch.clone());
        let expression_watch = blueprint_application::execution::preferences::ExpressionWatch {
            id: 8,
            expression: "account.balance > 0".into(),
        };
        settings.execution.expression_watches.push(expression_watch.clone());
        settings.execution.next_watch_id = 9;
        settings.save_to(&path)?;

        let restored: SettingsFile = serde_json::from_slice(&std::fs::read(path)?)?;
        assert_eq!(restored.execution.graph_watches, vec![watch]);
        assert_eq!(restored.execution.expression_watches, vec![expression_watch]);
        assert_eq!(restored.execution.next_watch_id, 9);
        Ok(())
    }

    #[test]
    fn cargo_configurations_round_trip_in_user_settings_without_environment_values() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("gpui.json");
        let configuration = project::CargoConfiguration {
            name: "app smoke test".into(),
            manifest: directory.path().join("Cargo.toml"),
            package_id: "path+file:///workspace/app#app@0.1.0".into(),
            target_name: "app".into(),
            target_kind: vec!["bin".into()],
            action: CargoAction::Test,
            test_scope: CargoTestScope::Workspace,
            test_filter: "smoke".into(),
            features: vec!["serde".into()],
            cargo_arguments: vec!["--no-fail-fast".into()],
            program_arguments: vec!["smoke".into()],
            working_directory: directory.path().to_owned(),
        };
        let mut settings = SettingsFile::default();
        settings.execution.cargo_configurations.push(configuration.clone());
        settings.save_to(&path)?;

        let encoded = std::fs::read(&path)?;
        let json: serde_json::Value = serde_json::from_slice(&encoded)?;
        let stored = json["cargo_configurations"][0]
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("serialized configuration is missing"))?;
        assert!(!stored.contains_key("environment"));
        assert!(!stored.contains_key("env"));

        let restored: SettingsFile = serde_json::from_slice(&encoded)?;
        assert_eq!(restored.execution.cargo_configurations, vec![configuration]);

        let mut legacy = json;
        legacy["cargo_configurations"][0]
            .as_object_mut()
            .context("configuration object")?
            .remove("test_scope");
        legacy["cargo_configurations"][0]
            .as_object_mut()
            .context("configuration object")?
            .remove("test_filter");
        let restored: SettingsFile = serde_json::from_value(legacy)?;
        assert_eq!(
            restored.execution.cargo_configurations[0].test_scope,
            CargoTestScope::Target
        );
        assert_eq!(restored.execution.cargo_configurations[0].test_filter, "");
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

pub fn launch(services: blueprint_application::ports::Services) {
    gpui_platform::application().run(move |cx: &mut App| {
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
                    appears_transparent: cfg!(windows),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Maximized(bounds)),
                window_min_size: Some(size(px(900.), px(600.))),
                ..Default::default()
            },
            move |window, cx| {
                let editor = cx.new(|cx| Editor::with_services(window, cx, services));
                let weak = editor.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    weak.update(cx, |e, cx| {
                        if e.new_project.as_ref().is_some_and(|page| page.busy)
                            || e.clone_page.as_ref().is_some_and(clone_repository::ClonePage::busy)
                            || !e.leave_document() {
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
    #[cfg(test)]
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_services(window, cx, blueprint_infrastructure::services())
    }

    fn with_services(window: &mut Window, cx: &mut Context<Self>, services: blueprint_application::ports::Services) -> Self {
        let graph = Graph::demo();
        let focus = cx.focus_handle();
        cx.observe_window_activation(window, |e, w, cx| {
            if !w.is_window_active() && e.finish_overview(false) {
                cx.notify();
            }
        }).detach();
        cx.on_blur(&focus, window, |e, _, cx| {
            if e.finish_overview(false) {
                cx.notify();
            }
        }).detach();
        window.focus(&focus, cx);
        let SettingsFile { ui: settings, execution } = SettingsFile::load(services);
        let mut editor = Self {
            services,
            session: blueprint_application::session::EditorSession::new(graph, (services.load_plugins)(), analyzer::Analyzer::new(services.analyzer, services.documents, services.std_source_path)),
            focus,
            selected: None,
            pan: [6., 8.],
            zoom: 0.75,
            canvas_state: Default::default(),
            field_pin_types: Default::default(),
            panel: Default::default(),
            inspector_state: Default::default(),
            ownership: Vec::new(),
            problem: Default::default(),
            problem_panel: Default::default(),
            source_panel_state: Default::default(),
            source_view: None,
            source_anchor: None,
            source_cursor_line: None,
            watching: false,
            console: String::new(),
            console_panel: Default::default(),
            console_focus: cx.focus_handle(),
            _console_keys: Self::bind_console_keys(cx),
            unsaved_dialog: rfd::MessageDialog::new().set_parent(window),
            references: Default::default(),
            find: Default::default(),
            status: "Ready".into(),
            extract: Default::default(),
            trace_selection_sequence: None,
            trace_expanded_watches: std::collections::BTreeSet::new(),
            debug_pane: Default::default(),
            recorded_frame_selection: None,
            adapter_install: None,
            debug_history_expanded: false,
            data_flow_breakpoints_open: false,
            data_flow_trace_open: false,
            data_flow_trace_scroll: Default::default(),
            data_flow_scroll: Default::default(),
            data_flow_breakpoint_scroll: Default::default(),
            selected_debug_stop_sequence: None,
            explicit_debug_overlay_stop: None,
            debug_hover_watch: None,
            trace_paused_events: std::collections::VecDeque::new(),
            trace_view_paused: false,
            history_scroll: Default::default(),
            breakpoint_scroll: Default::default(),
            saved_watch_scroll: Default::default(),
            call_stack_scroll: Default::default(),
            execution_trace_scroll: Default::default(),
            trace_panel_width: Default::default(),
            trace_instance_filter: None,
            trace_task_filter: None,
            trace_debug_object_filter: None,
            trace_await_resumes_only: false,
            trace_all_events: false,
            trace_workbench: Default::default(),
            trace_history_full_noted: false,
            breakpoint_edit: None,
            breakpoint_menu: None,
            watch_expression_input: cx.new(|cx| {
                input::TextInput::new("", cx)
                    .with_placeholder("Rust expression, e.g. account.balance")
            }),
            tab: Tab::Console,
            floating: BTreeMap::new(),
            opening_panes: Default::default(),
            restore_panes: true,
            active_panes: [
                dock::Pane::Explorer,
                dock::Pane::Details,
                dock::Pane::Console,
            ],
            form: None,
            field: cx.new(|cx| input::TextInput::new("", cx)),
            macro_type_parameters: cx
                .new(|cx| input::TextInput::new("", cx).with_placeholder("T: Clone + Send")),
            cargo_config_features: cx
                .new(|cx| input::TextInput::new("", cx).with_placeholder("default, serde")),
            cargo_config_cargo_arguments: cx
                .new(|cx| input::TextInput::new("[]", cx).with_placeholder("[\"--all-targets\"]")),
            cargo_config_program_arguments: cx
                .new(|cx| input::TextInput::new("[]", cx).with_placeholder("[\"--help\"]")),
            cargo_config_working_directory: cx
                .new(|cx| input::TextInput::new("", cx).with_placeholder("Package directory")),
            cargo_config_test_filter: cx
                .new(|cx| input::TextInput::new("", cx).with_placeholder("test name or substring")),
            test_arguments: Vec::new(),
            test_expected: None,
            test_target: None,
            cargo_config_action: CargoAction::Run,
            cargo_config_test_scope: CargoTestScope::Target,
            pending_visual_macro: None,
            recent_open: false,
            welcome: true,
            start: welcome::Start::new(cx),
            new_project: None,
            clone_page: None,
            view_menu: false,
            settings,
            libs: Default::default(),
            file_actions: Default::default(),
            sidebar: Default::default(),
            standard_loader: None,
            bounds: [800., 500.],
        };
        editor.session.execution_preferences = execution;
        // Generic bounds need the trait index even with advanced nodes hidden.
        editor.reload_standard_catalog(cx);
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
        let graph_changed = self.session.has_pending_edit();
        if graph_changed {
            self.clear_route_point();
        }
        match self.session.checkpoint(label, files) {
            Ok(true) => self.clear_diagnostic_views(),
            Ok(false) => {}
            Err(error) => {
                self.selected = self.selected.filter(|id| self.session.graph().nodes.contains_key(id));
                self.canvas_state.selection.retain(|id| self.session.graph().nodes.contains_key(id));
                self.set_status(error.to_string());
                return;
            }
        }
        self.session.checks.local_error = self.session.graph().validate().err().map(|e| e.to_string());
        self.refresh_node_issues();
        if graph_changed && self.sidebar.event_graph {
            self.refresh_event_graph();
        }
    }
    /// Applies the most recent (or next) transaction: rewrites the files it
    /// touched and restores the graph it captured. Returns `Err` when a file
    /// could not be written (the history is left consistent for a retry).
    fn history(&mut self, redo: bool) {
        let change = match self.session.navigate_history(self.services.documents, redo) {
            Ok(Some(change)) => change,
            Ok(None) => return,
            Err(error) => {
                self.report(Err(error));
                return;
            }
        };
        let source_changed = change.source_changed;
        let transaction = change.transaction;
        self.source_view = None;
        if change.graph_changed {
            self.clear_comments();
            self.clear_route_point();
        }
        self.validate_scope();
        self.selected = self.selected.filter(|id| self.session.graph().nodes.contains_key(id));
        self.canvas_state
            .selection
            .retain(|id| self.session.graph().nodes.contains_key(id));
        self.canvas_state.context = None;
        self.panel = Default::default();
        if let Some(change) = &transaction.explorer {
            let target = if redo { &change.after } else { &change.before };
            if let Some((path, index)) = target
                && let Err(error) = self.show_explorer_change(change, redo, path, Some(*index))
            {
                let rollback = self.session.navigate_history(self.services.documents, !redo);
                self.report(Err(match rollback {
                    Ok(_) => error,
                    Err(failure) => error.context(format!("Rollback failed. {failure:#}")),
                }));
                return;
            }
        } else if !transaction.files.is_empty() {
            if let Some(error) = change.reload_error {
                self.console.push_str(&format!("{error:#}\n"));
            }
            self.refresh_project_symbols();
        }
        if source_changed {
            self.clear_diagnostic_views();
        }
        self.session.checks.local_error = self.session.graph().validate().err().map(|e| e.to_string());
        self.refresh_node_issues();
        if self.sidebar.event_graph {
            self.refresh_event_graph();
        }
        let label = transaction.label;
        let remaining = if redo {
            self.session.history().can_undo()
        } else {
            self.session.history().can_redo()
        };
        self.set_status(format!(
            "{} {label}{}",
            if redo { "Redid" } else { "Undid" },
            if remaining { "" } else { " (history empty)" }
        ));
    }
    #[cfg(test)]
    fn set_graph(&mut self, graph: Graph) {
        self.session.install_fixture_graph(graph);
        self.reset_graph_view();
    }

    fn reset_graph_view(&mut self) {
        self.session.semantic_pins.invalidate();
        self.problem = Default::default();
        self.extract = Default::default();
        if self.form == Some(Form::Extract) {
            self.form = None;
        }
        self.selected = None;
        self.canvas_state = Default::default();
        self.panel = Default::default();
        self.fit();
        self.changed();
    }
    fn fit(&mut self) {
        (self.pan, self.zoom) = self
            .folded_fit()
            .unwrap_or_else(|| layout::fit(self.session.graph(), self.bounds));
    }
    fn frame_selection(&mut self) {
        if let Some(id) = self.selected
            && self.selected_fold().is_none()
        {
            self.reveal_fold_member(id);
        }
        if let Some(i) = self.selected_frame() {
            let f = &self.session.graph().frames[i];
            if let Some(camera) =
                layout::fit_boxes(std::iter::once((f.position, f.size)), self.bounds)
            {
                (self.pan, self.zoom) = camera;
            }
            return;
        }
        let mut selection = self.canvas_state.selection.clone();
        selection.extend(self.selected);
        if let Some(camera) = layout::fit_nodes(
            selection.iter().filter_map(|id| self.session.graph().nodes.get(id)),
            self.bounds,
        ) {
            (self.pan, self.zoom) = camera;
        }
    }
    fn show_form(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        self.extract = Default::default();
        self.field.update(cx, |f, cx| f.set_value("", cx));
        self.macro_type_parameters
            .update(cx, |f, cx| f.set_value("", cx));
        self.test_arguments.clear();
        self.test_expected = None;
        self.test_target = None;
        if form == Form::GenerateTest {
            let result = (|| -> Result<()> {
                let source = self.session.live_source()?;
                let index = self.session.function;
                let template = project::test_generation::template(&source, index)?;
                let path = self.session
                    .document
                    .as_ref()
                    .context("Open a Rust source file first")?
                    .path
                    .clone();
                self.field.update(cx, |field, cx| {
                    field.set_value(template.suggested_test_name.clone(), cx)
                });
                self.test_arguments = template
                    .arguments
                    .into_iter()
                    .map(|argument| {
                        let placeholder = format!(
                            "todo!(\"replace: {} · {}\")",
                            argument.name, argument.rust_type
                        );
                        TestArgumentInput {
                            name: argument.name,
                            rust_type: argument.rust_type,
                            field: cx.new(|cx| input::TextInput::new(placeholder, cx)),
                        }
                    })
                    .collect();
                if let Some(return_type) = template.expected_type {
                    let placeholder = format!("todo!(\"expected result: {return_type}\")");
                    self.test_expected = Some(cx.new(|cx| input::TextInput::new(placeholder, cx)));
                }
                self.test_target = Some((path, index, template.function_name));
                Ok(())
            })();
            if let Err(error) = result {
                self.report(Err(error));
                return;
            }
        }
        if form == Form::CargoConfiguration {
            self.cargo_config_features
                .update(cx, |f, cx| f.set_value("", cx));
            self.cargo_config_cargo_arguments
                .update(cx, |f, cx| f.set_value("[]", cx));
            self.cargo_config_program_arguments
                .update(cx, |f, cx| f.set_value("[]", cx));
            self.cargo_config_action = CargoAction::Run;
            self.cargo_config_test_scope = CargoTestScope::Target;
            self.cargo_config_test_filter
                .update(cx, |f, cx| f.set_value("", cx));
            let working_directory = self.session
                .project
                .as_ref()
                .and_then(|project| {
                    self.session.target.map(|(package, _)| {
                        project.packages[package]
                            .manifest_path
                            .parent()
                            .unwrap_or(&project.workspace_root)
                            .display()
                            .to_string()
                    })
                })
                .unwrap_or_default();
            self.cargo_config_working_directory
                .update(cx, |f, cx| f.set_value(working_directory, cx));
        }
        self.form = Some(form);
        self.panel.menu = None;
        self.recent_open = false;
        window.focus(&self.field.read(cx).focus_handle(cx), cx);
    }
    #[cfg(test)]
    pub(super) fn pin_display_type(&self, node: &crate::graph::Node, slot: usize, output: bool) -> Option<String> {
        self.display_pin_type(node.pin_declared_type(slot, output)?)
    }

    fn display_pin_type(&self, raw: &str) -> Option<String> {
        let owner = self.current_owner_definition();
        let replacement = raw.contains("Self").then(|| self.self_replacement_path()).flatten();
        crate::project::type_resolution::display_type(raw, owner, replacement.as_deref())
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
                        e.watching = e.session.job.is_some()
                            || e.extract.busy()
                            || e.find.busy()
                            || e.searching_actions()
                            || e.libs.busy()
                            || e.file_actions.busy()
                            || e.standard_loader.is_some()
                            || e.session.analyzer.busy()
                            || e.session.semantic_pins.busy();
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

#[cfg(all(test, windows))]
#[path = "gpui_editor/generated_parens_native_tests.rs"]
mod generated_parens_native_tests;
