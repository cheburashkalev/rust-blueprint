use std::collections::BTreeMap;

use anyhow::{Context, Result};
use egui_dock::SurfaceIndex;

use super::*;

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
fn restores_split_sizes_after_a_zero_height_frame() -> Result<()> {
    let mut state = default_layout();
    let root = NodeIndex::root();
    let egui_dock::Node::Horizontal(split) = &mut state.main_surface_mut()[root] else {
        anyhow::bail!("Missing horizontal split");
    };
    split.fraction = 0.31;
    for (_, node) in state.iter_all_nodes_mut() {
        if let egui_dock::Node::Vertical(split) = node {
            split.fraction = f32::NAN;
        }
    }
    let graph = state.find_tab(&Pane::Graph);
    let mut storage = MemoryStorage::default();
    eframe::set_value(&mut storage, STORAGE_KEY, &state);
    let restored = Workspace::load(Some(&storage))
        .state
        .context("Missing layout")?;
    assert_eq!(restored.find_tab(&Pane::Graph), graph);
    assert!(
        matches!(&restored.main_surface()[root], egui_dock::Node::Horizontal(split) if split.fraction == 0.31)
    );
    for (_, node) in restored.iter_all_nodes() {
        if let egui_dock::Node::Vertical(split) = node {
            assert_eq!(split.fraction, 0.5);
        }
    }
    Ok(())
}

#[test]
fn layout_restores_floating_and_closed_panels() -> Result<()> {
    let mut workspace = Workspace::load(None);
    let state = workspace.state.as_mut().context("Missing workspace")?;
    let docked_console = state.find_tab(&Pane::Console).context("Missing Console")?;
    let console = state
        .remove_tab(docked_console)
        .context("Could not undock Console")?;
    state.add_window(vec![console]);
    let inspector = state
        .find_tab(&Pane::Inspector)
        .context("Missing Inspector")?;
    assert_eq!(state.remove_tab(inspector), Some(Pane::Inspector));
    let mut storage = MemoryStorage::default();
    workspace.save(&mut storage);

    let mut restored = Workspace::load(Some(&storage));
    let state = restored
        .state
        .as_ref()
        .context("Missing restored workspace")?;
    let (surface, _, _) = state
        .find_tab(&Pane::Console)
        .context("Missing floating Console")?;
    assert_ne!(surface, SurfaceIndex::main());
    assert!(state.find_tab(&Pane::Inspector).is_none());
    restored.open(Pane::Inspector);
    let state = restored
        .state
        .as_ref()
        .context("Missing reopened workspace")?;
    let (surface, node, _) = state
        .find_tab(&Pane::Inspector)
        .context("Missing reopened Details panel")?;
    assert_eq!(surface, SurfaceIndex::main());
    for pane in [Pane::Graph, Pane::MyBlueprint] {
        assert_ne!(
            state
                .find_tab(&pane)
                .map(|(surface, node, _)| (surface, node)),
            Some((surface, node))
        );
    }
    Ok(())
}

#[test]
fn opened_cargo_project_can_browse_libraries_from_the_libraries_panel() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("src"))?;
    std::fs::write(dir.path().join("src/main.rs"), "fn main() {}")?;
    let manifest = dir.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        "[package]\nmetadata.rust-blueprint.format=1\nname='library-panel'\nversion='0.1.0'\nedition='2024'\n",
    )?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    ctx.style_mut(|style| style.animation_time = 0.0);
    editor.load_cargo_manifest(&manifest)?;
    editor.open_libraries();
    let draw = |editor: &mut Editor, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1340.0, 820.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| editor.draw_workspace(ctx),
        )
    };
    let find = |output: &egui::FullOutput, label: &str| -> Result<_> {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .with_context(|| format!("Libraries panel is missing {label}"))
    };
    draw(&mut editor, vec![]);
    let output = draw(&mut editor, vec![]);
    let position = find(&output, "Project dependencies")?;
    let click = |pos| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    draw(&mut editor, click(position));
    let output = draw(&mut editor, vec![]);
    let position = find(&output, "Add a library…")?;
    draw(&mut editor, click(position));
    let output = draw(&mut editor, vec![]);
    find(&output, "Search crates.io by name or keyword")?;
    let position = find(&output, "Verify & reindex")?;
    let graph = editor.graph.clone();
    draw(&mut editor, click(position));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while editor.cargo_libraries_busy() {
        anyhow::ensure!(
            std::time::Instant::now() < deadline,
            "Library refresh did not finish"
        );
        editor.poll_libraries(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let output = draw(&mut editor, vec![]);
    find(&output, "library-panel")?;
    find(&output, "Cargo.toml refreshed · 0 nodes indexed")?;
    assert!(editor.graph == graph);
    let source = std::fs::read_to_string(&manifest)?;
    assert!(!source.contains("dependencies"));
    Ok(())
}

#[test]
fn double_click_opens_both_call_modes_and_back_restores_the_caller() -> Result<()> {
    use crate::graph::Kind;
    use std::fs;
    let dir = tempfile::tempdir()?;
    crate::project::write_project(
        "mod hi; struct A; struct B; impl A { fn plus(&self)->u8 {1} } impl B { fn plus(&self)->u8 {2} } fn main() { crate::hi::hi::run(); }",
        dir.path(),
        &Default::default(),
    )?;
    let folder = dir.path().join("src/hi");
    fs::create_dir(&folder)?;
    fs::write(folder.join("mod.rs"), "pub mod hi; pub fn run() {}")?;
    fs::write(folder.join("hi.rs"), "pub fn run() {}")?;
    for kind in [
        Kind::RustCallExec,
        Kind::RustFunctionResult,
        Kind::RustInvoke,
    ] {
        let ctx = egui::Context::default();
        let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        editor.load_cargo_manifest(&dir.path().join("Cargo.toml"))?;
        let id = if kind == Kind::RustInvoke {
            *editor
                .graph
                .nodes
                .iter()
                .find(|(_, n)| n.name() == "Call · crate::hi::hi::run")
                .context("Missing imported module call")?
                .0
        } else {
            let signature = editor
                .rust_files
                .local_calls()
                .find(|f| f.path == "self::B::plus")
                .context("Missing B::plus")?
                .clone();
            editor.create_node(kind, [350.0, 400.0], Some(signature))?
        };
        let expected = editor.graph.clone();
        let draw = |editor: &mut Editor, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| editor.graph_panel(ui));
                },
            )
        };
        let point = |output: &egui::FullOutput, label: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .with_context(|| format!("Missing {label}"))
        };
        let click = |pos| {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            events.extend([true, false].map(|pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            }));
            events
        };
        let label = if kind == Kind::RustInvoke {
            "run · hi"
        } else {
            "plus · B"
        };
        let pos = point(&draw(&mut editor, vec![]), label)?;
        draw(&mut editor, click(pos));
        assert_eq!(editor.rust_files.function_name(), Some("main"));
        draw(&mut editor, click(pos));
        if kind == Kind::RustInvoke {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while editor.rust_files.function_name() == Some("main")
                && std::time::Instant::now() < deadline
            {
                let _ = ctx.run(Default::default(), |ctx| editor.poll_method(ctx));
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(
                editor.rust_files.function_name(),
                Some("run"),
                "{}",
                editor.status
            );
            assert_eq!(
                editor
                    .rust_files
                    .current_path()
                    .context("Missing file")?
                    .canonicalize()?,
                folder.join("hi.rs").canonicalize()?
            );
        } else {
            assert_eq!(editor.rust_files.function_name(), Some("B::plus"));
        }
        let back = point(&draw(&mut editor, vec![]), "Back")?;
        draw(&mut editor, click(back));
        assert_eq!(editor.graph, expected);
        assert_eq!(editor.canvas.selected, Some(id));
    }
    Ok(())
}
#[test]
fn graph_shortcuts_undo_a_whole_pointer_drag_and_restore_deleted_links() -> Result<()> {
    use eframe::App;
    use egui::{Event, Key, Modifiers, PointerButton};
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    let mut frame = eframe::Frame::_new_kittest();
    let mut draw = |editor: &mut Editor, events, modifiers| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                )),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| editor.update(ctx, &mut frame),
        )
    };
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let key = |key, modifiers| {
        [true, false]
            .map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            })
            .into()
    };
    let command = Modifiers {
        command: true,
        ctrl: true,
        ..Modifiers::NONE
    };
    draw(&mut editor, vec![], Modifiers::NONE);
    let original = editor.graph.clone();
    let start = draw(&mut editor, vec![], Modifiers::NONE)
        .shapes
        .into_iter()
        .find_map(|s| {
            if let egui::Shape::Text(t) = s.shape
                && t.galley.text() == "19"
                && s.clip_rect.contains(t.visual_bounding_rect().center())
            {
                Some(t.visual_bounding_rect().center())
            } else {
                None
            }
        })
        .context("Missing integer on the canvas")?;
    draw(
        &mut editor,
        vec![Event::PointerMoved(start), button(start, true)],
        Modifiers::NONE,
    );
    let mut pos = start;
    for _ in 0..3 {
        pos += egui::vec2(11.0, 4.0);
        draw(&mut editor, vec![Event::PointerMoved(pos)], Modifiers::NONE);
    }
    draw(&mut editor, vec![button(pos, false)], Modifiers::NONE);
    let moved = editor.graph.clone();
    assert_ne!(moved, original);
    draw(&mut editor, key(Key::Z, command), command);
    assert_eq!(editor.graph, original);
    draw(&mut editor, key(Key::Y, command), command);
    assert_eq!(editor.graph, moved);
    draw(
        &mut editor,
        key(Key::Delete, Modifiers::NONE),
        Modifiers::NONE,
    );
    assert!(editor.graph.links.len() < moved.links.len());
    draw(&mut editor, key(Key::Z, command), command);
    assert_eq!(editor.graph, moved);
    Ok(())
}
