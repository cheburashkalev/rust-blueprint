use super::graphite::{self as ui, Icon, glyph, sized_glyph};
use super::input::{Change, TextInput};
use super::scroll::ScrollArea;
use super::*;
use blueprint_application::ports::{DocumentStore, EntryKind};
use gpui::{AnyElement, Div, FontWeight, KeyDownEvent, ScrollHandle, div, rgb};

pub(super) const BG: u32 = 0x191b20;
pub(super) const TEXT: u32 = 0xf1f4fb;
pub(super) const SUB: u32 = 0xadb7c9;
pub(super) const RULE: u32 = 0x343842;
pub(super) const BLUE: u32 = 0x8abdff;
pub(super) const BLUE_INK: u32 = 0x11263d;
pub(super) const FIELD: u32 = 0x1b1e24;
pub(super) const EDGE: u32 = 0x414855;

#[derive(Clone, Copy)]
struct Template {
    kind: project::ProjectKind,
    title: &'static str,
    description: &'static str,
    preview: &'static str,
    file: &'static str,
    symbol: &'static str,
    icon: Icon,
    plate: u32,
    ink: u32,
}
use project::ProjectKind::{Binary, Blank, HttpApi, Library};

const TEMPLATES: [Template; 4] = [
    Template {
        kind: Blank,
        title: "Blank",
        description: "Пустая main с узлом Start.\nСоберите граф с нуля.",
        preview: "Откроется граф функции main.",
        file: "src/main.rs",
        symbol: "Start",
        icon: Icon::Graph,
        plate: 0x324b66,
        ink: 0xb2d6ff,
    },
    Template {
        kind: Binary,
        title: "Application",
        description: "Приложение с примером\nвывода текста в консоль.",
        preview: "Откроется граф примера с выводом текста.",
        file: "src/main.rs",
        symbol: "Print",
        icon: Icon::Console,
        plate: 0x29413c,
        ink: 0xa1dfcf,
    },
    Template {
        kind: Library,
        title: "Library",
        description: "Библиотека с примером\nпубличной функции.",
        preview: "Откроется пример функции greeting.",
        file: "src/lib.rs",
        symbol: "greeting",
        icon: Icon::Book,
        plate: 0x37314b,
        ink: 0xd2bef7,
    },
    Template {
        kind: HttpApi,
        title: "HTTP API",
        description: "HTTP-сервер с примером\nмаршрута /health.",
        preview: "Шаблон включает пример маршрута /health.",
        file: "src/main.rs",
        symbol: "GET /health",
        icon: Icon::Branch,
        plate: 0x393f4f,
        ink: 0xb9c8ed,
    },
];

pub(super) struct NewProjectPage {
    name: Entity<TextInput>,
    folder: Option<PathBuf>,
    kind: project::ProjectKind,
    previous_focus: FocusHandle,
    scroll: ScrollHandle,
    pub(super) busy: bool,
    error: Option<String>,
    installed: Option<PathBuf>,
    #[cfg(test)]
    pub(super) fixture_folder: Option<PathBuf>,
}

fn name_valid(name: &str) -> bool {
    project::validate_project_name(name).is_ok()
}

fn destination(store: &dyn DocumentStore, parent: &Path, name: &str) -> Result<PathBuf> {
    anyhow::ensure!(
        name_valid(name),
        "Начните имя с буквы или «_»; используйте буквы, цифры, «_» или «-»."
    );
    let actual = store
        .canonicalize(parent)
        .context("Выбранная папка больше недоступна")?;
    anyhow::ensure!(
        matches!(
            store.entry_kind_no_follow(&actual),
            Ok(EntryKind::Directory)
        ),
        "Выберите существующую папку."
    );
    let target = actual.join(name);
    match store.entry_kind_no_follow(&target) {
        Ok(_) => {
            anyhow::bail!("В выбранной папке уже есть «{name}». Укажите другое имя или папку.")
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(target),
        Err(err) => Err(err).context("Не удалось проверить папку проекта"),
    }
}

impl Editor {
    pub(super) fn new_project_open(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.new_project.is_none() {
            let name = cx.new(|cx| {
                TextInput::new("", cx)
                    .with_placeholder("Например, rust-demo")
                    .large_project_field()
            });
            cx.subscribe(&name, |e, _, _: &Change, cx| {
                if let Some(page) = &mut e.new_project {
                    if !page.busy && page.installed.is_none() {
                        page.error = None;
                    }
                    cx.notify();
                }
            })
            .detach();
            self.new_project = Some(NewProjectPage {
                name,
                folder: None,
                kind: Blank,
                previous_focus: w.focused(cx).unwrap_or_else(|| self.focus.clone()),
                scroll: Default::default(),
                busy: false,
                error: None,
                installed: None,
                #[cfg(test)]
                fixture_folder: None,
            });
        }
        if let Some(page) = &self.new_project
            && !page.busy
        {
            w.focus(&page.name.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub(super) fn new_project_cancel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.new_project.as_ref().is_some_and(|p| p.busy) {
            return;
        }
        if let Some(page) = self.new_project.take() {
            w.focus(&page.previous_focus, cx);
            cx.notify();
        }
    }

    fn new_project_browse(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self
            .new_project
            .as_mut()
            .filter(|p| !p.busy && p.installed.is_none())
        else {
            return;
        };
        #[cfg(test)]
        if let Some(path) = page.fixture_folder.take() {
            page.folder = Some(path);
            page.error = None;
            cx.notify();
            return;
        }
        let mut dialog = rfd::FileDialog::new()
            .set_title("Выберите папку для нового проекта")
            .set_parent(w);
        if let Some(start) = &page.folder {
            dialog = dialog.set_directory(start);
        }
        if let Some(folder) = dialog.pick_folder() {
            page.folder = Some(folder);
            page.error = None;
        }
        cx.notify();
    }

    fn new_project_select(&mut self, kind: project::ProjectKind, cx: &mut Context<Self>) {
        if let Some(page) = &mut self.new_project
            && !page.busy
            && page.installed.is_none()
        {
            page.kind = kind;
            cx.notify();
        }
    }

    fn new_project_submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.new_project.as_ref().filter(|p| !p.busy) else {
            return;
        };
        if let Some(manifest) = page.installed.clone() {
            self.new_project_activate(manifest, true, w, cx);
            return;
        }
        let name = page.name.read(cx).value().trim().to_owned();
        let kind = page.kind;
        let result = (|| {
            anyhow::ensure!(name_valid(&name), "Укажите корректное имя проекта.");
            let parent = page.folder.clone().context("Сначала выберите папку.")?;
            destination(self.services.documents, &parent, &name)?;
            self.session
                .ensure_switch_allowed()
                .context("Остановите выполняющуюся задачу перед созданием проекта.")?;
            Ok::<_, anyhow::Error>(parent)
        })();
        let parent = match result {
            Ok(parent) => parent,
            Err(error) => {
                self.new_project_error(format!("{error:#}"), cx);
                return;
            }
        };
        // Bring pending graph fields into the normal unsaved-change guard only on
        // Create; opening/cancelling the wizard itself never applies them.
        if let Err(error) = self.apply_argument(cx) {
            self.new_project_error(
                format!("Завершите редактирование текущего графа: {error:#}"),
                cx,
            );
            return;
        }
        self.finish_literal(cx);
        // Ask before any output is installed. A cancel, conflict, or failed Save
        // must not create an empty project or replace the currently open graph.
        if !self.leave_document() {
            cx.notify();
            return;
        }
        if let Some(page) = &mut self.new_project {
            page.busy = true;
            page.error = None;
        }
        let artifacts = self.services.project_artifacts;
        let install = cx.background_executor().spawn(async move {
            project::create_cargo_project_using(&parent, &name, kind, artifacts)
        });
        cx.spawn_in(w, async move |view, cx| {
            let result = install.await;
            let _ = view.update_in(cx, |e, w, cx| match result {
                Ok(manifest) => e.new_project_activate(manifest, false, w, cx),
                Err(error) => {
                    if let Some(page) = &mut e.new_project {
                        page.busy = false;
                    }
                    e.new_project_error(format!("Не удалось создать проект: {error:#}"), cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn new_project_error(&mut self, message: String, cx: &mut Context<Self>) {
        if let Some(page) = &mut self.new_project {
            page.error = Some(message);
        }
        cx.notify();
    }

    fn new_project_activate(
        &mut self,
        manifest: PathBuf,
        retry: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if retry && !self.leave_document() {
            return;
        }
        // The Open operation builds a new session off to the side. Keep the
        // current one if opening fails, and retry Open rather than Create.
        match self.session.open_workspace(self.services, &manifest) {
            Ok(opened) => {
                self.new_project = None;
                self.form = None;
                self.panel.picker = None;
                self.recent_open = false;
                self.view_menu = false;
                self.find.close();
                let result = self.show_workspace(opened, cx);
                self.report(result);
                w.focus(&self.focus, cx);
                cx.notify();
            }
            Err(error) => {
                if let Some(page) = &mut self.new_project {
                    page.busy = false;
                    page.installed = Some(manifest.clone());
                }
                self.new_project_error(
                    format!("Проект создан, но не открылся. Повторите открытие: {error:#}"),
                    cx,
                );
            }
        }
    }

    pub(super) fn new_project_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        if key.key == "tab"
            && !key.modifiers.control
            && !key.modifiers.alt
            && !key.modifiers.platform
        {
            if key.modifiers.shift {
                w.focus_prev(cx);
            } else {
                w.focus_next(cx);
            }
            w.prevent_default();
            cx.stop_propagation();
            return;
        }
        // GPUI's normal button keyboard click handles Enter/Space on cards and
        // buttons. Only Enter in the name field submits from a text context.
        if event.keystroke.key == "enter"
            && !event.is_held
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.shift
            && !event.keystroke.modifiers.platform
            && self
                .new_project
                .as_ref()
                .is_some_and(|p| p.name.read(cx).focus_handle(cx).is_focused(w))
        {
            self.new_project_submit(w, cx);
            cx.stop_propagation();
        }
    }

    pub(super) fn new_project_screen(
        &self,
        size: gpui::Size<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(p) = &self.new_project else {
            return div().into_any_element();
        };
        let text = p.name.read(cx).value().trim().to_owned();
        let editing = !p.busy && p.installed.is_none();
        let enabled =
            !p.busy && (p.installed.is_some() || (name_valid(&text) && p.folder.is_some()));
        let template = TEMPLATES
            .iter()
            .find(|t| t.kind == p.kind)
            .unwrap_or(&TEMPLATES[0]);
        let viewport = f32::from(size.width);
        let width = (viewport - if viewport < 720. { 36. } else { 64. }).clamp(230., 1224.);
        let compact = width < 1080.;
        let stacked = width < 720.;
        let gap = if compact { 24. } else { 58. };
        let left_w = if stacked {
            width
        } else if compact {
            (width * 0.56).round()
        } else {
            width - 500.
        };
        let right_w = if stacked { width } else { width - left_w - gap };
        let back_label = if self.welcome_active() {
            "На стартовый экран"
        } else {
            "В редактор"
        };
        let back = control("new-project-back", false, !p.busy)
            .when(!compact && self.welcome_active(), |d| {
                d.w(px(225.)).justify_start()
            })
            .h(px(36.))
            .px(px(12.))
            .gap(px(10.))
            .child(glyph(Icon::Back, BLUE))
            .child(back_label)
            .on_click(cx.listener(|e, _, w, cx| e.new_project_cancel(w, cx)));
        let header = div()
            .flex()
            .flex_col()
            .w_full()
            .child(div().flex().child(back))
            .child(
                text_line("Новый проект", if compact { 36. } else { 48. }, TEXT, true)
                    .font_weight(FontWeight::BOLD)
                    .mt(px(if compact { 12. } else { 24. })),
            )
            .child(
                text_line(
                    "Выберите шаблон, задайте имя и папку проекта.",
                    if compact { 16. } else { 20. },
                    SUB,
                    false,
                )
                .mt(px(if compact { 5. } else { 8. })),
            )
            .child(rule().mt(px(if compact { 10. } else { 15. })));
        let cards_inline = left_w >= 414.;
        let cards_gap = if compact { 12. } else { 16. };
        let card_w = if cards_inline {
            (left_w - cards_gap) * 0.5
        } else {
            left_w
        };
        let cards =
            div()
                .flex()
                .flex_wrap()
                .gap(px(cards_gap))
                .children(TEMPLATES.into_iter().map(|t| {
                    let selected = p.kind == t.kind;
                    template_card(t, selected, card_w, compact, editing, cx)
                }));
        let left = div()
            .w(px(left_w))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .min_w_0()
            .child(panel_heading(
                "Шаблоны проекта",
                "С чего начнётся новый проект.",
                compact,
            ))
            .child(div().mt(px(if compact { 14. } else { 22. })).child(cards))
            .child(template_preview(template, left_w, compact));
        let bad_name = !text.is_empty() && !name_valid(&text);
        let folder_label = p
            .folder
            .as_ref()
            .map(|f| f.display().to_string())
            .unwrap_or_else(|| "Папка не выбрана".into());
        let outcome = p
            .folder
            .as_ref()
            .filter(|_| name_valid(&text))
            .map(|base| base.join(&text).display().to_string());
        let folder_row = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .min_w_0()
                    .flex_1()
                    .h(px(if compact { 40. } else { 48. }))
                    .rounded(px(8.))
                    .bg(rgb(FIELD))
                    .border_1()
                    .border_color(rgb(EDGE))
                    .child(glyph(Icon::Folder, SUB))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family("Consolas")
                            .text_size(px(if compact { 13. } else { 16. }))
                            .text_color(rgb(if p.folder.is_some() { TEXT } else { SUB }))
                            .child(folder_label),
                    ),
            )
            .child(
                control("new-project-browse", false, editing)
                    .h(px(if compact { 40. } else { 48. }))
                    .px(px(if compact { 12. } else { 20. }))
                    .child("Обзор…")
                    .on_click(cx.listener(|e, _, w, cx| e.new_project_browse(w, cx))),
            );
        let right = div()
            .w(px(right_w))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .min_w_0()
            .child(panel_heading(
                "Параметры проекта",
                "Назовите проект и выберите, где его сохранить.",
                compact,
            ))
            .child(text_line("Имя проекта", 16., TEXT, true).mt(px(if compact {
                12.
            } else {
                35.
            })))
            .child(
                div()
                    .id("new-project-name")
                    .w_full()
                    .mt(px(10.))
                    .when(!editing, |d| d.occlude())
                    .child(if editing {
                        p.name.clone().into_any_element()
                    } else {
                        div()
                            .w_full()
                            .h(px(48.))
                            .flex()
                            .items_center()
                            .px_3()
                            .bg(rgb(FIELD))
                            .rounded(px(8.))
                            .text_color(rgb(SUB))
                            .child(text.clone())
                            .into_any_element()
                    }),
            )
            .child(
                text_line(
                    if bad_name {
                        "Начните с буквы или «_». Допустимы буквы, цифры, «_» и «-»."
                    } else {
                        "Это имя Cargo-пакета и новой папки."
                    },
                    14.,
                    if bad_name { ui::ERROR_TEXT } else { SUB },
                    false,
                )
                .mt(px(9.)),
            )
            .child(text_line("Папка", 16., TEXT, true).mt(px(if compact { 13. } else { 34. })))
            .child(div().mt(px(10.)).child(folder_row))
            .child(
                text_line(
                    "IDE создаст здесь новую папку для проекта.",
                    14.,
                    SUB,
                    false,
                )
                .mt(px(9.)),
            )
            .child(
                div()
                    .id("new-project-destination")
                    .mt(px(if compact { 12. } else { 40. }))
                    .min_w_0()
                    .rounded(px(9.))
                    .bg(rgb(0x202731))
                    .border_1()
                    .border_color(rgb(0x36465a))
                    .px(px(17.))
                    .py(px(if compact { 9. } else { 14. }))
                    .flex()
                    .flex_col()
                    .gap(px(if compact { 6. } else { 8. }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(glyph(Icon::Folder, 0xa0b7d3))
                            .child(text_line("Папка проекта", 14., 0xc7d8ee, true)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family("Consolas")
                            .text_size(px(if compact { 14. } else { 17. }))
                            .text_color(rgb(if outcome.is_some() { 0xdbe7f8 } else { SUB }))
                            .child(
                                outcome
                                    .as_deref()
                                    .unwrap_or("Появится после выбора имени и папки.")
                                    .to_owned(),
                            ),
                    )
                    .when_some(outcome, |d, path| {
                        d.tooltip(move |_, cx| cx.new(|_| canvas::Hint(path.clone())).into())
                    }),
            );
        let footer = div()
            .flex()
            .w(px(width))
            .flex_col()
            .gap(px(if compact { 10. } else { 25. }))
            .when(!compact, |d| d.mt(px(35.)))
            .child(rule())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .justify_end()
                    .child(
                        control("new-project-cancel", false, !p.busy)
                            .h(px(if compact { 42. } else { 50. }))
                            .px(px(15.))
                            .gap(px(22.))
                            .child("Отмена")
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.))
                                    .bg(rgb(0x29313c))
                                    .border_1()
                                    .border_color(rgb(0x495363))
                                    .font_family("Consolas")
                                    .text_size(px(12.))
                                    .child("Esc"),
                            )
                            .on_click(cx.listener(|e, _, w, cx| e.new_project_cancel(w, cx))),
                    )
                    .child(
                        control("new-project-create", true, enabled)
                            .when(!compact, |d| d.min_w(px(194.)))
                            .h(px(if compact { 42. } else { 50. }))
                            .px(px(18.))
                            .gap(px(10.))
                            .child(glyph(
                                if p.installed.is_some() {
                                    Icon::Open
                                } else {
                                    Icon::Plus
                                },
                                if enabled { BLUE_INK } else { ui::QUIET },
                            ))
                            .child(if p.busy {
                                "Создаём проект…"
                            } else if p.installed.is_some() {
                                "Открыть проект"
                            } else {
                                "Создать проект"
                            })
                            .when(enabled, |d| {
                                d.on_click(cx.listener(|e, _, w, cx| e.new_project_submit(w, cx)))
                            }),
                    ),
            );
        let top = if compact {
            16.
        } else {
            ((f32::from(size.height) - 896.) / 2.).clamp(24., 68.)
        };
        let (inside_footer, sticky_footer) = if compact {
            (None, Some(footer))
        } else {
            (Some(footer), None)
        };
        let body = div()
            .w(px(width))
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .pt(px(top))
            .pb(px(28.))
            .child(header)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(gap))
                    .mt(px(if compact { 13. } else { 28. }))
                    .when(stacked, |d| d.flex_col())
                    .child(left)
                    .child(right),
            )
            .when_some(p.error.clone(), |d, error| {
                d.child(
                    div()
                        .id("new-project-error")
                        .mt(px(16.))
                        .rounded(px(7.))
                        .bg(rgb(ui::ERROR_BG))
                        .px_3()
                        .py_2()
                        .text_size(px(15.))
                        .text_color(rgb(ui::ERROR_TEXT))
                        .child(error),
                )
            })
            .children(inside_footer);
        let scroller = ScrollArea::new(
            "new-project-scroll",
            div()
                .size_full()
                .flex()
                .justify_center()
                .items_start()
                .bg(rgb(BG))
                .child(body),
        )
        .axis(gpui::Axis::Vertical)
        .track(&p.scroll)
        .flex_1()
        .min_h_0();
        div()
            .w_full()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .child(scroller)
            .when_some(sticky_footer, |d, footer| {
                d.child(
                    div()
                        .w_full()
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .bg(rgb(BG))
                        .pb(px(10.))
                        .child(footer),
                )
            })
            .into_any_element()
    }

    pub(super) fn new_project_status(&self) -> Div {
        div()
            .w_full()
            .h(px(34.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_end()
            .px(px(19.))
            .border_t_1()
            .border_color(rgb(RULE))
            .bg(rgb(0x202227))
            .child(text_line("Создание проекта", 13., 0x9ba7ba, false))
    }
}

pub(super) fn rule() -> Div {
    div().h(px(1.)).w_full().flex_shrink_0().bg(rgb(RULE))
}

pub(super) fn text_line(text: &'static str, sz: f32, tone: u32, bold: bool) -> Div {
    div()
        .min_w_0()
        .text_size(px(sz))
        .line_height(px(sz * 1.25))
        .text_color(rgb(tone))
        .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD))
        .child(text)
}

pub(super) fn panel_heading(title: &'static str, hint: &'static str, condensed: bool) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(if condensed { 4. } else { 9. }))
        .child(text_line(
            title,
            if condensed { 20. } else { 24. },
            TEXT,
            true,
        ))
        .child(text_line(
            hint,
            if condensed { 14. } else { 16. },
            SUB,
            false,
        ))
}

pub(super) fn control(id: &'static str, primary: bool, enabled: bool) -> gpui::Stateful<Div> {
    let d = div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(if primary && enabled { BLUE } else { EDGE }))
        .bg(rgb(if primary && enabled {
            BLUE
        } else if primary {
            0x27313e
        } else {
            0x232830
        }))
        .text_color(rgb(if primary && enabled {
            BLUE_INK
        } else if enabled {
            TEXT
        } else {
            ui::QUIET
        }))
        .text_size(px(16.))
        .font_weight(FontWeight::SEMIBOLD);
    if !enabled {
        return d;
    }
    d.focusable()
        .tab_index(0)
        .cursor_pointer()
        .focus(|d| d.border_color(rgb(ui::ACCENT_TEXT)))
        .hover(move |d| d.bg(rgb(if primary { 0xa6d0ff } else { 0x363d49 })))
}

fn template_card(
    t: Template,
    selected: bool,
    width: f32,
    compact: bool,
    editing: bool,
    cx: &mut Context<Editor>,
) -> gpui::Stateful<Div> {
    let tile = div()
        .id(t.title)
        .w(px(width))
        .min_h(px(if compact { 87. } else { 128. }))
        .relative()
        .flex()
        .items_start()
        .gap(px(if compact { 9. } else { 12. }))
        .p(px(if compact { 11. } else { 17. }))
        .rounded(px(10.))
        .bg(rgb(if selected { 0x243447 } else { 0x21252c }))
        .border_1()
        .border_color(rgb(if selected { 0x7ca8dd } else { 0x39404c }))
        .child(
            div()
                .size(px(if compact { 30. } else { 40. }))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(9.))
                .bg(rgb(t.plate))
                .child(sized_glyph(t.icon, t.ink, if compact { 19. } else { 24. })),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(if compact { 6. } else { 10. }))
                .child(text_line(t.title, if compact { 17. } else { 21. }, TEXT, true).pr(px(21.)))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(if compact { 13. } else { 16. }))
                        .line_height(px(if compact { 17. } else { 22. }))
                        .text_color(rgb(SUB))
                        .child(if compact {
                            t.description.replace('\n', " ")
                        } else {
                            t.description.to_owned()
                        }),
                ),
        )
        .child(
            div()
                .absolute()
                .right(px(if compact { 11. } else { 18. }))
                .top(px(if compact { 13. } else { 20. }))
                .size(px(18.))
                .rounded_full()
                .border_1()
                .border_color(rgb(if selected { BLUE } else { 0x687587 }))
                .when(selected, |d| {
                    d.bg(rgb(BLUE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(sized_glyph(Icon::Check, BLUE_INK, 12.))
                }),
        );
    if !editing {
        return tile;
    }
    tile.focusable()
        .tab_index(0)
        .cursor_pointer()
        .focus(|d| d.border_color(rgb(ui::ACCENT_TEXT)))
        .hover(move |d| d.bg(rgb(if selected { 0x2e435e } else { 0x2a303a })))
        .on_click(cx.listener(move |e, _, _, cx| e.new_project_select(t.kind, cx)))
}

fn template_preview(t: &Template, left_w: f32, compact: bool) -> Div {
    let node = div()
        .min_w(px(if compact { 107. } else { 143. }))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(if t.kind == Blank { 0x734a50 } else { 0x485a72 }))
        .bg(rgb(0x26282d))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(9.))
                .py(px(4.))
                .bg(rgb(if t.kind == Blank { 0x703638 } else { 0x2d5277 }))
                .text_size(px(13.))
                .text_color(rgb(TEXT))
                .child(t.symbol),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .mr(px(5.))
                .child(sized_glyph(Icon::Run, TEXT, 12.)),
        );
    let w = if compact {
        (left_w * 0.34).max(120.)
    } else {
        299.
    };
    let preview = div()
        .w(px(w))
        .min_h(px(if compact { 63. } else { 108. }))
        .flex_shrink_0()
        .relative()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(rgb(0x1a1e26))
        .border_1()
        .border_color(rgb(0x2a323f))
        .child(
            gpui::canvas(
                |_, _, _| (),
                |bounds, _, w, _| {
                    let mut x = bounds.left() + px(8.);
                    while x < bounds.right() {
                        w.paint_quad(gpui::fill(
                            gpui::Bounds::new(
                                gpui::point(x, bounds.top()),
                                size(px(1.), bounds.size.height),
                            ),
                            rgb(0x242c38),
                        ));
                        x += px(16.);
                    }
                    let mut y = bounds.top() + px(8.);
                    while y < bounds.bottom() {
                        w.paint_quad(gpui::fill(
                            gpui::Bounds::new(
                                gpui::point(bounds.left(), y),
                                size(bounds.size.width, px(1.)),
                            ),
                            rgb(0x242c38),
                        ));
                        y += px(16.);
                    }
                },
            )
            .absolute()
            .size_full(),
        )
        .child(node);
    div()
        .mt(px(if compact { 9. } else { 26. }))
        .p(px(if compact { 9. } else { 10. }))
        .pl(px(if compact { 11. } else { 20. }))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(0x373e4b))
        .bg(rgb(0x1d2129))
        .flex()
        .items_center()
        .gap(px(14.))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .gap(px(if compact { 5. } else { 8. }))
                .child(text_line("После создания", 17., TEXT, true))
                .child(text_line(
                    t.preview,
                    if compact { 13. } else { 16. },
                    SUB,
                    false,
                ))
                .child(
                    div().flex().child(
                        div()
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(5.))
                            .bg(rgb(0x272e39))
                            .border_1()
                            .border_color(rgb(0x394252))
                            .font_family("Consolas")
                            .text_size(px(13.))
                            .text_color(rgb(0xbcd0e8))
                            .child(t.file),
                    ),
                ),
        )
        .when(left_w >= 347., |d| d.child(preview))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn destination_stays_inside_parent_and_never_overwrites() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = blueprint_infrastructure::services().documents;
        fs::create_dir(root.path().join("used"))?;
        fs::write(root.path().join("used/marker"), "keep")?;
        fs::write(root.path().join("file"), "keep")?;

        for invalid in ["", "..", "../out", "a/b", r"C:\out", "9starts_numeric"] {
            assert!(
                destination(store, root.path(), invalid).is_err(),
                "{invalid}"
            );
        }
        for used in ["used", "file"] {
            let failure = destination(store, root.path(), used).unwrap_err();
            assert!(failure.to_string().contains("уже есть"), "{failure}");
        }
        assert!(destination(store, &root.path().join("not-a-dir"), "valid").is_err());
        assert!(destination(store, &root.path().join("file"), "valid").is_err());
        let path = destination(store, root.path(), "rust-demo")?;
        assert_eq!(path, store.canonicalize(root.path())?.join("rust-demo"));
        assert!(!path.exists(), "validation wrote to disk");
        assert_eq!(fs::read_to_string(root.path().join("used/marker"))?, "keep");
        Ok(())
    }
}
