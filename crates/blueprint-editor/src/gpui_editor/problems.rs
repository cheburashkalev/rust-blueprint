//! A diagnostic is tied to the checked text, never to an unverified line number.
use super::*;
use crate::{
    NodeSpans,
    graph::{Pin, Signal},
};
use anyhow::ensure;
use std::{fs, ops::Range};

#[derive(Default)]
pub(super) struct Focus {
    pub scroll: gpui::ScrollHandle,
    pub index: Option<usize>,
    pub pin: Option<(bool, Pin)>,
    pub view: Option<source::SourceView>,
    pub showing: bool,
    pub caption: String,
    pub excerpt: String,
    pub preview: Option<Preview>,
}
pub(super) struct Preview {
    pub before: String,
    pub after: String,
    pub message: String,
    pub applicable: bool,
    range: Range<usize>,
    replacement: String,
}

fn mapped_pin(
    graph: &Graph,
    spans: &NodeSpans,
    range: &Range<usize>,
    id: NodeId,
) -> Option<(bool, Pin)> {
    let mut invalid = graph.links.iter().filter(|link| {
        (link.to.node == id || link.from.node == id) && graph.check_link(**link).is_err()
    });
    if let Some(link) = invalid.next()
        && invalid.next().is_none()
    {
        return Some((false, link.to));
    }
    // A mapped expression feeding exactly one argument identifies that input.
    let mut targets = graph.links.iter().filter(|l| {
        l.from.node == id
            && graph
                .nodes
                .get(&id)
                .and_then(|n| n.pin(l.from.slot, true))
                .is_some_and(|(_, s)| s != Signal::Flow)
            && spans
                .entries()
                .any(|(r, n)| n == l.to.node && r.contains(&range.start))
    });
    if let Some(link) = targets.next()
        && targets.next().is_none()
    {
        return Some((false, link.to));
    }
    let node = graph.nodes.get(&id)?;
    let mut outputs = (0..node.pin_count(true))
        .filter(|&i| node.pin(i, true).is_some_and(|(_, s)| s != Signal::Flow));
    let slot = outputs.next()?;
    outputs
        .next()
        .is_none()
        .then_some((true, Pin { node: id, slot }))
}

impl Editor {
    pub(super) fn select_local_issue(&mut self, id: NodeId) {
        if !self.session.graph.nodes.contains_key(&id) {
            return;
        }
        self.problem = Focus::default();
        let mut invalid = self.session
            .graph
            .links
            .iter()
            .filter(|l| l.to.node == id && self.session.graph.check_link(**l).is_err());
        if let Some(link) = invalid.next()
            && invalid.next().is_none()
        {
            self.problem.pin = Some((false, link.to));
        }
        self.clear_comments();
        self.canvas_state.selection.clear();
        self.selected = Some(id);
        self.frame_selection();
        self.show_tab(Tab::Problems);
    }

    pub(super) fn next_problem(&mut self) -> Result<()> {
        if self.session.problems.is_empty() {
            let local = self.session.graph.http_issues(&self.session.handlers);
            ensure!(!local.is_empty(), "No node diagnostics");
            let i = self
                .selected
                .and_then(|id| local.iter().position(|(n, _)| *n == id))
                .map_or(0, |i| (i + 1) % local.len());
            self.select_local_issue(local[i].0);
            return Ok(());
        }
        let i = self
            .problem
            .index
            .map_or(0, |i| (i + 1) % self.session.problems.len());
        self.open_problem(i)
    }
    pub(super) fn open_problem(&mut self, index: usize) -> Result<()> {
        let issue = self.session
            .problems
            .get(index)
            .context("Diagnostic expired. Run Check again.")?
            .clone();
        ensure!(
            !self.session.graph_needs_save(),
            "Save changes and run Check again."
        );
        let mut focus = Focus {
            index: Some(index),
            ..Default::default()
        };
        let Some(loc) = issue.location.as_ref().filter(|l| !l.generated) else {
            self.problem = focus;
            self.show_tab(Tab::Problems);
            return Ok(());
        };
        let path = loc.path.canonicalize()?;
        let text = fs::read_to_string(&path)?;
        let range = loc
            .checked_range(&text)
            .context("Source changed. Run Check again.")?;

        focus.excerpt = text
            .lines()
            .nth(loc.line - 1)
            .unwrap_or_default()
            .to_string();
        let root = self.session
            .project
            .as_ref()
            .and_then(|p| p.workspace_root.canonicalize().ok());
        let internal = root.as_ref().is_some_and(|root| path.starts_with(root));
        let display = root
            .as_ref()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(&path);
        focus.caption = format!(
            "{} · {}:{} · {}",
            display.display(),
            loc.line,
            loc.column,
            issue.code.as_deref().unwrap_or(issue.severity.label())
        );
        let mut spans = NodeSpans::default();
        let mut mapped = false;
        let mut editable = false;
        if internal && let Ok(doc) = Document::for_search(&path) {
            ensure!(doc.source == text, "Source changed. Run Check again.");
            let target = doc
                .functions
                .items
                .iter()
                .enumerate()
                .filter(|(_, f)| f.item_range.contains(&range.start))
                .min_by_key(|(_, f)| f.item_range.len())
                .map(|(i, _)| i);
            let here = self.session.document.as_ref().is_some_and(|d| d.identity == path);
            let change = !here || target.is_some_and(|i| i != self.session.function);
            if change {
                let bookmark = self.session.document.as_ref().and_then(|d| {
                    let id = self.selected.or_else(|| {
                        self.session.graph
                            .nodes
                            .iter()
                            .find(|(_, n)| n.kind == Kind::Start)
                            .map(|(id, _)| *id)
                    })?;
                    Some((d.path.clone(), self.session.function, id))
                });
                self.open_source(&path, target)?;
                ensure!(
                    self.session.document.as_ref().is_some_and(|d| d.identity == path)
                        && target.is_none_or(|i| i == self.session.function),
                    "Navigation cancelled"
                );
                if let Some(previous) = bookmark {
                    self.session.navigation.push(previous);
                }
            }
            let current = self.session.document.as_ref().context("No active file")?;
            ensure!(
                current.source == text && !self.session.graph_needs_save(),
                "Document changed. Run Check again."
            );
            editable = current.read_only_reason().is_none();
            if target.is_some() {
                spans = current
                    .source_spans(self.session.function, &self.session.graph)
                    .unwrap_or_default();
                self.canvas_state.selection.clear();
                self.clear_comments();
                self.selected = spans
                    .node_at(range.start)
                    .filter(|id| self.session.graph.nodes.contains_key(id));
                if let Some(id) = self.selected {
                    if let Some(location) =
                        super::visual_macros::diagnostic_location(&self.session.graph, id)
                    {
                        focus.caption.push_str(&format!(" · {location}"));
                    }
                    focus.pin = mapped_pin(&self.session.graph, &spans, &range, id);
                    if let Some((output, pin)) = focus.pin {
                        self.selected = Some(pin.node);
                        if let Some((name, _)) = self.session
                            .graph
                            .nodes
                            .get(&pin.node)
                            .and_then(|node| node.pin(pin.slot, output))
                        {
                            focus
                                .caption
                                .push_str(&format!(" · #{} · {name}", pin.node.0));
                        }
                    }
                    self.frame_selection();
                    mapped = true;
                }
            }
        }
        ensure!(
            self.session.problems.get(index) == Some(&issue),
            "Diagnostic expired. Run Check again."
        );
        focus.view = Some(source::SourceView::diagnostic(
            text,
            spans,
            range,
            loc.line - 1,
        ));
        if editable && !issue.suggestions.is_empty() {
            focus.preview =
                self.problem_preview(index, focus.view.as_ref().context("Source missing")?);
        }
        focus.showing = !mapped && focus.preview.is_none();
        self.show_tab(if focus.showing {
            Tab::Source
        } else {
            Tab::Problems
        });
        self.problem = focus;
        Ok(())
    }

    fn problem_preview(&self, index: usize, view: &source::SourceView) -> Option<Preview> {
        let doc = self.session.document.as_ref()?;
        let issue = self.session.problems.get(index)?;
        let (suggestion, range) = issue
            .suggestions
            .iter()
            .filter(|s| !s.site.generated && s.site.matches_file(&doc.path, &doc.identity))
            .filter_map(|s| Some((s, s.site.checked_range(&view.text)?)))
            .max_by_key(|(s, _)| s.automatic)?;
        let start = view.text[..range.start].rfind('\n').map_or(0, |p| p + 1);
        let end = view.text[range.end..]
            .find('\n')
            .map_or(view.text.len(), |p| p + range.end);
        let before = view.text[start..end].to_string();
        let mut after = before.clone();
        after.replace_range(
            range.start - start..range.end - start,
            &suggestion.replacement,
        );
        Some(Preview {
            before,
            after,
            message: suggestion.message.clone(),
            applicable: suggestion.automatic,
            range,
            replacement: suggestion.replacement.clone(),
        })
    }

    pub(super) fn apply_problem_fix(&mut self, cx: &mut Context<Self>) -> Result<()> {
        ensure!(
            self.session.job.is_none() && !self.session.graph_needs_save(),
            "Finish checking and save changes first"
        );
        let doc = self.session.document.as_ref().context("Open a document")?;
        doc.check_snapshot()?;
        let view = self.problem.view.as_ref().context("Preview expired")?;
        ensure!(view.text == doc.source, "Source changed. Check again.");
        let index = self.problem.index.context("No selected diagnostic")?;
        let fix = self
            .problem_preview(index, view)
            .context("Suggestion expired")?;
        ensure!(
            fix.applicable
                && self
                    .problem
                    .preview
                    .as_ref()
                    .is_some_and(|p| p.range == fix.range && p.replacement == fix.replacement),
            "Refresh the preview first"
        );
        let mut after = doc.source.clone();
        after.replace_range(fix.range, &fix.replacement);
        let path = doc.identity.clone();
        let mut tx = files::review_commit(self.services.documents,
            vec![(path.clone(), doc.source.clone(), after)],
            vec![],
            |_| true,
            "Apply compiler suggestion",
        )?
        .context("Edit cancelled")?;
        tx.graph_before = Some(self.session.graph.clone());
        let updated =
            Document::open(&path).and_then(|doc| Ok((doc.select_graph(self.session.function)?, doc)));
        let (graph, doc) = match updated {
            Ok(updated) => updated,
            Err(error) => {
                history::apply_files(self.services.documents, &tx.files, false)?;
                return Err(error);
            }
        };
        tx.graph_after = Some(graph.clone());
        self.session.graph = graph.clone();
        self.session.baseline = graph.clone();
        self.session.previous = graph;
        self.session.document = Some(doc);
        self.source_view = None;
        self.selected = None;
        self.canvas_state.selection.clear();
        self.session.edit_history.record(tx);
        self.invalidate_checks();
        self.refresh_project_symbols();
        self.refresh_calls();
        self.execute(true, cx);
        self.show_tab(Tab::Problems);
        Ok(())
    }
}

#[cfg(test)]
#[path = "problem_tests.rs"]
mod tests;
