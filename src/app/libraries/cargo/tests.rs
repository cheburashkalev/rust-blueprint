use std::{
    fs,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use eframe::egui;

use super::Editor;

#[test]
fn opening_and_switching_workspace_sources_automatically_loads_their_dependency_nodes() -> Result<()>
{
    let root = tempfile::tempdir()?;
    fs::write(
        root.path().join("Cargo.toml"),
        "[workspace]\nmetadata.rust-blueprint.format=1\nmembers=['first-app','second-app','helper']\nresolver='3'\n",
    )?;
    for (package, alias) in [("first-app", "first"), ("second-app", "second")] {
        let directory = root.path().join(package);
        fs::create_dir_all(directory.join("src"))?;
        fs::write(directory.join("src/main.rs"), "fn main() {}")?;
        fs::write(
            directory.join("Cargo.toml"),
            format!(
                "[package]\nname='{package}'\nversion='0.1.0'\nedition='2024'\n[dependencies]\n{alias}={{package='helper',path='../helper'}}\n"
            ),
        )?;
    }
    fs::create_dir_all(root.path().join("helper/src"))?;
    fs::write(
        root.path().join("helper/Cargo.toml"),
        "[package]\nname='helper'\nversion='0.1.0'\nedition='2024'\n",
    )?;
    fs::write(
        root.path().join("helper/src/lib.rs"),
        "/// A documented dependency function.\npub fn answer() -> i64 { 42 }",
    )?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));

    for (package, alias) in [
        ("first-app", "first"),
        ("second-app", "second"),
        ("first-app", "first"),
    ] {
        let manifest = root.path().join(package).join("Cargo.toml");
        let original_manifest = fs::read_to_string(&manifest)?;
        editor.open_rust_path(root.path().join(package).join("src/main.rs"));
        editor.poll_libraries(&ctx);
        ensure!(
            editor.cargo_libraries_busy(),
            "Opening a Cargo source did not schedule library indexing"
        );
        assert!(
            !editor.cargo_dependencies_updating(),
            "Reading library nodes should not block Run"
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while editor.cargo_libraries_busy() {
            ensure!(
                Instant::now() < deadline,
                "Dependency indexing did not finish"
            );
            editor.poll_libraries(&ctx);
            std::thread::yield_now();
        }
        let library = editor
            .libraries
            .index
            .get(alias)
            .with_context(|| format!("Missing dependency nodes for {alias}"))?;
        assert!(
            library
                .functions
                .iter()
                .any(|function| function.path == format!("{alias}::answer"))
        );
        assert_eq!(editor.libraries.index.len(), 1);
        assert_eq!(fs::read_to_string(&manifest)?, original_manifest);
    }
    let standalone = tempfile::tempdir()?;
    let path = standalone.path().join("standalone.rs");
    fs::write(&path, "fn main() {}")?;
    editor.open_rust_path(path);
    editor.poll_libraries(&ctx);
    assert!(
        editor.libraries.index.contains_key("first"),
        "Rejecting an external file must keep the active project and its library nodes"
    );
    Ok(())
}
