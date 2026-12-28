//! A diagnostic is tied to the checked text, never to an unverified line number.
mod panel;
pub(super) mod preview;
pub(super) use panel::Panel;
use super::*;
use crate::{
    NodeSpans,
    graph::Pin,
};
use anyhow::ensure;
#[cfg(test)]
use std::fs;

#[derive(Default)]
pub(super) struct Focus {
    pub node: Option<NodeId>,
    comparison: Option<preview::Comparison>,
    auxiliary: Option<panel::Target>,
    pub index: Option<usize>,
    pub pin: Option<(bool, Pin)>,
    pub view: Option<source::SourceView>,
    pub showing: bool,
    pub caption: String,
    pub excerpt: String,
    pub preview: Option<Preview>,
}
use blueprint_application::analysis::diagnostics::{Preview, mapped_pin};

impl Editor {
    pub(super) fn select_local_issue(&mut self, id: NodeId) {
        if !self.session.graph().nodes.contains_key(&id) {
            return;
        }
        self.problem = Focus::default();
        let mut invalid = self.session.graph()
            .links
            .iter()
            .filter(|l| l.to.node == id && self.session.graph().check_link(**l).is_err());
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
        let Some(target) = self.session.prepare_problem_location(self.services.documents, &issue)? else {
            self.problem = focus;
            self.show_tab(Tab::Problems);
            return Ok(());
        };
        let blueprint_application::analysis::diagnostics::ProblemLocation {
            path, text, range, line, caption, excerpt, function,
        } = target;
        focus.excerpt = excerpt;
        focus.caption = caption;
        let mut spans = NodeSpans::default();
        let mut mapped = false;
        let mut editable = false;
        if let Some(target) = function {
            let here = self.session.document.as_ref().is_some_and(|d| d.identity == path);
            let change = !here || target.is_some_and(|i| i != self.session.function);
            if change {
                let bookmark = self.session.document.as_ref().and_then(|d| {
                    let id = self.selected.or_else(|| {
                        self.session.graph()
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
                    .source_spans(self.session.function, self.session.graph())
                    .unwrap_or_default();
                self.canvas_state.selection.clear();
                self.clear_comments();
                self.selected = spans
                    .node_at(range.start)
                    .filter(|id| self.session.graph().nodes.contains_key(id));
                if let Some(id) = self.selected {
                    if let Some(location) =
                        super::visual_macros::diagnostic_location(self.session.graph(), id)
                    {
                        focus.caption.push_str(&format!(" · {location}"));
                    }
                    focus.pin = mapped_pin(self.session.graph(), &spans, &range, id);
                    if let Some((output, pin)) = focus.pin {
                        self.selected = Some(pin.node);
                        if let Some((name, _)) = self.session.graph()
                            .nodes
                            .get(&pin.node)
                            .and_then(|node| node.pin(pin.slot, output))
                        {
                            focus
                                .caption
                                .push_str(&format!(" · #{} · {name}", pin.node.0));
                        }
                    }
                    focus.node = self.selected;
                    self.frame_selection();
                    mapped = true;
                }
            }
        }
        ensure!(
            self.session.problems.get(index) == Some(&issue),
            "Diagnostic expired. Run Check again."
        );
        if editable && !issue.suggestions.is_empty() {
            focus.preview = self.session.problem_preview(index, &text);
            if let (Some(fix), Some(doc)) = (&focus.preview, &self.session.document)
                && let Some((before, graph, after)) = fix.graph_change(doc, self.session.function, &spans)
            {
                focus.comparison = preview::Comparison::new(self.session.graph(), before, &graph, after);
            }
        }
        focus.view = Some(source::SourceView::diagnostic(
            text,
            spans,
            range,
            line - 1,
        ));
        focus.showing = !mapped && focus.preview.is_none();
        self.show_tab(if focus.showing {
            Tab::Source
        } else {
            Tab::Problems
        });
        if focus.preview.is_some()
            && self.settings.dock.zone(dock::Pane::Problems) == dock::Zone::Bottom
            && !self.floating.contains_key(&dock::Pane::Problems)
            && self.settings.bottom_height < 320.
        {
            self.settings.bottom_height = 352.;
        }
        self.problem = focus;
        Ok(())
    }

    pub(super) fn apply_problem_fix(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let view = self.problem.view.as_ref().context("Preview expired")?;
        let preview = self.problem.preview.as_ref().context("Preview expired")?;
        let index = self.problem.index.context("No selected diagnostic")?;
        self.session.apply_problem_fix(self.services.documents, index, &view.text, preview)?;
        self.source_view = None;
        self.selected = None;
        self.canvas_state.selection.clear();
        self.clear_diagnostic_views();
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
