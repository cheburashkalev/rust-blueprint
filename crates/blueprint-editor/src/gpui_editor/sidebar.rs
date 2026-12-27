use super::{
    Editor,
    graphite::{self, Icon},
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
    pub confirm_delete_type: bool,
    pub outline_context: Option<super::outline::ContextTarget>,
    pub show_empty: bool,
    pub file_filter: Filter,
    pub symbol_filter: Filter,
    pub event_graph: bool,
    pub event_entries: Vec<super::event_graph::Entry>,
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
                        .graphite_search()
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

    pub fn scan(
        &mut self,
        store: &dyn blueprint_application::ports::DocumentStore,
        root: &Path,
        dir: &Path,
        visited: &mut BTreeSet<PathBuf>,
    ) {
        use blueprint_application::ports::EntryKind;
        if !dir.starts_with(root) || !visited.insert(dir.to_owned()) {
            return;
        }
        self.insert(root, dir, true);
        let Ok(entries) = store.directory_entries(dir) else { return };
        for name in entries {
            if name.to_string_lossy().starts_with('.') || name == "target" {
                continue;
            }
            let path = dir.join(name);
            match store.entry_kind_no_follow(&path) {
                Ok(EntryKind::Directory) => self.scan(store, root, &path, visited),
                Ok(EntryKind::File) if path.extension().is_some_and(|ext| ext == "rs") => {
                    self.insert(root, &path, false);
                }
                _ => {}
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

pub(super) fn item(
    id: impl Into<gpui::ElementId>,
    mark: &'static str,
    name: String,
    depth: usize,
    active: bool,
    tint: u32,
) -> Stateful<Div> {
    let icon = match mark {
        "ƒ" => Some(Icon::Function),
        "▦" => Some(Icon::Collection),
        _ => None,
    };
    row(id, depth, active)
        .pl(px(8. + 14. * depth.min(12) as f32))
        .child(
            div().w(px(18.)).flex_shrink_0().flex().items_center().justify_center()
                .when_some(icon, |slot, icon| {
                    slot.child(graphite::glyph(icon, match mark {
                        "ƒ" if active => graphite::ACCENT,
                        "ƒ" => graphite::MUTED,
                        _ => tint,
                    }))
                })
                .when(icon.is_none(), |slot| {
                    slot.font_family("Consolas")
                        .text_size(px(12.))
                        .text_color(rgb(tint))
                        .child(mark)
                }),
        )
        .child(div().min_w_0().flex_1().truncate().child(name.clone()))
        .tooltip(move |_, cx| cx.new(|_| super::canvas::Hint(name.clone())).into())
}

pub(super) fn explorer_item(
    id: impl Into<gpui::ElementId>,
    name: String,
    depth: usize,
    folder: bool,
    expanded: bool,
    active: bool,
) -> Stateful<Div> {
    row(id, depth, active)
        .pl(px(4. + 15. * depth.min(12) as f32))
        .child(
            div().w(px(18.)).flex_shrink_0().when(folder, |slot| {
                slot.child(graphite::glyph(
                    if expanded { Icon::Down } else { Icon::Right },
                    graphite::QUIET,
                ))
            }),
        )
        .child(graphite::glyph(
            if folder { Icon::Folder } else { Icon::File },
            if active { graphite::ACCENT } else { graphite::QUIET },
        ))
        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
        .tooltip(move |_, cx| cx.new(|_| super::canvas::Hint(name.clone())).into())
}

fn row(id: impl Into<gpui::ElementId>, depth: usize, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .focusable()
        .tab_index(0)
        .focus(|s| s.bg(rgb(graphite::ACCENT_BG)))
        .relative()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .h(px(28.))
        .px_2()
        .gap(px(7.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(14.))
        .text_color(rgb(if active { graphite::TEXT } else { graphite::BODY }))
        .when(active, |s| s.bg(rgb(graphite::ACCENT_BG)).font_weight(gpui::FontWeight::SEMIBOLD))
        .hover(|s| s.bg(rgb(if active { graphite::ACCENT_BG } else { graphite::HOVER })))
        .when(active, |s| {
            s.child(
                div().absolute().left_0().top(px(3.)).bottom(px(3.)).w(px(2.))
                    .rounded(px(1.)).bg(rgb(graphite::ACCENT)),
            )
        })
        .when(depth > 0, |s| {
            s.child(div().absolute().left(px(8.)).top_0().bottom_0().w(px(1.))
                .bg(rgb(graphite::SUBTLE)))
        })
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
        tree.scan(blueprint_infrastructure::services().documents, root, &src, &mut BTreeSet::new());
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
        use super::super::{CargoProject, Settings};
        use gpui::{AnyWindowHandle, Focusable, Keystroke, WindowOptions};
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
        super::super::run_window_test(
            move |cx| {
                super::super::input::init(cx);
                super::super::shortcuts::bind(cx);
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| {
                        cx.new(|cx| {
                            let mut e = Editor::new(w, cx);
                            e.settings = Settings::default();
                            e.session.project = Some(project);
                            e
                        })
                    },
                )
            },
            move |cx, handle| {
                let window = AnyWindowHandle::from(handle);
                handle.update(cx, |e, w, cx| -> Result<()> {
                    e.open_source(&main, None)?;
                    e.quick_symbol(super::super::outline::AddSymbol::Function, None, w, cx)?;
                    Ok(())
                })??;
                window.update(cx, |_, w, cx| -> Result<()> {
                    w.draw(cx).clear(cx);
                    for key in ["p", "i", "n", "g", "enter"] {
                        w.dispatch_keystroke(Keystroke::parse(key)?, cx);
                    }
                    Ok(())
                })??;
                handle.update(cx, |e, _, _| -> Result<()> {
                    let doc = e.session.document.as_ref().context("new function document")?;
                    assert_eq!(doc.functions.items[e.session.function].name, "ping");
                    assert!(std::fs::read_to_string(&main)?.contains("fn ping"));
                    e.open_source(&other, None)?;
                    let doc = e.session.document.as_ref().context("health document")?;
                    assert_eq!(doc.functions.items[e.session.function].name, "health");
                    let health = e.session.graph().clone();
                    e.open_source(&main, Some(0))?;
                    assert_ne!(&health, e.session.graph());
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
                    w.draw(cx).clear(cx);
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
                    w.focus(&search_focus, cx);
                    w.dispatch_keystroke(Keystroke::parse("ctrl-c")?, cx);
                    Ok(())
                })??;
                assert!(!handle.read(cx)?.status.starts_with("Select nodes other"));
                window.update(cx, |_, w, cx| -> Result<()> {
                    w.focus(&editor_focus, cx);
                    w.dispatch_keystroke(Keystroke::parse("ctrl-c")?, cx);
                    Ok(())
                })??;
                assert!(handle.read(cx)?.status.starts_with("Select nodes other"));
                // Measure the real outline after paint. GPUI forbids layout_as_root
                // outside a layout or paint pass.
                use super::super::outline::OutlineMenu;
                let scroll = handle.read(cx)?.sidebar.outline_scroll.clone();
                let baseline = scroll
                    .bounds_for_item(0)
                    .context("missing outline content")?;
                for menu in [OutlineMenu::Add, OutlineMenu::Types, OutlineMenu::View] {
                    handle.update(cx, |e, _, cx| {
                        e.sidebar.outline_menu = Some(menu);
                        cx.notify();
                    })?;
                    window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                    assert_eq!(
                        scroll.bounds_for_item(0),
                        Some(baseline),
                        "Opening a menu displaced the symbol list"
                    );
                }
                Ok(())
            },
        )
    }
}
