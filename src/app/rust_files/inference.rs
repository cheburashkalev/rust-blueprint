use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use eframe::egui;
use rustc_lexer::TokenKind;

use super::{Editor, analyzer, symbols::local_name};
use crate::{
    app::source::Preview,
    graph::{Graph, LocalBinding, NodeId},
};

mod members;
#[cfg(test)]
mod tests;

type Types = BTreeMap<NodeId, String>;
#[derive(Default)]
struct Analysis {
    types: Types,
    choices: BTreeMap<NodeId, crate::canvas::ValueChoices>,
}
const DEBOUNCE: Duration = Duration::from_millis(350);

#[derive(Default)]
pub(super) struct Inference {
    generation: u64,
    key: Option<u64>,
    checked: Option<Instant>,
    queued: Option<Job>,
    worker: Option<(u64, mpsc::Receiver<Result<Analysis>>)>,
    result: Analysis,
    pub(super) error: Option<String>,
}

struct Binding {
    node: NodeId,
    name: String,
    offset: usize,
}

struct Job {
    session: analyzer::Snapshot,
    path: PathBuf,
    source: String,
    bindings: Vec<Binding>,
    paths: Vec<members::PathMember>,
}

impl Job {
    fn run(self) -> Result<Analysis> {
        let offsets = self
            .bindings
            .iter()
            .map(|b| (b.offset, "textDocument/hover", serde_json::json!({})))
            .chain(
                self.paths
                    .iter()
                    .map(|p| (p.offset, "textDocument/completion", serde_json::json!({}))),
            )
            .collect::<Vec<_>>();
        let replies = self
            .session
            .request_many(&self.path, &self.source, &offsets)?;
        let mut found = BTreeMap::<NodeId, Vec<(String, String)>>::new();
        let mut replies = replies.into_iter();
        for (binding, reply) in self.bindings.into_iter().zip(&mut replies) {
            if let Some(ty) = reply["contents"]["value"]
                .as_str()
                .and_then(|s| hover_type(s, &binding.name))
            {
                found
                    .entry(binding.node)
                    .or_default()
                    .push((binding.name, ty.to_owned()));
            }
        }
        let types = found
            .into_iter()
            .map(|(id, mut entries)| {
                let ty = if entries.len() == 1 {
                    entries.swap_remove(0).1
                } else {
                    entries
                        .into_iter()
                        .map(|(name, ty)| format!("{name}: {ty}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                (id, ty)
            })
            .collect();
        let choices = self
            .paths
            .into_iter()
            .zip(replies)
            .filter_map(|(path, reply)| Some((path.id, path.choices(&reply)?)))
            .collect();
        Ok(Analysis { types, choices })
    }
}

fn hover_type<'a>(markdown: &'a str, name: &str) -> Option<&'a str> {
    let name = name.trim_start_matches("r#");
    for block in markdown.split("```rust\n").skip(1) {
        let (code, _) = block.split_once("```")?;
        let line = code.trim();
        let Some((binding, ty)) = line.split_once(':') else {
            continue;
        };
        if binding
            .split_whitespace()
            .last()
            .map(|s| s.trim_start_matches("r#"))
            == Some(name)
        {
            let ty = ty.trim();
            return (!matches!(ty, "" | "_" | "{unknown}")).then_some(ty);
        }
    }
    None
}

fn bindings(graph: &Graph, preview: &Preview<'_>) -> Vec<Binding> {
    let mut points = BTreeMap::new();
    for (range, id) in preview.spans.entries() {
        let Some(node) = graph.nodes.get(&id) else {
            continue;
        };
        let get = node
            .syntax
            .as_ref()
            .is_some_and(|s| s.title.starts_with("Get · "));
        let name = if get {
            Some(node.value.as_str())
        } else {
            match &node.local_binding {
                Some(LocalBinding::Named {
                    rust_type, name, ..
                }) if rust_type.is_empty() || rust_type == "_" => Some(name.as_str()),
                Some(LocalBinding::Named { .. }) => continue,
                Some(LocalBinding::Pattern(_)) => None,
                None if local_name(node).is_some() => None,
                None => continue,
            }
        };
        let Some(code) = preview.code.get(range.clone()) else {
            continue;
        };
        let mut offset = 0;
        let mut in_pattern = get;
        for token in rustc_lexer::tokenize(code) {
            let start = offset;
            offset += token.len;
            let word = &code[start..offset];
            if word == "let" {
                in_pattern = true;
                continue;
            }
            if in_pattern && matches!(word, "=" | ";") {
                break;
            }
            if !in_pattern
                || !matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent)
                || matches!(word, "mut" | "ref" | "_")
                || name.is_some_and(|n| n != word)
            {
                continue;
            }
            let offset = range.start + start;
            if preview.spans.node_at(offset) == Some(id) {
                points.insert(
                    offset,
                    Binding {
                        node: id,
                        name: word.to_owned(),
                        offset,
                    },
                );
                if name.is_some() {
                    break;
                }
            }
        }
    }
    points.into_values().collect()
}

impl Inference {
    pub(super) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.key = None;
        self.checked = None;
        self.queued = None;
        self.result = Analysis::default();
        self.error = None;
    }

    fn poll(&mut self) {
        if let Some((key, rx)) = &self.worker {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(anyhow::anyhow!("Type analysis stopped"))
                }
            };
            if self.key == Some(*key) {
                match result {
                    Ok(result) => self.result = result,
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
            self.worker = None;
        }
    }
}

impl super::RustFiles {
    pub(in crate::app) fn inferred_types(&self) -> &Types {
        &self.inference.result.types
    }
    pub(in crate::app) fn inferred_type(&self, id: NodeId) -> Option<&str> {
        self.inference.result.types.get(&id).map(String::as_str)
    }
    pub(in crate::app) fn local_enums(&self) -> &[crate::canvas::ValueChoices] {
        let Some(file) = self.active.and_then(|i| self.files.get(i)) else {
            return &[];
        };
        self.current_function()
            .and_then(|f| file.functions.enum_values.get(f.module_path()))
            .map_or(&[], Vec::as_slice)
    }

    pub(in crate::app) fn choices_for(
        &self,
        id: NodeId,
        node: &crate::graph::Node,
    ) -> Option<&crate::canvas::ValueChoices> {
        crate::canvas::path_member(node)?;
        self.value_choices()
            .get(&id)
            .filter(|g| g.selected(node).is_some())
            .or_else(|| {
                self.value_choices()
                    .values()
                    .find(|g| g.selected(node).is_some())
            })
            .or_else(|| {
                self.local_enums()
                    .iter()
                    .find(|g| g.selected(node).is_some())
            })
    }

    pub(in crate::app) fn palette_values(&self) -> Vec<&crate::canvas::ValueChoices> {
        let mut groups: BTreeMap<_, _> = BTreeMap::new();
        for group in self
            .local_enums()
            .iter()
            .chain(self.value_choices().values())
        {
            groups
                .entry((&group.prefix, group.category, &group.ty))
                .or_insert(group);
        }
        groups.into_values().collect()
    }

    pub(in crate::app) fn graph_choices(
        &self,
        graph: &Graph,
    ) -> BTreeMap<NodeId, &crate::canvas::ValueChoices> {
        graph
            .nodes
            .iter()
            .filter_map(|(&id, node)| Some((id, self.choices_for(id, node)?)))
            .collect()
    }
    pub(in crate::app) fn value_choices(&self) -> &BTreeMap<NodeId, crate::canvas::ValueChoices> {
        &self.inference.result.choices
    }
}

impl Editor {
    pub(in crate::app) fn inferred_type(&self, id: NodeId) -> Option<&str> {
        self.rust_files.inferred_type(id)
    }

    pub(super) fn inference_status(&self) -> &str {
        let state = &self.rust_files.inference;
        if state.queued.is_some()
            || state
                .worker
                .as_ref()
                .is_some_and(|(key, _)| Some(*key) == state.key)
        {
            "Resolving…"
        } else {
            "Unknown"
        }
    }

    pub(in crate::app) fn update_local_types(&mut self, ctx: &egui::Context) {
        let state = &mut self.rust_files.inference;
        state.poll();
        if self.rust_files.active.is_none() && self.cargo_project.is_none() {
            if state.key.is_some() {
                state.invalidate();
            }
            self.rust_files.analyzer = None;
            return;
        }
        if let Some(wait) = state
            .checked
            .and_then(|t| DEBOUNCE.checked_sub(t.elapsed()))
        {
            ctx.request_repaint_after(wait);
            return;
        }
        let session = match self.analyzer_snapshot(ctx) {
            Ok(view) => view,
            Err(e) => {
                self.rust_files.inference.error = Some(format!("{e:#}"));
                return;
            }
        };
        self.rust_files.inference.checked = Some(Instant::now());
        let Some(index) = self.rust_files.active else {
            return;
        };
        let file = &self.rust_files.files[index];
        if !self
            .graph
            .nodes
            .values()
            .any(|n| local_name(n).is_some() || crate::canvas::path_member(n).is_some())
        {
            return;
        }
        let preview = match file.preview(self.active_rust_edit(index)) {
            Ok(preview) => preview,
            Err(error) => {
                self.rust_files.inference.key = None;
                self.rust_files.inference.result = Analysis::default();
                self.rust_files.inference.queued = None;
                self.rust_files.inference.error = Some(format!("{error:#}"));
                return;
            }
        };
        let mut hash = DefaultHasher::new();
        (
            self.rust_files.inference.generation,
            &file.identity,
            file.selected,
            preview.code.as_ref(),
        )
            .hash(&mut hash);
        for entry in preview.spans.entries() {
            entry.hash(&mut hash);
        }
        let key = hash.finish();
        if self.rust_files.inference.key != Some(key) {
            let bindings = bindings(&self.graph, &preview);
            let paths = members::paths(&self.graph, &preview);
            let job = (!bindings.is_empty() || !paths.is_empty()).then(|| Job {
                session,
                path: file.identity.clone(),
                source: preview.code.into_owned(),
                bindings,
                paths,
            });
            let state = &mut self.rust_files.inference;
            state.key = Some(key);
            state.result = Analysis::default();
            state.error = None;
            state.queued = job;
            ctx.request_repaint_after(DEBOUNCE);
            return;
        }
        let state = &mut self.rust_files.inference;
        if state.worker.is_none()
            && let Some(job) = state.queued.take()
        {
            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            match std::thread::Builder::new()
                .name("local-variable-types".into())
                .spawn(move || {
                    let _ = tx.send(job.run());
                    ctx.request_repaint();
                })
                .context("Could not start type analysis")
            {
                Ok(_) => state.worker = Some((key, rx)),
                Err(error) => state.error = Some(format!("{error:#}")),
            }
        }
    }
}
