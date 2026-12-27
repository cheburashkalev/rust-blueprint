use anyhow::{Context, Result, ensure};
use blueprint_application::{
    analysis::Analyzer,
    history::{FileEdit, apply_files},
    plugins::Plugins,
    ports::DocumentStore,
    session::EditorSession,
};
use blueprint_domain::graph::{Graph, NodeId};
use std::sync::Mutex;

#[derive(Default)]
struct MemoryStore {
    writes: Mutex<Vec<String>>,
    fail_rollback: bool,
}

impl DocumentStore for MemoryStore {
    fn read(&self, _: &std::path::Path) -> std::io::Result<Vec<u8>> {
        Err(std::io::ErrorKind::NotFound.into())
    }
    fn canonicalize(&self, path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
        Ok(path.to_owned())
    }
    fn is_file(&self, _: &std::path::Path) -> bool { false }
    fn save_document(&self, _: blueprint_application::ports::SaveDocument<'_>) -> Result<()> {
        anyhow::bail!("document save was not expected in the history fixture")
    }
    fn recover_document(&self, _: &std::path::Path, _: blueprint_application::ports::ValidateRecovery) -> Result<()> { Ok(()) }

    fn check(&self, edit: &FileEdit, _: bool) -> Result<()> {
        ensure!(edit.path.to_str() != Some("conflict"), "conflict");
        Ok(())
    }
    fn write(&self, edit: &FileEdit, redo: bool) -> Result<()> {
        let name = edit.path.to_string_lossy();
        self.writes
            .lock()
            .map_err(|_| anyhow::anyhow!("poisoned"))?
            .push(format!("{name}:{redo}"));
        ensure!(name != "broken", "write failed");
        ensure!(
            !self.fail_rollback || name != "first" || redo,
            "rollback failed"
        );
        Ok(())
    }
}
fn edit(path: &str) -> FileEdit {
    FileEdit {
        path: path.into(),
        before: Some("old".into()),
        after: "new".into(),
    }
}
fn session() -> EditorSession {
    EditorSession::new(Graph::demo(), Plugins::default(), Analyzer::default())
}

#[test]
fn conflict_is_detected_before_any_write() -> Result<()> {
    let store = MemoryStore::default();
    let mut session = session();
    session.disconnect(session.graph.links[1]);
    session.checkpoint("edit", vec![edit("first"), edit("conflict")])?;
    let edited = session.graph.clone();
    assert!(session.navigate_history(&store, false).is_err());
    assert_eq!(session.graph, edited);
    assert_eq!(session.edit_history.undo_len(), 1);
    assert_eq!(session.edit_history.redo_len(), 0);
    assert!(store.writes.into_inner().ok().context("writes")?.is_empty());
    Ok(())
}

#[test]
fn rollback_reverses_prior_writes_and_reports_failures() -> Result<()> {
    for fail_rollback in [false, true] {
        let store = MemoryStore {
            fail_rollback,
            ..Default::default()
        };
        let error = apply_files(
            &store,
            &[edit("first"), edit("second"), edit("broken")],
            true,
        )
        .err()
        .context("expected failure")?;
        assert_eq!(
            store.writes.into_inner().ok().context("writes")?,
            [
                "first:true",
                "second:true",
                "broken:true",
                "second:false",
                "first:false"
            ]
        );
        assert!(format!("{error:#}").contains("write failed"));
        assert_eq!(
            format!("{error:#}").contains("rollback failed"),
            fail_rollback
        );
    }
    Ok(())
}

#[test]
fn layout_and_wiring_are_distinct_history_commands() -> Result<()> {
    let store = MemoryStore::default();
    let mut s = session();
    let original = s.graph.clone();
    s.graph
        .nodes
        .get_mut(&NodeId(1))
        .context("missing node")?
        .position = [10., 20.];
    assert!(!s.checkpoint("Move", vec![])?);
    let connected = s.graph.clone();
    let link = s.graph.links[1];
    s.disconnect(link);
    assert!(s.checkpoint("Disconnect", vec![])?);
    let disconnected = s.graph.clone();
    s.navigate_history(&store, false)?;
    assert_eq!(s.graph, connected);
    s.navigate_history(&store, false)?;
    assert_eq!(s.graph, original);
    s.navigate_history(&store, true)?;
    s.navigate_history(&store, true)?;
    assert_eq!(s.graph, disconnected);
    let plan = s.plan_wire(link, None, None)?;
    s.apply_wire(plan, None);
    assert!(s.checkpoint("Connect", vec![])?);
    assert!(s.graph.links.contains(&link));
    Ok(())
}

#[test]
fn stale_check_does_not_overwrite_the_edited_session() -> Result<()> {
    use blueprint_application::{checks::Phase, project::CHECK_PASSED};
    let mut s = session();
    s.checks.start(true);
    s.graph.notes.insert(NodeId(1), "draft".into());
    assert!(!s.checkpoint("Annotate", vec![])?);
    assert_eq!(s.checks.cargo, Phase::Stale);
    assert!(!s.checks.accepts_results());
    s.checks.finish(Some(CHECK_PASSED));
    assert_eq!(s.checks.cargo, Phase::Stale);
    s.checks.start(true);
    s.checks.finish(Some(CHECK_PASSED));
    assert_eq!(s.checks.cargo, Phase::Passed);
    Ok(())
}
