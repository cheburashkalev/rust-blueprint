use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

use eframe::egui::{self, Id, Key, Modifiers, TextFormat, TextStyle, text::LayoutJob};

use super::{Editor, explorer::rust_paths};

const MAX_RESULTS: usize = 100;

#[derive(Default)]
pub(super) struct QuickOpen {
    search: Option<Search>,
    index: Option<FileIndex>,
}

struct Search {
    query: String,
    selected: usize,
    restore_focus: Option<Id>,
    focus_search: bool,
}

struct FileIndex {
    root: PathBuf,
    target: Option<PathBuf>,
    files: Vec<FileEntry>,
    worker: Option<Receiver<ScanResult>>,
    status: Option<String>,
}

type ScanResult = std::io::Result<(Vec<FileEntry>, usize)>;

struct FileEntry {
    path: PathBuf,
    name: String,
    display: String,
    name_key: String,
    path_key: String,
}

enum Target<'a> {
    File(&'a Path),
    Function(usize),
}

struct SearchResult<'a> {
    rank: (usize, bool),
    name: &'a str,
    detail: &'a str,
    target: Target<'a>,
}

enum Action {
    OpenFile(PathBuf),
    OpenFunction(usize),
    Refresh,
    Close,
}

impl QuickOpen {
    pub(super) fn is_open(&self) -> bool {
        self.search.is_some()
    }
}

impl FileIndex {
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.worker.is_some() {
            return;
        }
        let (send, receive) = mpsc::channel();
        let root = self.root.clone();
        let target = self.target.clone();
        let ctx = ctx.clone();
        let worker = thread::Builder::new()
            .name("quick-open".into())
            .spawn(move || {
                let result = rust_paths(&root, target.as_deref()).map(|(paths, skipped)| {
                    let files = paths
                        .into_iter()
                        .map(|path| FileEntry::new(path, &root))
                        .collect();
                    (files, skipped)
                });
                if send.send(result).is_ok() {
                    ctx.request_repaint();
                }
            });
        self.status = match worker {
            Ok(_) => {
                self.worker = Some(receive);
                None
            }
            Err(error) => Some(format!("Could not start file search: {error}")),
        };
    }

    fn poll(&mut self) {
        let Some(worker) = &self.worker else {
            return;
        };
        match worker.try_recv() {
            Ok(Ok((files, skipped))) => {
                self.files = files;
                self.status = (skipped > 0).then(|| format!("Could not scan {skipped} folders."));
            }
            Ok(Err(error)) => self.status = Some(format!("Could not scan folder: {error}")),
            Err(TryRecvError::Disconnected) => self.status = Some("File search stopped.".into()),
            Err(TryRecvError::Empty) => return,
        }
        self.worker = None;
    }
}

impl FileEntry {
    fn new(path: PathBuf, root: &Path) -> Self {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let display = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let path_key = display.to_lowercase();
        let name_key = name.to_lowercase();
        Self {
            path,
            name,
            display,
            name_key,
            path_key,
        }
    }
}

impl Editor {
    pub(super) fn quick_open_shortcuts(&mut self, ctx: &egui::Context) {
        let functions = self.rust_files.has_file()
            && ctx.input_mut(|input| {
                input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::O)
            });
        if functions || ctx.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::P)) {
            self.open_quick_open(ctx, functions);
        }
    }

    pub(super) fn open_quick_open(&mut self, ctx: &egui::Context, functions: bool) {
        let root = self
            .cargo_project
            .as_ref()
            .map(|cargo| cargo.root().to_path_buf())
            .or_else(|| self.explorer_root());
        let target = self
            .cargo_project
            .as_ref()
            .map(|cargo| cargo.target_directory().to_path_buf());
        if self
            .quick_open
            .index
            .as_ref()
            .is_some_and(|index| root.as_ref() != Some(&index.root) || index.target != target)
        {
            self.quick_open.index = None;
        }
        if self.quick_open.index.is_none()
            && let Some(root) = root
        {
            let mut index = FileIndex {
                root,
                target,
                files: Vec::new(),
                worker: None,
                status: None,
            };
            index.refresh(ctx);
            self.quick_open.index = Some(index);
        }
        let restore_focus = self.quick_open.search.as_ref().map_or_else(
            || ctx.memory(|mem| mem.focused()),
            |search| search.restore_focus,
        );
        self.quick_open.search = Some(Search {
            query: if functions { "@".into() } else { String::new() },
            selected: 0,
            restore_focus,
            focus_search: true,
        });
        self.canvas.linking = None;
        self.node_menu = None;
    }

    pub(super) fn show_quick_open(&mut self, ctx: &egui::Context) {
        let Some(search) = &mut self.quick_open.search else {
            return;
        };
        if let Some(index) = &mut self.quick_open.index {
            index.poll();
        }
        let index = self.quick_open.index.as_ref();
        let files = &self.rust_files;
        let dialog_id = Id::new("quick-open");
        let input_id = dialog_id.with("search");
        let dialog = egui::Modal::new(dialog_id).show(ctx, |ui| {
            let size = ctx.content_rect().size();
            ui.set_width((size.x - 50.0).clamp(180.0, 630.0));
            let heading = ui.heading("Quick Open");
            let owns_focus = search.focus_search || ui.memory(|mem| mem.has_focus(input_id));
            let (up, down, submit) = ui.input_mut(|i| {
                if owns_focus {
                    (
                        i.consume_key(Modifiers::NONE, Key::ArrowUp),
                        i.consume_key(Modifiers::NONE, Key::ArrowDown),
                        i.consume_key(Modifiers::NONE, Key::Enter),
                    )
                } else {
                    (false, false, false)
                }
            });
            let input = ui
                .add(
                    egui::TextEdit::singleline(&mut search.query)
                        .id(input_id)
                        .hint_text("File name, path, or @function")
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(heading.id);
            if std::mem::take(&mut search.focus_search) {
                input.request_focus();
            }
            let function_query = search.query.trim_start().strip_prefix('@');
            let query = function_query
                .unwrap_or(&search.query)
                .replace('\\', "/")
                .to_lowercase();
            let terms: Vec<_> = query.split_whitespace().collect();
            let open_paths: BTreeSet<_> = files.open_paths().collect();
            let cached = index.map_or(&[][..], |index| index.files.as_slice());
            let extra_files = if function_query.is_none() {
                open_paths
                    .iter()
                    .filter(|&&path| {
                        cached
                            .binary_search_by(|entry| entry.path.as_path().cmp(path))
                            .is_err()
                    })
                    .map(|&path| {
                        let root =
                            index.map_or_else(|| Path::new(""), |index| index.root.as_path());
                        FileEntry::new(path.to_path_buf(), root)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let mut results = if function_query.is_some() {
                files
                    .current_functions()
                    .iter()
                    .enumerate()
                    .filter_map(|(index, function)| {
                        let name_key = function.name.to_lowercase();
                        Some(SearchResult {
                            rank: (match_rank(&terms, &name_key, &name_key)?, false),
                            name: &function.name,
                            detail: "",
                            target: Target::Function(index),
                        })
                    })
                    .collect::<Vec<_>>()
            } else {
                cached
                    .iter()
                    .chain(&extra_files)
                    .filter_map(|file| {
                        Some(SearchResult {
                            rank: (
                                match_rank(&terms, &file.name_key, &file.path_key)?,
                                !open_paths.contains(file.path.as_path()),
                            ),
                            name: &file.name,
                            detail: &file.display,
                            target: Target::File(&file.path),
                        })
                    })
                    .collect()
            };
            let total = results.len();
            let compare = |a: &SearchResult<'_>, b: &SearchResult<'_>| {
                (a.rank, a.name, a.detail).cmp(&(b.rank, b.name, b.detail))
            };
            if total > MAX_RESULTS {
                results.select_nth_unstable_by(MAX_RESULTS, compare);
                results.truncate(MAX_RESULTS);
            }
            results.sort_unstable_by(compare);
            let last = results.len().saturating_sub(1);
            if input.changed() {
                search.selected = 0;
            }
            search.selected = search
                .selected
                .saturating_sub(usize::from(up))
                .saturating_add(usize::from(down))
                .min(last);
            let mut chosen = submit.then_some(search.selected);
            ui.add_space(4.0);
            if function_query.is_some() {
                if let Some(path) = files.current_path() {
                    let file_name = path.file_name().unwrap_or_default().to_string_lossy();
                    ui.add(egui::Label::new(format!("Functions in {file_name}")).truncate());
                } else {
                    ui.weak("Open a Rust file to search its functions.");
                }
            } else if let Some(index) = index {
                let refresh = ui
                    .horizontal(|ui| {
                        if index.worker.is_some() {
                            ui.spinner();
                            ui.weak("Scanning Rust files…");
                        } else if ui.small_button("Refresh files").clicked() {
                            return true;
                        }
                        let root = index.root.file_name().unwrap_or_default().to_string_lossy();
                        ui.add(egui::Label::new(root).truncate())
                            .on_hover_text(index.root.display().to_string());
                        false
                    })
                    .inner;
                if refresh {
                    return Some(Action::Refresh);
                }
            }
            if function_query.is_none()
                && let Some(status) = index.and_then(|index| index.status.as_deref())
            {
                ui.weak(status);
            }
            if results.is_empty() {
                if (function_query.is_some() && files.has_file())
                    || (function_query.is_none()
                        && index.is_none_or(|index| index.worker.is_none()))
                {
                    ui.weak("No matches.");
                }
                chosen = None;
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("quick-open-results")
                    .max_height((size.y - 210.0).clamp(90.0, 330.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (i, result) in results.iter().enumerate() {
                            let response = result.row(ui, i == search.selected);
                            if response.clicked() {
                                chosen = Some(i);
                            }
                            if i == search.selected && (up || down || input.changed()) {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                        }
                    });
            }
            ui.separator();
            let close = ui
                .horizontal_wrapped(|ui| {
                    if total > MAX_RESULTS {
                        ui.weak(format!("{MAX_RESULTS} of {total} matches"));
                    }
                    ui.weak("↑ ↓ Select · Enter Open · Esc Close");
                    ui.small_button("Close").clicked()
                })
                .inner;
            if close {
                return Some(Action::Close);
            }
            chosen
                .and_then(|i| results.get(i))
                .map(|result| match result.target {
                    Target::File(path) => Action::OpenFile(path.to_path_buf()),
                    Target::Function(index) => Action::OpenFunction(index),
                })
        });
        let action = if dialog.should_close() {
            Some(Action::Close)
        } else {
            dialog.inner
        };
        if let Some(action) = action {
            if matches!(action, Action::Refresh) {
                if let Some(index) = &mut self.quick_open.index {
                    index.refresh(ctx);
                }
                ctx.memory_mut(|mem| mem.request_focus(input_id));
                return;
            }
            let restore_focus = search.restore_focus;
            self.quick_open.search = None;
            ctx.memory_mut(|mem| {
                mem.surrender_focus(input_id);
                if let Some(previous) = restore_focus {
                    mem.request_focus(previous);
                }
            });
            match action {
                Action::OpenFile(path) => self.open_rust_path(path),
                Action::OpenFunction(index) => self.open_current_function(index),
                Action::Close | Action::Refresh => {}
            }
        }
    }
}

impl SearchResult<'_> {
    fn row(&self, ui: &mut egui::Ui, selected: bool) -> egui::Response {
        let mut text = LayoutJob::default();
        let font_id = TextStyle::Body.resolve(ui.style());
        text.append(
            self.name,
            0.0,
            TextFormat::simple(font_id.clone(), ui.visuals().text_color()),
        );
        if !self.detail.is_empty() && self.detail != self.name {
            let folder = self
                .detail
                .rsplit_once('/')
                .map_or(self.detail, |(folder, _)| folder);
            text.append(
                folder,
                16.0,
                TextFormat::simple(font_id, ui.visuals().weak_text_color()),
            );
        }
        let hover = if self.detail.is_empty() {
            self.name
        } else {
            self.detail
        };
        ui.add(
            egui::Button::selectable(selected, text)
                .min_size(egui::vec2(ui.available_width(), 27.0))
                .truncate(),
        )
        .on_hover_text(hover)
    }
}

fn match_rank(terms: &[&str], name: &str, path: &str) -> Option<usize> {
    terms.iter().try_fold(0, |rank, term| {
        let score = if name == *term {
            0
        } else if name.starts_with(term) {
            1
        } else if name.contains(term) {
            2
        } else if path.contains(term) {
            3
        } else {
            let mut letters = name.chars();
            if term
                .chars()
                .all(|letter| letters.any(|candidate| candidate == letter))
            {
                4
            } else {
                return None;
            }
        };
        Some(rank + score)
    })
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{Duration, Instant},
    };

    use anyhow::{Context, Result};
    use eframe::App;

    use super::*;

    fn press(key: Key, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn quick_open_keyboard_jumps_to_a_nested_file_and_its_function() -> Result<()> {
        let directory = tempfile::tempdir()?;
        crate::project::test_source_manifest(directory.path(), "start.rs")?;
        let root = directory.path();
        let initial = root.join("start.rs");
        fs::write(&initial, "fn start() {}")?;
        for folder in ["client/ui", "server/ui", "target/server/ui"] {
            fs::create_dir_all(root.join(folder))?;
            fs::write(
                root.join(folder).join("window.rs"),
                "fn alpha() {}\nfn omega() {}",
            )?;
        }
        let ctx = egui::Context::default();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut editor = Editor::new(&creation);
        editor.open_rust_files(vec![initial]);
        let (wake, repaint) = mpsc::channel();
        ctx.set_request_repaint_callback(move |_| if wake.send(()).is_err() {});
        let mut frame = eframe::Frame::_new_kittest();
        let mut update = |editor: &mut Editor, modifiers, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 600.0),
                )),
                modifiers,
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| editor.update(ctx, &mut frame))
        };
        update(
            &mut editor,
            Modifiers::COMMAND,
            vec![press(Key::P, Modifiers::COMMAND)],
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while editor
            .quick_open
            .index
            .as_ref()
            .is_some_and(|index| index.worker.is_some())
        {
            repaint
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .context("Quick Open did not finish scanning the workspace")?;
            update(&mut editor, Modifiers::NONE, vec![]);
        }
        update(
            &mut editor,
            Modifiers::NONE,
            vec![egui::Event::Text("server/ui window".into())],
        );
        update(
            &mut editor,
            Modifiers::NONE,
            vec![press(Key::Enter, Modifiers::NONE)],
        );
        assert_eq!(
            editor.rust_files.current_path(),
            Some(root.join("server/ui/window.rs").as_path())
        );
        let shortcut = Modifiers::COMMAND | Modifiers::SHIFT;
        update(&mut editor, shortcut, vec![press(Key::O, shortcut)]);
        update(
            &mut editor,
            Modifiers::NONE,
            vec![
                press(Key::ArrowDown, Modifiers::NONE),
                press(Key::Enter, Modifiers::NONE),
            ],
        );
        assert_eq!(editor.rust_files.function_name(), Some("omega"));
        Ok(())
    }
}
