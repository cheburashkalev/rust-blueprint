use super::super::graphite::{self as ui, Icon};
use super::super::picker::InputMode;
use super::*;

fn caption_drag() -> Div {
    let gap = div().flex_1().h_full();
    #[cfg(windows)]
    let gap = gap.window_control_area(gpui::WindowControlArea::Drag);
    gap
}

#[cfg(windows)]
fn caption_buttons() -> Div {
    use gpui::WindowControlArea::{Close, Max, Min};
    let area = |name: &'static str, hit, content: AnyElement| {
        div()
            .id((ElementId::from("graphite-caption"), name))
            .w(px(39.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .window_control_area(hit)
            .hover(move |s| s.bg(rgb(if name == "Close" { 0x933940 } else { ui::HOVER })))
            .tooltip(move |_, cx| cx.new(|_| TooltipHint(name.into())).into())
            .child(content)
    };
    // Let Windows own the hit-test and system actions. Close follows WM_CLOSE
    // and the existing editor unsaved-document guard; no custom click callbacks.
    div()
        .flex()
        .h_full()
        .flex_shrink_0()
        .child(area(
            "Minimize",
            Min,
            ui::glyph(Icon::Minus, ui::QUIET).into_any_element(),
        ))
        .child(area(
            "Maximize or restore",
            Max,
            div()
                .size(px(9.))
                .border_1()
                .border_color(rgb(ui::QUIET))
                .into_any_element(),
        ))
        .child(area(
            "Close",
            Close,
            ui::glyph(Icon::Close, ui::QUIET).into_any_element(),
        ))
}

fn divider() -> Div {
    div()
        .w(px(1.))
        .h(px(22.))
        .mx_1()
        .flex_shrink_0()
        .bg(rgb(ui::BORDER))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Quiet,
    Filled,
    Active,
    Run,
    Stop,
    Disabled,
}

pub(super) fn chrome_button(
    cx: &mut Context<Editor>,
    id: impl Into<ElementId>,
    icon: Icon,
    title: &str,
    hint: impl Into<String>,
    command: Command,
    tone: Tone,
) -> Stateful<Div> {
    let hint = hint.into();
    let disabled = tone == Tone::Disabled;
    let (ink, surface, hover) = match tone {
        Tone::Quiet => (ui::BODY, None, ui::HOVER),
        Tone::Filled => (ui::BODY, Some(ui::SUBTLE), ui::HOVER),
        Tone::Active => (ui::ACCENT_TEXT, Some(ui::ACCENT_BG), ui::ACCENT_HOVER),
        Tone::Run => (ui::RUN, Some(ui::RUN_BG), ui::RUN_HOVER),
        Tone::Stop => (ui::ERROR_TEXT, Some(ui::ERROR_BG), ui::ERROR_HOVER),
        Tone::Disabled => (ui::MUTED, None, ui::BAR),
    };
    let button = div()
        .id(id)
        .h(px(32.))
        .min_w(px(32.))
        .flex_shrink_0()
        .px_2()
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded(px(ui::CONTROL_RADIUS))
        .text_color(rgb(ink))
        .when_some(surface, |d, surface| d.bg(rgb(surface)))
        .child(ui::glyph(icon, ink))
        .when(!title.is_empty(), |d| d.child(title.to_owned()))
        .tooltip(move |_, cx| cx.new(|_| TooltipHint(hint.clone())).into());
    if disabled {
        return button;
    }
    button
        .cursor_pointer()
        .focusable()
        .tab_index(0)
        .focus(|style| {
            style
                .bg(rgb(ui::ACCENT_BG))
                .text_color(rgb(ui::ACCENT_TEXT))
        })
        .hover(move |style| style.bg(rgb(hover)))
        .on_click(cx.listener(move |e, _, w, cx| e.dispatch(command.clone(), w, cx)))
}

fn toolbar_menu(
    editor: &Editor,
    cx: &mut Context<Editor>,
    key: &'static str,
    name: &str,
    width: f32,
    options: Vec<(&str, Command)>,
) -> Div {
    if editor.new_project.is_some() || editor.clone_page.is_some() {
        return row().w(px(width)).h_full().flex_shrink_0().px_2()
            .text_color(rgb(ui::QUIET)).child(name.to_owned());
    }
    editor
        .select_option_mode(
            key,
            name,
            options
                .into_iter()
                .map(|(label, command)| (label.to_owned(), command))
                .collect(),
            InputMode::TitleMenu,
            cx,
            |e, cmd, w, cx| e.dispatch(cmd, w, cx),
        )
        .w(px(width))
        .flex_shrink_0()
}

#[derive(Clone)]
enum ExecutionChoice {
    Target(usize, usize),
    Configuration(project::CargoConfiguration),
    Workspace,
}

impl Editor {
    pub(in crate::gpui_editor) fn graphite_target(&self, compact: bool, console: bool, cx: &mut Context<Self>) -> Option<Div> {
        let p = self.session.project.as_ref()?;
        let active = self.session.active_cargo_configuration.as_ref();
        let target = self
            .session
            .target
            .and_then(|(i, j)| p.packages.get(i)?.targets.get(j));
        let current = active
            .map(|c| c.name.clone())
            .or_else(|| {
                target.map(|t| {
                    if console { return t.name.clone(); }
                    let kind = t.kind.first().map_or("Cargo", |kind| match kind.as_str() {
                        "bin" => "binary",
                        "lib" => "library",
                        other => other,
                    });
                    format!("{} ({kind} target)", t.name)
                })
            })
            .unwrap_or_else(|| "Cargo target".into());
        let mut choices = p
            .target_choices()
            .into_iter()
            .map(|(label, (i, j))| (label, ExecutionChoice::Target(i, j)))
            .collect::<Vec<_>>();
        let manifest = p.workspace_root.join("Cargo.toml");
        choices.extend(
            self.session
                .execution_preferences
                .cargo_configurations
                .iter()
                .filter(|c| c.manifest == manifest)
                .map(|c| {
                    (
                        format!("{} · {} · {}", c.name, c.action.label(), c.target_name),
                        ExecutionChoice::Configuration(c.clone()),
                    )
                }),
        );
        choices.push(("Manage configurations…".into(), ExecutionChoice::Workspace));
        Some(
            div()
                .min_w_0()
                .w(px(if console { if compact { 166. } else { 205. } } else if compact { 160. } else { 343. }))
                .child(self.select_option_mode(
                    if console { "console-cargo-target" } else { "toolbar-cargo-target" },
                    &current,
                    choices,
                    InputMode::CargoToolbar,
                    cx,
                    |e, selection, w, cx| match selection {
                        ExecutionChoice::Target(i, j) => e.dispatch(Command::Target(i, j), w, cx),
                        ExecutionChoice::Configuration(c) => {
                            if let Err(error) = e.activate_cargo_configuration(c) {
                                e.report(Err(error));
                            }
                            cx.notify();
                        }
                        ExecutionChoice::Workspace => e.dispatch(Command::View, w, cx),
                    },
                )),
        )
    }

    pub(super) fn toolbar(&self, width: gpui::Pixels, cx: &mut Context<Self>) -> Div {
        let landing = self.welcome_active() || self.new_project.is_some() || self.clone_page.is_some();
        let compact = f32::from(width) < 1240.;
        let dense = f32::from(width) < 870.;
        let debug = self
            .session
            .job
            .as_ref()
            .is_some_and(|job| job.is_debug_session());
        let paused = self.session.debug_snapshot.is_some();
        let running = self.session.job.is_some();
        let target_test = self
            .session
            .active_cargo_configuration
            .as_ref()
            .is_some_and(|c| c.action == project::CargoAction::Test);
        let brand = row()
            .flex_shrink_0()
            .pr_2()
            .child(
                div()
                    .size(px(24.))
                    .rounded(px(ui::CONTROL_RADIUS))
                    .bg(rgb(ui::HOVER))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::glyph(Icon::Logo, ui::TEXT)),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Rust Blueprint"),
            );
        let project_name = self
            .session
            .project
            .as_ref()
            .and_then(|p| p.workspace_root.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        let title = row()
            .h(px(if landing { 44. } else { 40. }))
            .pl_3()
            .w_full()
            .bg(rgb(ui::STRIP))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(brand)
            .child(divider())
            .child(toolbar_menu(
                self,
                cx,
                "graphite-file-menu",
                "File",
                66.,
                vec![
                    (
                        "New project…",
                        Command::NewProject,
                    ),
                    ("Open project…", Command::Browse),
                    ("Clone repository…", Command::CloneRepo),
                    ("Recent projects", Command::Recent),
                    ("Save", Command::Save),
                    ("Export Cargo project…", Command::Export),
                ],
            ))
            .child(toolbar_menu(
                self,
                cx,
                "graphite-edit-menu",
                "Edit",
                66.,
                vec![
                    ("Undo", Command::Undo(false)),
                    ("Redo", Command::Undo(true)),
                    ("Find", Command::Find),
                ],
            ))
            .child(toolbar_menu(
                self,
                cx,
                "graphite-view-menu",
                "View",
                70.,
                vec![
                    ("Workspace settings", Command::View),
                    ("Toggle left panels", Command::Show(Zone::Left)),
                    ("Toggle right panels", Command::Show(Zone::Right)),
                    ("Content Drawer", Command::Show(Zone::Bottom)),
                ],
            ))
            .when(!dense, |d| {
                d.child(toolbar_menu(
                    self,
                    cx,
                    "graphite-project-menu",
                    "Project",
                    88.,
                    vec![
                        ("Check", Command::Run(true)),
                        ("Libraries", Command::Switch(Tab::Libraries)),
                        (
                            "New Cargo configuration…",
                            Command::Form(Form::CargoConfiguration),
                        ),
                    ],
                ))
            })
            .child(caption_drag())
            .when_some(project_name.filter(|_| self.new_project.is_none() && self.clone_page.is_none()), |d, name| {
                d.child(
                    row()
                        .max_w(px(300.))
                        .min_w_0()
                        .text_color(rgb(ui::QUIET))
                        .child(ui::glyph(Icon::Folder, ui::MUTED))
                        .child(div().min_w_0().truncate().child(name)),
                )
            })
            .child(caption_drag());
        let title = title.when(landing, |title| {
            title.child(chrome_button(
                cx, "settings", Icon::Dock, if dense { "" } else { "Workspace" },
                "Workspace settings", Command::View,
                if self.new_project.is_some() || self.clone_page.is_some() { Tone::Disabled } else if self.view_menu { Tone::Active } else { Tone::Quiet },
            )).child(divider())
        });
        #[cfg(windows)]
        let title = title.child(caption_buttons());
        if landing {
            return title;
        }
        let full = |name: &'static str| if compact { "" } else { name };
        let mut bar = row()
            .h(px(54.))
            .px_3()
            .w_full()
            .bg(rgb(ui::BAR))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(chrome_button(
                cx,
                "open",
                Icon::Open,
                full("Open"),
                "Open project",
                Command::Browse,
                Tone::Quiet,
            ))
            .child(chrome_button(
                cx,
                "save",
                Icon::Save,
                full("Save"),
                format!("Save · {}", shortcuts::SAVE),
                Command::Save,
                Tone::Quiet,
            ))
            .child(divider())
            .child(chrome_button(
                cx,
                "toolbar-undo",
                Icon::Undo,
                "",
                format!("Undo · {}", shortcuts::UNDO),
                Command::Undo(false),
                if self.session.history().can_undo() {
                    Tone::Quiet
                } else {
                    Tone::Disabled
                },
            ))
            .child(chrome_button(
                cx,
                "toolbar-redo",
                Icon::Redo,
                "",
                format!("Redo · {}", shortcuts::REDO),
                Command::Undo(true),
                if self.session.history().can_redo() {
                    Tone::Quiet
                } else {
                    Tone::Disabled
                },
            ))
            .child(divider());
        if !debug {
            if self.session.project.is_some() {
                bar = bar.child(chrome_button(
                    cx,
                    "check",
                    Icon::Check,
                    full("Check"),
                    format!("Check · {}", shortcuts::CHECK),
                    Command::Run(true),
                    Tone::Quiet,
                ));
            }
            let (icon, title, tone) = if running {
                (Icon::Stop, "Stop", Tone::Stop)
            } else {
                (
                    Icon::Run,
                    if target_test { "Test" } else { "Run" },
                    Tone::Run,
                )
            };
            bar = bar
                .child(chrome_button(
                    cx,
                    "run",
                    icon,
                    title,
                    format!("{title} · {}", shortcuts::RUN),
                    Command::Run(false),
                    tone,
                ))
                .when(target_test && !running, |d| {
                    d.child(chrome_button(
                        cx,
                        "run-default",
                        Icon::Run,
                        "",
                        "Run application (not the test configuration)",
                        Command::RunDefault,
                        Tone::Quiet,
                    ))
                })
                .when(!running, |d| {
                    d.child(chrome_button(
                        cx,
                        "debug",
                        Icon::Debug,
                        full("Debug"),
                        format!("Debug · {}", shortcuts::DEBUG_RUN),
                        Command::Debug,
                        Tone::Quiet,
                    ))
                })
                .child(chrome_button(
                    cx,
                    "trace",
                    Icon::Trace,
                    full("Trace"),
                    "Trace execution",
                    Command::Trace,
                    Tone::Quiet,
                ))
                .child(divider())
                .when(self.session.project.is_some(), |d| {
                    d.child(chrome_button(
                        cx,
                        "libraries",
                        Icon::Library,
                        full("Libraries"),
                        "Libraries",
                        Command::Switch(Tab::Libraries),
                        Tone::Quiet,
                    ))
                });
        } else {
            let debug_command = if paused {
                project::DebugCommand::Continue
            } else {
                project::DebugCommand::Pause
            };
            let title = if paused { "Continue" } else { "Pause" };
            let can_step = self.session.can_debug(&project::DebugCommand::StepOver)
                && !self.viewing_recorded_stop();
            bar = bar
                .child(chrome_button(
                    cx,
                    "debug",
                    Icon::Debug,
                    title,
                    format!(
                        "{title} · {}",
                        if paused {
                            shortcuts::DEBUG_RUN
                        } else {
                            shortcuts::DEBUG_PAUSE
                        }
                    ),
                    Command::DebugControl(debug_command),
                    Tone::Active,
                ))
                .when(!dense, |d| d.child(self.debug_status(cx)))
                .child(debug_toolbar_tool(
                    cx,
                    "debug-toolbar-step-into",
                    "↓",
                    "Step Into",
                    "Step into the next call",
                    shortcuts::DEBUG_INTO,
                    project::DebugCommand::StepInto,
                    can_step,
                ))
                .child(debug_toolbar_tool(
                    cx,
                    "debug-toolbar-step-over",
                    "→",
                    "Step Over",
                    "Step over the next statement",
                    shortcuts::DEBUG_OVER,
                    project::DebugCommand::StepOver,
                    can_step,
                ))
                .child(debug_toolbar_tool(
                    cx,
                    "debug-toolbar-step-out",
                    "↑",
                    "Step Out",
                    "Step out of the current function",
                    shortcuts::DEBUG_OUT,
                    project::DebugCommand::StepOut,
                    can_step,
                ))
                .child(debug_toolbar_stop(cx));
        }
        if !self.welcome_active() {
            bar = bar.child(chrome_button(
                cx,
                "find-graph",
                Icon::Search,
                full("Find"),
                "Find · Ctrl+F",
                Command::Find,
                if self.find.visible() {
                    Tone::Active
                } else {
                    Tone::Quiet
                },
            ));
        }
        let target = self.graphite_target(compact, false, cx);
        let center_target = f32::from(width) >= 1920. && !debug;
        let bar = bar
            .child(div().flex_1())
            .when_some(target, |d, target| {
                if center_target {
                    d.relative().child(target.absolute().left((width - px(343.)) / 2.).top(px(11.)))
                } else {
                    d.child(target)
                }
            })
            .child(div().flex_1())
            .child(chrome_button(
                cx,
                "settings",
                Icon::Dock,
                full("Workspace"),
                "Workspace settings",
                Command::View,
                if self.view_menu {
                    Tone::Active
                } else {
                    Tone::Quiet
                },
            ))
            .when(!self.welcome_active(), |d| {
                d.child(chrome_button(
                    cx,
                    "toggle-left-panels",
                    Icon::PanelLeft,
                    "",
                    "Toggle left panels",
                    Command::Show(Zone::Left),
                    if self.settings.left {
                        Tone::Filled
                    } else {
                        Tone::Quiet
                    },
                ))
                .child(chrome_button(
                    cx,
                    "toggle-right-panels",
                    Icon::PanelRight,
                    "",
                    "Toggle right panels",
                    Command::Show(Zone::Right),
                    if self.settings.right {
                        Tone::Filled
                    } else {
                        Tone::Quiet
                    },
                ))
            });
        div()
            .w_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(title)
            .child(bar)
    }
}
