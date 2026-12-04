use super::*;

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
    let renamed = rename(&project, &child.path, "moved.rs")?;
    let owner = fs::read_to_string(&main)?;
    assert!(owner.contains("mod child;"));
    assert!(owner.contains("moved.rs"));
    assert!(renamed.exists());
    delete(&project, &renamed)?;
    assert!(!renamed.exists());
    assert!(!fs::read_to_string(&main)?.contains("mod child;"));
    assert!(delete(&project, &main).is_err());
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
    rename_symbol(
        &session.view,
        (
            &path,
            source,
            source.find("greeting").context("Missing declaration")?,
        ),
        "answer",
    )?;
    let renamed = fs::read_to_string(&path)?;
    assert!(renamed.contains("fn answer()"));
    assert!(renamed.contains("assert_eq!(answer(), caller::call())"));
    assert!(fs::read_to_string(caller)?.contains("super::answer()"));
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
    let renamed = rename(&project, &health, "status.rs")?;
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
