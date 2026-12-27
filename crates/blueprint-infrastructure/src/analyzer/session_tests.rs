#[cfg(test)]
mod tests {
    use blueprint_application::analyzer::{Session,Snapshot,session::Documents};
    use anyhow::{Context,Result};
    use std::sync::Arc;
    use serde_json::json;
    use std::fs;

    #[test]
    fn one_process_tracks_unsaved_sibling_edits_and_closes_buffers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let main = "mod api;\nfn main() { let value = api::answer(); dbg!(value); }\n";
        let original = "pub fn answer() -> bool { true }\n";
        crate::project::write_project(main, dir.path(), &Default::default())?;
        let root = dir.path().canonicalize()?;
        let path = root.join("src/main.rs");
        let api = root.join("src/api.rs");
        fs::write(&api, original)?;
        let mut session = Session::start_with_wake(crate::analyzer::connect, root, None, Arc::new(|| {}))?;
        let mut docs =
            Documents::from([(path.clone(), main.into()), (api.clone(), original.into())]);
        session.sync(docs.clone())?;
        let pid = |session: &Session| -> Result<u32> {
            session.process_id()
        };
        let hover = |view: &Snapshot, source: &str| -> Result<String> {
            let result = view.request(
                &path,
                source,
                source.find("value").context("no binding")?,
                "textDocument/hover",
                json!({}),
            )?;
            Ok(result["contents"]["value"]
                .as_str()
                .context("missing hover text")?
                .into())
        };
        assert!(hover(&session.view, main)?.contains("value: bool"));
        let first = pid(&session)?;
        docs.insert(
            api.clone(),
            "// 🦀\r\npub fn answer() -> u16 { 42 }\r\n".into(),
        );
        session.sync(docs.clone())?;
        assert!(hover(&session.view, main)?.contains("value: u16"));
        let offset = main.find("answer").context("missing function call")?;
        let def =
            session
                .view
                .request(&path, main, offset, "textDocument/definition", json!({}))?;
        assert!(def.to_string().contains("api.rs"), "{def}");
        let edit = session.view.request(
            &path,
            main,
            offset,
            "textDocument/rename",
            json!({"newName":"answer_count"}),
        )?;
        assert!(edit.to_string().contains("answer_count"), "{edit}");
        assert!(
            hover(&session.view, "mod api; fn main() { let value = 1u8; }")?.contains("value: u8")
        );
        assert!(hover(&session.view, main)?.contains("value: u16"));
        docs.remove(&api);
        session.sync(docs)?;
        assert!(hover(&session.view, main)?.contains("value: bool"));
        assert_eq!(fs::read_to_string(api)?, original);
        assert_eq!(pid(&session)?, first);
        let closed = session.view.clone();
        drop(session);
        assert!(hover(&closed, main).is_err());
        Ok(())
    }

    #[test]
    fn snapshot_stamp_tracks_document_revision() -> Result<()> {
        let dir = tempfile::tempdir()?;
        crate::project::write_project("fn main() {}\n", dir.path(), &Default::default())?;
        let root = dir.path().canonicalize()?;
        let path = root.join("src/main.rs");
        let source = "fn main() { let x = 1; }\n";
        fs::write(&path, source)?;
        let mut session = Session::start_with_wake(crate::analyzer::connect, root, None, Arc::new(|| {}))?;
        // Sync at revision 7; the snapshot stamp must carry that revision so a
        // caller can detect that the document moved on.
        session.sync_with_revision(Documents::from([(path.clone(), Arc::from(source))]), 7)?;
        assert_eq!(session.view.stamp().revision, 7);
        // A later sync at a higher revision updates the stamp.
        session.sync_with_revision(
            Documents::from([(path.clone(), Arc::from("fn main() { let x = 2; }\n"))]),
            8,
        )?;
        assert_eq!(session.view.stamp().revision, 8);
        assert!(7 < session.view.stamp().revision);
        Ok(())
    }
}
