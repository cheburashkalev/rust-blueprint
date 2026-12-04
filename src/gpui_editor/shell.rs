use super::dock::{Pane, Zone};
use super::scroll::ScrollArea;
use super::*;
use crate::project::ProjectKind;
use gpui::{AnyElement, Div, ElementId, IntoElement, Stateful, div, rgb};

#[derive(Clone)]
pub(super) enum Command {
    Browse,
    Recent,
    Open(PathBuf),
    Form(Form),
    NewFunction,
    Submit,
    Cancel,
    Save,
    Run(bool),
    View,
    Show(Zone),
    Switch(Tab),
    Source(PathBuf, Option<usize>),
    CloseTab(PathBuf),
    Back,
    Palette,
    Zoom(f32),
    Fit,
    Arrange,
    Undo(bool),
    Problem(usize),
    Select(NodeId),
    GraphIssue(usize),
    Target(usize, usize),
    Export,
    Info,
    Definition,
    RestartAnalyzer,
    Floorplan,
    ImportRust,
    AdvancedRustNodes,
    ReloadStd,
    PluginSample(usize),
    PluginToggle(usize),
    PluginReload,
    CloneRepo,
}
fn label(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(11.))
        .text_color(rgb(0xa2adb8))
        .child(text.into())
}

fn row() -> Div {
    div().flex().flex_row().items_center().gap_1()
}
fn tool(
    cx: &mut Context<Editor>,
    id: impl Into<ElementId>,
    name: impl Into<gpui::SharedString>,
    cmd: Command,
    active: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .px_2()
        .py_1()
        .rounded_sm()
        .cursor_pointer()
        .bg(rgb(if active { 0x28475c } else { 0x252b33 }))
        .hover(|s| s.bg(rgb(0x354353)))
        .child(name.into())
        .on_click(cx.listener(move |e, _, w, cx| e.dispatch(cmd.clone(), w, cx)))
}
impl Editor {
    pub(super) fn dispatch(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        let result = (|| -> Result<()> {
            match cmd {
                Command::Browse => self.browse(cx),
                Command::Recent => {
                    self.recent_open = !self.recent_open;
                    self.view_menu = false;
                }
                Command::Open(path) => {
                    self.recent_open = false;
                    self.open_path(&path, cx)?;
                }
                Command::NewFunction => {
                    self.quick_symbol(outline::AddSymbol::Function, None, window, cx)?
                }
                Command::Form(f) => self.show_form(f, window, cx),
                Command::Submit => {
                    self.finish_form(cx)?;
                    window.focus(&self.focus);
                }
                Command::Cancel => {
                    self.file_actions.dismiss();
                    self.sidebar.outline_menu = None;
                    self.panel.outline = None;
                    self.canvas_state.context = None;
                    self.form = None;
                    self.panel.menu = None;
                    self.view_menu = false;
                    self.recent_open = false;
                    window.focus(&self.focus);
                }
                Command::Save => self.save_current(),
                Command::Run(check) => self.execute(check, cx),
                Command::View => {
                    self.view_menu = !self.view_menu;
                    self.recent_open = false;
                }
                Command::Show(zone) => {
                    match zone {
                        Zone::Left => self.settings.left = !self.settings.left,
                        Zone::Right => self.settings.right = !self.settings.right,
                        Zone::Bottom => self.settings.bottom = !self.settings.bottom,
                    }
                    self.settings.save()?;
                }
                Command::Switch(tab) => {
                    self.show_tab(tab);
                    self.view_menu = false;
                }
                Command::Source(p, i) => {
                    self.form = None;
                    self.open_source(&p, i)?;
                    window.focus(&self.focus);
                }
                Command::CloseTab(p) => {
                    if self.document.as_ref().is_some_and(|d| d.path == p) {
                        if !self.leave_document() {
                            return Ok(());
                        }
                        if let Some(other) =
                            self.tabs.iter().rev().find(|item| **item != p).cloned()
                        {
                            self.install_document(Document::open(&other)?, None)?;
                        } else {
                            self.document = None;
                            self.set_graph(Graph::empty());
                        }
                    }
                    self.tabs.retain(|path| path != &p);
                }
                Command::Palette => {
                    self.open_palette(self.canvas_center(), None, window, cx);
                }
                Command::Zoom(d) => {
                    let prev = self.zoom;
                    self.zoom = (self.zoom + d).clamp(0.1, 2.5);
                    for a in 0..2 {
                        let center = self.bounds[a] / 2.;
                        self.pan[a] = center - (center - self.pan[a]) * self.zoom / prev;
                    }
                }
                Command::Fit => self.fit(),
                Command::Arrange => {
                    layout::arrange(&mut self.graph);
                    self.fit();
                    self.changed();
                }
                Command::Undo(redo) => self.history(redo),
                Command::Back => self.back(),
                Command::Problem(i) => {
                    if let Some(loc) = self.problems.get(i).and_then(|p| p.location.as_ref()) {
                        let path = loc.path.clone();
                        let source = std::fs::read_to_string(&path)?;
                        let offset = loc
                            .offset(&source, &project::SourceLocation::line_starts(&source))
                            .unwrap_or_default();
                        let doc = Document::open(&path)?;
                        let idx = doc
                            .functions
                            .items
                            .iter()
                            .position(|f| f.item_range.contains(&offset));
                        self.open_source(&path, idx)?;
                        if let Some(doc) = &self.document {
                            self.selected = doc
                                .source_spans(self.function, &self.graph)
                                .ok()
                                .and_then(|s| s.node_at(offset));
                        }
                        self.show_tab(Tab::Source);
                    }
                }
                Command::Select(id) => {
                    self.selected = Some(id);
                }
                Command::GraphIssue(i) => {
                    if let Some((path, index, id, _)) = self.preflight.get(i).cloned() {
                        self.open_source(&path, Some(index))?;
                        if self.document.as_ref().is_some_and(|d| d.path == path)
                            && self.function == index
                        {
                            self.selected = Some(id);
                            self.canvas_state.selection.clear();
                            self.canvas_state.selection.insert(id);
                        }
                    }
                }
                Command::Target(p, t) => {
                    let path = self.project.as_ref().context("Open a project")?.packages[p].targets
                        [t]
                        .src_path
                        .clone();
                    self.open_source(&path, None)?;
                    if self
                        .document
                        .as_ref()
                        .is_none_or(|d| d.path != path.canonicalize().unwrap_or(path.clone()))
                    {
                        return Ok(());
                    }
                    self.target = Some((p, t));
                    self.refresh_calls();
                    self.refresh_libraries(cx);
                    self.view_menu = false;
                }
                Command::Export => {
                    if let Some(parent) = rfd::FileDialog::new()
                        .set_title("Choose export destination")
                        .pick_folder()
                    {
                        if self.graph != self.baseline && self.document.is_some() {
                            self.save_current();
                            anyhow::ensure!(
                                self.graph == self.baseline,
                                "Save the graph before exporting"
                            );
                        }
                        let output = if let Some(project) = &self.project {
                            project::export_cargo_project(&project.workspace_root, &parent)?
                        } else {
                            project::export(
                                &self.plugins.compile(&self.graph)?,
                                &parent,
                                &self.plugins.setup(&self.graph)?,
                            )?
                        };
                        self.set_status(format!("Exported {}", output.display()));
                    }
                    self.view_menu = false;
                }
                Command::Floorplan => {
                    super::welcome::open_in_os(
                        &super::welcome::docs_root().join("floorplan/index.html"),
                        cx,
                    )?;
                    self.view_menu = false;
                }
                Command::Info => self.analyzer_query(analyzer::Query::Hover, cx)?,
                Command::Definition => self.analyzer_query(analyzer::Query::Definition, cx)?,
                Command::RestartAnalyzer => {
                    self.analyzer.restart();
                    if let Some(doc) = &self.document {
                        self.analyzer.sync(&doc.path, &doc.source)?;
                    }
                    self.view_menu = false;
                }
                Command::ImportRust => {
                    self.import_rust(cx);
                    self.view_menu = false;
                }
                Command::AdvancedRustNodes => {
                    self.settings.advanced_rust_nodes = !self.settings.advanced_rust_nodes;
                    if self.settings.advanced_rust_nodes && self.standard.is_none() {
                        self.reload_standard_catalog(cx);
                    }
                    self.settings.save()?;
                }
                Command::ReloadStd => {
                    self.reload_standard_catalog(cx);
                    self.view_menu = false;
                }
                Command::PluginSample(i) => {
                    self.load_plugin_sample(i, cx);
                    self.view_menu = false;
                }
                Command::PluginToggle(i) => {
                    if let Some(plugin) = self.plugins.items.get_mut(i) {
                        plugin.enabled = !plugin.enabled;
                    }
                    self.plugins.invalidate();
                    self.refresh_calls();
                }
                Command::PluginReload => {
                    self.plugins = Plugins::load();
                    self.refresh_calls();
                }
                Command::CloneRepo => self.show_form(Form::Clone, window, cx),
            }
            Ok(())
        })();
        self.report(result);
        cx.notify();
    }
    pub(super) fn show_tab(&mut self, tab: Tab) {
        self.tab = tab;
        let pane = match tab {
            Tab::Console => Pane::Console,
            Tab::Source => Pane::Source,
            Tab::Problems => Pane::Problems,
            Tab::Libraries => Pane::Libraries,
        };
        self.reveal_pane(pane);
    }

    pub(super) fn reveal_pane(&mut self, pane: Pane) {
        if self.floating.contains_key(&pane) {
            return;
        }
        let zone = self.settings.dock.zone(pane);
        self.active_panes[zone.index()] = pane;
        match zone {
            Zone::Left => self.settings.left = true,
            Zone::Right => self.settings.right = true,
            Zone::Bottom => self.settings.bottom = true,
        }
    }
    pub(super) fn analyzer_query(
        &mut self,
        query: analyzer::Query,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let doc = self
            .document
            .as_ref()
            .context("Open a project and select a node")?;
        let id = self.selected.context("Select a function or value node")?;
        let spans = doc.source_spans(self.function, &self.graph)?;
        let (range, _) = spans
            .entries()
            .filter(|(_, node)| *node == id)
            .min_by_key(|(r, _)| r.len())
            .context("The node has no source location")?;
        let source = self.live_source()?;
        let node = &self.graph.nodes[&id];
        let token = node
            .call_name()
            .unwrap_or(&node.value)
            .trim_end_matches('!')
            .rsplit("::")
            .next()
            .unwrap_or("");
        let offset = source
            .get(range.clone())
            .and_then(|s| s.find(token))
            .unwrap_or_default()
            + range.start;
        self.analyzer.request(&doc.path, source, offset, query)?;
        self.watch_jobs(cx);
        Ok(())
    }
    pub(super) fn poll_analyzer(&mut self) -> bool {
        let Some(reply) = self.analyzer.poll() else {
            return false;
        };
        let result = reply.and_then(|v| match v {
            analyzer::Reply::Hover(info) => {
                self.console = info;
                self.show_tab(Tab::Console);
                Ok(())
            }
            analyzer::Reply::Definition {
                path,
                source,
                offset,
            } => {
                if self.project.as_ref().is_some_and(|p| {
                    p.workspace_root
                        .canonicalize()
                        .ok()
                        .is_some_and(|root| path.starts_with(root))
                }) {
                    let parsed = project::reverse::Functions::parse(&source)?;
                    let index = parsed
                        .items
                        .iter()
                        .position(|f| f.item_range.contains(&offset));
                    self.open_source(&path, index)
                } else {
                    let parsed = project::reverse::Functions::parse(&source).ok();
                    let excerpt = parsed
                        .as_ref()
                        .and_then(|fs| fs.items.iter().find(|f| f.item_range.contains(&offset)))
                        .and_then(|f| source.get(f.item_range.clone()))
                        .unwrap_or(&source);
                    self.console = format!("{}\n\n{}", path.display(), excerpt);
                    self.show_tab(Tab::Console);
                    Ok(())
                }
            }
        });
        self.report(result);
        true
    }
    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let mut bar = row()
            .h(px(43.))
            .px_3()
            .bg(rgb(0x21262d))
            .border_b_1()
            .border_color(rgb(0x3b444d))
            .child(
                div()
                    .pr_3()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Rust Blueprint"),
            )
            .child(tool(
                cx,
                "new",
                "New",
                Command::Form(Form::Project(ProjectKind::HttpApi)),
                false,
            ))
            .child(tool(cx, "open", "Open…", Command::Browse, false))
            .child(tool(
                cx,
                "recent",
                "Recent",
                Command::Recent,
                self.recent_open,
            ))
            .child(tool(cx, "save", "Save", Command::Save, false))
            .child(tool(
                cx,
                "run",
                if self.job.is_some() { "Stop" } else { "Run" },
                Command::Run(false),
                true,
            ));
        if self.project.is_some() {
            bar = bar
                .child(tool(cx, "check", "Check", Command::Run(true), false))
                .child(tool(
                    cx,
                    "libraries",
                    "Libraries",
                    Command::Switch(Tab::Libraries),
                    false,
                ));
        }
        bar.child(div().flex_1()).child(tool(
            cx,
            "settings",
            "Workspace",
            Command::View,
            self.view_menu,
        ))
    }
    pub(super) fn pane(&mut self, pane: Pane, cx: &mut Context<Self>) -> AnyElement {
        let content = match pane {
            Pane::Explorer => self.explorer(cx).into_any_element(),
            Pane::Blueprint => self.outline(cx).into_any_element(),
            Pane::Details => return self.details(cx).into_any_element(),
            Pane::Libraries => self.libraries_panel(cx).into_any_element(),
            Pane::Source => return self.source_panel(cx).into_any_element(),
            Pane::Console => div()
                .p_2()
                .font_family("Consolas")
                .text_size(px(12.))
                .child(self.console.clone())
                .into_any_element(),
            Pane::Problems => {
                let mut list = div().p_2().flex().flex_col().gap_1();
                if self.problems.is_empty()
                    && self.node_issues.is_empty()
                    && self.preflight.is_empty()
                {
                    list = list.child(label("No problems reported."));
                }
                for (i, (_, _, _, message)) in self.preflight.iter().enumerate() {
                    list = list.child(tool(
                        cx,
                        ("graph-issue", i),
                        message.clone(),
                        Command::GraphIssue(i),
                        false,
                    ));
                }
                for (id, message) in self
                    .graph
                    .http_issues(&self.handlers)
                    .iter()
                    .filter(|_| self.preflight.is_empty())
                {
                    list = list.child(tool(
                        cx,
                        ("issue", id.0 as usize),
                        message.clone(),
                        Command::Select(*id),
                        false,
                    ));
                }
                for (i, p) in self.problems.iter().enumerate() {
                    list = list.child(tool(
                        cx,
                        ("problem", i),
                        format!("{}   {}", p.severity.label(), p.message),
                        Command::Problem(i),
                        false,
                    ));
                }
                list.into_any_element()
            }
        };
        let area = ScrollArea::new(
            ("pane-scroll", pane as usize),
            div().size_full().child(content),
        )
        .size_full();
        if pane == Pane::Blueprint {
            area.track(&self.sidebar.outline_scroll)
                .bg(rgb(0x191a1c))
                .into_any_element()
        } else {
            area.into_any_element()
        }
    }
    fn zone(&mut self, zone: Zone, cx: &mut Context<Self>) -> AnyElement {
        let mut panes = self.settings.dock.panes(zone);
        panes.retain(|p| !self.floating.contains_key(p));
        let mut area = self
            .dock_target(zone, cx)
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(0x1b2026));
        area = match zone {
            Zone::Left => area.w(px(self.settings.left_width)),
            Zone::Right => area.w(px(self.settings.right_width)),
            Zone::Bottom => area.h(px(self.settings.bottom_height)),
        };
        let stack = zone == Zone::Left
            && panes.len() == 2
            && panes.contains(&Pane::Explorer)
            && panes.contains(&Pane::Blueprint);
        if stack {
            for pane in panes {
                let control = self.dock_tab(pane, cx).into_any_element();
                let content = self.pane(pane, cx);
                area = area
                    .child(row().h(px(30.)).bg(rgb(0x262c33)).child(control))
                    .child(
                        div()
                            .min_h_0()
                            .when(pane == Pane::Explorer, |s| {
                                s.h(px(self.settings.explorer_height))
                                    .max_h(gpui::relative(0.7))
                            })
                            .when(pane == Pane::Blueprint, |s| s.flex_1())
                            .overflow_hidden()
                            .child(content),
                    );
                if pane == Pane::Explorer {
                    area = area.child(self.splitter(super::dock::ResizeArea::Explorer, cx));
                }
            }
        } else {
            let mut strip = row().bg(rgb(0x262c33)).min_h(px(30.));
            for p in &panes {
                strip = strip.child(self.dock_tab(*p, cx).into_any_element());
            }
            area = area.child(
                ScrollArea::new(("dock-tabs", zone.index()), strip)
                    .axis(gpui::Axis::Horizontal)
                    .flex_shrink_0(),
            );
            let active = self.active_panes[zone.index()];
            if let Some(pane) = panes.iter().find(|p| **p == active).or(panes.first()) {
                area = area.child(
                    div()
                        .min_h_0()
                        .flex_1()
                        .overflow_hidden()
                        .child(self.pane(*pane, cx)),
                );
            }
        }
        area.into_any_element()
    }
    fn graph_area(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = row().h(px(30.)).bg(rgb(0x1a1f25));
        for (i, path) in self.tabs.iter().enumerate() {
            let active = self.document.as_ref().is_some_and(|d| d.path == *path);
            let open = Command::Source(path.clone(), None);
            let close = Command::CloseTab(path.clone());
            tabs = tabs.child(
                row()
                    .id(("tab", i))
                    .flex_shrink_0()
                    .h(px(28.))
                    .pl_2()
                    .pr_1()
                    .rounded_sm()
                    .bg(rgb(if active { 0x28475c } else { 0x252b33 }))
                    .when(!active, |s| s.hover(|s| s.bg(rgb(0x354353))))
                    .cursor_pointer()
                    .on_click(cx.listener(move |e, _, w, cx| e.dispatch(open.clone(), w, cx)))
                    .child(
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    )
                    .child(
                        div()
                            .id(("close-tab", i))
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .hover(|s| s.bg(gpui::rgba(0xffffff22)))
                            .child("×")
                            .on_click(cx.listener(move |e, _, w, cx| {
                                cx.stop_propagation();
                                e.dispatch(close.clone(), w, cx);
                            })),
                    ),
            );
        }
        if self.tabs.is_empty() {
            tabs = tabs.child(label(
                self.standalone
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Graph".into()),
            ));
        }
        let tabs = ScrollArea::new("file-tabs", tabs)
            .axis(gpui::Axis::Horizontal)
            .flex_shrink_0();
        if !self.has_canvas() {
            let mut empty = div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2();
            empty = if self.document.is_some() {
                empty
                    .child("Select a function with a body or create one.")
                    .child(tool(
                        cx,
                        "new-graph-function",
                        "New function",
                        Command::NewFunction,
                        false,
                    ))
            } else {
                empty.child("Open a file in Explorer to view its functions.")
            };
            return div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(tabs)
                .child(empty)
                .into_any_element();
        }
        let name = self
            .document
            .as_ref()
            .and_then(|d| d.functions.items.get(self.function))
            .map_or("Graph", |f| f.name.as_str());
        let mut header = row().px_2().h(px(36.)).bg(rgb(0x20252c));
        if !self.navigation.is_empty() {
            header = header.child(tool(cx, "back", "Back", Command::Back, false));
        }
        header = header
            .child(div().flex_1().overflow_hidden().child(format!(
                "{}{}",
                name,
                if self.graph != self.baseline {
                    "  *"
                } else {
                    ""
                }
            )))
            .child(tool(
                cx,
                "add",
                "+ Node",
                Command::Palette,
                self.panel.menu.is_some(),
            ))
            .child(tool(cx, "arrange", "Arrange", Command::Arrange, false))
            .child(tool(cx, "zoom-out", "−", Command::Zoom(-0.05), false))
            .child(tool(
                cx,
                "fit",
                format!("Fit · {:.0}%", self.zoom * 100.),
                Command::Fit,
                false,
            ))
            .child(tool(cx, "zoom-in", "+", Command::Zoom(0.05), false));
        let graph = div()
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .child(self.canvas(cx).into_any_element());
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(tabs)
            .child(
                ScrollArea::new("graph-tools", header)
                    .axis(gpui::Axis::Horizontal)
                    .flex_shrink_0(),
            )
            .child(graph)
            .into_any_element()
    }
    fn overlay(&mut self, height: gpui::Pixels, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mut menu = div()
            .bg(rgb(0x262c34))
            .border_1()
            .border_color(rgb(0x46515d))
            .rounded_md()
            .shadow_lg()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .occlude();
        if let Some(form) = self.form {
            let (name, action) = match form {
                Form::Project(_) => ("New project", "Choose parent folder…"),
                Form::Handler(_) => ("New HTTP handler", "Create handler"),
                Form::Find => ("Find project file", "Open"),
                Form::Clone => ("Clone repository", "Clone"),
            };
            menu = menu
                .key_context("ProjectForm")
                .child(name)
                .child(self.field.clone());
            if let Form::Project(kind) = form {
                let options = [
                    ("HTTP API", ProjectKind::HttpApi),
                    ("Application", ProjectKind::Binary),
                    ("Library", ProjectKind::Library),
                ];
                let current = options
                    .iter()
                    .find(|(_, k)| *k == kind)
                    .map_or("", |(label, _)| *label);
                menu = menu.child(label("Project template")).child(
                    self.select_option(
                        "project-template",
                        current,
                        options
                            .into_iter()
                            .map(|(s, k)| (s.to_owned(), k))
                            .collect(),
                        cx,
                        |e, k, _, cx| {
                            e.form = Some(Form::Project(k));
                            cx.notify();
                        },
                    ),
                );
            }
            if let Form::Handler(body) = form {
                menu = menu.child(
                    div()
                        .id("json-body")
                        .cursor_pointer()
                        .child(if body {
                            "☑ Read JSON body"
                        } else {
                            "☐ Read JSON body"
                        })
                        .on_click(cx.listener(move |e, _, _, cx| {
                            e.form = Some(Form::Handler(!body));
                            cx.notify();
                        })),
                );
            }
            menu = menu.child(
                row()
                    .child(tool(cx, "submit", action, Command::Submit, true))
                    .child(tool(cx, "cancel", "Cancel", Command::Cancel, false)),
            );
        } else if self.recent_open {
            menu = menu.child(label("RECENT PROJECTS"));
            if self.settings.recent.is_empty() {
                menu = menu.child("No recent projects");
            }
            for (i, p) in self.settings.recent.iter().enumerate() {
                menu = menu.child(tool(
                    cx,
                    ("recent-project", i),
                    p.parent()
                        .and_then(Path::file_name)
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    Command::Open(p.clone()),
                    false,
                ));
            }
            menu = menu.child(tool(cx, "dismiss", "Close", Command::Cancel, false));
        } else if self.view_menu {
            menu = menu.child(label("PANELS"));
            for (i, (zone, n)) in [
                (Zone::Left, "Left panels"),
                (Zone::Right, "Right panels"),
                (Zone::Bottom, "Bottom panels"),
            ]
            .into_iter()
            .enumerate()
            {
                menu = menu.child(tool(cx, ("zone", i), n, Command::Show(zone), false));
            }
            menu = menu
                .child(
                    row()
                        .child(tool(cx, "undo", "Undo", Command::Undo(false), false))
                        .child(tool(cx, "redo", "Redo", Command::Undo(true), false)),
                )
                .child(tool(
                    cx,
                    "export",
                    "Export Cargo project…",
                    Command::Export,
                    false,
                ));
            if super::welcome::docs_root()
                .join("floorplan/index.html")
                .is_file()
            {
                menu = menu.child(tool(
                    cx,
                    "floorplan",
                    "Floorplan · Tasks",
                    Command::Floorplan,
                    false,
                ));
            }
            if self.document.is_some() {
                menu = menu
                    .child(tool(
                        cx,
                        "definition",
                        "Go to definition",
                        Command::Definition,
                        false,
                    ))
                    .child(tool(
                        cx,
                        "inspect",
                        "Type and documentation",
                        Command::Info,
                        false,
                    ))
                    .child(tool(
                        cx,
                        "restart-ra",
                        "Restart rust-analyzer",
                        Command::RestartAnalyzer,
                        false,
                    ));
            }
            if let Some(p) = &self.project {
                let mut targets = Vec::new();
                for (i, pkg) in p.packages.iter().enumerate() {
                    for (j, t) in pkg.targets.iter().enumerate() {
                        targets.push((
                            format!("{} / {} · {}", pkg.name, t.name, t.kind.join(", ")),
                            (i, j),
                        ));
                    }
                }
                if !targets.is_empty() {
                    let current = targets
                        .iter()
                        .find(|(_, ix)| self.target == Some(*ix))
                        .map_or(String::new(), |(s, _)| s.clone());
                    menu = menu.child(label("Cargo target")).child(self.select_option(
                        "cargo-target",
                        &current,
                        targets,
                        cx,
                        |e, (i, j), w, cx| e.dispatch(Command::Target(i, j), w, cx),
                    ));
                }
            }
            menu = menu.child(label("CATALOG")).child(tool(
                cx,
                "advanced-rust-nodes",
                if self.settings.advanced_rust_nodes {
                    "Advanced Rust nodes: on"
                } else {
                    "Advanced Rust nodes: off"
                },
                Command::AdvancedRustNodes,
                self.settings.advanced_rust_nodes,
            ));
            if self.settings.advanced_rust_nodes {
                menu = menu.child(tool(
                    cx,
                    "reload-std",
                    "Rebuild Rust standard catalog",
                    Command::ReloadStd,
                    self.standard_loader.is_some(),
                ));
            }
            if self.project.is_none() && self.files.is_empty() {
                menu = menu.child(tool(
                    cx,
                    "import-rust",
                    "Import Rust file as nodes…",
                    Command::ImportRust,
                    false,
                ));
            }
            menu = menu.child(label("PLUGINS"));
            if self.plugins.items.is_empty() {
                menu = menu.child("No plugins installed");
            }
            for (i, plugin) in self.plugins.items.iter().enumerate() {
                menu = menu.child(tool(
                    cx,
                    ("plugin", i),
                    format!(
                        "{} {}",
                        if plugin.enabled { "☑" } else { "☐" },
                        plugin.description.name
                    ),
                    Command::PluginToggle(i),
                    false,
                ));
                if plugin.enabled && !plugin.description.sample.is_empty() {
                    menu = menu.child(tool(
                        cx,
                        ("plugin-sample", i),
                        format!("Open {} sample", plugin.description.name),
                        Command::PluginSample(i),
                        false,
                    ));
                }
            }
            menu = menu.child(tool(
                cx,
                "plugin-reload",
                "Reload plugins",
                Command::PluginReload,
                false,
            ));
            menu = menu.child(tool(cx, "dismiss", "Close", Command::Cancel, false));
        } else {
            return None;
        }
        Some(
            ScrollArea::new(
                "workspace-menu",
                div().max_h((height - px(50.)).max(px(24.))).child(menu),
            )
            .axis(gpui::Axis::Vertical)
            .absolute()
            .top(px(44.))
            .left(px(12.))
            .w(px(340.))
            .into_any_element(),
        )
    }
}
impl Render for Editor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.restore_detached(cx);
        let size = w.viewport_size();
        self.bounds = [
            (f32::from(size.width)
                - if self.settings.left {
                    self.settings.left_width + 4.
                } else {
                    0.
                }
                - if self.settings.right {
                    self.settings.right_width + 4.
                } else {
                    0.
                })
            .max(1.),
            (f32::from(size.height)
                - 136.
                - if self.settings.bottom {
                    self.settings.bottom_height + 4.
                } else {
                    0.
                })
            .max(1.),
        ];
        let work = if self.welcome_active() {
            self.welcome(cx)
        } else {
            let mut center = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(self.graph_area(cx));
            if self.settings.bottom {
                center = center
                    .child(self.splitter(Zone::Bottom, cx).into_any_element())
                    .child(self.zone(Zone::Bottom, cx));
            }
            let mut work = div().flex().flex_row().flex_1().min_h_0();
            if self.settings.left {
                work = work
                    .child(self.zone(Zone::Left, cx))
                    .child(self.splitter(Zone::Left, cx).into_any_element());
            }
            work = work.child(center);
            if self.settings.right {
                work = work
                    .child(self.splitter(Zone::Right, cx).into_any_element())
                    .child(self.zone(Zone::Right, cx));
            }
            work.into_any_element()
        };
        let mut root = div()
            .id("editor")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context("Blueprint")
            .font_family("Segoe UI")
            .text_size(px(13.))
            .text_color(rgb(0xdfe6ed))
            .bg(rgb(0x171c21))
            .on_action(cx.listener(|e, _: &OpenProject, _, cx| {
                e.browse(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|e, _: &NewProject, w, cx| {
                e.show_form(Form::Project(ProjectKind::HttpApi), w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|e, _: &FindFile, w, cx| {
                e.show_form(Form::Find, w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|e, _: &Save, _, cx| {
                e.save_current();
                cx.notify();
            }))
            .on_action(cx.listener(|e, _: &Run, _, cx| {
                e.execute(false, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|e, _: &Check, _, cx| {
                e.execute(true, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|e, _: &Undo, _, cx| {
                e.history(false);
                cx.notify();
            }))
            .on_action(cx.listener(|e, _: &Redo, _, cx| {
                e.history(true);
                cx.notify();
            }))
            .on_action(cx.listener(|e, _: &CopyNodes, _, cx| {
                if !e.welcome_active() {
                    let result = e.copy_nodes(cx);
                    e.report(result);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|e, _: &PasteNodes, window, cx| {
                if !e.welcome_active() {
                    let at = e.paste_position(window.mouse_position());
                    let result = e.paste_nodes(at, window, cx);
                    e.report(result);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|e, _: &RemoveNode, _, cx| {
                e.delete_canvas_selection();
                cx.notify();
            }))
            .on_action(cx.listener(|e, _: &ConfirmForm, w, cx| e.dispatch(Command::Submit, w, cx)))
            .on_action(
                cx.listener(|e, _: &Definition, w, cx| e.dispatch(Command::Definition, w, cx)),
            )
            .on_action(cx.listener(|e, _: &HoverInfo, w, cx| e.dispatch(Command::Info, w, cx)))
            .on_action(cx.listener(|e, _: &ClosePopup, w, cx| e.dispatch(Command::Cancel, w, cx)))
            .child(
                ScrollArea::new("toolbar", self.toolbar(cx))
                    .axis(gpui::Axis::Horizontal)
                    .flex_shrink_0(),
            )
            .child(work)
            .child(
                row()
                    .h(px(23.))
                    .px_2()
                    .bg(rgb(0x222a32))
                    .child(label(self.status.clone()))
                    .child(div().flex_1())
                    .child(label(self.analyzer.status())),
            );
        if let Some(menu) = self.action_popup(w, cx) {
            root = root.child(menu);
        }
        if let Some(overlay) = self.overlay(size.height, cx) {
            root = root.child(overlay);
        }
        root
    }
}
