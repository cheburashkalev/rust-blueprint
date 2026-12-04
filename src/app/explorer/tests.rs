use anyhow::{Context, Result};

use super::*;
use crate::graph::Graph;

#[test]
fn new_folder_is_created_in_the_browsed_directory_and_opened() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let parent = root.join("src");
    fs::create_dir(&parent)?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
    editor.explorer.root = Some(root.to_owned());
    editor.explorer.browse(parent.clone());

    editor.create_explorer_folder(&parent, "shared data", false)?;
    let folder = parent.join("shared data");
    assert!(folder.is_dir());
    assert_eq!(editor.explorer.folder.as_deref(), Some(folder.as_path()));
    assert!(
        editor
            .create_explorer_folder(&parent, "shared data", false)
            .is_err()
    );
    assert!(
        editor
            .create_explorer_folder(&parent, "../escaped", false)
            .is_err()
    );
    assert!(!root.join("escaped").exists());
    Ok(())
}

#[test]
fn explorer_lists_and_opens_blueprint_files_without_cargo() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let graph = Graph::demo();
    let blueprint = root.join("demo.blueprint");
    project::save(&graph, &blueprint)?;
    fs::write(root.join("main.rs"), "fn main() {}")?;
    fs::write(root.join("Cargo.toml"), "[workspace]")?;
    let sources = root.join("src");
    fs::create_dir(&sources)?;
    let target = root.join("custom-output");
    fs::create_dir(&target)?;
    fs::write(root.join("ignored.txt"), "not a graph")?;

    let entries = read_folder(root, Some(&target))?;
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.label.as_str())
            .collect::<Vec<_>>(),
        ["src", "demo.blueprint", "main.rs", "Cargo.toml"]
    );
    let entry = entries
        .iter()
        .find(|entry| entry.path == blueprint)
        .context("Missing blueprint")?;
    let ctx = egui::Context::default();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut editor = Editor::new(&creation);
    editor.open_explorer_entry(entry.kind, entry.path.clone());
    assert_eq!(editor.path.as_deref(), Some(blueprint.as_path()));
    assert_eq!(editor.graph, graph);

    assert_explorer_menu(&mut editor, &ctx, "demo.blueprint", "Delete File…")?;
    editor.delete_explorer_file(&blueprint, root.to_owned())?;
    assert!(!blueprint.exists());
    assert!(editor.path.is_none());
    assert_eq!(editor.graph, Graph::empty());
    assert!(editor.explorer.listing.is_none());
    Ok(())
}

fn assert_explorer_menu(
    editor: &mut Editor,
    ctx: &egui::Context,
    label: &str,
    action: &str,
) -> Result<()> {
    let draw = |editor: &mut Editor, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(320.0, 420.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.explorer_panel(ui));
            },
        )
    };
    let row = draw(editor, vec![])
        .shapes
        .into_iter()
        .find_map(|clipped| match clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .with_context(|| format!("Missing Explorer row for {label}"))?;
    draw(
        editor,
        vec![
            egui::Event::PointerMoved(row),
            egui::Event::PointerButton {
                pos: row,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: row,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    let output = draw(editor, vec![]);
    assert!(output.shapes.iter().any(|clipped| matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text() == action)), "Missing {action} in the context menu for {label}");
    Ok(())
}

#[test]
fn deleting_a_connected_file_closes_its_tab_and_keeps_other_drafts() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let manifest = project::create_cargo_project(
        directory.path(),
        "delete-module-test",
        project::ProjectKind::Binary,
    )?;
    let root = manifest.parent().context("Missing project root")?;
    let src = root.join("src");
    let main = src.join("main.rs");
    let sibling = src.join("sibling.rs");
    let helpers = src.join("helpers");
    fs::create_dir(&helpers)?;
    let child = helpers.join("mod.rs");
    fs::write(&child, "pub fn run() {}\n")?;
    fs::write(&sibling, "pub fn run() {}\n")?;
    fs::write(
        &main,
        "// Keep this comment\r\nmod helpers;\r\nmod sibling;\r\nmod aliases {\r\n    #[cfg(any())]\r\n    #[path = \"../helpers/mod.rs\"]\r\n    mod renamed;\r\n}\r\nfn main() { println!(\"{}\", 2); }\r\n",
    )?;
    // rustc resolves paths inside inline modules relative to their directory.
    fs::create_dir(src.join("aliases"))?;

    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
    editor.load_cargo_manifest(&manifest)?;
    editor
        .graph
        .nodes
        .values_mut()
        .find(|node| node.value == "2")
        .context("Missing initial argument")?
        .value = "7".into();
    editor.open_rust_path(child.clone());
    assert_eq!(editor.rust_files.current_path(), Some(child.as_path()));

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        let original = fs::read_to_string(&main)?;
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&child)?;
        assert!(
            editor
                .delete_explorer_file(&child, root.to_owned())
                .is_err()
        );
        assert!(child.is_file());
        assert_eq!(fs::read_to_string(&main)?, original);
        assert_eq!(editor.rust_files.current_path(), Some(child.as_path()));
        drop(locked);
    }

    editor.delete_explorer_file(&child, root.to_owned())?;

    assert!(!child.exists());
    assert!(helpers.is_dir());
    assert!(sibling.is_file());
    assert_eq!(editor.rust_files.current_path(), Some(main.as_path()));
    assert_eq!(editor.explorer.folder.as_deref(), Some(helpers.as_path()));
    assert_eq!(
        fs::read_to_string(&main)?,
        "// Keep this comment\r\nmod sibling;\r\nmod aliases {\r\n}\r\nfn main() { println!(\"{}\", 2); }\r\n"
    );
    assert!(editor.graph.nodes.values().any(|node| node.value == "7"));
    assert!(editor.rust_changes_pending());
    assert!(
        editor
            .rust_files
            .module_calls()
            .iter()
            .all(|function| !function.path.contains("helpers"))
    );
    let output = std::process::Command::new("cargo")
        .args(["check", "--offline", "--quiet"])
        .current_dir(root)
        .env("CARGO_TARGET_DIR", directory.path().join("target"))
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    editor.save_rust(false)?;
    assert!(fs::read_to_string(main)?.contains('7'));
    Ok(())
}

#[test]
fn deleting_a_module_folder_removes_its_contents_and_all_open_graphs() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let manifest = project::create_cargo_project(
        directory.path(),
        "delete-folder-test",
        project::ProjectKind::Binary,
    )?;
    let root = manifest.parent().context("Missing project root")?;
    let src = root.join("src");
    let main = src.join("main.rs");
    let module = src.join("helpers");
    let nested = module.join("nested");
    fs::create_dir_all(&nested)?;
    let module_file = module.join("mod.rs");
    let nested_file = nested.join("mod.rs");
    fs::write(&module_file, "pub mod nested;\npub fn run() {}\n")?;
    fs::write(&nested_file, "pub fn run() {}\n")?;
    fs::write(nested.join("notes.txt"), "non-Rust file")?;
    fs::write(
        &main,
        "mod helpers;\n#[path = \"helpers/nested/mod.rs\"]\nmod alias;\nfn main() { println!(\"{}\", 2); }\n",
    )?;

    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.load_cargo_manifest(&manifest)?;
    editor
        .graph
        .nodes
        .values_mut()
        .find(|node| node.value == "2")
        .context("Missing original literal")?
        .value = "7".into();
    editor.open_rust_files(vec![module_file.clone(), nested_file.clone()]);
    assert_eq!(
        editor.rust_files.current_path(),
        Some(module_file.as_path())
    );
    assert_eq!(editor.rust_files.open_paths().count(), 3);

    editor.explorer.browse(src.clone());
    assert_explorer_menu(&mut editor, &ctx, "helpers", "Delete Folder…")?;

    assert!(
        editor
            .delete_explorer_folder(root, root.to_owned())
            .is_err()
    );
    assert!(
        editor
            .delete_explorer_folder(directory.path(), root.to_owned())
            .is_err()
    );
    editor.delete_explorer_folder(&module, root.to_owned())?;

    assert!(!module.exists());
    assert_eq!(
        editor.rust_files.open_paths().collect::<Vec<_>>(),
        [main.as_path()]
    );
    assert_eq!(editor.rust_files.current_path(), Some(main.as_path()));
    assert_eq!(editor.explorer.folder.as_deref(), Some(src.as_path()));
    assert!(editor.graph.nodes.values().any(|node| node.value == "7"));
    assert_eq!(
        fs::read_to_string(&main)?,
        "fn main() { println!(\"{}\", 2); }\n"
    );
    assert_eq!(fs::read_dir(src)?.count(), 1);
    let output = std::process::Command::new("cargo")
        .args(["check", "--offline", "--quiet"])
        .current_dir(root)
        .env("CARGO_TARGET_DIR", directory.path().join("target"))
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn opening_a_nested_file_reveals_it_and_trait_methods_open_their_own_graph() -> Result<()> {
    let directory = tempfile::tempdir()?;
    crate::project::test_source_manifest(directory.path(), "src/nested/app.rs")?;
    let folder = directory.path().join("src").join("nested");
    fs::create_dir_all(&folder)?;
    let path = folder.join("app.rs");
    fs::write(
        &path,
        r#"struct Editor;
        mod api { pub trait App { fn save(); } }
        impl Editor { fn save() { println!("inherent"); } }
        impl api::App for Editor { fn save() { println!("trait"); } }"#,
    )?;
    let ctx = egui::Context::default();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut editor = Editor::new(&creation);
    editor.explorer.root = Some(directory.path().to_path_buf());
    editor.open_rust_path(path);
    assert_eq!(
        editor.explorer.folder.as_deref(),
        Some(folder.as_path()),
        "{}",
        editor.console
    );
    assert_eq!(editor.rust_files.function_name(), Some("Editor::save"));
    let draw = |editor: &mut Editor, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(210.0, 360.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.my_blueprint(ui));
            },
        )
    };
    let output = draw(&mut editor, vec![]);
    let position = output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text().contains("<Editor as api::App>") => {
                Some(text.pos + vec2(8.0, text.galley.size().y * 0.5))
            }
            _ => None,
        })
        .context("The Outline did not distinguish the trait method")?;
    draw(
        &mut editor,
        vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    assert_eq!(
        editor.rust_files.function_name(),
        Some("<Editor as api::App>::save")
    );
    assert!(
        editor
            .graph
            .nodes
            .values()
            .any(|node| node.value == "\"trait\"")
    );
    Ok(())
}
