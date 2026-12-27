use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
};

use crate::gpui_editor::{
    Form,
    details::button,
    shell::Command,
    sidebar::{filename, item},
};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Entity, Focusable, MouseButton, Window, div, prelude::*, rgb};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult};

use crate::gpui_editor::{Editor, document::Document, input::TextInput, symbols};

#[derive(Default)]
pub(in crate::gpui_editor) struct Actions {
    name: Option<Entity<TextInput>>,
    target: Option<PathBuf>,
    context_press: Option<(PathBuf, gpui::Point<gpui::Pixels>)>,
    action: Option<Action>,
    error: Option<String>,
    new_only: bool,
    pub(in crate::gpui_editor) restore:
        Option<(crate::gpui_editor::outline::SymbolSelection, String)>,
    pending: Option<Receiver<Result<super::RenamePlan>>>,
}
impl Actions {
    pub(in crate::gpui_editor) fn dismiss(&mut self) {
        self.name = None;
        self.action = None;
        self.target = None;
        self.error = None;
        self.new_only = false;
    }
    pub(in crate::gpui_editor) fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    File,
    Folder,
    Rename,
    Delete,
    Symbol,
    Connect,
}

impl Action {
    fn title(self) -> &'static str {
        match self {
            Self::File => "New Rust file",
            Self::Folder => "New module folder",
            Self::Rename => "Rename",
            Self::Delete => "Delete…",
            Self::Symbol => "Rename active function",
            Self::Connect => "Connect as module",
        }
    }
    fn submit(self) -> &'static str {
        if matches!(self, Self::File | Self::Folder) {
            "Create"
        } else {
            "Rename"
        }
    }
}

impl Editor {
    pub(in crate::gpui_editor) fn explorer(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let mut panel =
            div().flex().flex_col().min_w_0().capture_any_mouse_down(
                cx.listener(|e, _, _, _| e.file_actions.context_press = None),
            );
        let Some(project) = &self.session.project else {
            return panel
                .p_2()
                .gap_1()
                .child(
                    button("open-project", "Open project…")
                        .on_click(cx.listener(|e, _, w, cx| e.dispatch(Command::Browse, w, cx))),
                )
                .child(
                    button("new-project", "Create HTTP API").on_click(cx.listener(
                        |e, _, w, cx| {
                            e.dispatch(
                                Command::Form(Form::Project(crate::project::ProjectKind::HttpApi)),
                                w,
                                cx,
                            )
                        },
                    )),
                );
        };
        let active = self.session.document.as_ref().map(|d| &d.path);
        if let Some(target) = &self.file_actions.target {
            let back = button("files-back", "‹ Explorer").on_click(cx.listener(|e, _, _, cx| {
                e.file_actions.dismiss();
                cx.notify();
            }));
            panel = panel.p_2().gap_1().child(back).child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(filename(target)),
            );
            if let Some(action) = self.file_actions.action {
                panel = panel.child(action.title());
                if let Some(field) = &self.file_actions.name {
                    panel = panel.child(field.clone()).on_key_down(cx.listener(
                        move |e, event: &gpui::KeyDownEvent, _, cx| {
                            if event.keystroke.key == "enter" {
                                e.run_file_action(action, cx);
                                cx.stop_propagation();
                            }
                        },
                    ));
                }
                panel = panel.child(
                    button("file-apply", action.submit())
                        .on_click(cx.listener(move |e, _, _, cx| e.run_file_action(action, cx))),
                );
            } else {
                let is_dir = target.is_dir();
                let protected = project.packages.iter().flat_map(|p| &p.targets).any(|t| {
                    t.src_path
                        .canonicalize()
                        .is_ok_and(|p| p.starts_with(target))
                });
                for (i, action) in [
                    Action::File,
                    Action::Folder,
                    Action::Rename,
                    Action::Delete,
                    Action::Connect,
                    Action::Symbol,
                ]
                .into_iter()
                .enumerate()
                {
                    if self.file_actions.new_only
                        && !matches!(action, Action::File | Action::Folder)
                        || protected && matches!(action, Action::Rename | Action::Delete)
                        || action == Action::Connect && (is_dir || protected)
                        || action == Action::Symbol
                            && (active != Some(target)
                                || self.session
                                    .document
                                    .as_ref()
                                    .and_then(|d| d.functions.items.get(self.session.function))
                                    .is_none())
                    {
                        continue;
                    }
                    panel = panel.child(button(("file-operation", i), action.title()).on_click(
                        cx.listener(move |e, _, w, cx| e.begin_file_action(action, w, cx)),
                    ));
                }
            }
            if let Some(error) = &self.file_actions.error {
                panel = panel.child(div().text_color(rgb(0xf6b1a0)).child(error.clone()));
            }
            return panel;
        }
        let root_name = filename(&project.workspace_root);
        let destination = self
            .sidebar
            .selected_folder
            .clone()
            .or_else(|| active.and_then(|p| p.parent()).map(|p| p.to_owned()));
        let filter = self.sidebar.file_filter.field("Filter files…", cx);
        let query = filter.read(cx).value().trim().to_lowercase();
        let mut toolbar = div().flex().items_center().gap_1().px_2().py_1().child(
            div()
                .flex_1()
                .truncate()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(root_name),
        );
        if let Some(dir) = destination {
            toolbar = toolbar.child(button("file-new", "+ New").on_click(cx.listener(
                move |e, _, _, cx| {
                    e.file_actions.target = Some(dir.clone());
                    e.file_actions.new_only = true;
                    cx.notify();
                },
            )));
        }
        panel = panel
            .child(toolbar)
            .child(div().px_2().pb_1().child(filter));
        let mut rows = Vec::new();
        self.sidebar
            .files
            .rows(0, &self.sidebar.closed_folders, &query, &mut rows);
        if rows.is_empty() {
            return panel.child(
                div()
                    .p_2()
                    .text_color(rgb(0xa6aab4))
                    .child("No matching files"),
            );
        }
        for (i, (path, depth, folder)) in rows.into_iter().enumerate() {
            let expanded = !query.is_empty() || !self.sidebar.closed_folders.contains(path);
            let mark = if folder {
                if expanded { "▾" } else { "▸" }
            } else {
                "rs"
            };
            let context_path = path.to_owned();
            let open_path = context_path.clone();
            let pressed_path = context_path.clone();
            let row = item(
                ("explorer-entry", i),
                mark,
                filename(path),
                depth,
                self.sidebar
                    .selected_folder
                    .as_ref()
                    .or(active)
                    .is_some_and(|p| p == path),
                if folder { 0xe4bc79 } else { 0x87c1df },
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |e, event: &gpui::MouseDownEvent, _, _| {
                    e.file_actions.context_press = Some((pressed_path.clone(), event.position));
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(move |e, event: &gpui::MouseUpEvent, _, cx| {
                    if e.file_actions
                        .context_press
                        .take()
                        .is_some_and(|(path, start)| {
                            path == context_path && (start - event.position).magnitude() <= 4.
                        })
                    {
                        e.file_actions.target = Some(context_path.clone());
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_click(cx.listener(move |e, _, window, cx| {
                if folder {
                    e.sidebar.selected_folder = Some(open_path.clone());
                    if !e.sidebar.closed_folders.remove(&open_path) {
                        e.sidebar.closed_folders.insert(open_path.clone());
                    }
                } else {
                    let result = e.open_source(&open_path, None);
                    if result.is_ok() {
                        window.focus(&e.focus, cx);
                    }
                    e.report(result);
                }
                cx.notify();
            }));
            panel = panel.child(row);
        }
        panel
    }

    fn begin_file_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.file_actions.error = None;
        if matches!(action, Action::Delete | Action::Connect) {
            self.run_file_action(action, cx);
            return;
        }
        let initial = match action {
            Action::Rename => self
                .file_actions
                .target
                .as_deref()
                .map(filename)
                .unwrap_or_default(),
            Action::Symbol => self.session
                .document
                .as_ref()
                .and_then(|d| d.functions.items.get(self.session.function))
                .map(|f| f.name.rsplit("::").next().unwrap_or("").to_owned())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let field = cx.new(|cx| TextInput::new(initial, cx).with_placeholder("Name"));
        window.focus(&field.read(cx).focus_handle(cx), cx);
        self.file_actions.name = Some(field);
        self.file_actions.action = Some(action);
        cx.notify();
    }
    fn run_file_action(&mut self, action: Action, cx: &mut Context<Self>) {
        match self.apply_file_action(action, cx) {
            Ok(()) => self.file_actions.dismiss(),
            Err(e) => self.file_actions.error = Some(format!("{e:#}")),
        }
        cx.notify();
    }

    fn apply_file_action(&mut self, action: Action, cx: &mut Context<Self>) -> Result<()> {
        ensure!(
            self.session.job.is_none() && !self.libs.busy() && !self.file_actions.busy(),
            "Wait for Cargo to finish"
        );
        if !self.leave_document() {
            return Ok(());
        }
        let document = self.session.document.as_ref().context("Open a Rust file first")?;
        if matches!(action, Action::Rename | Action::Delete) {
            document.check_snapshot()?;
        }
        let path = self
            .file_actions
            .target
            .clone()
            .unwrap_or_else(|| document.path.clone());
        let name = self
            .file_actions
            .name
            .as_ref()
            .map(|field| field.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let project = self.session
            .project
            .as_ref()
            .context("Open a Rust Blueprint project")?;
        let root = project.workspace_root.canonicalize()?;
        ensure!(
            path.canonicalize()?.starts_with(&root),
            "Selected path is outside the project"
        );
        match action {
            Action::Symbol => {
                let function = document
                    .functions
                    .items
                    .get(self.session.function)
                    .context("Select a function")?;
                let offset = function.name_offset;
                self.start_symbol_rename(offset, &name, cx)?;
            }
            Action::Rename => {
                let Some(transaction) = super::rename(self.services.documents, project, &path, &name, |preview| {
                    MessageDialog::new()
                        .set_title("Review file rename")
                        .set_description(preview)
                        .set_buttons(MessageButtons::YesNo)
                        .show()
                        == MessageDialogResult::Yes
                })?
                else {
                    return Ok(());
                };
                let (from, to) = transaction
                    .explorer
                    .as_ref()
                    .context("Missing rename")?
                    .paths(true);
                let active = crate::project::rust_modules::relocated(&document.identity, from, to);
                self.finish_explorer_change(transaction, active, Some(self.session.function))?;
            }
            Action::Delete => {
                let target = project
                    .packages
                    .iter()
                    .flat_map(|p| &p.targets)
                    .next()
                    .context("Missing target")?
                    .src_path
                    .clone();
                let Some(transaction) = super::delete(self.services.documents, project, &path, |preview| {
                    MessageDialog::new().set_title("Remove from project?")
                        .set_description(format!("Keep a recoverable copy in .rust-blueprint/trash and update module declarations?\n\n{preview}"))
                        .set_buttons(MessageButtons::YesNo).show() == MessageDialogResult::Yes
                })?
                else {
                    return Ok(());
                };
                let removed = transaction
                    .explorer
                    .as_ref()
                    .context("Missing move")?
                    .paths(true)
                    .0;
                let (active, index) = if document.identity.starts_with(removed) {
                    (target, None)
                } else {
                    (document.identity.clone(), Some(self.session.function))
                };
                self.finish_explorer_change(transaction, active, index)?;
            }
            Action::Connect => {
                let identity = path.canonicalize()?;
                let dir = identity.parent().context("Missing module directory")?;
                let dir = if identity.file_name().is_some_and(|f| f == "mod.rs") {
                    dir.parent().context("Missing parent module")?
                } else {
                    dir
                };
                let mut parent = Document::open(&module_owner(project, dir, self.session.target)?)?;
                symbols::connect_module(&mut parent, &identity)?;
                self.file_actions.target = None;
                self.install_document(parent, None)?;
            }
            Action::File | Action::Folder => {
                let dir = if path.is_dir() {
                    path.as_path()
                } else {
                    path.parent().context("Missing module directory")?
                };
                let mut parent = Document::open(&module_owner(project, dir, self.session.target)?)?;
                let child = match action {
                    Action::Folder => super::create_folder_at(&mut parent, dir, &name)?,
                    Action::File => {
                        syn::parse_str::<syn::Ident>(name.trim_end_matches(".rs"))?;
                        let filename = if name.ends_with(".rs") {
                            name
                        } else {
                            format!("{name}.rs")
                        };
                        let destination = dir.join(filename);
                        symbols::create_module(&mut parent, &destination, None)?
                    }
                    _ => unreachable!(),
                };
                self.file_actions.target = None;
                self.install_document(child, None)?;
            }
        }
        Ok(())
    }

    pub(in crate::gpui_editor) fn finish_explorer_change(
        &mut self,
        mut transaction: super::EditTransaction,
        path: PathBuf,
        index: Option<usize>,
    ) -> Result<()> {
        let change = transaction
            .explorer
            .as_mut()
            .context("Missing file operation")?;
        change.before = Some((
            self.session.document
                .as_ref()
                .context("Missing open file")?
                .path
                .clone(),
            self.session.function,
        ));
        if let Err(error) = self.show_explorer_change(change, true, &path, index) {
            change
                .apply(self.services.documents,&transaction.files, false)
                .context("Could not roll back file operation")?;
            return Err(error);
        }
        change.after = Some((path, self.session.function));
        self.session.edit_history.record(transaction);
        Ok(())
    }

    pub(in crate::gpui_editor) fn show_explorer_change(
        &mut self,
        change: &super::ExplorerChange,
        redo: bool,
        path: &std::path::Path,
        index: Option<usize>,
    ) -> Result<()> {
        let doc = Document::open(path)?;
        let history = std::mem::take(&mut self.session.edit_history);
        let result = self.install_document(doc, index);
        self.session.edit_history = history;
        result?;
        let (old, _) = change.paths(redo);
        self.session.tabs.retain(|p| !p.starts_with(old));
        self.file_actions.target = None;
        self.source_view = None;
        Ok(())
    }

    pub(in crate::gpui_editor) fn start_symbol_rename(
        &mut self,
        offset: usize,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            !self.file_actions.busy() && self.session.job.is_none() && !self.libs.busy(),
            "Wait for the current operation to finish"
        );
        let document = self.session.document.as_ref().context("Open a Rust file")?;
        document.check_snapshot()?;
        let name = name.to_owned();
        let path = document.path.canonicalize()?;
        let source = document.source.clone();
        let revision = document.revision().value();
        let snapshot = self.session.analyzer.snapshot(&path, &source, revision)?;
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("native-symbol-rename".into())
            .spawn(move || {
                let result = super::plan_rename(&snapshot, (&path, &source, offset), &name);
                if let Err(error) = sender.send(result) {
                    eprintln!("Rename result receiver closed: {error}");
                }
            })?;
        self.file_actions.pending = Some(receiver);
        self.status = "Finding symbol references…".into();
        self.watch_jobs(cx);
        Ok(())
    }

    pub(in crate::gpui_editor) fn poll_file_actions(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(receiver) = &self.file_actions.pending else {
            return false;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("Rename worker stopped")),
        };
        self.file_actions.pending = None;
        let restore = self.file_actions.restore.take();
        let result = result.and_then(|plan| {
            let doc = self.session
                .document
                .as_ref()
                .context("Document closed during rename")?;
            ensure!(
                doc.path.canonicalize()? == plan.origin && !self.session.graph_needs_save(),
                "Document changed during rename. Nothing was written. Retry the rename."
            );
            doc.check_snapshot()?;
            if plan
                .files
                .iter()
                .filter(|edit| edit.path.extension().is_some_and(|e| e == "rs"))
                .count()
                > 1
                && MessageDialog::new()
                    .set_title("Review rename")
                    .set_description(plan.preview())
                    .set_buttons(MessageButtons::YesNo)
                    .show()
                    != MessageDialogResult::Yes
            {
                self.status = "Rename cancelled. No files changed.".into();
                return Ok(());
            }
            let restore =
                restore.filter(|(selected, _)| self.symbol_selection().as_ref() == Some(selected));
            let before = self.session.graph.clone();
            let index = self.session.function;
            super::apply_files(self.services.documents, &plan.files, true)?;
            let previous_history = std::mem::take(&mut self.session.edit_history);
            let reload = Document::open(&plan.origin)
                .and_then(|doc| self.install_document(doc, Some(index)));
            self.session.edit_history = previous_history;
            if let Err(error) = reload {
                super::apply_files(self.services.documents, &plan.files, false).context("Rename rollback failed")?;
                return Err(error);
            }
            self.session.edit_history
                .record(crate::gpui_editor::history::EditTransaction {
                    explorer: None,
                    graph_before: Some(before),
                    graph_after: Some(self.session.graph.clone()),
                    files: plan.files,
                    label: format!("Rename to {}", plan.name),
                });
            if let Some((selection, name)) = restore {
                self.restore_renamed_selection(selection.target, &name, cx)?;
            }
            self.status = "Symbol and references renamed".into();
            Ok(())
        });
        self.report(result);
        true
    }
}

fn module_owner(
    project: &crate::project::CargoProject,
    dir: &std::path::Path,
    target: Option<(usize, usize)>,
) -> Result<PathBuf> {
    let selected = target.and_then(|(p, t)| project.packages.get(p)?.targets.get(t));
    for t in selected
        .into_iter()
        .chain(project.packages.iter().flat_map(|p| &p.targets))
    {
        if let Ok(path) = t.src_path.canonicalize()
            && path.parent() == Some(dir)
        {
            return Ok(path);
        }
    }
    let root = project.workspace_root.canonicalize()?;
    [dir.join("mod.rs"), dir.with_extension("rs")]
        .into_iter()
        .filter_map(|p| p.canonicalize().ok())
        .find(|p| p.starts_with(&root) && p.is_file())
        .context("This folder has no parent Rust module")
}
