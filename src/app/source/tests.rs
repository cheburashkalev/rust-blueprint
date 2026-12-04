use super::*;
use anyhow::{Context, Result};
use egui::{Event, Modifiers, Pos2};

#[test]
fn source_drag_and_graph_multiselect_follow_exact_rust_ranges() -> Result<()> {
    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "main.rs")?;
    let path = dir.path().join("main.rs");
    let source = "// подсказка 🦀\nfn main() {\n    println!(\"один\");\n    println!(\"два\");\n}\nfn other() { println!(\"ещё\"); }\n";
    std::fs::write(&path, source)?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.open_rust_path(path);
    editor.canvas.fit_graph();
    let mut time = 0.0;
    let mut draw = |editor: &mut Editor, events, modifiers| {
        time += 0.5;
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(1100.0, 820.0),
                )),
                events,
                time: Some(time),
                modifiers,
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::top("graph")
                    .exact_height(380.0)
                    .show(ctx, |ui| {
                        editor
                            .canvas
                            .show(
                                ui,
                                &mut editor.graph,
                                Default::default(),
                                "main",
                                &Default::default(),
                                &Default::default(),
                            )
                            .1
                            .unwrap_or_else(|e| panic!("{e}"));
                    });
                egui::CentralPanel::default().show(ctx, |ui| editor.live_source_panel(ui));
            },
        )
    };
    let button = |pos, pressed, modifiers| Event::PointerButton {
        pos,
        pressed,
        modifiers,
        button: egui::PointerButton::Primary,
    };
    let plain = Modifiers::NONE;
    draw(&mut editor, vec![], plain);
    let frame = draw(&mut editor, vec![], plain);
    let text = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == source => Some(t),
            _ => None,
        })
        .context("Missing live Rust source")?;
    let position = |byte| {
        text.pos
            + text
                .galley
                .pos_from_cursor(egui::text::CCursor::new(source[..byte].chars().count()))
                .center()
                .to_vec2()
    };
    let start = position(source.find("println!").context("Missing statement")?);
    let end = position(
        source
            .find("\"два\");")
            .context("Missing second statement")?
            + "\"два\");".len(),
    );
    draw(
        &mut editor,
        vec![Event::PointerMoved(start), button(start, true, plain)],
        plain,
    );
    draw(&mut editor, vec![Event::PointerMoved(end)], plain);
    let frame = draw(&mut editor, vec![button(end, false, plain)], plain);
    assert_eq!(editor.canvas.selection().count(), 4);
    let literal_pos = |label: &str| {
        frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .with_context(|| format!("Missing graph literal {label}"))
    };
    let first = literal_pos("\"один\"")?;
    let second = literal_pos("\"два\"")?;
    let shift = Modifiers::SHIFT;
    for (pos, mods) in [(first, plain), (second, shift)] {
        draw(
            &mut editor,
            vec![
                Event::PointerMoved(pos),
                button(pos, true, mods),
                button(pos, false, mods),
            ],
            mods,
        );
    }
    assert_eq!(editor.canvas.selection().count(), 2);
    let frame = draw(&mut editor, vec![], plain);
    let text = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == source => Some(t),
            _ => None,
        })
        .context("Missing highlighted Rust")?;
    let marked: Vec<_> = text
        .galley
        .job
        .sections
        .iter()
        .filter(|s| s.format.background != egui::Color32::TRANSPARENT)
        .map(|s| &source[s.byte_range.clone()])
        .collect();
    assert_eq!(marked, ["\"один\"", "\"два\""]);
    let byte = source.find("ещё").context("Missing other function")?;
    let cursor = egui::text::CCursor::new(source[..byte].chars().count());
    let pos = text.pos + text.galley.pos_from_cursor(cursor).center().to_vec2();
    draw(
        &mut editor,
        vec![
            Event::PointerMoved(pos),
            button(pos, true, plain),
            button(pos, false, plain),
        ],
        plain,
    );
    assert_eq!(editor.rust_files.function_name(), Some("other"));
    let id = editor
        .canvas
        .selected
        .context("Missing node for other function")?;
    assert_eq!(editor.graph.nodes[&id].value, "\"ещё\"");
    editor
        .graph
        .nodes
        .get_mut(&id)
        .context("Missing literal")?
        .value = "\"изменено\"".into();
    let (_, preview) = editor
        .rust_source_preview()
        .context("Missing live preview")?;
    let preview = preview?;
    let byte = preview
        .code
        .find("изменено")
        .context("Live source did not update")?;
    assert_eq!(preview.spans.node_at(byte), Some(id));
    Ok(())
}
