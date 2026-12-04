use super::{
    Editor,
    input::{Change, TextInput},
};
use gpui::{Context, Div, Entity, Stateful, Subscription, div, prelude::*, px, rgb};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Sidebar {
    pub outline_focus: Option<gpui::FocusHandle>,
    pub outline_scroll: gpui::ScrollHandle,
    pub files: FileTree,
    pub closed_folders: BTreeSet<PathBuf>,
    pub selected_folder: Option<PathBuf>,
    pub closed_sections: BTreeSet<&'static str>,
    pub outline_menu: Option<super::outline::OutlineMenu>,
    pub hide_empty: bool,
    pub file_filter: Filter,
    pub symbol_filter: Filter,
}

#[derive(Default)]
pub(super) struct Filter(Option<(Entity<TextInput>, Subscription)>);
impl Filter {
    pub fn field(&mut self, hint: &'static str, cx: &mut Context<Editor>) -> Entity<TextInput> {
        self.0
            .get_or_insert_with(|| {
                let field = cx.new(|cx| {
                    TextInput::new("", cx)
                        .with_placeholder(hint)
                        .compact_search()
                });
                let sub = cx.subscribe(&field, |_, _, _: &Change, cx| cx.notify());
                (field, sub)
            })
            .0
            .clone()
    }
}

#[derive(Default)]
pub(super) struct FileTree {
    folders: BTreeMap<PathBuf, FileTree>,
    files: BTreeSet<PathBuf>,
}
impl FileTree {
    pub fn insert(&mut self, root: &Path, path: &Path, folder: bool) {
        let Ok(relative) = path.strip_prefix(root) else {
            return;
        };
        let mut parts = relative.components().peekable();
        let mut at = root.to_owned();
        let mut branch = self;
        while let Some(part) = parts.next() {
            at.push(part);
            if parts.peek().is_none() && !folder {
                branch.files.insert(at);
                return;
            }
            branch = branch.folders.entry(at.clone()).or_default();
        }
    }

    pub fn scan(&mut self, root: &Path, dir: &Path, visited: &mut BTreeSet<PathBuf>) {
        if !dir.starts_with(root) || !visited.insert(dir.to_owned()) {
            return;
        }
        self.insert(root, dir, true);
        let Ok(entries) = dir.read_dir() else { return };
        for entry in entries.flatten() {
            let Ok(ty) = entry.file_type() else { continue };
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') || name == "target" || ty.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ty.is_dir() {
                self.scan(root, &path, visited);
            } else if ty.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                self.insert(root, &path, false);
            }
        }
    }

    pub fn rows<'a>(
        &'a self,
        depth: usize,
        closed: &BTreeSet<PathBuf>,
        filter: &str,
        rows: &mut Vec<(&'a Path, usize, bool)>,
    ) {
        for (folder, child) in &self.folders {
            let index = rows.len();
            rows.push((folder, depth, true));
            let matches = !filter.is_empty() && filename(folder).to_lowercase().contains(filter);
            if !filter.is_empty() || !closed.contains(folder) {
                child.rows(depth + 1, closed, if matches { "" } else { filter }, rows);
            }
            if !filter.is_empty() && !matches && rows.len() == index + 1 {
                rows.pop();
            }
        }
        rows.extend(
            self.files
                .iter()
                .filter(|p| filter.is_empty() || filename(p).to_lowercase().contains(filter))
                .map(|p| (p.as_path(), depth, false)),
        );
    }
}

pub(super) fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context as _, Result};

    #[test]
    fn file_search_reveals_unconnected_modules_under_collapsed_folders() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let src = root.join("src");
        std::fs::create_dir_all(src.join("handlers"))?;
        std::fs::create_dir_all(src.join(".rust-blueprint"))?;
        for name in [
            "main.rs",
            "handlers/health.rs",
            ".rust-blueprint/internal.rs",
        ] {
            std::fs::write(src.join(name), "")?;
        }
        let mut tree = FileTree::default();
        tree.scan(root, &src, &mut BTreeSet::new());
        let closed = BTreeSet::from([src.clone()]);
        let mut rows = Vec::new();
        tree.rows(0, &closed, "health", &mut rows);
        assert_eq!(
            rows.iter()
                .map(|(p, d, _)| (filename(p), *d))
                .collect::<Vec<_>>(),
            [
                ("src".into(), 0),
                ("handlers".into(), 1),
                ("health.rs".into(), 2)
            ]
        );
        rows.clear();
        tree.rows(0, &closed, "", &mut rows);
        assert_eq!(rows.len(), 1);
        rows.clear();
        tree.rows(0, &closed, "internal", &mut rows);
        assert!(rows.is_empty());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn sidebar_creates_a_function_and_switches_between_file_graphs() -> Result<()> {
        use super::super::{CargoProject, ConfirmForm, Settings};
        use gpui::{
            AnyWindowHandle, App, Application, Focusable, KeyBinding, Keystroke, WindowOptions,
        };
        use std::{cell::Cell, rc::Rc};
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("src");
        std::fs::create_dir(&dir)?;
        let manifest = temp.path().join("Cargo.toml");
        std::fs::write(
            &manifest,
            "[package]\nname='sidebar_smoke'\nversion='0.1.0'\nedition='2024'\n[package.metadata.rust-blueprint]\nformat=1\n",
        )?;
        let main = dir.join("main.rs");
        let other = dir.join("health.rs");
        std::fs::write(&main, "mod health; fn main() {}")?;
        std::fs::write(&other, "pub fn health() -> bool { true }")?;
        let project = CargoProject::open_blueprint(&manifest)?;
        let result = Rc::new(Cell::new(None));
        let done = result.clone();
        Application::new().run(move |cx: &mut App| {
            let check = (|| -> Result<()> {
                cx.bind_keys([KeyBinding::new("enter", ConfirmForm, Some("ProjectForm"))]);
                super::super::input::init(cx);
                super::super::clipboard::bind_keys(cx);
                let handle = cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| {
                        cx.new(|cx| {
                            let mut e = Editor::new(w, cx);
                            e.settings = Settings::default();
                            e.project = Some(project);
                            e
                        })
                    },
                )?;
                let window = AnyWindowHandle::from(handle);
                handle.update(cx, |e, w, cx| -> Result<()> {
                    e.open_source(&main, None)?;
                    e.quick_symbol(super::super::outline::AddSymbol::Function, None, w, cx)?;
                    Ok(())
                })??;
                window.update(cx, |_, w, cx| -> Result<()> {
                    w.draw(cx).clear();
                    for key in ["p", "i", "n", "g", "enter"] {
                        w.dispatch_keystroke(Keystroke::parse(key)?, cx);
                    }
                    Ok(())
                })??;
                handle.update(cx, |e, _, _| -> Result<()> {
                    let doc = e.document.as_ref().context("new function document")?;
                    assert_eq!(doc.functions.items[e.function].name, "ping");
                    assert!(std::fs::read_to_string(&main)?.contains("fn ping"));
                    e.open_source(&other, None)?;
                    let doc = e.document.as_ref().context("health document")?;
                    assert_eq!(doc.functions.items[e.function].name, "health");
                    let health = e.graph.clone();
                    e.open_source(&main, Some(0))?;
                    assert_ne!(health, e.graph);
                    Ok(())
                })??;
                let (editor_focus, search_focus) = handle.update(cx, |e, _, cx| {
                    e.selected = None;
                    e.canvas_state.selection.clear();
                    let search = e.sidebar.symbol_filter.field("Search", cx);
                    (e.focus.clone(), search.read(cx).focus_handle(cx))
                })?;
                window.update(cx, |_, w, cx| -> Result<()> {
                    use super::super::{CopyNodes, PasteNodes, input};
                    w.draw(cx).clear();
                    assert!(
                        !w.bindings_for_action_in(&CopyNodes, &editor_focus)
                            .is_empty()
                    );
                    assert!(
                        !w.bindings_for_action_in(&PasteNodes, &editor_focus)
                            .is_empty()
                    );
                    assert!(
                        !w.bindings_for_action_in(&input::Copy, &search_focus)
                            .is_empty()
                    );
                    assert!(
                        !w.bindings_for_action_in(&input::Paste, &search_focus)
                            .is_empty()
                    );
                    w.focus(&search_focus);
                    w.dispatch_keystroke(Keystroke::parse("ctrl-c")?, cx);
                    Ok(())
                })??;
                assert!(!handle.read(cx)?.status.starts_with("Select nodes other"));
                window.update(cx, |_, w, cx| -> Result<()> {
                    w.focus(&editor_focus);
                    w.dispatch_keystroke(Keystroke::parse("ctrl-c")?, cx);
                    Ok(())
                })??;
                assert!(handle.read(cx)?.status.starts_with("Select nodes other"));
                handle.update(cx, |e, w, cx| {
                    use super::super::outline::OutlineMenu;
                    let space = gpui::size(
                        gpui::AvailableSpace::Definite(px(248.)),
                        gpui::AvailableSpace::MaxContent,
                    );
                    let baseline = e
                        .outline(cx)
                        .into_any_element()
                        .layout_as_root(space, w, cx);
                    for menu in [OutlineMenu::Add, OutlineMenu::Types, OutlineMenu::View] {
                        e.sidebar.outline_menu = Some(menu);
                        let opened = e
                            .outline(cx)
                            .into_any_element()
                            .layout_as_root(space, w, cx);
                        assert_eq!(baseline, opened, "Opening a menu displaced the symbol list");
                    }
                    e.sidebar.outline_menu = None;
                })?;
                Ok(())
            })();
            done.set(Some(check));
            cx.quit();
        });
        result.take().context("GPUI test did not finish")?
    }
}

pub(super) fn item(
    id: impl Into<gpui::ElementId>,
    mark: &'static str,
    name: String,
    depth: usize,
    active: bool,
    tint: u32,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .min_w_0()
        .h(px(24.))
        .pl(px(8. + 13. * depth as f32))
        .pr_1()
        .gap_1()
        .cursor_pointer()
        .bg(rgb(if active { 0x294b62 } else { 0x1b2026 }))
        .hover(|s| s.bg(rgb(if active { 0x34566d } else { 0x29313a })))
        .child(
            div()
                .w(px(22.))
                .flex_shrink_0()
                .font_family("Consolas")
                .text_size(px(11.))
                .text_color(rgb(tint))
                .child(mark),
        )
        .child(div().truncate().child(name))
}
