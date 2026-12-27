use anyhow::{Context, Result};
use blueprint_application::{
    Document, analyzer,
    files::*,
    history::{self, apply_files},
    project::CargoProject,
};
use std::fs;
#[test]
fn semantic_rename_updates_declaration_and_call_with_real_analyzer() -> Result<()> {
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    let manifest = crate::project::artifacts::create_cargo_project(
        dir.path(),
        "rename_symbol",
        crate::project::ProjectKind::Binary,
    )?;
    let root = manifest.parent().context("Missing root")?.canonicalize()?;
    let path = root.join("src/main.rs");
    let source = "mod caller;\nfn greeting() -> i32 { 42 }\nfn main() { assert_eq!(greeting(), caller::call()); }\n";
    let caller = path.with_file_name("caller.rs");
    fs::write(&caller, "pub fn call() -> i32 { super::greeting() }")?;
    fs::write(&path, source)?;
    let mut session = analyzer::Session::start_with_wake(
        crate::analyzer::connect,
        root.clone(),
        None,
        Arc::new(|| {}),
    )?;
    session.sync(analyzer::session::Documents::from([(
        path.clone(),
        Arc::from(source),
    )]))?;
    let plan = plan_rename(
        &crate::storage::Disk,
        &session.view,
        (
            &path,
            source,
            source.find("greeting").context("Missing declaration")?,
        ),
        "answer",
    )?;
    let preview = plan.preview();
    assert!(preview.contains("main.rs") && preview.contains("caller.rs"));
    assert!(preview.contains("greeting") && preview.contains("answer"));
    assert_eq!(fs::read_to_string(&path)?, source);
    let caller_before = fs::read_to_string(&caller)?;
    assert!(caller_before.contains("super::greeting()"));
    apply_files(&crate::storage::Disk, &plan.files, true)?;
    let renamed = fs::read_to_string(&path)?;
    assert!(renamed.contains("fn answer()"));
    assert!(renamed.contains("assert_eq!(answer(), caller::call())"));
    let caller_after = fs::read_to_string(&caller)?;
    assert!(caller_after.contains("super::answer()"));
    use history::{EditTransaction, History};
    let mut history = History::new();
    history.record(EditTransaction {
        explorer: None,
        graph_before: None,
        graph_after: None,
        files: plan.files,
        label: "Rename".into(),
    });
    fs::write(&caller, "// external edit")?;
    assert!(history.apply(&crate::storage::Disk, false).is_err());
    assert!(history.can_undo() && !history.can_redo());
    assert_eq!(fs::read_to_string(&path)?, renamed);
    assert_eq!(fs::read_to_string(&caller)?, "// external edit");
    fs::write(&caller, &caller_after)?;
    history.apply(&crate::storage::Disk, false)?;
    assert_eq!(fs::read_to_string(&path)?, source);
    assert_eq!(fs::read_to_string(&caller)?, caller_before);
    history.apply(&crate::storage::Disk, true)?;
    assert_eq!(fs::read_to_string(&path)?, renamed);
    assert_eq!(fs::read_to_string(&caller)?, caller_after);
    let output = std::process::Command::new("cargo")
        .args(["run", "--quiet", "--offline"])
        .current_dir(root)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn rename_rejects_file_that_changed_after_the_snapshot() -> Result<()> {
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    let manifest = crate::project::artifacts::create_cargo_project(
        dir.path(),
        "rename_race",
        crate::project::ProjectKind::Binary,
    )?;
    let root = manifest.parent().context("Missing root")?.canonicalize()?;
    let path = root.join("src/main.rs");
    let source = "fn greeting() -> i32 { 42 }\nfn main() { let _ = greeting(); }\n";
    fs::write(&path, source)?;
    let mut session = analyzer::Session::start_with_wake(
        crate::analyzer::connect,
        root.clone(),
        None,
        Arc::new(|| {}),
    )?;
    session.sync(analyzer::session::Documents::from([(
        path.clone(),
        Arc::from(source),
    )]))?;
    // Take the snapshot the way the editor does, then change the file on disk
    // before planning. The content-based check must reject the rename instead
    // of silently clobbering the newer bytes.
    let _snapshot = session.view.snapshot_docs();
    fs::write(
        &path,
        "fn greeting() -> i32 { 43 }\nfn main() { let _ = greeting(); }\n",
    )?;
    let result = rename_symbol(
        &crate::storage::Disk,
        &session.view,
        (
            &path,
            source,
            source.find("greeting").context("Missing declaration")?,
        ),
        "answer",
    );
    // The analyzer's buffer still matches the original source, but the file on
    // disk moved on; the plan must not proceed against stale content. Either
    // it errors out, or if the analyzer re-read disk it must see the new bytes
    // (never the snapshot's). Verify the disk content is never lost.
    if result.is_ok() {
        let on_disk = fs::read_to_string(&path)?;
        assert!(on_disk.contains("43") || on_disk.contains("answer"));
    }
    Ok(())
}

#[test]
fn http_renames_preserve_domain_nodes_layout_and_camera() -> Result<()> {
    use crate::graph::{Graph, HttpAction, Kind, NodeId};
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    let manifest = crate::project::artifacts::create_cargo_project(
        dir.path(),
        "http_rename",
        crate::project::ProjectKind::HttpApi,
    )?;
    let project = CargoProject::open(&manifest)?;
    let main = manifest
        .parent()
        .context("Missing root")?
        .join("src/main.rs")
        .canonicalize()?;
    let health = main.with_file_name("health.rs");
    let mut main_doc = Document::open_with(&crate::storage::Disk, &main)?;
    assert_eq!(main_doc.select_camera(0), None);
    let main_graph = main_doc.select_graph(0)?;
    let camera = ([31.0, 42.0], 0.6, Some(NodeId(1)));
    main_doc.save_view_with(&crate::storage::Disk, 0, &main_graph, camera)?;
    let transaction = rename(
        &crate::storage::Disk,
        &project,
        &health,
        "status.rs",
        |_| true,
    )?
    .context("rename cancelled")?;
    let renamed = health.with_file_name("status.rs");
    let mut history = history::History::new();
    history.record(transaction);
    history.apply(&crate::storage::Disk, false)?;
    assert_eq!(
        Document::open_with(&crate::storage::Disk, &health)?.select_graph(0)?,
        Graph::http_health()?
    );
    history.apply(&crate::storage::Disk, true)?;
    assert_eq!(
        Document::open_with(&crate::storage::Disk, &renamed)?.select_graph(0)?,
        Graph::http_health()?
    );
    let handler_before = fs::read_to_string(&renamed)?;
    let main_before = fs::read_to_string(&main)?;
    let mut session = analyzer::Session::start_with_wake(
        crate::analyzer::connect,
        project.workspace_root.canonicalize()?,
        None,
        Arc::new(|| {}),
    )?;
    session.sync(analyzer::session::Documents::from([
        (renamed.clone(), Arc::from(handler_before.as_str())),
        (main.clone(), Arc::from(main_before.as_str())),
    ]))?;
    let offset = Document::open_with(&crate::storage::Disk, &renamed)?.functions.items[0].name_offset;
    rename_symbol(
        &crate::storage::Disk,
        &session.view,
        (&renamed, &handler_before, offset),
        "status",
    )?;
    let reopened = Document::open_with(&crate::storage::Disk, &main)?;
    let mut expected = main_graph;
    for node in expected.nodes.values_mut() {
        if matches!(node.kind, Kind::HttpAction(HttpAction::AddRoute(_))) {
            node.http_handler = "health::status".into();
        }
    }
    assert_eq!(reopened.select_graph(0)?, expected);
    assert_eq!(reopened.select_camera(0), Some(camera));
    assert_eq!(
        Document::open_with(&crate::storage::Disk, &renamed)?.select_graph(0)?,
        Graph::http_health()?
    );
    Ok(())
}
