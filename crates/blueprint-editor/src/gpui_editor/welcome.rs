use super::shell::Command;
use super::*;
use anyhow::{Result, ensure};
use blueprint_application::ports::{DocumentStore, Services};
use gpui::{AnyElement, div, rgb};

const MONTHS: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = (if z >= 0 { z } else { z - 146097 }) / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36528 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn opened_date(modified: Option<std::time::SystemTime>) -> String {
    let Some(modified) = modified else {
        return String::new();
    };
    let Ok(since) = modified.duration_since(std::time::UNIX_EPOCH) else {
        return String::new();
    };
    let (y, m, d) = civil_from_days((since.as_secs() / 86400) as i64);
    let month = MONTHS.get((m - 1) as usize).copied().unwrap_or("");
    format!("{d} {month} {y}")
}

pub(super) fn open_in_os(store: &dyn DocumentStore, path: &Path, cx: &gpui::App) -> Result<()> {
    ensure!(store.is_file(path), "Файл не найден: {}", path.display());
    let url = reqwest::Url::from_file_path(store.canonicalize(path)?)
        .map_err(|_| anyhow::anyhow!("Не удалось открыть {}", path.display()))?;
    cx.open_url(url.as_str());
    Ok(())
}
pub(super) fn docs_root(services: &Services) -> PathBuf {
    let dirs = services.settings.executable_directory();
    dirs.as_deref()
        .into_iter()
        .flat_map(Path::ancestors)
        .find(|p| {
            services.documents.is_file(&p.join("floorplan/index.html"))
                && services.documents.is_file(&p.join("README.md"))
        })
        .unwrap_or_else(|| Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")))
        .to_owned()
}
impl Editor {
    pub(super) fn welcome_active(&self) -> bool {
        self.welcome
            && self.session.project.is_none()
            && self.session.document.is_none()
            && self.session.standalone.is_none()
    }
    pub(super) fn dismiss_welcome(&mut self) {
        self.welcome = false;
    }
    pub(super) fn welcome_docs(&self) -> Vec<(&'static str, &'static str, PathBuf)> {
        let root = docs_root(&self.services);
        [
            (
                "Справочник нод",
                "NODE-CATALOG.md",
                root.join("NODE-CATALOG.md"),
            ),
            ("Как запустить IDE", "README.md", root.join("README.md")),
            (
                "Задачи в Floorplan",
                "Recent work",
                root.join("floorplan/index.html"),
            ),
        ]
        .into_iter()
        .filter(|(_, _, path)| self.services.documents.is_file(path))
        .collect()
    }
}

mod art;
use super::{
    canvas::Hint,
    graphite::{Icon, glyph, sized_glyph},
    input::{Change, TextInput},
    picker::InputMode,
    scroll::ScrollArea,
};
use gpui::{ClipboardItem, Div, FontWeight, ScrollHandle};
use std::time::SystemTime;

const BG: u32 = 0x191b20;
const TEXT: u32 = 0xf1f4fb;
const SUB: u32 = 0xa0aabc;
const RULE: u32 = 0x343842;
const ACCENT: u32 = 0x89bfff;
const OPENED: &str = "Недавно открытые";
const ALPHABET: &str = "По имени от А до Я";
const REVERSE: &str = "По имени от Я до А";

impl Settings {
    pub(super) fn record_open(&mut self, manifest: PathBuf) {
        self.recent.retain(|p| p != &manifest);
        self.opened_at.insert(manifest.clone(), SystemTime::now());
        self.recent.insert(0, manifest);
        self.prune_recents();
    }
    pub(super) fn prune_recents(&mut self) {
        let mut count = 0;
        self.recent.retain(|path| {
            if self.pinned_projects.contains(path) {
                return true;
            }
            count += 1;
            count <= 12
        });
        self.opened_at.retain(|path, _| self.recent.contains(path));
        self.pinned_projects
            .retain(|path| self.recent.contains(path));
    }
    fn visible_projects(&self, query: &str, sort: &str) -> Vec<usize> {
        let needle = query.trim().to_lowercase();
        let mut indices: Vec<_> = self
            .recent
            .iter()
            .enumerate()
            .filter(|(_, path)| {
                needle.is_empty()
                    || directory(path)
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&needle)
            })
            .map(|(idx, _)| idx)
            .collect();
        if sort != OPENED {
            indices.sort_by_cached_key(|&idx| project_name(&self.recent[idx]).to_lowercase());
            if sort == REVERSE {
                indices.reverse();
            }
        }
        indices.sort_by_key(|&idx| !self.pinned_projects.contains(&self.recent[idx]));
        indices
    }
}

fn directory(path: &Path) -> &Path {
    path.parent().unwrap_or(path)
}
fn project_name(path: &Path) -> String {
    let dir = directory(path);
    dir.file_name()
        .unwrap_or(dir.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub(super) struct Start {
    pub(super) search: Entity<TextInput>,
    sort: &'static str,
    selected: Option<PathBuf>,
    scroll: ScrollHandle,
}
impl Start {
    pub(super) fn new(cx: &mut Context<Editor>) -> Self {
        let search = cx.new(|cx| {
            TextInput::new("", cx)
                .with_placeholder("Найти проект")
                .graphite_search()
        });
        cx.subscribe(&search, |e, _, _: &Change, cx| {
            e.start.reset();
            cx.notify();
        })
        .detach();
        Self {
            search,
            sort: OPENED,
            selected: None,
            scroll: ScrollHandle::new(),
        }
    }
    fn reset(&mut self) {
        self.selected = None;
        self.scroll.set_offset(Default::default());
    }
}

#[derive(Clone, Copy)]
enum RowAction {
    Open,
    CopyPath,
    Forget,
}

impl Editor {
    fn start_rows(&self, cx: &App) -> (Vec<usize>, usize) {
        let rows = self
            .settings
            .visible_projects(self.start.search.read(cx).value(), self.start.sort);
        let active = rows
            .iter()
            .position(|&i| self.start.selected.as_ref() == Some(&self.settings.recent[i]))
            .unwrap_or(0);
        (rows, active)
    }
    pub(super) fn welcome_key(
        &mut self,
        ev: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.form.is_some()
            || self.recent_open
            || self.view_menu
            || self.panel.picker.is_some()
            || ev.keystroke.modifiers.modified()
        {
            return;
        }
        let searching = self.start.search.read(cx).focus_handle(cx).is_focused(w);
        if !searching && !self.focus.is_focused(w) {
            return;
        }
        let key = ev.keystroke.key.as_str();
        if !matches!(key, "down" | "up" | "enter") {
            return;
        }
        let (rows, active) = self.start_rows(cx);
        if rows.is_empty() {
            return;
        }
        w.prevent_default();
        cx.stop_propagation();
        if key == "enter" {
            if !ev.is_held {
                let path = self.settings.recent[rows[active]].clone();
                self.dispatch(Command::Open(path), w, cx);
            }
            return;
        }
        let index = if key == "up" {
            active.saturating_sub(1)
        } else {
            (active + 1).min(rows.len() - 1)
        };
        self.start.selected = Some(self.settings.recent[rows[index]].clone());
        self.start.scroll.scroll_to_item(index);
        cx.notify();
    }

    fn update_recents(&mut self, cx: &mut Context<Self>) {
        self.settings.prune_recents();
        self.start.reset();
        self.report(self.save_settings());
        cx.notify();
    }

    fn start_row(
        &self,
        i: usize,
        active: bool,
        dense: bool,
        show_date: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let manifest = &self.settings.recent[i];
        let dir = directory(manifest).display().to_string();
        let name = project_name(manifest);
        let pinned = self.settings.pinned_projects.contains(manifest);
        let (tint, base) = [
            (0x92c4ff, 0x314b69),
            (0x6ddac1, 0x233d3c),
            (0xb8aaf9, 0x35304a),
        ][i % 3];
        let path = manifest.clone();
        let open = div()
            .id(("welcome-recent", i))
            .min_w_0()
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .gap(px(if dense { 12. } else { 19. }))
            .pl(px(if dense { 10. } else { 21. }))
            .pr_2()
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .size(px(if dense { 38. } else { 48. }))
                    .rounded(px(10.))
                    .bg(rgb(base))
                    .child(sized_glyph(Icon::Folder, tint, 27.)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(heading(name, if dense { 16. } else { 19. }).truncate())
                    .child(
                        div()
                            .truncate()
                            .font_family("Consolas")
                            .text_size(px(if dense { 13. } else { 15. }))
                            .text_color(rgb(if active { 0xb2c5dd } else { SUB }))
                            .child(dir.clone()),
                    ),
            )
            .when(show_date, |d| {
                let date = self
                    .settings
                    .opened_at
                    .get(manifest)
                    .copied()
                    .or_else(|| self.services.settings.modified_time(manifest));
                d.child(
                    div()
                        .text_size(px(if dense { 13. } else { 15. }))
                        .text_color(rgb(if active { 0xc0d3ed } else { SUB }))
                        .flex_shrink_0()
                        .mr_2()
                        .child(opened_date(date)),
                )
            })
            .tooltip(move |_, cx| cx.new(|_| Hint(dir.clone())).into())
            .on_click(
                cx.listener(move |e, _, w, cx| e.dispatch(Command::Open(path.clone()), w, cx)),
            );
        let path = manifest.clone();
        let pin = div()
            .id(("welcome-pin", i))
            .flex()
            .items_center()
            .justify_center()
            .size(px(36.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0x35485f)))
            .when(pinned, |d| d.bg(rgb(0x305078)))
            .child(glyph(
                Icon::Pin,
                if pinned {
                    0xc7e6ff
                } else if active {
                    ACCENT
                } else {
                    SUB
                },
            ))
            .tooltip(move |_, cx| {
                cx.new(|_| {
                    Hint(
                        if pinned {
                            "Открепить"
                        } else {
                            "Закрепить"
                        }
                        .into(),
                    )
                })
                .into()
            })
            .on_click(cx.listener(move |e, _, w, cx| {
                if !e.settings.pinned_projects.remove(&path) {
                    e.settings.pinned_projects.insert(path.clone());
                }
                e.update_recents(cx);
                w.focus(&e.focus, cx);
            }));
        let path = manifest.clone();
        let more = self
            .select_option_mode(
                ("welcome-more", i),
                "",
                vec![
                    ("Открыть проект".into(), RowAction::Open),
                    ("Копировать путь".into(), RowAction::CopyPath),
                    ("Убрать из недавних".into(), RowAction::Forget),
                ],
                InputMode::IconButton(Icon::More, "Действия с проектом"),
                cx,
                move |e, action, w, cx| {
                    w.focus(&e.focus, cx);
                    match action {
                        RowAction::Open => e.dispatch(Command::Open(path.clone()), w, cx),
                        RowAction::CopyPath => cx.write_to_clipboard(ClipboardItem::new_string(
                            directory(&path).display().to_string(),
                        )),
                        RowAction::Forget => {
                            e.settings.recent.retain(|p| p != &path);
                            e.update_recents(cx);
                        }
                    }
                },
            )
            .w(px(38.))
            .flex_shrink_0();
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .h(px(if dense { 74. } else { 98. }))
            .pr(px(if dense { 4. } else { 12. }))
            .gap(px(3.))
            .border_b_1()
            .border_color(rgb(RULE))
            .when(active, |d| {
                d.border_1()
                    .bg(rgb(0x233348))
                    .border_color(rgb(0x466890))
                    .rounded(px(10.))
            })
            .hover(move |s| s.bg(rgb(if active { 0x293e57 } else { 0x222831 })))
            .child(open)
            .child(pin)
            .child(more)
    }

    fn start_actions(&self, dense: bool, cx: &mut Context<Self>) -> Div {
        let mut column = div().flex().flex_col().flex_shrink_0().child(
            heading("Начать работу", if dense { 20. } else { 23. })
                .h(px(38.))
                .flex()
                .items_center(),
        );
        for (id, icon, name, key, cmd) in [
            (
                "welcome-open",
                Icon::Open,
                "Открыть проект",
                Some("O"),
                Command::Browse,
            ),
            (
                "welcome-new",
                Icon::Plus,
                "Создать проект",
                Some("N"),
                Command::NewProject,
            ),
            (
                "welcome-clone",
                Icon::Branch,
                "Клонировать репозиторий",
                None,
                Command::CloneRepo,
            ),
        ] {
            let primary = key == Some("O");
            let ink = if primary { 0x11263d } else { 0xe0e6f0 };
            column = column.child(
                div()
                    .id(id)
                    .h(px(if dense { 44. } else { 52. }))
                    .mt(px(if primary && !dense { 24. } else { 11. }))
                    .flex()
                    .items_center()
                    .px(px(16.))
                    .gap(px(13.))
                    .rounded(px(9.))
                    .cursor_pointer()
                    .focusable()
                    .tab_index(0)
                    .focus(|s| s.border_color(rgb(0xc5e0ff)))
                    .border_1()
                    .border_color(rgb(if primary { 0x8abdff } else { 0x3a3f49 }))
                    .bg(rgb(if primary { 0x8abdff } else { 0x272b33 }))
                    .hover(move |s| s.bg(rgb(if primary { 0xa5cdff } else { 0x313946 })))
                    .child(sized_glyph(icon, if primary { ink } else { 0xb3c4dc }, 23.))
                    .child(
                        heading(name, if dense { 15. } else { 17. })
                            .text_color(rgb(ink))
                            .flex_1(),
                    )
                    .when_some(key, |d, k| {
                        d.child(
                            div()
                                .flex()
                                .gap_1()
                                .child(keycap("Ctrl", primary))
                                .child(keycap(k, primary)),
                        )
                    })
                    .on_click(cx.listener(move |e, _, w, cx| e.dispatch(cmd.clone(), w, cx))),
            );
        }
        let docs = self.welcome_docs();
        if !docs.is_empty() {
            column = column.child(
                heading("Полезные ссылки", if dense { 16. } else { 18. })
                    .mt(px(if dense { 22. } else { 42. }))
                    .mb_2(),
            );
        }
        for (i, (title, file, path)) in docs.into_iter().enumerate() {
            let icon = match file {
                "NODE-CATALOG.md" => Icon::Book,
                "README.md" => Icon::File,
                _ => Icon::Collection,
            };
            column = column.child(
                div()
                    .id(("welcome-doc", i))
                    .flex()
                    .items_center()
                    .gap(px(15.))
                    .h(px(if dense { 34. } else { 40. }))
                    .rounded(px(5.))
                    .px_1()
                    .cursor_pointer()
                    .focusable()
                    .tab_index(0)
                    .text_size(px(if dense { 14. } else { 16. }))
                    .text_color(rgb(0xccd3df))
                    .hover(|s| s.bg(rgb(0x252b34)).text_color(rgb(ACCENT)))
                    .focus(|s| s.bg(rgb(0x253749)))
                    .child(glyph(icon, 0x9aaac2))
                    .child(div().flex_1().child(title))
                    .child(glyph(Icon::External, SUB))
                    .tooltip(move |_, cx| cx.new(|_| Hint(file.into())).into())
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.report(open_in_os(e.services.documents, &path, cx));
                        cx.notify();
                    })),
            );
        }
        column
    }

    fn recent_column(&self, width: f32, dense: bool, cx: &mut Context<Self>) -> Div {
        let (rows, active) = self.start_rows(cx);
        let sort = self
            .select_option_mode(
                "welcome-sort",
                self.start.sort,
                [OPENED, ALPHABET, REVERSE]
                    .map(|s| (s.to_owned(), s))
                    .to_vec(),
                InputMode::IconButton(Icon::Sort, self.start.sort),
                cx,
                |e, order, w, cx| {
                    e.start.sort = order;
                    e.start.reset();
                    w.focus(&e.focus, cx);
                    cx.notify();
                },
            )
            .w(px(38.))
            .flex_shrink_0();
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .when(width < 420., |d| d.flex_col().items_start())
            .child(
                heading("Недавние проекты", if dense { 20. } else { 23. })
                    .when(width >= 420., |d| d.flex_1()),
            )
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .items_center()
                    .child(
                        div()
                            .w(px((width - 273.).clamp(146., 255.)))
                            .child(self.start.search.clone()),
                    )
                    .child(sort),
            );
        let mut list = div().flex().flex_col().size_full();
        if rows.is_empty() {
            let message = if self.settings.recent.is_empty() {
                "Здесь появятся открытые проекты"
            } else {
                "Проекты не найдены"
            };
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .size_full()
                    .child(sized_glyph(Icon::Folder, 0x7892b2, 40.))
                    .child(div().text_size(px(16.)).text_color(rgb(SUB)).child(message)),
            );
        }
        for (order, &i) in rows.iter().enumerate() {
            list = list.child(self.start_row(i, order == active, dense, width >= 552., cx));
        }
        let mut keys = div()
            .flex()
            .items_center()
            .gap_1()
            .text_size(px(14.))
            .text_color(rgb(SUB))
            .mt(px(if dense { 12. } else { 26. }))
            .child(keycap("↑", false))
            .child(keycap("↓", false))
            .child(
                div()
                    .ml_2()
                    .mr(px(if dense { 12. } else { 36. }))
                    .child(if width < 380. {
                        "Выбрать"
                    } else {
                        "Выбрать проект"
                    }),
            )
            .child(keycap("Enter", false))
            .child(div().ml_2().child("Открыть"));
        if rows.is_empty() {
            keys = keys.invisible();
        }
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .child(header)
            .child(
                ScrollArea::new("welcome-projects", list)
                    .axis(gpui::Axis::Vertical)
                    .track(&self.start.scroll)
                    .mt(px(if dense { 11. } else { 24. }))
                    .h(px(if dense { 222. } else { 294. }))
                    .flex_shrink_0(),
            )
            .child(keys)
    }

    pub(super) fn welcome(
        &self,
        size: gpui::Size<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let screen = f32::from(size.width);
        let height = f32::from(size.height) - 78.;
        let width = (screen - 64.).clamp(300., 1224.);
        let dense = width < 1080. || height < 770.;
        let stacked = width < 786.;
        let gap = if dense { 22. } else { 42. };
        let left = if dense { 305. } else { 350. };
        let body_height = if dense { 352. } else { 436. };
        let hero = if stacked {
            130.
        } else if dense {
            (height - body_height - 78.).clamp(126., 206.)
        } else {
            266.
        };
        let top = if stacked {
            16.
        } else {
            ((height - hero - body_height) / 2. - 32.).max(8.)
        };
        let scale = ((width - 364.) / 650.).min(hero / 266.).clamp(0., 1.);
        let header = div()
            .relative()
            .w_full()
            .h(px(hero))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_center()
            .border_b_1()
            .border_color(rgb(RULE))
            .child(
                heading(
                    "Rust Blueprint",
                    if stacked {
                        35.
                    } else if dense {
                        42.
                    } else {
                        52.
                    },
                )
                .font_weight(FontWeight::BOLD),
            )
            .child(
                div()
                    .mt(px(if dense { 7. } else { 13. }))
                    .text_color(rgb(0xaebbcc))
                    .text_size(px(if stacked {
                        16.
                    } else if dense {
                        18.
                    } else {
                        21.
                    }))
                    .child("Визуальная среда разработки на Rust"),
            )
            .when(scale > 0.3, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px((hero - 270. * scale) / 2.))
                        .right(px(-72. * scale))
                        .child(art::mark(scale)),
                )
            });
        let projects = self.recent_column(
            if stacked {
                width
            } else {
                width - left - 2. * gap - 1.
            },
            dense,
            cx,
        );
        let panels = div()
            .flex()
            .items_start()
            .flex_shrink_0()
            .gap(px(gap))
            .mt(px(if dense { 20. } else { 36. }))
            .when(stacked, |d| d.flex_col())
            .child(
                self.start_actions(dense, cx)
                    .when(stacked, |d| d.w_full())
                    .when(!stacked, |d| d.w(px(left))),
            )
            .when(!stacked, |d| {
                d.child(div().h(px(body_height)).w(px(1.)).bg(rgb(RULE)))
            })
            .child(
                projects
                    .when(stacked, |d| d.w_full())
                    .when(!stacked, |d| d.flex_1()),
            );
        ScrollArea::new(
            "welcome-scroll",
            div()
                .size_full()
                .flex()
                .justify_center()
                .items_start()
                .bg(rgb(BG))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .w(px(width))
                        .pt(px(top))
                        .pb_4()
                        .child(header)
                        .child(panels),
                ),
        )
        .axis(gpui::Axis::Vertical)
        .flex_1()
        .min_h_0()
        .into_any_element()
    }
}
fn heading(text: impl Into<gpui::SharedString>, size: f32) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(TEXT))
        .text_size(px(size))
        .line_height(px(size * 1.35))
        .child(text.into())
}
fn keycap(s: &'static str, primary: bool) -> Div {
    let (ink, base, line) = if primary {
        (0x223d61, 0x9dc9ff, 0x6ea3e2)
    } else {
        (0xbecade, 0x2c313b, 0x484e5a)
    };
    div()
        .flex()
        .items_center()
        .justify_center()
        .px(px(7.))
        .min_w(px(25.))
        .h(px(24.))
        .rounded(px(5.))
        .bg(rgb(base))
        .border_1()
        .border_color(rgb(line))
        .text_color(rgb(ink))
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_history_survives_trimming_and_filters_by_path() -> Result<()> {
        let mut settings = Settings::default();
        let pin = PathBuf::from("dev/Старый/Cargo.toml");
        settings.record_open(pin.clone());
        settings.pinned_projects.insert(pin.clone());
        for i in 0..14 {
            settings.record_open(format!("test/p{i}/Cargo.toml").into());
        }
        let settings: Settings = serde_json::from_slice(&serde_json::to_vec(&settings)?)?;
        assert_eq!(settings.recent.len(), 13);
        assert_eq!(settings.opened_at.len(), 13);
        assert_eq!(settings.visible_projects("DEV/стар", OPENED), [12]);
        assert_eq!(settings.visible_projects("p13", OPENED), [0]);
        for order in [OPENED, ALPHABET, REVERSE] {
            assert_eq!(
                settings.recent[settings.visible_projects("", order)[0]],
                pin
            );
        }
        assert_eq!(settings.visible_projects("p1", ALPHABET), [3, 2, 1, 0]);
        assert_eq!(settings.visible_projects("p1", REVERSE), [0, 1, 2, 3]);
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "native GPUI renderer and Cargo"]
    fn welcome_native_projects_and_blank() -> Result<()> {
        use super::super::graphite_tests::{TestSettings, click_after_draw, key};
        use anyhow::ensure;
        use gpui::{AnyWindowHandle, point};
        let tmp = tempfile::tempdir()?;
        let a = project::create_cargo_project(tmp.path(), "zeta", project::ProjectKind::Blank)?;
        let b = project::create_cargo_project(tmp.path(), "alpha", project::ProjectKind::Blank)?;
        let width = std::env::var("RB_WELCOME_WIDTH")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1440.);
        run_window_test(
            move |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                picker::init(cx);
                cx.open_window(
                    WindowOptions {
                        show: true,
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(width), px(if width < 1100. { 650. } else { 950. })),
                        ))),
                        ..Default::default()
                    },
                    move |w, cx| {
                        cx.new(|cx| {
                            let mut services = blueprint_infrastructure::services();
                            services.settings = Box::leak(Box::<TestSettings>::default());
                            services.load_plugins = Default::default;
                            let mut e = Editor::with_services(w, cx, services);
                            e.settings.recent = vec![a, b.clone()];
                            e
                        })
                    },
                )
            },
            move |cx, handle| {
                let window = AnyWindowHandle::from(handle);
                let draw = |cx: &mut App| window.update(cx, |_, w, cx| w.draw(cx).clear(cx));
                let click = |cx: &mut App, x, y| -> Result<()> {
                    draw(cx)?;
                    click_after_draw(cx, window, x, y)?;
                    draw(cx)?;
                    Ok(())
                };
                draw(cx)?;
                draw(cx)?;
                let size = window.update(cx, |_, w, _| w.viewport_size())?;
                let width = f32::from(size.width);
                let height = f32::from(size.height) - 78.;
                let content = (width - 64.).min(1224.);
                let dense = content < 1080. || height < 770.;
                let left = (width - content) / 2.;
                let right = width - left;
                let h = if dense { 352. } else { 436. };
                let hero = if dense {
                    (height - h - 78.).clamp(126., 206.)
                } else {
                    266.
                };
                let y = 44.
                    + ((height - hero - h) / 2. - 32.).max(8.)
                    + hero
                    + if dense { 20. } else { 36. };
                let row = y + if dense { 86. } else { 111. };
                click(cx, left + 111., row + if dense { 40. } else { 42. })?;
                ensure!(handle.read(cx)?.new_project.is_some(), "New Project screen");
                key(cx, window, "escape")?;
                ensure!(handle.read(cx)?.new_project.is_none(), "returned to Welcome");
                click(cx, right - 19., y + 18.)?;
                ensure!(handle.read(cx)?.panel.picker.is_some(), "sort picker");
                key(cx, window, "down")?;
                key(cx, window, "enter")?;
                ensure!(handle.read(cx)?.start.sort == ALPHABET, "sorted");
                click(cx, right - 70., row)?;
                ensure!(
                    handle
                        .read(cx)?
                        .settings
                        .pinned_projects
                        .iter()
                        .any(|p| project_name(p) == "alpha"),
                    "pinned sorted row"
                );
                key(cx, window, "down")?;
                ensure!(
                    handle
                        .read(cx)?
                        .start
                        .selected
                        .as_ref()
                        .is_some_and(|p| project_name(p) == "zeta"),
                    "arrow selection"
                );
                key(cx, window, "ctrl-f")?;
                handle.update(cx, |ed, w, cx| -> Result<()> {
                    ensure!(
                        ed.start.search.read(cx).focus_handle(cx).is_focused(w),
                        "search"
                    );
                    ed.start.search.update(cx, |f, cx| f.set_value("ALP", cx));
                    ensure!(ed.start_rows(cx).0 == [1], "filtered");
                    Ok(())
                })??;
                key(cx, window, "enter")?;
                draw(cx)?;
                let ed = handle.read(cx)?;
                ensure!(!ed.welcome_active(), "did not open project: {}", ed.status);
                ensure!(
                    ed.session
                        .project
                        .as_ref()
                        .is_some_and(|p| p.workspace_root.ends_with("alpha")),
                    "opened filtered project"
                );
                ensure!(ed.session.graph().nodes.len() == 1, "blank graph");
                Ok(())
            },
        )
    }
}
