use super::*;
use crate::{
    graph::{Graph, Node},
    project::reverse::Functions,
};
use anyhow::Context;

mod server;

#[test]
fn every_graph_kind_has_a_documented_creation_route() -> Result<()> {
    let source = syn::parse_file(include_str!("../../graph/kinds.rs"))?;
    let kinds = source
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Enum(item) if item.ident == "Kind" => Some(&item.variants),
            _ => None,
        })
        .context("Missing graph kind enum")?;
    let routes = include_str!("../../../NODE-CATALOG.md");
    for kind in kinds {
        assert!(
            routes.contains(&format!("`{}`", kind.ident)),
            "Document the creation route for {}",
            kind.ident
        );
    }
    Ok(())
}

#[test]
fn async_calls_are_indexed_even_when_the_awaited_output_is_unit() -> Result<()> {
    let functions =
        Functions::parse("async fn flush() {} async fn size() -> usize { 1 } fn caller() {}")?;
    let caller = functions.items.last().context("Missing caller")?;
    for (item, awaited) in functions.items[..2].iter().zip(["()", "usize"]) {
        let call = item
            .call_from(caller)
            .context("Async function absent from catalog")?;
        assert!(call.has_result());
        assert_eq!(
            call.returns,
            format!("impl std::future::Future<Output = {awaited}>")
        );
    }
    Ok(())
}

fn from_empty_palette(editor: &mut Editor, ctx: &egui::Context, label: &str) -> Result<Node> {
    editor.graph = Graph::empty();
    editor.canvas = Default::default();
    let draw = |editor: &mut Editor, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| editor.node_palette(ui, &label.to_lowercase()));
            },
        )
    };
    draw(editor, vec![]);
    let pos = draw(editor, vec![])
        .shapes
        .into_iter()
        .find_map(|shape| {
            if let egui::Shape::Text(text) = shape.shape
                && text.galley.text() == label
            {
                Some(text.visual_bounding_rect().center())
            } else {
                None
            }
        })
        .with_context(|| format!("Empty palette does not offer {label}"))?;
    let mut events = vec![egui::Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    }));
    draw(editor, events);
    let selected = editor
        .canvas
        .selected
        .with_context(|| format!("Could not insert {label}"))?;
    editor
        .graph
        .nodes
        .remove(&selected)
        .context("Missing inserted node")
}

#[test]
fn every_builtin_and_syntax_template_is_selectable_on_an_empty_canvas() -> Result<()> {
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.0);
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    for (_, kinds) in Kind::PALETTE {
        for &kind in kinds {
            let created = from_empty_palette(&mut editor, &ctx, kind.name())?;
            assert_eq!(created.kind, kind);
        }
    }
    for (label, expected) in templates::template_nodes()? {
        let created = from_empty_palette(&mut editor, &ctx, label)?;
        assert_eq!(created.kind, expected.kind, "{label}");
        assert_eq!(created.syntax, expected.syntax, "{label}");
    }
    Ok(())
}

#[test]
fn imported_fixture_can_be_rebuilt_from_the_empty_palette() -> Result<()> {
    let samples = [
        (
            r#"fn main() {
        let pair = (7, 8);
        let list = [pair.0, pair.1];
        let total = list[0] + list[1];
        let valid = total > 10;
        if valid { println!("accepted"); } else { println!("rejected"); }
    }"#,
            "accepted",
        ),
        (
            r#"fn main() {
        let items = vec![12, 18];
        let _part = 10..=20;
        let score = example(items[0]);
        let _message = format!("score {}", score);
        match score {
            12 => { println!("twelve"); },
            _ => { println!("other"); }
        }
    }
    fn example(value: i32) -> i32 { value }"#,
            "twelve",
        ),
    ];
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    ctx.style_mut(|s| s.animation_time = 0.0);
    for (source, expected) in samples {
        let functions = Functions::parse(source)?;
        let (mut graph, _) = functions.items[0].graph_with_spans(source)?;
        for node in graph.nodes.values_mut().filter(|n| n.kind != Kind::Start) {
            let label = match node.kind {
                Kind::RustSyntax if node.name().starts_with("Get · ") => "Variable",
                Kind::RustSyntax if node.name().starts_with("Field · ") => "Field",
                Kind::RustSyntax if node.name().starts_with("Macro · ") => {
                    node.name().trim_start_matches("Macro · ")
                }
                Kind::RustSyntax if node.name() == "Range" => "Inclusive range",
                Kind::RustFunctionResult => "Function call result",
                Kind::RustInvoke => "Macro statement",
                Kind::RustSyntax => node.name(),
                kind => kind.name(),
            };
            let mut manual = from_empty_palette(&mut editor, &ctx, label)?;
            anyhow::ensure!(manual.kind == node.kind, "Wrong kind for {label}");
            manual.match_arms.clone_from(&node.match_arms);
            for output in [false, true] {
                assert_eq!(manual.pin_count(output), node.pin_count(output), "{label}");
                for slot in 0..node.pin_count(output) {
                    assert_eq!(
                        manual.pin(slot, output).map(|p| p.1),
                        node.pin(slot, output).map(|p| p.1),
                        "{label}"
                    );
                }
            }
            // Supply the editable properties, keeping the pins and syntax from the new node.
            manual.value.clone_from(&node.value);
            manual.local_binding.clone_from(&node.local_binding);
            if let Some(syntax) = &mut manual.syntax {
                if label == "Field" {
                    syntax.fragments[1] =
                        format!(").{}", node.name().trim_start_matches("Field · "));
                } else if label == "Macro statement" {
                    syntax.fragments[0] = "println!(".into();
                }
            }
            *node = manual;
        }
        let code = functions.items[0]
            .replace_body_with_spans(source, &graph)?
            .0;
        let output = crate::project::run_program(&code, &Default::default())?;
        assert_eq!(output.lines().next(), Some(expected));
    }
    Ok(())
}
