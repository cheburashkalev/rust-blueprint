use std::{collections::BTreeMap, fs};

use super::*;
use anyhow::{Context, Result};
use eframe::App;

#[derive(Default)]
struct MemoryStorage(BTreeMap<String, String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

#[test]
fn created_projects_reopen_from_saved_history_and_source_opening_counts() -> Result<()> {
    let root = tempfile::tempdir()?;
    let app = project::create_cargo_project(root.path(), "demo-app", ProjectKind::Binary)?;
    let library = project::create_cargo_project(root.path(), "demo-lib", ProjectKind::Library)?;
    let library_source = library.with_file_name("src").join("lib.rs");
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.load_cargo_manifest(&app)?;
    assert_eq!(editor.rust_files.function_name(), Some("main"));
    editor.open_rust_path(library_source);
    assert_eq!(editor.rust_files.function_name(), Some("greeting"));

    let mut storage = MemoryStorage::default();
    App::save(&mut editor, &mut storage);
    let mut restored_context = eframe::CreationContext::_new_kittest(ctx);
    restored_context.storage = Some(&storage);
    let mut restored = Editor::new(&restored_context);
    let names = |history: &RecentProjects| {
        history
            .0
            .iter()
            .map(|entry| entry.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&restored.recent_projects), ["demo-lib", "demo-app"]);
    let manifest = restored
        .recent_projects
        .0
        .last()
        .context("Missing earlier project")?
        .manifest
        .clone();
    restored.open_cargo_manifest(&manifest);
    assert_eq!(restored.rust_files.function_name(), Some("main"));
    assert_eq!(
        restored
            .cargo_project
            .as_ref()
            .context("Missing reopened project")?
            .action(),
        "Run"
    );
    assert_eq!(names(&restored.recent_projects), ["demo-app", "demo-lib"]);
    Ok(())
}

#[test]
fn external_projects_are_rejected_by_manifest_source_and_saved_history() -> Result<()> {
    let root = tempfile::tempdir()?;
    let native = project::create_cargo_project(root.path(), "mine", ProjectKind::Binary)?;
    let external = root.path().join("other");
    fs::create_dir_all(external.join("src/.rust-blueprint"))?;
    let manifest = external.join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname='other'\nversion='0.1.0'\nedition='2024'\n",
    )?;
    let source = external.join("src/main.rs");
    fs::write(&source, "fn foreign() {} fn main() {}")?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
    editor.load_cargo_manifest(&native)?;
    let active = editor.rust_files.current_path().map(ToOwned::to_owned);
    editor.open_cargo_manifest(&manifest);
    assert!(editor.status.contains("created in Rust Blueprint"));
    editor.open_rust_path(source);
    assert!(editor.status.contains("created in Rust Blueprint"));
    assert_eq!(editor.rust_files.current_path(), active.as_deref());
    assert_eq!(editor.recent_projects.0.len(), 1);

    // A previous IDE version could have saved this external project in history.
    editor.recent_projects.0.push(RecentProject {
        name: "other".into(),
        manifest,
    });
    let mut storage = MemoryStorage::default();
    editor.recent_projects.save(&mut storage);
    let recent = RecentProjects::load(Some(&storage));
    assert_eq!(recent.0.len(), 1);
    assert_eq!(recent.0[0].manifest, native);
    Ok(())
}

#[test]
fn previous_http_template_reopens_after_moving_the_project() -> Result<()> {
    let root = tempfile::tempdir()?;
    let manifest = project::create_cargo_project(root.path(), "old", ProjectKind::HttpApi)?;
    let mut document = fs::read_to_string(&manifest)?.parse::<toml_edit::DocumentMut>()?;
    document["package"]["metadata"]["rust-blueprint"]
        .as_table_like_mut()
        .context("Missing template metadata")?
        .remove("format");
    fs::write(&manifest, document.to_string())?;
    let moved = root.path().join("moved");
    fs::rename(root.path().join("old"), &moved)?;
    let project = CargoProject::open_blueprint(&moved.join("Cargo.toml"))?;
    assert!(project.packages[0].is_http_api());
    Ok(())
}

#[test]
fn creating_a_project_refuses_an_existing_directory() -> Result<()> {
    let root = tempfile::tempdir()?;
    let existing = root.path().join("existing");
    fs::create_dir(&existing)?;
    let marker = existing.join("data.txt");
    fs::write(&marker, "original")?;

    assert!(project::create_cargo_project(root.path(), "existing", ProjectKind::Binary).is_err());

    assert_eq!(fs::read_to_string(&marker)?, "original");
    assert!(!existing.join("Cargo.toml").exists());
    assert!(!existing.join("src").exists());
    Ok(())
}

#[test]
fn http_project_opens_native_function_canvases() -> Result<()> {
    let root = tempfile::tempdir()?;
    let manifest = project::create_cargo_project(root.path(), "api", ProjectKind::HttpApi)?;
    let exported =
        project::export_cargo_project(manifest.parent().context("Project root")?, root.path())?;
    let manifest = exported.join("Cargo.toml");
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
    editor.load_cargo_manifest(&manifest)?;
    assert_eq!(editor.rust_files.function_name(), Some("main"));
    assert!(
        editor.graph.nodes.values().any(
            |node| node.kind == crate::graph::Kind::HttpAction(crate::graph::HttpAction::Serve)
        )
    );
    editor.open_rust_path(manifest.with_file_name("src").join("health.rs"));
    assert_eq!(editor.rust_files.function_name(), Some("health"));
    assert!(editor.graph.nodes.values().any(|node| node.kind
        == crate::graph::Kind::HttpAction(crate::graph::HttpAction::Respond(
            crate::graph::ResponseFormat::Json
        ))));
    Ok(())
}

#[test]
fn export_preserves_existing_files_and_refuses_recursive_destination() -> Result<()> {
    let root = tempfile::tempdir()?;
    let manifest = project::create_cargo_project(root.path(), "api", ProjectKind::HttpApi)?;
    let project_root = manifest.parent().context("Project root")?;
    fs::write(root.path().join("original.txt"), "keep")?;
    assert!(project::export_cargo_project(project_root, project_root).is_err());
    let first = project::export_cargo_project(project_root, root.path())?;
    fs::write(first.join("marker.txt"), "keep export")?;
    let second = project::export_cargo_project(project_root, root.path())?;
    assert_ne!(first, second);
    assert_eq!(fs::read_to_string(first.join("marker.txt"))?, "keep export");
    assert_eq!(
        fs::read_to_string(root.path().join("original.txt"))?,
        "keep"
    );
    Ok(())
}
