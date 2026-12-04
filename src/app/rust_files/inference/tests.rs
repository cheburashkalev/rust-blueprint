use super::*;
use crate::graph::Kind;
use anyhow::ensure;
use std::fs;

#[test]
fn graph_selects_unit_enum_variants_and_same_typed_constants() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    crate::project::test_source_manifest(tmp.path(), "main.rs")?;
    let path = tmp.path().join("main.rs");
    let code = "enum Mode { Alpha, Beta, Data(u8), Fields { x: u8 } } struct Status; impl Status { const YES: Self = Status; const NO: Self = Status; const OTHER: usize = 1; } fn main() { consume(Mode::Alpha, Status::YES); }";
    fs::write(&path, code)?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    let file = editor.load_rust_file(path.clone())?;
    editor.focus_rust_function(file, editor.rust_files.files[file].selected)?;
    analyze(&mut editor, &ctx)?;
    let choices = editor.rust_files.graph_choices(&editor.graph);
    let (&id, variants) = choices
        .iter()
        .find(|(_, g)| g.category == "Enum")
        .context("Missing enum selector")?;
    assert_eq!(variants.members, ["Alpha", "Beta"]);
    let constants = choices
        .values()
        .find(|g| g.category == "Const")
        .context("Missing const selector")?;
    assert_eq!(constants.members, ["NO", "YES"]);
    let links = editor.graph.links.clone();
    for (&node_id, node) in &mut editor.graph.nodes {
        node.position = if node_id == id {
            [30.0, 30.0]
        } else {
            [900.0, 700.0]
        };
    }
    let mut canvas = crate::canvas::Canvas::default();
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 480.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = canvas.show(
                        ui,
                        &mut editor.graph,
                        Default::default(),
                        "main",
                        &Default::default(),
                        &choices,
                    );
                });
            },
        )
    };
    let pos = |output: egui::FullOutput, label: &str| -> Result<egui::Pos2> {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .with_context(|| format!("Missing selector label {label}"))
    };
    let click = |pos| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                pressed: true,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            },
            egui::Event::PointerButton {
                pos,
                pressed: false,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            },
        ]
    };
    let alpha = pos(frame(vec![]), "Alpha")?;
    frame(click(alpha));
    let beta = pos(frame(vec![]), "Beta")?;
    frame(click(beta));
    assert_eq!(editor.graph.nodes[&id].value, "Mode::Beta");
    assert_eq!(editor.graph.links, links);
    editor.save_rust(false)?;
    assert!(fs::read_to_string(path)?.contains("consume(Mode::Beta, Status::YES)"));
    Ok(())
}

fn analyze(editor: &mut Editor, ctx: &egui::Context) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        editor.update_local_types(ctx);
        let state = &editor.rust_files.inference;
        if let Some(error) = &state.error {
            anyhow::bail!("{error}");
        }
        if state.key.is_some() && state.worker.is_none() && state.queued.is_none() {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "Timed out waiting for inferred types"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn inferred_locals_follow_rust_constraints_and_shadowing_without_changing_source() -> Result<()> {
    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "main.rs")?;
    let path = dir.path().join("main.rs");
    let code = "fn main() { /* 🦀 */ let mut items = Vec::new(); items.push(2u16); let value = items.len(); let value = value.is_power_of_two(); let _ = value; }";
    fs::write(&path, code)?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    let file = editor.load_rust_file(path.clone())?;
    editor.focus_rust_function(file, editor.rust_files.files[file].selected)?;
    ensure!(
        editor.graph.nodes.values().any(|n| local_name(n).is_some()),
        "No local bindings"
    );
    let original = editor.graph.clone();
    analyze(&mut editor, &ctx)?;
    let types = |title: &str| {
        editor
            .graph
            .nodes
            .iter()
            .filter(|(_, n)| n.display_name() == title)
            .map(|(&id, _)| editor.inferred_type(id))
            .collect::<Vec<_>>()
    };
    assert_eq!(types("Set · items"), [Some("Vec<u16>")]);
    assert_eq!(types("Set · value"), [Some("usize"), Some("bool")]);
    assert_eq!(types("Get · value"), [Some("usize"), Some("bool")]);
    let mut graph = editor.graph.clone();
    let branch = graph.add(Kind::Branch, [0.0, 0.0])?;
    for (&node, get) in editor
        .graph
        .nodes
        .iter()
        .filter(|(_, n)| n.display_name() == "Get · value")
    {
        let hint = editor.inferred_type(node);
        let output = crate::graph::OutputType::from_node(get, 0)
            .context("missing Get pin")?
            .with_inferred_type(hint);
        let wire = crate::graph::Link {
            from: crate::graph::Pin { node, slot: 0 },
            to: crate::graph::Pin {
                node: branch,
                slot: 1,
            },
        };
        assert_eq!(
            output.input_slot(Kind::Branch, None).is_some(),
            hint == Some("bool")
        );
        assert_eq!(
            graph.connect_with_hint(wire, hint).is_ok(),
            hint == Some("bool")
        );
    }
    assert_eq!(original, editor.graph);
    assert!(!editor.rust_changes_pending());
    let literal = editor
        .graph
        .nodes
        .values_mut()
        .find(|n| n.kind == Kind::Literal && n.value == "2u16")
        .context("Missing literal")?;
    literal.value = "2u32".into();
    std::thread::sleep(DEBOUNCE);
    analyze(&mut editor, &ctx)?;
    assert!(
        editor
            .graph
            .nodes
            .iter()
            .any(|(&id, n)| n.display_name() == "Set · items"
                && editor.inferred_type(id) == Some("Vec<u32>"))
    );
    assert_eq!(fs::read_to_string(path)?, code);
    Ok(())
}

#[test]
#[ignore = "requires axum and tokio crate sources"]
fn resolves_axum_router_chain_and_awaited_tokio_listener_with_project_errors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = r#"async fn handler() -> &'static str { "ok" }
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let v6 = axum::Router::new();
    let _ = axum::http::StatusCode::INTERNAL_SERVER_ERROR;
    let v9 = v6.route("/health", axum::routing::get(handler));
    let v10 = v9.route("/echo", axum::routing::post(handler));
    let v7 = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    axum::serve(v7, v10).await?;
    Ok(())
}"#;
    crate::project::write_project(source, dir.path(), &Default::default())?;
    let manifest = dir.path().join("Cargo.toml");
    let mut toml = fs::read_to_string(&manifest)?;
    if !toml.contains("[dependencies]") {
        toml.push_str("\n[dependencies]\n");
    }
    toml.push_str(
        "\naxum = \"0.8\"\ntokio = { version = \"1\", features = [\"rt-multi-thread\"] }\n",
    );
    fs::write(manifest, toml)?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    let file = editor.load_rust_file(dir.path().join("src/main.rs"))?;
    let main = editor.rust_files.files[file].selected;
    editor.focus_rust_function(file, main)?;
    analyze(&mut editor, &ctx)?;
    let status = editor
        .rust_files
        .value_choices()
        .values()
        .find(|g| g.prefix == "axum::http::StatusCode")
        .context("Missing StatusCode selector")?;
    assert_eq!(status.category, "Const");
    assert!(
        ["OK", "NOT_FOUND", "INTERNAL_SERVER_ERROR"]
            .into_iter()
            .all(|s| status.members.iter().any(|member| member == s))
    );
    for (name, ty) in [
        ("v6", "Router"),
        ("v9", "Router"),
        ("v10", "Router"),
        ("v7", "TcpListener"),
    ] {
        let (&id, _) = editor
            .graph
            .nodes
            .iter()
            .find(|(_, n)| local_name(n).as_deref() == Some(name))
            .context("Missing binding")?;
        let actual = editor.inferred_type(id);
        assert!(
            actual.is_some_and(|actual| actual
                .split('<')
                .next()
                .is_some_and(|head| head.ends_with(ty))),
            "{name}: {actual:?}"
        );
    }
    let getter = |editor: &Editor, name| -> Result<_> {
        editor
            .graph
            .nodes
            .iter()
            .find(|(_, n)| n.name() == format!("Get · {name}"))
            .map(|(&id, _)| id)
            .context("Missing variable read on canvas")
    };
    let listener = getter(&editor, "v7")?;
    let router = getter(&editor, "v10")?;
    let method = crate::rust_nodes::RustFunction::from_signature(
        "tokio::net::TcpListener::local_addr".into(),
        &syn::parse_quote!(fn local_addr(&self) -> std::io::Result<std::net::SocketAddr>),
    )
    .context("Missing receiver")?;
    let offered = |editor: &Editor, id| -> Result<bool> {
        let output = crate::graph::OutputType::from_node(&editor.graph.nodes[&id], 0)
            .context("Missing output pin")?
            .with_inferred_type(editor.inferred_type(id));
        Ok(output
            .input_slot(Kind::RustFunctionResult, Some(&method))
            .is_some())
    };
    assert!(offered(&editor, listener)?);
    assert!(!offered(&editor, router)?);
    let set = editor
        .graph
        .nodes
        .iter()
        .find(|(_, n)| local_name(n).as_deref() == Some("v7"))
        .map(|(&id, _)| id)
        .context("Missing listener binding")?;
    let literal = editor.graph.add(Kind::Literal, [0.0; 2])?;
    editor
        .graph
        .nodes
        .get_mut(&literal)
        .context("Missing literal")?
        .value = "17_u32".into();
    editor.graph.connect(crate::graph::Link {
        from: crate::graph::Pin {
            node: literal,
            slot: 0,
        },
        to: crate::graph::Pin { node: set, slot: 1 },
    })?;
    std::thread::sleep(DEBOUNCE);
    analyze(&mut editor, &ctx)?;
    assert_eq!(editor.inferred_type(listener), Some("u32"));
    assert!(!offered(&editor, listener)?);
    assert_eq!(fs::read_to_string(dir.path().join("src/main.rs"))?, source);
    Ok(())
}
