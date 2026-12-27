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
    s.install_document(&Disk, Document::open_with(&Disk, &path)?, Some(0))?;
    let before = s.graph.clone();
    s.graph
        .nodes
        .values_mut()
        .find(|n| n.value == "1")
        .context("missing literal")?
        .value = "42".into();
    assert!(s.checkpoint("Change value", vec![])?);
    s.save(
        blueprint_infrastructure::services(),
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
    assert_eq!(s.graph, Document::open_with(&Disk, &path)?.select_graph(0)?);
    Ok(())
}


#[test]
fn injected_store_recovers_exact_existing_journal_and_indexing_is_read_only() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("lib.rs");
    let original = "fn value() -> i64 { 1 }\n";
    fs::write(&path, original)?;
    let mut s = EditorSession::new(Graph::empty(), Plugins::default(), Analyzer::default());
    s.install_document(&Disk, Document::open_with(&Disk, &path)?, Some(0))?;
    let services = blueprint_infrastructure::services();
    s.save(services, ([1., 2.], 1., None), None)?;
    let sidecar = tmp.path().join(".rust-blueprint/lib.rs.json");
    let journal = sidecar.with_extension("json.pending");
    let before = fs::read_to_string(&sidecar)?;
    assert_eq!(fs::read_to_string(&path)?, original);
    s.graph.nodes.values_mut().find(|node| node.value == "1").context("literal")?.value = "42".into();
    s.checkpoint("Edit value", vec![])?;
    s.save(services, ([3., 4.], 0.75, None), None)?;
    let generated = fs::read_to_string(&path)?;
    let after = fs::read_to_string(&sidecar)?;
    assert_ne!(generated, original);
    let pending = serde_json::json!({
        "version": 1,
        "source_before": original,
        "source_after": generated,
        "layout_before": before,
        "layout_after": after,
    });
    fs::write(&journal, serde_json::to_vec(&pending)?)?;
    fs::write(&sidecar, &before)?;
    assert!(Document::for_search_with(&Disk, &path).is_err());
    assert!(journal.is_file());
    assert_eq!(fs::read_to_string(&sidecar)?, before);
    let recovered = Document::open_with(&Disk, &path)?;
    assert!(recovered.read_only_reason().is_none());
    assert_eq!(recovered.select_graph(0)?, s.graph);
    assert_eq!(recovered.source, generated);
    assert_eq!(fs::read_to_string(&sidecar)?, after);
    assert!(!journal.exists());

    fs::write(&journal, serde_json::to_vec(&pending)?)?;
    fs::write(&sidecar, &before)?;
    fs::write(&path, "fn external() {}")?;
    let conflict = Document::open_with(&Disk, &path)?;
    assert!(conflict.read_only_reason().is_some());
    assert!(journal.is_file());
    assert_eq!(fs::read_to_string(&path)?, "fn external() {}");
    assert_eq!(fs::read_to_string(&sidecar)?, before);
    Ok(())
}



#[test]
fn injected_copy_and_signature_keep_the_original_and_history_consistent() -> Result<()> {
    use blueprint_application::signature::SignatureEdit;

    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("lib.rs");
    let original = "pub fn value() -> i64 { 1 }\n";
    fs::write(&path, original)?;
    let mut session = EditorSession::new(Graph::empty(), Plugins::default(), Analyzer::default());
    let services = blueprint_infrastructure::services();
    session.install_document(&Disk, Document::open_with(&Disk, &path)?, Some(0))?;
    session.save(services, ([4., 5.], 0.9, None), None)?;
    let graph = session.graph.clone();
    let current = session.document.as_ref().context("active document")?;
    let sidecar = tmp.path().join(".rust-blueprint/lib.rs.json");
    let original_layout = fs::read(&sidecar)?;
    let copied = current.save_copy_with(&Disk, tmp.path(), 0, &graph, ([7., 8.], 0.65, None))?;
    assert_ne!(copied, path);
    assert_eq!(fs::read_to_string(&copied)?, original);
    let copy = Document::open_with(&Disk, &copied)?;
    assert_eq!(copy.select_graph(0)?, graph);
    assert_eq!(copy.select_camera(0), Some(([7., 8.], 0.65, None)));
    assert_eq!(fs::read(&sidecar)?, original_layout);

    let mut edited = current.functions.items[0].settings(&current.source)?;
    edited.documentation = "Only the signature documentation changed.".into();
    let SignatureEdit::Saved { files, updated_call_sites: 0 } =
        session.edit_signature(services, &edited, ([4., 5.], 0.9, None))? else {
        anyhow::bail!("documentation-only edit was not saved");
    };
    assert_eq!(session.graph, graph);
    assert_eq!(files.len(), 2);
    session.checkpoint("Edit signature", files)?;
    let saved = fs::read_to_string(&path)?;
    assert!(saved.contains(&edited.documentation));
    assert!(session.navigate_history(&Disk, false)?.context("undo")?.reload_error.is_none());
    assert_eq!(fs::read_to_string(&path)?, original);
    assert_eq!(fs::read(&sidecar)?, original_layout);
    assert!(session.navigate_history(&Disk, true)?.context("redo")?.reload_error.is_none());
    assert_eq!(fs::read_to_string(&path)?, saved);
    assert_eq!(session.graph, graph);
    Ok(())
}
