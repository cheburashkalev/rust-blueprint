use super::*;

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
