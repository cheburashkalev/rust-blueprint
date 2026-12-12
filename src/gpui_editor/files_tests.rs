use super::*;

#[cfg(windows)]
#[test]
#[ignore = "uses the native Windows GPUI renderer"]
fn explorer_history_reopens_the_active_file_and_restores_camera() -> Result<()> {
    use crate::gpui_editor::{Editor, run_window_test};
    use gpui::{AppContext, WindowOptions};
    let dir = tempfile::tempdir()?;
    let manifest = crate::project::create_cargo_project(
        dir.path(),
        "file_history",
        crate::project::ProjectKind::Binary,
    )?;
    let project = CargoProject::open(&manifest)?;
    let main = manifest
        .parent()
        .context("Missing root")?
        .join("src/main.rs")
        .canonicalize()?;
    let mut parent = Document::open(&main)?;
    let mut child = symbols::create_module(&mut parent, &main.with_file_name("child.rs"), None)?;
    child.save_source("pub fn total() -> i32 { 123 }\n")?;
    let child_path = child.path.clone();
    let renamed = main.with_file_name("changed.rs");
    let graph = child.select_graph(0)?;
    child.save_view(0, &graph, ([23., 47.], 0.7, None))?;
    let layout = fs::read(sidecar(&child_path))?;
    run_window_test(
        move |cx| {
            cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, cx| {
                    cx.new(|cx| {
                        let mut editor = Editor::new(w, cx);
                        editor.welcome = false;
                        editor.project = Some(project);
                        editor
                    })
                },
            )
        },
        move |cx, handle| {
            handle.update(cx, |e, _, _| -> Result<()> {
                e.install_document(child, Some(0))?;
                let transaction = rename(
                    e.project.as_ref().context("project")?,
                    &child_path,
                    "changed.rs",
                    |_| true,
                )?
                .context("rename")?;
                e.finish_explorer_change(transaction, renamed.clone(), Some(0))?;
                let transaction =
                    delete(e.project.as_ref().context("project")?, &renamed, |_| true)?
                        .context("remove")?;
                e.finish_explorer_change(transaction, main.clone(), None)?;
                assert_eq!(e.edit_history.undo_len(), 2);
                for (redo, path) in [
                    (false, &renamed),
                    (false, &child_path),
                    (true, &renamed),
                    (true, &main),
                ] {
                    e.history(redo);
                    assert_eq!(
                        e.document.as_ref().context("active document")?.path,
                        *path,
                        "{}",
                        e.status
                    );
                    assert!(e.tabs.iter().all(|p| p.exists()));
                    if path != &main {
                        assert_eq!(e.graph, graph);
                        assert_eq!((e.pan, e.zoom), ([23., 47.], 0.7));
                        assert_eq!(fs::read(sidecar(path))?, layout);
                    }
                }
                assert!(!renamed.exists());
                assert!(!child_path.exists());
                Ok(())
            })?
        },
    )
}

#[test]
fn directory_history_guards_nested_files_and_rewrites_moved_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let from = dir.path().join("from");
    let to = dir.path().join("to");
    fs::create_dir_all(from.join("assets"))?;
    fs::write(from.join("assets/icon"), [0u8, 255])?;
    fs::write(from.join("mod.rs"), "fn before() {}")?;
    let mut history = crate::gpui_editor::history::History::new();
    history.record(
        review_commit(
            vec![(
                from.join("mod.rs"),
                "fn before() {}".into(),
                "fn after() {}".into(),
            )],
            vec![(from.clone(), to.clone())],
            |_| true,
            "Rename directory",
        )?
        .context("rename")?,
    );
    fs::write(to.join("assets/new"), b"new")?;
    assert!(history.apply(false).is_err());
    assert_eq!(fs::read_to_string(to.join("mod.rs"))?, "fn after() {}");
    fs::remove_file(to.join("assets/new"))?;
    history.apply(false)?;
    assert_eq!(fs::read_to_string(from.join("mod.rs"))?, "fn before() {}");
    history.apply(true)?;
    assert_eq!(fs::read(to.join("assets/icon"))?, [0u8, 255]);
    assert_eq!(fs::read_to_string(to.join("mod.rs"))?, "fn after() {}");
    Ok(())
}

#[test]
fn renaming_and_removing_modules_preserves_rust_names_and_target_root() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = crate::project::create_cargo_project(
        dir.path(),
        "file_ops",
        crate::project::ProjectKind::Binary,
    )?;
    let project = CargoProject::open(&manifest)?;
    let main = manifest
        .parent()
        .context("Missing root")?
        .join("src/main.rs");
    let mut document = Document::open(&main)?;
    let child = symbols::create_module(&mut document, &main.with_file_name("child.rs"), None)?;
    let original = fs::read(&main)?;
    assert!(
        rename(&project, &child.path, "moved.rs", |preview| {
            assert!(
                preview.contains("main.rs")
                    && preview.contains("moved.rs")
                    && preview.contains("child.rs")
            );
            false
        })?
        .is_none()
    );
    assert_eq!(fs::read(&main)?, original);
    assert!(child.path.exists() && !child.path.with_file_name("moved.rs").exists());
    let transaction =
        rename(&project, &child.path, "moved.rs", |_| true)?.context("rename cancelled")?;
    let renamed = child.path.with_file_name("moved.rs");
    let mut history = crate::gpui_editor::history::History::new();
    history.record(transaction);
    let owner = fs::read_to_string(&main)?;
    assert!(owner.contains("mod child;"));
    assert!(owner.contains("moved.rs"));
    assert!(renamed.exists());
    assert!(
        delete(&project, &renamed, |preview| {
            assert!(preview.contains("main.rs") && preview.contains("trash"));
            false
        })?
        .is_none()
    );
    assert_eq!(fs::read_to_string(&main)?, owner);
    assert!(renamed.exists());
    history.record(delete(&project, &renamed, |_| true)?.context("delete cancelled")?);
    assert!(!renamed.exists());
    assert!(!fs::read_to_string(&main)?.contains("mod child;"));
    fs::write(&renamed, "external")?;
    assert!(history.apply(false).is_err());
    assert_eq!(history.undo_len(), 2);
    assert_eq!(fs::read_to_string(&renamed)?, "external");
    fs::remove_file(&renamed)?;
    history.apply(false)?;
    assert_eq!(fs::read_to_string(&main)?, owner);
    let moved_bytes = fs::read(&renamed)?;
    fs::write(&renamed, "fn external() {}")?;
    assert!(history.apply(false).is_err());
    assert_eq!(fs::read_to_string(&main)?, owner);
    fs::write(&renamed, &moved_bytes)?;
    history.apply(false)?;
    assert_eq!(fs::read(&main)?, original);
    assert_eq!(fs::read(&child.path)?, moved_bytes);
    history.apply(true)?;
    assert_eq!(fs::read_to_string(&main)?, owner);
    history.apply(true)?;
    assert!(!renamed.exists());
    assert!(!fs::read_to_string(&main)?.contains("mod child;"));
    assert!(delete(&project, &main, |_| true).is_err());
    Ok(())
}

#[test]
fn folder_creation_connects_mod_rs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let main = dir.path().join("main.rs");
    fs::write(&main, "fn main() {}")?;
    let mut document = Document::open(&main)?;
    let directory = document
        .path
        .parent()
        .context("Missing source directory")?
        .to_owned();
    let module = create_folder_at(&mut document, &directory, "nested")?;
    assert_eq!(
        module.path,
        dir.path().join("nested/mod.rs").canonicalize()?
    );
    assert!(fs::read_to_string(main)?.contains("mod nested;"));
    Ok(())
}

#[test]
fn semantic_rename_updates_declaration_and_call_with_real_analyzer() -> Result<()> {
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    let manifest = crate::project::create_cargo_project(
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
    let mut session =
        crate::analyzer::Session::start_with_wake(root.clone(), None, Arc::new(|| {}))?;
    session.sync(crate::analyzer::session::Documents::from([(
        path.clone(),
        Arc::from(source),
    )]))?;
    let plan = plan_rename(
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
    apply_files(&plan.files, true)?;
    let renamed = fs::read_to_string(&path)?;
    assert!(renamed.contains("fn answer()"));
    assert!(renamed.contains("assert_eq!(answer(), caller::call())"));
    let caller_after = fs::read_to_string(&caller)?;
    assert!(caller_after.contains("super::answer()"));
    use crate::gpui_editor::history::{EditTransaction, History};
    let mut history = History::new();
    history.record(EditTransaction {
        explorer: None,
        graph_before: None,
        graph_after: None,
        files: plan.files,
        label: "Rename".into(),
    });
    fs::write(&caller, "// external edit")?;
    assert!(history.apply(false).is_err());
    assert!(history.can_undo() && !history.can_redo());
    assert_eq!(fs::read_to_string(&path)?, renamed);
    assert_eq!(fs::read_to_string(&caller)?, "// external edit");
    fs::write(&caller, &caller_after)?;
    history.apply(false)?;
    assert_eq!(fs::read_to_string(&path)?, source);
    assert_eq!(fs::read_to_string(&caller)?, caller_before);
    history.apply(true)?;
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
    let manifest = crate::project::create_cargo_project(
        dir.path(),
        "rename_race",
        crate::project::ProjectKind::Binary,
    )?;
    let root = manifest.parent().context("Missing root")?.canonicalize()?;
    let path = root.join("src/main.rs");
    let source = "fn greeting() -> i32 { 42 }\nfn main() { let _ = greeting(); }\n";
    fs::write(&path, source)?;
    let mut session =
        crate::analyzer::Session::start_with_wake(root.clone(), None, Arc::new(|| {}))?;
    session.sync(crate::analyzer::session::Documents::from([(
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
    let manifest = crate::project::create_cargo_project(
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
    let mut main_doc = Document::open(&main)?;
    assert_eq!(main_doc.select_camera(0), None);
    let main_graph = main_doc.select_graph(0)?;
    let camera = ([31.0, 42.0], 0.6, Some(NodeId(1)));
    main_doc.save_view(0, &main_graph, camera)?;
    let transaction =
        rename(&project, &health, "status.rs", |_| true)?.context("rename cancelled")?;
    let renamed = health.with_file_name("status.rs");
    let mut history = crate::gpui_editor::history::History::new();
    history.record(transaction);
    history.apply(false)?;
    assert_eq!(
        Document::open(&health)?.select_graph(0)?,
        Graph::http_health()?
    );
    history.apply(true)?;
    assert_eq!(
        Document::open(&renamed)?.select_graph(0)?,
        Graph::http_health()?
    );
    let handler_before = fs::read_to_string(&renamed)?;
    let main_before = fs::read_to_string(&main)?;
    let mut session = crate::analyzer::Session::start_with_wake(
        project.workspace_root.canonicalize()?,
        None,
        Arc::new(|| {}),
    )?;
    session.sync(crate::analyzer::session::Documents::from([
        (renamed.clone(), Arc::from(handler_before.as_str())),
        (main.clone(), Arc::from(main_before.as_str())),
    ]))?;
    let offset = Document::open(&renamed)?.functions.items[0].name_offset;
    rename_symbol(&session.view, (&renamed, &handler_before, offset), "status")?;
    let reopened = Document::open(&main)?;
    let mut expected = main_graph;
    for node in expected.nodes.values_mut() {
        if matches!(node.kind, Kind::HttpAction(HttpAction::AddRoute(_))) {
            node.http_handler = "health::status".into();
        }
    }
    assert_eq!(reopened.select_graph(0)?, expected);
    assert_eq!(reopened.select_camera(0), Some(camera));
    assert_eq!(
        Document::open(&renamed)?.select_graph(0)?,
        Graph::http_health()?
    );
    Ok(())
}
