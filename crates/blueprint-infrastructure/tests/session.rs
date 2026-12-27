use anyhow::{Context, Result};
use blueprint_application::{
    analysis::Analyzer, document::Document, plugins::Plugins, session::EditorSession,
};
use blueprint_domain::graph::Graph;
use blueprint_infrastructure::storage::Disk;
use std::fs;

#[test]
fn session_save_undo_redo_reopens_the_document_and_layout() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("lib.rs");
    let original = "fn value() -> i64 { 1 }\n";
    fs::write(&path, original)?;
    let mut s = EditorSession::new(Graph::empty(), Plugins::default(), Analyzer::default());
    s.install_document(Document::open(&path)?, Some(0))?;
    let before = s.graph.clone();
    s.graph
        .nodes
        .values_mut()
        .find(|n| n.value == "1")
        .context("missing literal")?
        .value = "42".into();
    assert!(s.checkpoint("Change value", vec![])?);
    s.save(
        blueprint_infrastructure::services().command_output,
        ([1., 2.], 1., None),
        None,
    )?;
    let saved = fs::read_to_string(&path)?;
    assert!(saved.contains("42"));
    assert_eq!(s.edit_history.undo_len(), 1);
    assert!(!s.graph_needs_save());
    fs::write(&path, "// external change")?;
    assert!(s.navigate_history(&Disk, false).is_err());
    assert_eq!(fs::read_to_string(&path)?, "// external change");
    assert_eq!(s.edit_history.undo_len(), 1);
    fs::write(&path, &saved)?;
    let undo = s.navigate_history(&Disk, false)?.context("undo")?;
    assert!(undo.reload_error.is_none());
    assert_eq!(s.document.as_ref().context("document")?.source, original);
    assert_eq!(s.graph, before);
    assert_eq!(fs::read_to_string(&path)?, original);
    let redo = s.navigate_history(&Disk, true)?.context("redo")?;
    assert!(redo.reload_error.is_none());
    assert_eq!(s.document.as_ref().context("document")?.source, saved);
    assert_eq!(s.graph, Document::open(&path)?.select_graph(0)?);
    Ok(())
}
