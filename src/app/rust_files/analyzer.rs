use crate::analyzer::session;
pub(super) use crate::analyzer::{Position, Session, Snapshot};
use anyhow::{Context, Result};
use std::path::Path;

impl super::Editor {
    pub(super) fn analyzer_snapshot(&mut self, ctx: &eframe::egui::Context) -> Result<Snapshot> {
        if self.rust_files.active.is_some() {
            self.rust_files.definition.close_scratch();
        }
        let path = self
            .rust_files
            .active
            .map(|index| &self.rust_files.files[index].identity);
        let cargo_root = self
            .cargo_project
            .as_ref()
            .and_then(|p| p.root().canonicalize().ok())
            .filter(|root| path.is_none_or(|p| p.starts_with(root)))
            .or_else(|| {
                path?
                    .ancestors()
                    .find(|p| p.join("Cargo.toml").is_file())
                    .map(Path::to_owned)
            });
        let detached = path.filter(|_| cargo_root.is_none()).cloned();
        let root = cargo_root
            .or_else(|| path?.parent().map(Path::to_owned))
            .context("Missing source directory")?;
        if self
            .rust_files
            .analyzer
            .as_ref()
            .is_none_or(|s| s.root != root || s.detached != detached)
        {
            let session = Session::start(root, detached, ctx.clone())?;
            if path.is_none() {
                session.warm()?;
            }
            self.rust_files.analyzer = Some(session);
            self.rust_files.inference.invalidate();
        }
        let session = self
            .rust_files
            .analyzer
            .as_ref()
            .context("Missing analyzer session")?;
        let mut docs = session::Documents::new();
        for (index, file) in self.rust_files.files.iter().enumerate() {
            if !file.identity.starts_with(&session.root)
                || session
                    .detached
                    .as_ref()
                    .is_some_and(|p| *p != file.identity)
            {
                continue;
            }
            let edit = self.active_rust_edit(index);
            let dirty = edit.is_some() || file.dirty();
            let draft = if dirty {
                file.render_excluding(edit, None).ok()
            } else {
                None
            };
            let text = match draft.as_deref() {
                Some(text) => text,
                None if dirty => session.view.text(&file.identity).unwrap_or(&file.source),
                None => &file.source,
            };
            docs.insert(
                file.identity.clone(),
                session.view.shared_text(&file.identity, text),
            );
        }
        let session = self
            .rust_files
            .analyzer
            .as_mut()
            .context("Missing analyzer session")?;
        if session.sync(docs)? {
            self.rust_files.inference.invalidate();
        }
        Ok(session.view.clone())
    }

    pub(in crate::app) fn analyzer_status(&self) -> Option<String> {
        self.rust_files
            .analyzer
            .as_ref()
            .map(Session::status)
            .or_else(|| self.rust_files.definition.scratch_status())
    }
    pub(in crate::app) fn restart_analyzer(&mut self) {
        self.rust_files.analyzer = None;
        self.rust_files.definition.close_scratch();
        self.rust_files.inference.invalidate();
    }
}
