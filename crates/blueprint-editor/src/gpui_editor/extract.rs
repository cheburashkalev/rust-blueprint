use super::*;
use crate::NodeSpans;
use anyhow::ensure;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc,
};

use blueprint_application::extract as plan;
#[cfg(test)]
#[path = "extract_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct State {
    pending: Option<mpsc::Receiver<Result<plan::Plan>>>,
    preview: Option<plan::Plan>,
    graph: Option<Graph>,
    selected: BTreeSet<NodeId>,
    pub error: Option<String>,
}
impl State {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn poll(&mut self) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        let message = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Extraction worker stopped"))
            }
        };
        self.pending = None;
        match message {
            Ok(plan) => self.preview = Some(plan),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
        true
    }
    pub(super) fn current(&self, name: &str) -> Option<(&str, &str, &str, &[String])> {
        let p = self
            .preview
            .as_ref()
            .filter(|p| p.input.name == name.trim())?;
        Some((
            &p.input.source[p.input.range.clone()],
            &p.replacement,
            &p.definition,
            &p.risks,
        ))
    }
}

impl Editor {
    pub(super) fn begin_extraction(&mut self, name: &str, cx: &mut Context<Self>) -> Result<()> {
        ensure!(self.session.job.is_none(), "Stop Cargo before refactoring");
        let doc = self.session.document.as_ref().context("Open a Rust document")?;
        let mut ids = self.canvas_state.selection.clone();
        ids.extend(self.selected);
        let input = plan::selection(doc, self.session.function, &self.session.graph, &ids, name)?;
        let layout_warning = !self.session.graph.notes.is_empty()
            || !self.session.graph.folds.is_empty()
            || !self.session.graph.routes.is_empty()
            || !self.session.graph.bookmarks.is_empty();
        let snapshot = self.session
            .analyzer
            .snapshot(&doc.path, &input.source, doc.revision().value())?;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("extract-function".into())
            .spawn(move || {
                let result=plan::request(&snapshot,input).map(|mut plan|{
                    if layout_warning {
                        plan.risks.push("New helper uses a fresh layout. Notes, groups, bookmarks and bends on replaced nodes may be lost. Undo restores them.".into());
                    }
                    plan
                });
                let _ = tx.send(result);
            })?;
        self.extract = State {
            pending: Some(rx),
            graph: Some(self.session.graph.clone()),
            selected: ids,
            ..Default::default()
        };
        self.watch_jobs(cx);
        Ok(())
    }
    pub(super) fn apply_extraction(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let mut selected = self.canvas_state.selection.clone();
        selected.extend(self.selected);
        ensure!(
            selected == self.extract.selected,
            "Selection changed. Preview again."
        );
        let name = self.field.read(cx).value().trim();
        let p = self
            .extract
            .preview
            .as_ref()
            .context("Preview the extraction first")?;
        ensure!(
            self.form == Some(Form::Extract)
                && self.session.job.is_none()
                && name == p.input.name
                && self.extract.graph.as_ref() == Some(&self.session.graph),
            "Graph or name changed. Preview again."
        );
        let doc = self.session.document.as_mut().context("File closed")?;
        doc.check_snapshot()?;
        ensure!(
            doc.identity == p.input.path
                && self.session.function == p.input.function
                && doc.preview(self.session.function, &self.session.graph)? == p.input.source,
            "The caller changed. Preview again."
        );
        let parsed = project::reverse::Functions::parse(&p.updated)?;
        let caller = parsed.items.get(self.session.function).context("Caller missing")?;
        let (mut graph, spans) = caller.graph_with_spans(&p.updated)?;
        let base = caller.body_range().context("Caller has no body")?.start;
        let mut absolute = spans.clone();
        absolute.shift(base);
        let call = absolute.node_at(p.call_at);
        let prior = doc.source_spans(self.session.function, &self.session.graph)?;
        preserve_layout(&self.session.graph, &prior, &mut graph, &absolute, p, call);
        graph.validate_saved()?;
        let before = doc.snapshot();
        doc.save_rendered(
            self.session.function,
            &graph,
            (self.pan, self.zoom, call),
            (p.updated.clone(), spans),
        )?;
        let files = doc.edits_since(before)?;
        let _ = self.session
            .analyzer
            .sync(&doc.path, &doc.source, doc.revision().value());
        self.panel = Default::default();
        self.session.graph = graph.clone();
        self.session.baseline = graph;
        self.canvas_state = Default::default();
        self.selected = call;
        self.form = None;
        self.status = format!("Extracted {} · Undo with Ctrl+Z", p.input.name);
        self.extract = Default::default();
        self.record_change("Extract function", files);
        self.refresh_project_symbols();
        self.refresh_calls();
        if call.is_some() {
            self.frame_selection();
        }
        Ok(())
    }
}

// Unchanged fragments keep their layout by source position. Matching only
// text would swap identical literals or references after the selection.
fn preserve_layout(
    old: &Graph,
    old_spans: &NodeSpans,
    new: &mut Graph,
    new_spans: &NodeSpans,
    p: &plan::Plan,
    call: Option<NodeId>,
) {
    let range = &p.input.range;
    let delta = p.replacement.len() as isize - range.len() as isize;
    let positions: BTreeMap<_, _> = new_spans
        .entries()
        .map(|(r, id)| ((r.start, r.end), id))
        .collect();
    let mut remap = BTreeMap::from([(NodeId(0), NodeId(0))]);
    let mut taken = BTreeSet::from([NodeId(0)]);
    let mut anchor = None;
    for (r, id) in old_spans.entries() {
        if id == NodeId(0) {
            continue;
        }
        if range.start <= r.start && r.end <= range.end {
            if let Some(n) = old.nodes.get(&id) {
                anchor.get_or_insert(n.position);
            }
            continue;
        }
        let start = if r.start >= range.end {
            r.start.saturating_add_signed(delta)
        } else {
            r.start
        };
        let end = if r.end >= range.end {
            r.end.saturating_add_signed(delta)
        } else {
            r.end
        };
        if let Some(&next) = positions.get(&(start, end))
            && !remap.contains_key(&id)
            && taken.insert(next)
        {
            remap.insert(id, next);
        }
    }
    for (&id, &next) in &remap {
        if let (Some(a), Some(b)) = (old.nodes.get(&id), new.nodes.get_mut(&next)) {
            b.position = a.position;
            if let Some(note) = old.notes.get(&id) {
                new.notes.insert(next, note.clone());
            }
        }
    }
    if let Some(id) = call
        && let Some(pos) = anchor
        && let Some(node) = new.nodes.get_mut(&id)
    {
        node.position = pos;
    }
    new.frames = old.frames.clone();
    new.bookmarks = old.bookmarks.clone();
    for b in &mut new.bookmarks {
        b.node = b.node.and_then(|id| remap.get(&id).copied());
    }
    for fold in &old.folds {
        let mut f = fold.clone();
        f.members = fold
            .members
            .iter()
            .filter_map(|id| remap.get(id).copied())
            .collect();
        if f.members.len() == fold.members.len() {
            new.folds.push(f);
        }
    }
    for route in &old.routes {
        let mut r = route.clone();
        if let (Some(&a), Some(&b)) = (remap.get(&r.link.from.node), remap.get(&r.link.to.node)) {
            r.link.from.node = a;
            r.link.to.node = b;
            if new.links.contains(&r.link) {
                new.routes.push(r);
            }
        }
    }
}
