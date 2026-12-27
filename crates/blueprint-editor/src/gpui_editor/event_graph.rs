use super::Editor;
pub(super) use blueprint_application::event_graph::Entry;
use blueprint_application::event_graph::build;

impl Editor {
    pub(super) fn refresh_event_graph(&mut self) {
        let entries = self
            .session
            .project
            .as_ref()
            .map_or_else(Vec::new, |project| {
                let current = self
                    .session
                    .document
                    .as_ref()
                    .map(|document| (document, self.session.function, self.session.graph()));
                build(self.services.documents, project, current)
            });
        self.sidebar.event_entries = entries;
    }
}
