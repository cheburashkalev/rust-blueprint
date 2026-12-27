#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use crate::graph::{Kind, Node};

#[test]
fn migrate_return_parentheses_without_touching_comments() {
    let new = "    return (x) + (y);\n";
    assert!(super::generated_parens_only(&format!("fn f() {{ {} }}", new.replace("return (x) + (y);", "return ((x) + (y));")), &format!("fn f() {{ {new} }}")));
    assert!(!super::generated_parens_only("fn f() { return ((x) + (y)); // keep\n}", &format!("fn f() {{ {new} }}")));
    assert!(!super::generated_parens_only("fn f() { return ((x) - (y)); }", &format!("fn f() {{ {new} }}")));
}

#[test]
fn bp00_examples_reopen_every_saved_function_and_preserve_source() -> Result<()> {
    let fixtures = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("tests/fixtures/bp00");
    for relative in [
        "discount/src/main.rs",
        "handlers/src/main.rs",
        "http-health/src/main.rs",
        "http-health/src/health.rs",
        "http-health/src/echo.rs",
    ] {
        let fixture = fixtures.join(relative);
        let dir = tempfile::tempdir()?;
        let path = dir
            .path()
            .join(fixture.file_name().context("fixture name")?);
        fs::copy(&fixture, &path)?;
        fs::create_dir(dir.path().join(".rust-blueprint"))?;
        fs::copy(sidecar_path(&fixture), sidecar_path(&path))?;
        let original = fs::read(&path)?;
        let mut doc = Document::open(&path)?;
        assert!(!doc.functions.items.is_empty(), "{relative}");
        assert_eq!(doc.sidecar.views.len(), doc.functions.items.len());
        for i in 0..doc.functions.items.len() {
            // A missing or stale sidecar would otherwise silently re-import Rust.
            let function = &doc.functions.items[i];
            let occurrence = doc.occurrence(i)?;
            let saved = doc
                .sidecar
                .views
                .iter()
                .find(|view| view.name == function.name && view.occurrence == occurrence)
                .context("Missing saved function")?;
            assert_eq!(
                saved.source,
                &doc.source[function.item_range.clone()],
                "{relative}"
            );
            let graph = doc.select_graph(i)?;
            assert_eq!(graph, saved.graph);
            assert!(!graph.links.is_empty(), "{relative} function {i}");
            doc.save_graph(i, &graph)?;
            assert_eq!(fs::read(&path)?, original, "{relative}");
            let reopened = Document::open(&path)?;
            assert_eq!(reopened.select_graph(i)?, graph, "{relative}");
        }
    }
    Ok(())
}

#[test]
fn user_event_signatures_require_safe_synchronous_static_payloads() -> Result<()> {
    for (source, expected_valid) in [
        ("fn event(value: u32) {}", true),
        ("fn event(value: &'static str) {}", true),
        ("async fn event(value: u32) {}", false),
        ("unsafe fn event(value: u32) {}", false),
        ("fn event(value: &str) {}", false),
        ("fn event<T>(value: T) {}", false),
        ("fn event(mut value: u32) {}", false),
        ("fn event((left, right): (u32, u32)) {}", false),
    ] {
        let functions = crate::project::reverse::Functions::parse(source)?;
        let function = functions.items.first().context("event function")?;
        assert_eq!(
            Document::validate_user_event(function, source).is_ok(),
            expected_valid,
            "unexpected validation result for {source}"
        );
    }
    Ok(())
}

#[test]
fn await_is_validated_against_the_owning_async_context() -> Result<()> {
    let graph_for = |statement: &str| -> Result<Graph> {
        let mut graph = Graph::empty();
        let statement_id = graph.place(Node::new(Kind::RustStatement), [240., 80.])?;
        graph
            .nodes
            .get_mut(&statement_id)
            .context("statement")?
            .value = statement.into();
        graph.connect(crate::graph::Link {
            from: crate::graph::Pin {
                node: NodeId(0),
                slot: 0,
            },
            to: crate::graph::Pin {
                node: statement_id,
                slot: 0,
            },
        })?;
        Ok(graph)
    };
    for (source, statement, expected_valid) in [
        ("fn sync() {}", "future.await;", false),
        ("async fn asynchronous() {}", "future.await;", true),
        (
            "fn nested_async_block() {}",
            "let _future = async { future.await };",
            true,
        ),
        (
            "async fn nested_sync_closure() {}",
            "let _closure = || future.await;",
            false,
        ),
        (
            "fn nested_async_closure() {}",
            "let _closure = async || future.await;",
            true,
        ),
        (
            "async fn nested_sync_trait_method() {}",
            "trait Local { fn method() { future.await; } }",
            false,
        ),
        (
            "async fn nested_async_trait_method() {}",
            "trait Local { async fn method() { future.await; } }",
            true,
        ),
        (
            "async fn nested_const_initializer() {}",
            "const VALUE: () = { future.await; };",
            false,
        ),
    ] {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("await.rs");
        fs::write(&path, source)?;
        let document = Document::open(&path)?;
        let result = document.preview(0, &graph_for(statement)?);
        assert_eq!(
            result.is_ok(),
            expected_valid,
            "unexpected `.await` validation result for {source}: {result:?}"
        );
        if !expected_valid {
            assert!(format!("{:#}", result.unwrap_err()).contains("async"));
        }
    }
    Ok(())
}

#[test]
fn moving_a_node_and_camera_does_not_replace_the_rust_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let source = "fn main() { /* keep formatting */ println!(\"hi\"); }\n";
    fs::write(&path, source)?;
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(old)?;
    let modified = fs::metadata(&path)?.modified()?;
    let mut doc = Document::open(&path)?;
    let mut graph = doc.select_graph(0)?;
    let (&id, node) = graph.nodes.iter_mut().next().context("missing entry")?;
    node.position = [333., 127.];
    graph.set_route(graph.links[0], vec![[155., 310.]])?;
    graph.notes.insert(id, "Only visible on the canvas".into());
    graph.bookmarks.push(crate::graph::CameraBookmark {
        title: "Entry".into(),
        pan: [15., 17.],
        zoom: 0.75,
        node: Some(id),
        frame: None,
        anchor: Some([333., 127.]),
        parents: vec![1],
    });
    graph.frames.push(crate::graph::CommentFrame {
        key: 1,
        title: "Parsing".into(),
        note: "Check UTF-8".into(),
        color: 0x365c81,
        position: [-5., -10.],
        size: [720., 340.],
        move_contents: true,
    });
    let camera = ([15., 17.], 0.75, Some(id));
    doc.save_view(0, &graph, camera)?;
    assert_eq!(fs::metadata(&path)?.modified()?, modified);
    assert_eq!(fs::read_to_string(&path)?, source);
    let reopened = Document::open(&path)?;
    assert_eq!(reopened.select_camera(0), Some(camera));
    assert_eq!(reopened.select_graph(0)?, graph);
    Ok(())
}

#[test]
fn saves_rust_and_reopens_graph_layout_without_rewriting_other_items() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(
        &path,
        "// keep\npub fn first() { println!(\"old\"); }\nfn other() {}\n",
    )?;
    let mut document = Document::open(&path)?;
    let mut graph = document.select_graph(0)?;
    let node = graph
        .nodes
        .values_mut()
        .find(|node| node.value.contains("old"))
        .context("Missing text node")?;
    node.value = node.value.replace("old", "new");
    node.position = [321.0, 654.0];
    document.save_graph(0, &graph)?;
    let reopened = Document::open(&path)?;
    assert_eq!(reopened.select_graph(0)?, graph);
    assert!(reopened.source.starts_with("// keep\npub fn first()"));
    assert!(reopened.source.ends_with("\nfn other() {}\n"));
    assert!(reopened.source.contains("new"));
    Ok(())
}

#[test]
fn external_changes_are_preserved_when_save_is_rejected() -> Result<()> {
    for change_layout in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        fs::write(&path, "fn first() {}\n")?;
        let mut document = Document::open(&path)?;
        let graph = document.select_graph(0)?;
        let changed = if change_layout {
            sidecar_path(&document.identity)
        } else {
            path.clone()
        };
        fs::create_dir_all(changed.parent().context("Missing parent")?)?;
        fs::write(&changed, "external edit")?;
        assert!(document.save_graph(0, &graph).is_err());
        assert_eq!(fs::read_to_string(changed)?, "external edit");
    }
    Ok(())
}

#[test]
fn revision_advances_on_every_write_path() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "fn first() {}\n")?;
    let mut document = Document::open(&path)?;
    let start = document.revision();
    assert_eq!(start.value(), 0);

    // save_source bumps the revision.
    document.save_source("fn first() { second(); }\nfn second() {}\n")?;
    assert!(document.revision() > start);
    let after_source = document.revision();

    // save_view (graph save) bumps it again.
    let graph = document.select_graph(0)?;
    document.save_graph(0, &graph)?;
    assert!(document.revision() > after_source);

    // A reopened document starts fresh at 0.
    let reopened = Document::open(&path)?;
    assert_eq!(reopened.revision().value(), 0);
    Ok(())
}

#[test]
fn stale_revision_is_detected_against_current() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "fn first() {}\n")?;
    let mut document = Document::open(&path)?;
    let snapshot_revision = document.revision();
    document.save_source("fn first() { crate::second(); }\n")?;
    // The snapshot taken before the edit is now stale.
    assert!(snapshot_revision.is_stale_against(document.revision()));
    assert!(!document.revision().is_stale_against(snapshot_revision));
    Ok(())
}

#[test]
fn moving_nodes_preserves_exact_rust_source() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let source = "fn first() { /* keep this */ println!(\"hello\"); }\r\n";
    fs::write(&path, source)?;
    let mut document = Document::open(&path)?;
    let mut graph = document.select_graph(0)?;
    for node in graph.nodes.values_mut() {
        node.position = [500.0, 600.0];
    }
    let camera = ([21.0, -42.0], 0.75, Some(NodeId(0)));
    document.save_view(0, &graph, camera)?;
    assert_eq!(fs::read_to_string(&path)?, source);
    assert_eq!(Document::open(&path)?.select_camera(0), Some(camera));
    Ok(())
}

#[test]
fn connected_http_return_updates_only_its_signature_and_preserves_source_mapping() -> Result<()> {
    use crate::graph::{HttpAction, Kind};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let prefix = "// keep\npub async fn health() -> axum::response::Response { todo!() }\n";
    fs::write(&path, format!("{prefix}pub(crate) fn hello() {{}}\n"))?;
    let mut doc = Document::open(&path)?;
    let graph = Graph::http_health()?;
    let response = *graph
        .nodes
        .iter()
        .find(|(_, n)| matches!(n.kind, Kind::HttpAction(HttpAction::Respond(_))))
        .unwrap()
        .0;
    let mut disconnected = graph.clone();
    disconnected
        .links
        .retain(|l| l.to.node != response || l.to.slot != 0);
    assert_eq!(disconnected.http_return_type(), None);
    assert_eq!(doc.pending_http_output(1, &disconnected), None);
    let code = doc.preview(1, &graph)?;
    assert!(code.starts_with(&format!(
        "{prefix}pub(crate) fn hello() -> axum::response::Response {{"
    )));
    let position = code.rfind("IntoResponse::into_response").unwrap();
    assert_eq!(
        doc.source_spans(1, &graph)?.node_at(position),
        Some(response)
    );
    doc.save_graph(1, &graph)?;
    let doc = Document::open(&path)?;
    assert_eq!(doc.source, code);
    assert_eq!(doc.select_graph(1)?, graph);
    assert_eq!(
        doc.source_spans(1, &graph)?.node_at(position),
        Some(response)
    );

    // Projects saved by earlier versions can already have the right body and layout.
    let old = code.replace("fn hello() -> axum::response::Response", "fn hello()");
    fs::write(&path, &old)?;
    let sidecar = sidecar_path(&path);
    let mut saved: SavedFile = serde_json::from_slice(&fs::read(&sidecar)?)?;
    saved.views[0].source = saved.views[0]
        .source
        .replace("fn hello() -> axum::response::Response", "fn hello()");
    fs::write(sidecar, serde_json::to_vec(&saved)?)?;
    let mut doc = Document::open(&path)?;
    let unchanged = doc.select_graph(1)?;
    assert_eq!(doc.preview(1, &unchanged)?, code);
    assert_eq!(
        doc.source_spans(1, &unchanged)?.node_at(position),
        Some(response)
    );
    doc.save_graph(1, &unchanged)?;
    assert_eq!(fs::read_to_string(path)?, code);
    Ok(())
}

#[test]
#[ignore = "compiles a generated HTTP function against Axum with Cargo"]
fn saved_ordinary_function_with_http_response_compiles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("src");
    fs::create_dir(&src)?;
    let path = src.join("lib.rs");
    fs::write(&path, "pub fn hello() {}\n")?;
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname='hello_http'\nversion='0.1.0'\nedition='2024'\n[dependencies]\naxum='0.8'\nserde_json='1'\n",
    )?;
    Document::open(&path)?.save_graph(0, &Graph::http_health()?)?;
    let result = std::process::Command::new("cargo")
        .args(["check", "--quiet"])
        .current_dir(dir.path())
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[test]
fn rename_preserves_layout_and_unconnected_cards_in_a_saved_canvas() -> Result<()> {
    use crate::graph::{Kind, LocalBinding};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    fs::write(
        &path,
        "fn main() { let total = 1; println!(\"{}\", total); }",
    )?;
    let mut doc = Document::open(&path)?;
    let mut graph = doc.select_graph(0)?;
    let extra = graph.add(Kind::Text, [425., 327.])?;
    graph.nodes.get_mut(&extra).unwrap().value = "total".into();
    let local = *graph
        .nodes
        .iter()
        .find(|(_, n)| n.local_binding.is_some())
        .unwrap()
        .0;
    graph.nodes.get_mut(&local).unwrap().position = [138., 432.];
    let camera = ([37., 56.], 0.8, Some(local));
    doc.save_view(0, &graph, camera)?;
    let updated = doc.source.replace("total", "quantity");
    let (sidecar, _, bytes) = doc
        .sidecar_edit(&updated)?
        .context("Missing graph sidecar")?;
    fs::write(sidecar, bytes)?;
    fs::write(&path, updated)?;
    let doc = Document::open(&path)?;
    let after = doc.select_graph(0)?;
    assert_eq!(doc.select_camera(0), Some(camera));
    assert_eq!(after.links, graph.links);
    assert_eq!(after.nodes[&extra], graph.nodes[&extra]);
    assert_eq!(after.nodes[&local].position, graph.nodes[&local].position);
    assert!(
        matches!(&after.nodes[&local].local_binding, Some(LocalBinding::Named { name, .. }) if name == "quantity")
    );
    Ok(())
}

#[test]
fn multiline_text_and_added_tuple_argument_compile_and_reopen() -> Result<()> {
    use crate::graph::{ArgumentEdit, Link, Pin};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    fs::write(&path, "fn main() { println!(\"{:?}\", (1_i64, 2_i64)); }\n")?;
    let mut doc = Document::open(&path)?;
    let mut graph = doc.select_graph(0)?;
    let tuple = *graph.nodes.iter().find(|(_, node)| {
        node.syntax.as_ref().is_some_and(|syntax| syntax.title == "Tuple")
    }).context("Tuple not imported")?.0;
    let shape = |graph: &Graph| graph.nodes[&tuple].syntax.as_ref().unwrap().inputs.len();
    assert_eq!(shape(&graph), 2);
    graph.edit_arguments(tuple, ArgumentEdit::Add)?;
    assert_eq!(shape(&graph), 3);

    let values = ["\nfirst\n\nquote \" and 🦀\n", ""];
    for value in values {
        let existing = graph.links.iter().find_map(|link| {
            (link.to.node == tuple && link.to.slot == 2).then_some(link.from.node)
        });
        let text = if let Some(id) = existing {
            id
        } else {
            let text = graph.add(Kind::Text, [480., 130.])?;
            graph.connect(Link { from: Pin { node: text, slot: 0 }, to: Pin { node: tuple, slot: 2 } })?;
            text
        };
        graph.nodes.get_mut(&text).context("text node")?.value = value.to_owned();
        doc.save_graph(0, &graph)?;
        let reopened = Document::open(&path)?;
        let after = reopened.select_graph(0)?;
        assert_eq!(after.nodes[&text].value, value);
        assert_eq!(shape(&after), 3);
        assert!(reopened.source.contains(&format!("{value:?}")), "{}", reopened.source);
        let build = std::process::Command::new("rustc")
            .args(["--edition=2024", "--crate-name=blueprint_text", "--emit=metadata"])
            .arg(&path)
            .arg("--out-dir")
            .arg(dir.path())
            .output()?;
        assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    }
    Ok(())
}
#[test]
fn generated_parentheses_migration_preserves_grouping_comments_and_literals() {
    use super::generated_parens_only;
    assert!(generated_parens_only(
        "fn main() { x = (a - (b - c)); while (!(done)) {} }",
        "fn main() { x = a - (b - c); while !(done) {} }",
    ));
    for (before, after) in [
        ("fn main() { x = a - (b - c); }", "fn main() { x = a - b - c; }"),
        ("fn main() { x = (a); /* (comment) */ }", "fn main() { x = a; /* comment */ }"),
        (r#"fn main() { x = ("(text)"); }"#, r#"fn main() { x = "text"; }"#),
        ("fn main() { x = (a); }", "fn main() { x = b; }"),
    ] {
        assert!(!generated_parens_only(before, after), "{before} -> {after}");
    }
}
