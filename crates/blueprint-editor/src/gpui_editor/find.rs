//! Search the live canvas first. Other Rust documents are parsed off the UI thread.
use crate::gpui_editor::graphite as theme;
use super::{
    input::{Change, TextInput},
    scroll::ScrollArea,
    *,
};
use anyhow::ensure;
use gpui::{
    AnyElement, KeyDownEvent, ScrollStrategy, Subscription, UniformListScrollHandle, div, rgb,
    uniform_list,
};
use std::{
    collections::BTreeSet,
    sync::mpsc::{Receiver, TryRecvError},
};

#[path = "find_index.rs"]
mod index;
use index::{Batch, Filter, Hit, Location, Target};

#[derive(Default)]
pub(super) struct State {
    version: u64,
    last: String,
    session: Option<Session>,
}

struct Session {
    field: Entity<TextInput>,
    _changes: Subscription,
    project: bool,
    filter: Filter,
    hits: Vec<Hit>,
    rows: Vec<usize>,
    active: usize,
    scroll: UniformListScrollHandle,
    receiver: Option<Receiver<Batch>>,
    total: usize,
    done: usize,
    errors: Vec<String>,
}

impl Session {
    fn update(&mut self, query: &str, reset: bool) {
        let keep = (!reset)
            .then(|| self.rows.get(self.active).copied())
            .flatten();
        self.rows = index::matches(&self.hits, self.filter, query);
        self.active = keep
            .and_then(|id| self.rows.iter().position(|&i| i == id))
            .unwrap_or(0);
        if reset {
            self.scroll = UniformListScrollHandle::new();
        }
    }
    fn progress(&self, version: u64) -> String {
        let mut title = format!("{} results  ·  v{version}", self.rows.len());
        if self.project {
            title.push_str(&format!("  ·  {}/{} files", self.done, self.total));
            if self.receiver.is_some() {
                title.push_str("  ·  Indexing · partial");
            }
            if !self.errors.is_empty() {
                title.push_str(&format!("  ·  Partial · {} issues", self.errors.len()));
            }
        }
        title
    }
}

impl State {
    pub(super) fn visible(&self) -> bool {
        self.session.is_some()
    }
    pub(super) fn busy(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.receiver.is_some())
    }
    pub(super) fn close(&mut self) {
        self.session = None;
    }
    pub(super) fn poll(&mut self) -> bool {
        let Some(s) = &mut self.session else {
            return false;
        };
        let Some(rx) = &s.receiver else { return false };
        let mut changed = false;
        for _ in 0..12 {
            match rx.try_recv() {
                Ok(batch) if batch.version == self.version => {
                    s.done += 1;
                    s.hits.extend(batch.hits);
                    s.errors.extend(batch.errors);
                    changed = true;
                }
                Ok(_) => continue,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if s.done < s.total {
                        s.errors.push("Index interrupted. Refresh to retry.".into());
                    }
                    s.receiver = None;
                    changed = true;
                    break;
                }
            }
        }
        if changed {
            s.update(&self.last, false);
        }
        changed
    }
}

impl Editor {
    pub(super) fn open_find(&mut self, project: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.welcome_active() {
            if self.form.is_none() && !self.view_menu && !self.recent_open && self.panel.picker.is_none() {
                self.start.search.update(cx, |field, cx| field.focus_and_select_all(w, cx));
            }
            return;
        }
        self.finish_literal(cx);
        self.form = None;
        self.panel.menu = None;
        self.view_menu = false;
        self.recent_open = false;
        self.canvas_state.context = None;
        self.clear_wire();
        let filter = self.find.session.as_ref().map_or(Filter::All, |s| s.filter);
        self.find.close();
        self.find.version += 1;
        let version = self.find.version;
        let root = self.session
            .project
            .as_ref()
            .map(|p| {
                self.services.documents
                    .canonicalize(&p.workspace_root)
                    .unwrap_or_else(|_| p.workspace_root.clone())
            })
            .or_else(|| {
                self.session.document
                    .as_ref()
                    .and_then(|d| d.identity.parent().map(Path::to_owned))
            });
        let doc = self.session.document.as_ref();
        let stamp = doc.map_or(0, Document::search_stamp);
        let active = doc.map(|d| (d.identity.clone(), self.session.function, stamp));
        let name = doc
            .and_then(|d| d.functions.items.get(self.session.function))
            .map(|f| f.name.clone())
            .unwrap_or_default();
        let loc = Location::new(
            doc.map(|d| d.identity.as_path()),
            root.as_deref(),
            doc.map(|_| self.session.function),
            name,
            stamp,
        );
        let hits = if self.session.has_canvas() || !loc.name.is_empty() {
            let inferred = self.graph_pin_types();
            let views = super::pin_display::PinViews::new(self, &inferred);
            index::graph_hits_with(self.session.graph(), loc, |pin, output| {
                views.get(pin, output)
                    .map(|view| (view.compact(), view.data_type().map(str::to_owned)))
            })
        } else {
            Vec::new()
        };
        let mut paths = BTreeSet::new();
        if project {
            let mut rows = Vec::new();
            self.sidebar.files.rows(0, &BTreeSet::new(), "", &mut rows);
            paths.extend(
                rows.into_iter()
                    .filter(|(_, _, folder)| !*folder)
                    .map(|(p, _, _)| p.to_owned()),
            );
            paths.extend(
                self.session.files
                    .iter()
                    .chain(&self.session.tabs)
                    .filter(|p| p.extension().is_some_and(|s| s == "rs"))
                    .cloned(),
            );
            if let Some(d) = doc {
                paths.insert(d.identity.clone());
            }
        }
        let total = paths.len();
        let receiver =
            (total > 0).then(|| index::build(self.services.documents, paths.into_iter().collect(), root, active, version));
        let field = cx.new(|cx| {
            TextInput::new(self.find.last.clone(), cx)
                .with_placeholder("Find names, calls, pins or notes…")
        });
        let changes = cx.subscribe(&field, |e, input, _: &Change, cx| {
            let Some(s) = &mut e.find.session else { return };
            e.find.last = input.read(cx).value().to_owned();
            s.update(&e.find.last, true);
            cx.notify();
        });
        field.update(cx, |f, cx| f.focus_and_select_all(w, cx));
        let mut session = Session {
            field,
            _changes: changes,
            project,
            filter,
            hits,
            rows: Vec::new(),
            active: 0,
            scroll: UniformListScrollHandle::new(),
            receiver,
            total,
            done: 0,
            errors: Vec::new(),
        };
        session.update(&self.find.last, true);
        self.find.session = Some(session);
        if self.find.busy() {
            self.watch_jobs(cx);
        }
        cx.notify();
    }

    fn jump_find(&mut self, hit: &Hit, cx: &mut Context<Self>) -> Result<()> {
        let loc = &hit.location;
        if let Some(path) = &loc.path {
            let here = self.session.document.as_ref().is_some_and(|d| d.identity == *path);
            let change = !here || loc.function.is_some_and(|f| f != self.session.function);
            if change {
                let current = Document::for_search_with(self.services.documents, path)?;
                ensure!(
                    current.search_stamp() == loc.stamp,
                    "File changed. Refresh search before opening this result."
                );
                if self.session.project.is_some() {
                    self.open_source(path, loc.function)?;
                } else {
                    ensure!(here && self.leave_document(), "Navigation cancelled");
                    self.install_document(Document::open_with(self.services.documents, path)?, loc.function)?;
                }
            }
            let doc = self.session.document.as_ref().context("Document closed")?;
            ensure!(
                doc.identity == *path
                    && loc.function.is_none_or(|i| i == self.session.function
                        && doc
                            .functions
                            .items
                            .get(i)
                            .is_some_and(|f| f.name == loc.name)),
                "Navigation cancelled or result changed"
            );
        }
        match &hit.target {
            Target::Type(name) => {
                self.select_outline_type(name, cx)?;
                self.reveal_pane(dock::Pane::Details);
            }
            target => {
                self.remember_view();
                self.canvas_state.selection.clear();
                self.clear_comments();
                match target {
                    Target::Node(id) => {
                        ensure!(
                            self.session.graph().nodes.contains_key(id),
                            "Node changed. Refresh search."
                        );
                        self.selected = Some(*id);
                    }
                    Target::Frame(key) => {
                        let i = self.session.graph()
                            .frames
                            .iter()
                            .position(|f| f.key == *key)
                            .context("Frame removed")?;
                        self.select_frame(i);
                    }
                    Target::Function => {
                        self.selected = self.session.graph()
                            .nodes
                            .iter()
                            .find(|(_, n)| n.kind == Kind::Start)
                            .map(|(&id, _)| id);
                        if !self.session.has_canvas() {
                            self.show_tab(Tab::Source);
                        }
                    }
                    Target::Type(_) => unreachable!(),
                }
                self.frame_selection();
            }
        }
        self.status = format!("{} · {}", loc.caption, hit.label);
        Ok(())
    }

    fn pick_find(&mut self, id: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self
            .find
            .session
            .as_ref()
            .and_then(|s| s.hits.get(id))
            .cloned()
        else {
            return;
        };
        match self.jump_find(&hit, cx) {
            Ok(()) => {
                self.find.close();
                w.focus(&self.focus, cx);
            }
            Err(err) => {
                self.status = err.to_string();
                if let Some(s) = &mut self.find.session {
                    s.errors.insert(0, err.to_string());
                }
            }
        }
        cx.notify();
    }

    fn find_key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &mut self.find.session else {
            return;
        };
        match event.keystroke.key.as_str() {
            "up" => s.active = s.active.saturating_sub(1),
            "down" => s.active = (s.active + 1).min(s.rows.len().saturating_sub(1)),
            "enter" => {
                if let Some(&id) = s.rows.get(s.active) {
                    self.pick_find(id, w, cx);
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        s.scroll.scroll_to_item(s.active, ScrollStrategy::Center);
        cx.stop_propagation();
        cx.notify();
    }
}

impl Editor {
    pub(super) fn find_popup(&self, w: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.find.session.as_ref()?;
        let size = w.viewport_size();
        let width = (size.width - px(24.)).min(px(760.));
        let project = s.project;
        let mut header = div().flex().items_center().gap_1();
        for (mode, label) in [(false, "Graph · Ctrl+F"), (true, "Project · Ctrl+Shift+F")] {
            header = header.child(
                div()
                    .id(label)
                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                    .px_2()
                    .py_1()
                    .bg(rgb(if project == mode { theme::ACCENT_BG } else { theme::SUBTLE }))
                    .child(label)
                    .cursor_pointer()
                    .on_click(cx.listener(move |e, _, w, cx| e.open_find(mode, w, cx))),
            );
        }
        header = header
            .child(div().flex_1())
            .child(
                div()
                    .text_color(rgb(theme::BODY))
                    .child(s.progress(self.find.version)),
            )
            .child(
                div()
                    .id("refresh-index")
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .hover(|d| d.bg(rgb(theme::HOVER)))
                    .child("Refresh")
                    .on_click(cx.listener(move |e, _, w, cx| e.open_find(project, w, cx))),
            )
            .child(
                div()
                    .id("close-find")
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .hover(|d| d.bg(rgb(theme::HOVER)))
                    .child("Esc")
                    .on_click(cx.listener(|e, _, w, cx| {
                        e.find.close();
                        w.focus(&e.focus, cx);
                        cx.notify();
                    })),
            );
        let mut filters = div().flex().flex_wrap().gap_1();
        for filter in Filter::OPTIONS {
            filters = filters.child(
                div()
                    .id(filter.label())
                    .cursor_pointer()
                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                    .px_2()
                    .py_1()
                    .bg(rgb(if s.filter == filter {
                        theme::ACCENT_BG
                    } else {
                        theme::SUBTLE
                    }))
                    .hover(|d| d.bg(rgb(theme::ACCENT_HOVER)))
                    .child(filter.label())
                    .on_click(cx.listener(move |e, _, w, cx| {
                        if let Some(s) = &mut e.find.session {
                            s.filter = filter;
                            s.update(&e.find.last, true);
                            w.focus(&s.field.read(cx).focus_handle(cx), cx);
                            cx.notify();
                        }
                    })),
            );
        }
        let mut popup = div()
            .id("find-panel")
            .absolute()
            .left((size.width - width) * 0.5)
            .top(px(super::graphite::HEADER_HEIGHT + 10.))
            .w(width)
            .h((size.height - px(super::graphite::HEADER_HEIGHT + 30.)).min(px(516.)))
            .occlude()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .shadow_lg()
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .border_1()
            .border_color(rgb(theme::EDGE))
            .text_size(px(12.))
            .bg(rgb(theme::CARD))
            .on_key_down(cx.listener(Self::find_key))
            .on_mouse_down_out(cx.listener(|e, _, _, cx| {
                e.find.close();
                cx.notify();
            }))
            .child(header)
            .child(s.field.clone())
            .child(filters);
        if let Some(error) = s.errors.first() {
            popup = popup.child(
                div()
                    .truncate()
                    .text_color(rgb(theme::WARNING))
                    .child(error.clone()),
            );
        }
        if s.rows.is_empty() {
            popup = popup.child(div().p_3().child(if s.receiver.is_some() {
                "Searching project…"
            } else {
                "No matches. Change the filter or search terms."
            }));
        } else {
            let list = uniform_list(
                "find-rows",
                s.rows.len(),
                cx.processor(|e, range: std::ops::Range<usize>, _, cx| {
                    let Some(s) = &e.find.session else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| {
                            let &id = s.rows.get(i)?;
                            let hit = s.hits.get(id)?;
                            Some(
                                div()
                                    .id(("find-hit", id))
                                    .h(px(44.))
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_2()
                                    .cursor_pointer()
                                    .bg(rgb(if s.active == i { theme::ACCENT_BG } else { theme::DOCK }))
                                    .hover(|d| d.bg(rgb(theme::HOVER)))
                                    .child(
                                        div()
                                            .w(px(64.))
                                            .text_color(rgb(theme::ACCENT))
                                            .child(hit.kind.label()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .child(div().truncate().child(hit.label.clone()))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(theme::BODY))
                                                    .child(hit.location.caption.clone()),
                                            ),
                                    )
                                    .on_click(
                                        cx.listener(move |e, _, w, cx| e.pick_find(id, w, cx)),
                                    ),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .size_full();
            popup = popup.child(
                ScrollArea::list("find-scroll", list, Some(s.scroll.clone()))
                    .flex_1()
                    .min_h_0(),
            );
        }
        Some(popup.into_any_element())
    }
}

#[cfg(test)]
#[path = "find_tests.rs"]
mod tests;
