use super::*;
use anyhow::ensure;
use std::{collections::BTreeSet, sync::mpsc};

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
        let mut ids = self.canvas_state.selection.clone();
        ids.extend(self.selected);
        let rx = self
            .session
            .request_extraction(self.services.documents, &ids, name)?;
        self.extract = State {
            pending: Some(rx),
            graph: Some(self.session.graph().clone()),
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
                && self.extract.graph.as_ref() == Some(self.session.graph()),
            "Graph or name changed. Preview again."
        );
        let applied =
            self.session
                .apply_extraction(self.services.documents, p, self.pan, self.zoom)?;
        let call = applied.call;
        self.panel = Default::default();
        self.canvas_state = Default::default();
        self.selected = call;
        self.form = None;
        self.status = format!("Extracted {} · Undo with Ctrl+Z", p.input.name);
        self.extract = Default::default();
        self.find.close();
        self.source_view = None;
        if applied.source_changed {
            self.clear_diagnostic_views();
        }
        self.refresh_node_issues();
        if self.sidebar.event_graph {
            self.refresh_event_graph();
        }
        self.refresh_project_symbols();
        self.refresh_calls();
        if call.is_some() {
            self.frame_selection();
        }
        Ok(())
    }
}
