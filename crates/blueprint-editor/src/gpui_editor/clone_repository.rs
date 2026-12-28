use super::graphite::{self as ui, Icon, glyph, sized_glyph};
use super::input::{Change, TextInput};
use super::new_project::{
    BG, BLUE, BLUE_INK, EDGE, FIELD, RULE, SUB, TEXT, control, panel_heading, rule, text_line,
};
use super::scroll::ScrollArea;
use super::*;
use blueprint_application::ports::{DocumentStore, EntryKind};
use gpui::{
    AnyElement, Bounds, Div, FontWeight, KeyDownEvent, PathBuilder, Pixels, ScrollHandle, div,
    point, rgb,
};
use project::CloneSource;

enum Phase {
    Editing,
    Cloning,
    Copied { path: PathBuf, detail: String },
}

pub(super) struct ClonePage {
    url: Entity<TextInput>,
    parent: Option<PathBuf>,
    path_problem: Option<String>,
    previous_focus: FocusHandle,
    scroll: ScrollHandle,
    phase: Phase,
    failure: Option<String>,
    #[cfg(test)]
    fixture_folder: Option<PathBuf>,
    #[cfg(test)]
    fixture_leave: Option<bool>,
}

impl ClonePage {
    pub(super) fn busy(&self) -> bool {
        matches!(self.phase, Phase::Cloning)
    }

    fn editing(&self) -> bool {
        matches!(self.phase, Phase::Editing)
    }
}

fn available_target(
    store: &dyn DocumentStore,
    parent: &Path,
    source: &CloneSource<'_>,
) -> Result<PathBuf> {
    let parent = store
        .canonicalize(parent)
        .context("Выбранная папка больше недоступна")?;
    anyhow::ensure!(
        matches!(
            store.entry_kind_no_follow(&parent),
            Ok(EntryKind::Directory)
        ),
        "Выберите существующую папку."
    );
    let target = source.target(&parent);
    match store.entry_kind_no_follow(&target) {
        Ok(_) => anyhow::bail!("Папка репозитория уже занята. Выберите другую родительскую папку."),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(target),
        Err(err) => Err(err).context("Не удалось проверить место для репозитория"),
    }
}

fn open_check(services: blueprint_application::ports::Services, manifest: &Path) -> Result<()> {
    let parent = manifest
        .parent()
        .context("Не удалось определить папку репозитория")?;
    anyhow::ensure!(
        matches!(
            services.documents.entry_kind_no_follow(manifest),
            Ok(EntryKind::File)
        ),
        "IDE не открыла копию: в корне нет обычного файла Cargo.toml."
    );
    anyhow::ensure!(
        CargoProject::is_blueprint_manifest_with(manifest, services.manifests),
        "IDE не открыла копию: в корневом Cargo.toml нет поддерживаемой метки Rust Blueprint."
    );
    // Local Cargo configuration can select external commands, and rustup can
    // select a repository-provided toolchain. Do not silently act on either
    // when opening a newly downloaded workspace.
    for path in [
        ".cargo/config",
        ".cargo/config.toml",
        "rust-toolchain",
        "rust-toolchain.toml",
    ] {
        anyhow::ensure!(
            services
                .documents
                .entry_kind_no_follow(&parent.join(path))
                .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound),
            "IDE не открыла копию автоматически: в ней есть настройки Cargo или toolchain. Проверьте их перед открытием."
        );
    }
    Ok(())
}

impl Editor {
    pub(super) fn clone_open(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.clone_page.is_none() {
            let url = cx.new(|cx| {
                TextInput::new("", cx)
                    .with_placeholder("https://example.com/team/blueprint-demo.git")
                    .project_url_field()
            });
            cx.subscribe(&url, |e, _, _: &Change, cx| {
                e.clone_revalidate(cx);
            })
            .detach();
            self.clone_page = Some(ClonePage {
                url,
                parent: None,
                path_problem: None,
                scroll: Default::default(),
                previous_focus: w.focused(cx).unwrap_or_else(|| self.focus.clone()),
                phase: Phase::Editing,
                failure: None,
                #[cfg(test)]
                fixture_folder: None,
                #[cfg(test)]
                fixture_leave: None,
            });
        }
        if let Some(p) = self.clone_page.as_ref().filter(|p| p.editing()) {
            w.focus(&p.url.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub(super) fn clone_cancel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.clone_page.as_ref().is_some_and(ClonePage::busy) {
            return;
        }
        if let Some(p) = self.clone_page.take() {
            w.focus(&p.previous_focus, cx);
        }
        cx.notify();
    }

    fn clone_revalidate(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.clone_page
            && p.editing()
        {
            p.failure = None;
            let address = p.url.read(cx).value();
            p.path_problem = p.parent.as_ref().and_then(|parent| {
                let source = CloneSource::parse(address).ok()?;
                available_target(self.services.documents, parent, &source)
                    .err()
                    .map(|err| format!("{err:#}"))
            });
            cx.notify();
        }
    }

    fn clone_browse(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.clone_page.as_mut().filter(|p| p.editing()) else {
            return;
        };
        #[cfg(test)]
        if let Some(folder) = p.fixture_folder.take() {
            p.parent = Some(folder);
            self.clone_revalidate(cx);
            return;
        }
        let mut dialog = rfd::FileDialog::new()
            .set_title("Выберите папку для клонирования")
            .set_parent(w);
        if let Some(initial) = &p.parent {
            dialog = dialog.set_directory(initial);
        }
        if let Some(parent) = dialog.pick_folder() {
            p.parent = Some(parent);
            self.clone_revalidate(cx);
        }
    }

    fn clone_submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.clone_page.as_ref().filter(|p| p.editing()) else {
            return;
        };
        let url = p.url.read(cx).value().trim().to_owned();
        let checked = (|| {
            let source = CloneSource::parse(&url).map_err(|_| {
                anyhow::anyhow!("Введите корректный адрес HTTP(S) или SSH вида user@host:path.")
            })?;
            let parent = p.parent.clone().context("Сначала выберите папку.")?;
            available_target(self.services.documents, &parent, &source)?;
            self.session
                .ensure_switch_allowed()
                .context("Остановите выполняющуюся задачу перед клонированием.")?;
            Ok::<_, anyhow::Error>(parent)
        })();
        let parent = match checked {
            Ok(folder) => folder,
            Err(e) => {
                self.clone_failure(format!("{e:#}"), cx);
                return;
            }
        };
        // The user must decide about the previous document before Git touches
        // the destination. Cancel/Back by themselves never apply old fields.
        if let Err(e) = self.apply_argument(cx) {
            self.clone_failure(
                format!("Завершите редактирование текущего графа: {e:#}"),
                cx,
            );
            return;
        }
        self.finish_literal(cx);
        #[cfg(test)]
        let decision = self
            .clone_page
            .as_mut()
            .and_then(|p| p.fixture_leave.take());
        #[cfg(test)]
        let leave = decision.unwrap_or_else(|| self.leave_document());
        #[cfg(not(test))]
        let leave = self.leave_document();
        if !leave {
            cx.notify();
            return;
        }
        if let Some(p) = &mut self.clone_page {
            p.phase = Phase::Cloning;
            p.failure = None;
        }
        let clone_repo = self.services.clone_repo;
        let work = cx
            .background_executor()
            .spawn(async move { clone_repo(&parent, &url) });
        cx.spawn_in(w, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |e, w, cx| match result {
                Ok(manifest) => e.clone_complete(manifest, w, cx),
                Err(error) => {
                    if let Some(p) = &mut e.clone_page {
                        p.phase = Phase::Editing;
                    }
                    e.clone_failure(format!("Клонирование не удалось: {error:#}"), cx);
                    if let Some(p) = &e.clone_page {
                        w.focus(&p.url.read(cx).focus_handle(cx), cx);
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn clone_failure(&mut self, failure: String, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.clone_page {
            p.failure = Some(failure);
        }
        cx.notify();
    }

    fn clone_complete(&mut self, manifest: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        let checked = open_check(self.services, &manifest);
        let opened = checked.and_then(|()| {
            self.session
                .open_workspace(self.services, &manifest)
                .context("IDE не смогла открыть Cargo-проект.")
        });
        match opened {
            Ok(opened) => {
                self.clone_page = None;
                self.form = None;
                self.panel.picker = None;
                self.recent_open = false;
                self.view_menu = false;
                self.find.close();
                let result = self.show_workspace_without_auto_index(opened, cx);
                if result.is_ok() {
                    self.status = "Репозиторий склонирован. Проект открыт.".into();
                }
                self.report(result);
                w.focus(&self.focus, cx);
                cx.notify();
            }
            Err(issue) => {
                if let Some(p) = &mut self.clone_page {
                    p.phase = Phase::Copied {
                        path: manifest.parent().unwrap_or(&manifest).to_path_buf(),
                        // Cargo diagnostics can contain multiline dependency/source
                        // paths. Show the actionable category here, not raw output.
                        detail: issue.to_string(),
                    };
                    p.failure = None;
                }
                w.focus(&self.focus, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn clone_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &event.keystroke;
        if k.key == "tab" && !k.modifiers.control && !k.modifiers.alt && !k.modifiers.platform {
            if k.modifiers.shift {
                w.focus_prev(cx);
            } else {
                w.focus_next(cx);
            }
            w.prevent_default();
            cx.stop_propagation();
        } else if k.key == "enter"
            && !event.is_held
            && !k.modifiers.modified()
            && self
                .clone_page
                .as_ref()
                .is_some_and(|p| p.url.read(cx).focus_handle(cx).is_focused(w))
        {
            self.clone_submit(w, cx);
            w.prevent_default();
            cx.stop_propagation();
        }
    }

    pub(super) fn clone_screen(
        &self,
        view: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(p) = &self.clone_page else {
            return div().into_any_element();
        };
        let url = p.url.read(cx).value();
        let source = CloneSource::parse(url).ok();
        let editing = p.editing();
        let busy = p.busy();
        let enabled = editing && source.is_some() && p.parent.is_some() && p.path_problem.is_none();
        let path = match &p.phase {
            Phase::Copied { path, .. } => Some(path.clone()),
            _ => p
                .parent
                .as_ref()
                .zip(source.as_ref())
                .map(|(parent, source)| source.target(parent)),
        };
        let width = (f32::from(view.width) - 64.).clamp(220., 1224.);
        let compact = width < 1080.;
        let stacked = width < 710.;
        let gap = if compact { 24. } else { 58. };
        let left_w = if stacked {
            width
        } else if compact {
            (width * 0.55).round()
        } else {
            width - 500.
        };
        let right_w = if stacked { width } else { width - gap - left_w };
        let back_label = if self.welcome_active() {
            "На стартовый экран"
        } else {
            "В редактор"
        };
        let header = div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div().flex().child(
                    control("clone-back", false, !busy)
                        .when(!compact && self.welcome_active(), |d| {
                            d.w(px(225.)).justify_start()
                        })
                        .h(px(36.))
                        .px(px(12.))
                        .gap(px(10.))
                        .child(glyph(Icon::Back, BLUE))
                        .child(back_label)
                        .on_click(cx.listener(|e, _, w, cx| e.clone_cancel(w, cx))),
                ),
            )
            .child(
                text_line(
                    "Клонировать репозиторий",
                    if compact { 36. } else { 48. },
                    TEXT,
                    true,
                )
                .font_weight(FontWeight::BOLD)
                .mt(px(if compact { 12. } else { 24. })),
            )
            .child(
                text_line(
                    "Скачайте Git-репозиторий в папку на этом компьютере.",
                    if compact { 16. } else { 20. },
                    SUB,
                    false,
                )
                .mt(px(if compact { 5. } else { 8. })),
            )
            .child(rule().mt(px(if compact { 10. } else { 15. })));
        let url_field = if editing {
            p.url.clone().into_any_element()
        } else {
            div()
                .h(px(if compact { 40. } else { 48. }))
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .px_3()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(EDGE))
                .bg(rgb(FIELD))
                .child(glyph(Icon::Link, SUB))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(SUB))
                        .font_family("Consolas")
                        .child(url.to_owned()),
                )
                .into_any_element()
        };
        let selected_folder = p.parent.as_ref().map(|folder| folder.display().to_string());
        let folder_field = div()
            .id("clone-folder-value")
            .flex()
            .flex_1()
            .items_center()
            .gap(px(9.))
            .px(px(12.))
            .min_w_0()
            .h(px(if compact { 40. } else { 50. }))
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
                    .text_color(rgb(if selected_folder.is_some() { TEXT } else { SUB }))
                    .child(
                        selected_folder
                            .clone()
                            .unwrap_or_else(|| "Папка не выбрана".into()),
                    ),
            )
            .when_some(selected_folder, |d, path| {
                d.tooltip(move |_, cx| cx.new(|_| canvas::Hint(path.clone())).into())
            });
        let bad_url = source.is_none() && !url.trim().is_empty();
        let inputs = div()
            .w(px(left_w))
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(panel_heading(
                "Настройки клонирования",
                "Укажите адрес и выберите, куда сохранить копию.",
                compact,
            ))
            .child(
                text_line("Адрес репозитория", 16., TEXT, true).mt(px(if compact {
                    14.
                } else {
                    35.
                })),
            )
            .child(div().w_full().mt(px(10.)).child(url_field))
            .child(
                text_line(
                    if bad_url {
                        "Введите адрес HTTP(S) или SSH вида user@host:path."
                    } else {
                        "Поддерживаются HTTP(S) и SSH-адреса вида user@host:path."
                    },
                    14.,
                    if bad_url { ui::ERROR_TEXT } else { SUB },
                    false,
                )
                .mt(px(9.)),
            )
            .child(text_line("Папка", 16., TEXT, true).mt(px(if compact { 16. } else { 45. })))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .mt(px(10.))
                    .child(folder_field)
                    .child(
                        control("clone-browse", false, editing)
                            .when(editing, |d| d.tab_index(2))
                            .w(px(if compact { 90. } else { 112. }))
                            .h(px(if compact { 40. } else { 50. }))
                            .child("Обзор…")
                            .when(editing, |d| {
                                d.on_click(cx.listener(|e, _, w, cx| e.clone_browse(w, cx)))
                            }),
                    ),
            )
            .child(
                text_line(
                    "Внутри этой папки появится отдельная папка репозитория.",
                    14.,
                    SUB,
                    false,
                )
                .mt(px(10.)),
            );
        let result = local_copy(path.as_deref(), right_w, compact, cx);
        let outcome = match &p.phase {
            Phase::Copied { detail, .. } => div().w_full().mt(px(16.)).rounded(px(8.)).bg(rgb(0x25352e))
                .px_3().py_2().flex().flex_col().gap(px(4.))
                .child(text_line("Репозиторий склонирован",16.,ui::RUN,true))
                .child(div().w_full().text_size(px(14.)).text_color(rgb(TEXT)).child(detail.clone())),
            _ => div().mt(px(if compact {12.} else {19.})).flex().gap(px(9.))
                .child(glyph(Icon::File,0xa7bedb))
                .child(div().min_w_0().flex().flex_col().gap(px(4.))
                    .child(text_line("После клонирования",if compact {15.} else {17.},TEXT,true))
                    .child(text_line("IDE откроет проект, если в корне есть Cargo.toml с меткой Rust Blueprint.",14.,SUB,false))),
        };
        let right = div()
            .w(px(right_w))
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(panel_heading(
                "Локальная копия",
                "Что появится на диске.",
                compact,
            ))
            .child(div().mt(px(if compact { 12. } else { 21. })).child(result))
            .child(outcome);
        let message = p.failure.clone().or_else(|| p.path_problem.clone());
        let notice = message.map(|msg| {
            div()
                .id("clone-error")
                .w_full()
                .max_h(px(90.))
                .overflow_y_scroll()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .bg(rgb(ui::ERROR_BG))
                .text_size(px(15.))
                .text_color(rgb(ui::ERROR_TEXT))
                .child(msg)
        });
        let (inside_notice, pinned_notice) = if compact {
            (None, notice)
        } else {
            (notice, None)
        };
        let done = matches!(p.phase, Phase::Copied { .. });
        let git_hint = if busy {
            "Клонирование уже запущено. Дождитесь завершения."
        } else {
            "Для клонирования нужен установленный Git."
        };
        let footer = div()
            .w(px(width))
            .flex()
            .flex_col()
            .gap(px(if compact { 10. } else { 25. }))
            .when(!compact, |d| d.mt(px(77.)))
            .children(pinned_notice)
            .child(rule())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(12.))
                    .when(!compact || busy, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(px(9.))
                                .child(glyph(Icon::Branch, SUB))
                                .child(text_line(
                                    git_hint,
                                    if compact { 13. } else { 15. },
                                    SUB,
                                    false,
                                )),
                        )
                    })
                    .child(
                        control("clone-cancel", false, !busy)
                            .when(!busy, |d| d.tab_index(3))
                            .h(px(if compact { 42. } else { 50. }))
                            .px(px(15.))
                            .gap(px(21.))
                            .child(if done { "Готово" } else { "Отмена" })
                            .when(!busy, |d| {
                                d.child(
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
                                .on_click(cx.listener(|e, _, w, cx| e.clone_cancel(w, cx)))
                            }),
                    )
                    .when(!done, |d| {
                        d.child(
                            control("clone-submit", true, enabled)
                                .when(enabled, |d| d.tab_index(4))
                                .min_w(px(if compact { 153. } else { 194. }))
                                .h(px(if compact { 42. } else { 50. }))
                                .px(px(17.))
                                .gap(px(9.))
                                .child(glyph(
                                    Icon::Download,
                                    if enabled { BLUE_INK } else { ui::QUIET },
                                ))
                                .child(if busy {
                                    "Клонирование…"
                                } else {
                                    "Клонировать"
                                })
                                .when(enabled, |d| {
                                    d.on_click(cx.listener(|e, _, w, cx| e.clone_submit(w, cx)))
                                }),
                        )
                    }),
            );
        let (inside, sticky) = if compact {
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
            .pb(px(27.))
            .pt(px(if compact {
                16.
            } else {
                ((f32::from(view.height) - 896.) / 2.).clamp(24., 68.)
            }))
            .child(header)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(gap))
                    .mt(px(if compact { 13. } else { 28. }))
                    .when(stacked, |d| d.flex_col())
                    .child(inputs)
                    .child(right),
            )
            .when_some(inside_notice, |d, banner| {
                d.child(div().mt(px(12.)).child(banner))
            })
            .children(inside);
        let area = ScrollArea::new(
            "clone-scroll",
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
            .child(area)
            .when_some(sticky, |d, footer| {
                d.child(
                    div()
                        .w_full()
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .pb(px(10.))
                        .child(footer),
                )
            })
            .into_any_element()
    }

    pub(super) fn clone_status(&self) -> Div {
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
            .child(text_line("Клонирование репозитория", 13., 0x9ba7ba, false))
    }
}

fn local_copy(path: Option<&Path>, width: f32, compact: bool, _cx: &mut Context<Editor>) -> Div {
    let label = path.map(|p| p.display().to_string());
    let w = width - if compact { 22. } else { 36. };
    let fig_h = if compact { 87. } else { 122. };
    let icon_y = if compact { 16. } else { 27. };
    let offset = w * if compact { 0.11 } else { 0.14 };
    let plate = |title: &'static str, mark: Icon, bg, ink| {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(if compact { 5. } else { 8. }))
            .child(
                div()
                    .w(px(if compact { 43. } else { 58. }))
                    .h(px(if compact { 38. } else { 52. }))
                    .rounded(px(9.))
                    .bg(rgb(bg))
                    .border_1()
                    .border_color(rgb(0x405570))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(sized_glyph(mark, ink, if compact { 20. } else { 26. })),
            )
            .child(text_line(
                title,
                if compact { 11. } else { 13. },
                0xaebed3,
                false,
            ))
    };
    let artwork = div()
        .w_full()
        .h(px(fig_h))
        .flex_shrink_0()
        .relative()
        .overflow_hidden()
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(0x303d4d))
        .bg(rgb(0x1a2029))
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| draw_transfer(bounds, window, compact),
            )
            .absolute()
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .top(px(icon_y))
                .left(px(offset - 10.))
                .child(plate("Репозиторий", Icon::Branch, 0x2a3b51, 0xb8d9ff)),
        )
        .child(
            div()
                .absolute()
                .top(px(icon_y))
                .right(px(offset - 21.))
                .child(plate("Локальная папка", Icon::Folder, 0x253e42, 0xade1d6)),
        );
    div()
        .w_full()
        .min_w_0()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(0x36465a))
        .bg(rgb(0x202731))
        .px(px(if compact { 10. } else { 17. }))
        .py(px(if compact { 10. } else { 15. }))
        .flex()
        .flex_col()
        .when(w >= 220., |d| d.child(artwork))
        .child(
            text_line("Папка репозитория", 15., 0xc7d8ee, true).mt(px(if compact {
                8.
            } else {
                16.
            })),
        )
        .child(
            div()
                .id("clone-computed-path")
                .w_full()
                .min_w_0()
                .mt(px(6.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(0x39485b))
                .bg(rgb(0x1b222d))
                .h(px(if compact { 34. } else { 43. }))
                .flex()
                .items_center()
                .px(px(12.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family("Consolas")
                        .text_size(px(if compact { 13. } else { 17. }))
                        .text_color(rgb(if label.is_some() { 0xdce8f8 } else { SUB }))
                        .child(
                            label
                                .clone()
                                .unwrap_or_else(|| "Появится после выбора адреса и папки.".into()),
                        ),
                )
                .when_some(label, |d, path| {
                    d.tooltip(move |_, cx| cx.new(|_| canvas::Hint(path.clone())).into())
                }),
        )
        .child(
            text_line(
                "Имя папки берётся из адреса без окончания .git.",
                14.,
                SUB,
                false,
            )
            .mt(px(if compact { 7. } else { 10. })),
        )
}

fn draw_transfer(bounds: Bounds<Pixels>, w: &mut Window, compact: bool) {
    let mut x = bounds.left() + px(11.);
    while x < bounds.right() {
        w.paint_quad(gpui::fill(
            Bounds::new(point(x, bounds.top()), size(px(1.), bounds.size.height)),
            rgb(0x263141),
        ));
        x += px(16.);
    }
    let mut y = bounds.top() + px(12.);
    while y < bounds.bottom() {
        w.paint_quad(gpui::fill(
            Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(1.))),
            rgb(0x263141),
        ));
        y += px(16.);
    }
    let width = f32::from(bounds.size.width);
    let x0 = width * 0.28;
    let x1 = width * if compact { 0.73 } else { 0.71 };
    let y0 = if compact { 45. } else { 64. };
    let top = if compact { 29. } else { 36. };
    let draw = |w: &mut Window, pts: &[(f32, f32)], tone: u32, weight: f32| {
        let mut b = PathBuilder::stroke(px(weight));
        for (i, (x, y)) in pts.iter().enumerate() {
            let p = bounds.origin + point(px(*x), px(*y));
            if i == 0 {
                b.move_to(p);
            } else {
                b.line_to(p);
            }
        }
        if let Ok(path) = b.build() {
            w.paint_path(path, rgb(tone));
        }
    };
    draw(
        w,
        &[
            (x0, y0),
            (x0 + 22., y0),
            (x0 + 48., top),
            (x1 - 56., top),
            (x1 - 29., y0),
            (x1, y0),
        ],
        0x5276a4,
        1.6,
    );
    draw(
        w,
        &[(x1 - 8., y0 - 5.), (x1, y0), (x1 - 8., y0 + 5.)],
        BLUE,
        1.6,
    );
    for x in [x0 + 48., (x0 + x1) * 0.5, x1 - 56.] {
        w.paint_quad(gpui::fill(
            Bounds::new(
                bounds.origin + point(px(x - 1.5), px(top - 1.5)),
                size(px(3.), px(3.)),
            ),
            rgb(0x9ec1ec),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn cloned_copy_requires_blueprint_marker_and_safe_automatic_open() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("Cargo.toml");
        let services = blueprint_infrastructure::services();
        assert!(open_check(services, &file).is_err());
        fs::write(&file, "[package]\nname='local-fixture'\nversion='0.1.0'\n")?;
        assert!(
            open_check(services, &file)
                .unwrap_err()
                .to_string()
                .contains("метки")
        );
        fs::write(
            &file,
            "[package]\nname='local-fixture'\nversion='0.1.0'\n[package.metadata.rust-blueprint]\nformat=1\n",
        )?;
        open_check(services, &file)?;
        fs::create_dir(temp.path().join(".cargo"))?;
        let config = temp.path().join(".cargo/config.toml");
        fs::write(&config, "[net]\noffline=true\n")?;
        assert!(
            open_check(services, &file)
                .unwrap_err()
                .to_string()
                .contains("настройки Cargo")
        );
        assert!(
            config.is_file(),
            "the fresh copy cannot be modified by open preflight"
        );
        Ok(())
    }

    #[test]
    fn validates_exact_target_and_rejects_occupied_entries() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let docs = blueprint_infrastructure::services().documents;
        let remote = CloneSource::parse("git@example.com:team/blueprint-demo.git")?;
        let target = available_target(docs, temp.path(), &remote)?;
        assert_eq!(
            target,
            docs.canonicalize(temp.path())?.join("blueprint-demo")
        );
        assert!(!target.exists());
        fs::write(&target, "user data")?;
        assert!(available_target(docs, temp.path(), &remote).is_err());
        assert_eq!(fs::read_to_string(target)?, "user data");
        Ok(())
    }
}
