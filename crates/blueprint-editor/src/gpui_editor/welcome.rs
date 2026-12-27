use crate::gpui_editor::graphite as theme;
use super::shell::Command;
use blueprint_application::ports::{DocumentStore, Services};
use super::*;
use anyhow::{Result, ensure};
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
    pub(super) fn welcome(&self, cx: &mut Context<Editor>) -> AnyElement {
        let heading = |text: &'static str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(theme::QUIET))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(text)
        };
        let mut recent = div()
            .flex()
            .flex_col()
            .gap_1()
            .mt_2()
            .child(heading("ПОСЛЕДНИЕ ПРОЕКТЫ"));
        if self.settings.recent.is_empty() {
            recent = recent.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::MUTED))
                    .child("Проекты ещё не открывались."),
            );
        }
        for (i, path) in self.settings.recent.iter().cloned().enumerate() {
            let name = path
                .parent()
                .and_then(Path::file_name)
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let date = opened_date(self.services.settings.modified_time(&path));
            let dir = path
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            recent = recent.child(
                div()
                    .id(("welcome-recent", i))
                    .px_2()
                    .py_2()
                    .rounded(gpui::px(theme::PANEL_RADIUS))
                    .cursor_pointer()
                    .bg(rgb(theme::SUBTLE))
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().overflow_hidden().child(name))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(theme::QUIET))
                                    .child(date),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(theme::MUTED))
                            .child(dir),
                    )
                    .on_click(cx.listener(move |e, _, w, cx| {
                        e.dispatch(Command::Open(path.clone()), w, cx);
                    })),
            );
        }
        let mut actions = div().flex().flex_col().gap_2().w(px(260.)).flex_shrink_0();
        actions = actions
            .child(big_action(
                cx,
                "welcome-open",
                "Открыть проект…",
                Command::Browse,
            ))
            .child(big_action(
                cx,
                "welcome-new",
                "Создать проект",
                Command::Form(Form::Project(crate::project::ProjectKind::HttpApi)),
            ))
            .child(big_action(
                cx,
                "welcome-clone",
                "Клонировать репозиторий",
                Command::CloneRepo,
            ));
        let mut links = div()
            .flex()
            .flex_col()
            .gap_1()
            .mt_4()
            .child(heading("ПОЛЕЗНЫЕ ССЫЛКИ"));
        for (i, (title, file, path)) in self.welcome_docs().into_iter().enumerate() {
            links = links.child(
                div()
                    .id(("welcome-doc", i))
                    .px_2()
                    .py_1()
                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                    .cursor_pointer()
                    .text_color(rgb(theme::ACCENT))
                    .hover(|s| s.text_color(rgb(theme::ACCENT_TEXT)).bg(rgb(theme::SUBTLE)))
                    .child(format!("{title} · {file}"))
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.report(open_in_os(e.services.documents, &path, cx));
                        cx.notify();
                    })),
            );
        }
        super::scroll::ScrollArea::new("welcome-scroll", div().size_full().flex().justify_center().items_start().pt(px(56.)).px_6()
            .bg(rgb(theme::BG))
            .child(div().w(px(860.)).max_w_full().flex().flex_col().gap_4()
                .child(div().flex().flex_col().gap_1()
                    .child(div().text_size(px(30.)).font_weight(gpui::FontWeight::BOLD).child("Rust Blueprint"))
                    .child(div().text_size(px(14.)).text_color(rgb(theme::QUIET))
                        .child("Визуальная среда: собери функцию из нод — получи готовый Rust-проект.")))
                .child(div().flex().flex_row().gap_6().items_start()
                    .child(div().flex().flex_col().flex_1().min_w_0().child(recent))
                    .child(div().flex().flex_col().child(actions).child(links)))
                .child(div().text_size(px(11.)).text_color(rgb(theme::MUTED))
                    .child("Ctrl+O — открыть · Ctrl+N — новый проект · Enter в поле — подтвердить")))
            ).flex_1().min_h_0().into_any_element()
    }
}

fn big_action(
    cx: &mut Context<Editor>,
    id: impl Into<gpui::ElementId>,
    name: &'static str,
    cmd: Command,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_3()
        .py_2()
        .rounded(gpui::px(theme::PANEL_RADIUS))
        .cursor_pointer()
        .text_size(px(14.))
        .text_color(rgb(theme::ACCENT_TEXT))
        .bg(rgb(theme::ACCENT_BG))
        .hover(|s| s.bg(rgb(theme::ACCENT_HOVER)).text_color(rgb(theme::TEXT)))
        .child(name)
        .on_click(cx.listener(move |e, _, w, cx| e.dispatch(cmd.clone(), w, cx)))
}
