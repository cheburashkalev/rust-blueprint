use std::{path::PathBuf, sync::mpsc};

use anyhow::{Context, Result, ensure};
use eframe::egui;
mod preview;
mod query;
use query::{Query, call_offset};

#[cfg(test)]
mod tests;

use super::{Editor, Pane};
use crate::{
    canvas::Canvas,
    graph::{Graph, NodeId},
    project::reverse::Functions,
};

#[derive(Default)]
pub(super) struct Navigation {
    scratch: Option<Scratch>,
    pending: Option<(Origin, mpsc::Receiver<Result<Target>>)>,
    back: Vec<(PathBuf, usize, String)>,
    peek: Vec<Peek>,
}

impl Navigation {
    pub(super) fn scratch_status(&self) -> Option<String> {
        self.scratch
            .as_ref()
            .map(|scratch| scratch.session.status())
    }
    pub(super) fn close_scratch(&mut self) {
        if self.scratch.take().is_some() {
            self.peek.clear();
            self.cancel();
        }
    }
    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }
}

struct Scratch {
    session: super::analyzer::Session,
    setup: crate::dependencies::CargoSetup,
}

struct Target {
    path: PathBuf,
    source: String,
    offset: usize,
    range: std::ops::Range<usize>,
    method: String,
}

enum Origin {
    Caller(NodeId),
    Peek(NodeId),
}

struct Peek {
    target: Target,
    graph: Option<(Graph, Canvas, crate::compiler::NodeSpans)>,
    scroll: bool,
}

impl Editor {
    pub(in crate::app) fn open_call_definition(
        &mut self,
        id: NodeId,
        ctx: &egui::Context,
    ) -> Result<()> {
        if matches!(&self.rust_files.definition.pending, Some((Origin::Caller(pending), _)) if *pending == id)
        {
            return Ok(());
        }
        self.rust_files.definition.cancel();
        self.rust_files.definition.peek.clear();
        let node = self.graph.nodes.get(&id).context("Missing call node")?;
        if let crate::graph::Kind::HttpAction(crate::graph::HttpAction::AddRoute(_)) = node.kind {
            let active = self
                .rust_files
                .active
                .context("Open the routing function first")?;
            let handler = node.http_handler.clone();
            let target = self
                .rust_files
                .module_catalog
                .trees
                .values()
                .find_map(|tree| tree.function_file(&handler))
                .map(PathBuf::from);
            let file = if let Some(target) = target {
                self.load_rust_file(target)?
            } else {
                active
            };
            let name = handler.rsplit("::").next().unwrap_or(&handler);
            let index = self.rust_files.files[file]
                .functions
                .items
                .iter()
                .position(|f| f.name == name && f.has_body() && f.owner.is_none())
                .with_context(|| {
                    format!("Handler {handler} is missing. Select a function in Details.")
                })?;
            return self.enter_method(file, index);
        }
        let method = node
            .call_name()
            .context("Select a function or method call")?
            .to_owned();
        let qualified = node.function.as_ref().map(|f| f.path.as_str());
        let query = if let Some(active) = self.rust_files.active {
            let file = &self.rust_files.files[active];
            let caller = self
                .rust_files
                .current_function()
                .context("No calling function")?;
            if let Some(path) = qualified {
                let mut matching = file.functions.items.iter().enumerate().filter(|(_, f)| {
                    f.has_body() && f.call_from(caller).is_some_and(|call| call.path == path)
                });
                if let Some((index, _)) = matching.next()
                    && matching.next().is_none()
                {
                    return self.enter_method(active, index);
                }
            }
            let (source, offset) = if let Some(path) = qualified {
                let body = caller.body_range().context("No calling function body")?;
                let mut source = file.source.clone();
                // Resolve the catalog item even if its node has no connected pins yet.
                source.insert_str(body.start, &format!("let _ = {path};"));
                (
                    source,
                    body.start + "let _ = ".len() + path.len() - method.len(),
                )
            } else {
                let preview = file.preview(self.active_rust_edit(active))?;
                let offset = call_offset(&preview.code, &preview.spans, id, &method)
                    .context("This node has no call site in the current Rust source")?;
                (preview.code.into_owned(), offset)
            };
            let path = file.identity.clone();
            Query::File {
                path,
                source,
                offset,
            }
        } else {
            Query::Blueprint {
                modules: crate::compiler::module_source(&self.graph)?,
                path: qualified
                    .context("Missing function path for this blueprint")?
                    .to_owned(),
            }
        };
        self.request_method(Origin::Caller(id), query, method, ctx)
    }

    fn request_method(
        &mut self,
        origin: Origin,
        query: Query,
        method: String,
        ctx: &egui::Context,
    ) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        let session = if self.rust_files.active.is_some() {
            self.analyzer_snapshot(ctx)?
        } else {
            let scratch = &mut self.rust_files.definition.scratch;
            if scratch.as_ref().is_none_or(|s| s.setup != self.graph.cargo) {
                let directory = tempfile::tempdir()?;
                crate::project::write_project("fn main() {}", directory.path(), &self.graph.cargo)?;
                let session = super::analyzer::Session::for_blueprint(directory, ctx.clone())?;
                *scratch = Some(Scratch {
                    session,
                    setup: self.graph.cargo.clone(),
                });
            }
            let scratch = scratch.as_mut().context("Missing Blueprint workspace")?;
            let source = format!(
                "{}fn main() {{}}",
                crate::compiler::module_source(&self.graph)?
            );
            scratch
                .session
                .sync([(scratch.session.root.join("src/main.rs"), source.into())].into())?;
            scratch.session.view.clone()
        };
        let ctx = ctx.clone();
        self.status = format!("Finding implementation of {method}…");
        std::thread::Builder::new()
            .name("method-definition".into())
            .spawn(move || {
                let result = query.run(method, &session);
                let _ = tx.send(result);
                ctx.request_repaint();
            })?;
        self.rust_files.definition.pending = Some((origin, rx));
        Ok(())
    }

    fn enter_method(&mut self, file: usize, index: usize) -> Result<()> {
        let from = self.rust_files.active.context("Missing calling file")?;
        let caller = &self.rust_files.files[from];
        let current = caller.selected.context("Missing calling function")?;
        if from == file && index == current {
            self.canvas.focus_node(NodeId(0));
            return Ok(());
        }
        let bookmark = (
            caller.identity.clone(),
            current,
            caller.functions.items[current].name.clone(),
        );
        self.focus_rust_function(file, Some(index))?;
        self.rust_files.definition.back.push(bookmark);
        self.refresh_module_calls();
        self.reveal_active_in_explorer();
        self.workspace.open(Pane::Graph);
        Ok(())
    }

    pub(in crate::app) fn method_back_button(&mut self, ui: &mut egui::Ui) {
        if self.rust_files.definition.pending.is_some() {
            ui.spinner().on_hover_text("Finding definition");
        }
        if !self.rust_files.definition.back.is_empty()
            && ui
                .small_button("Back")
                .on_hover_text("Return to the calling graph")
                .clicked()
            && let Some((path, index, name)) = self.rust_files.definition.back.pop()
        {
            let result = (|| {
                let file = self.load_rust_file(path)?;
                ensure!(
                    self.rust_files.files[file]
                        .functions
                        .items
                        .get(index)
                        .is_some_and(|f| f.name == name),
                    "The calling function has changed"
                );
                self.focus_rust_function(file, Some(index))?;
                self.refresh_module_calls();
                self.reveal_active_in_explorer();
                Ok(())
            })();
            self.report(result);
        }
    }

    pub(in crate::app) fn poll_method(&mut self, ctx: &egui::Context) {
        if let Some((origin, rx)) = &self.rust_files.definition.pending {
            let result = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(anyhow::anyhow!("Method lookup stopped")))
                }
            };
            if let Some(result) = result {
                let current = match origin {
                    Origin::Caller(id) => self.canvas.selected == Some(*id),
                    Origin::Peek(id) => self
                        .rust_files
                        .definition
                        .peek
                        .last()
                        .and_then(|p| p.graph.as_ref())
                        .is_some_and(|(_, canvas, _)| canvas.selected == Some(*id)),
                };
                self.rust_files.definition.cancel();
                if current {
                    let result = result.and_then(|target| self.show_method(target));
                    self.report(result);
                }
            }
        }
        self.method_preview_window(ctx);
    }

    fn show_method(&mut self, target: Target) -> Result<()> {
        let functions = Functions::parse(&target.source).ok();
        let item = functions.as_ref().and_then(|parsed| {
            parsed
                .items
                .iter()
                .enumerate()
                .find(|(_, f)| f.name_offset == target.offset)
        });
        if let Some((index, function)) = item
            && function.has_body()
            && self.rust_files.has_file()
            && let Ok(file) = self.load_rust_file(target.path.clone())
        {
            let current = &self.rust_files.files[file].functions.items;
            ensure!(
                current.get(index).is_some_and(|f| f.name == function.name),
                "The definition changed during lookup. Try again."
            );
            if self.enter_method(file, index).is_ok() {
                return Ok(());
            }
        }
        // An installed crate can contain newer Rust syntax elsewhere in the file.
        // Rust-analyzer also supplies the precise range of this item.
        let graph = (|| {
            let code = target.source.get(target.range.clone())?;
            let parsed = Functions::parse(code).ok()?;
            let f = parsed
                .items
                .iter()
                .find(|f| f.has_body() && target.range.start + f.name_offset == target.offset)?;
            let (mut graph, mut spans) = f.graph_with_spans(code).ok()?;
            spans.shift(target.range.start + f.body_range()?.start);
            let canvas = Canvas::inspect_imported(&mut graph);
            Some((graph, canvas, spans))
        })();
        self.status = format!("Implementation of {}", target.method);
        self.rust_files.definition.peek.push(Peek {
            target,
            graph,
            scroll: true,
        });
        Ok(())
    }
}
