use super::{Editor, Tab, analyzer::ReferenceLocation};
use anyhow::Context as _;

pub(super) use blueprint_application::analysis::references::{GraphReference, TypeIdentity};

impl Editor {
    pub(super) fn collect_graph_references(
        &mut self,
        locations: Vec<ReferenceLocation>,
    ) -> anyhow::Result<()> {
        self.graph_references = self.session.collect_graph_references(
            self.services.documents,
            locations,
            self.reference_type.as_ref(),
        )?;
        self.show_tab(Tab::References);
        Ok(())
    }

    pub(super) fn open_graph_reference(&mut self, index: usize) -> anyhow::Result<()> {
        let reference = self
            .graph_references
            .get(index)
            .context("Reference result no longer exists")?;
        let path = reference.path.clone();
        let function = reference.function;
        let node = reference.node;
        let same_document = self.session
            .document
            .as_ref()
            .is_some_and(|document| self.services.documents.canonicalize(&document.path).ok().as_ref() == Some(&path));
        if !same_document || self.session.function != function {
            self.open_source(&path, Some(function))?;
        }
        anyhow::ensure!(
            self.session.document.as_ref().is_some_and(|document| {
                self.services.documents.canonicalize(&document.path).ok().as_ref() == Some(&path)
            }) && self.session.function == function,
            "Could not open the graph containing this reference"
        );
        anyhow::ensure!(
            self.session.graph().nodes.contains_key(&node),
            "The referenced node is no longer in this graph"
        );
        self.selected = Some(node);
        self.canvas_state.selection.clear();
        let position = self.session.graph().nodes[&node].position;
        self.pan = [
            self.bounds[0] * 0.5 - position[0] * self.zoom,
            self.bounds[1] * 0.5 - position[1] * self.zoom,
        ];
        self.reveal_pane(crate::gpui_editor::dock::Pane::Blueprint);
        Ok(())
    }
}
