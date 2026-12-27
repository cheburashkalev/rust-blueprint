use super::*;
use crate::graph::{EntryInput, Link, Node};

fn key(view: &SavedFunction, name: &str) -> Result<ParameterKey> {
    view.ports
        .parameters
        .iter()
        .find(|p| p.parameter.name == name)
        .map(|p| p.key)
        .context("missing parameter")
}

#[test]
fn ambiguous_v1_parameter_names_expose_original_wires_without_saving() -> Result<()> {
    let root =
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("tests/fixtures/bp00/discount/src/main.rs");
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    fs::copy(&root, &path)?;
    let layout = sidecar_path(&path);
    fs::create_dir(dir.path().join(".rust-blueprint"))?;
    let mut old: SavedFile = serde_json::from_slice(&fs::read(sidecar_path(&root))?)?;
    assert_eq!(old.version, 1);
    let view = old
        .views
        .iter_mut()
        .find(|v| v.name == "discount")
        .context("discount")?;
    let entry = view.graph.nodes.get_mut(&NodeId(0)).context("entry")?;
    entry.entry_inputs[1].name = "amount".into();
    let wire = view
        .graph
        .links
        .iter()
        .find(|link| link.from.node == NodeId(0) && link.from.slot == 2)
        .context("old wire")?;
    let endpoint = format!("0.2 → {}.{}", wire.to.node.0, wire.to.slot);
    let bytes = serde_json::to_vec(&old)?;
    fs::write(&layout, &bytes)?;
    let mut doc = Document::open(&path)?;
    assert!(doc.has_wiring_issue());
    let report = doc.wiring_report()?;
    assert!(report.contains("Ambiguous parameter amount"));
    assert!(report.contains("discount #1") && report.contains("0.2 output amount"));
    assert!(report.contains(&endpoint));
    let graph = doc.select_graph(0)?;
    assert!(doc.save_graph(0, &graph).is_err());
    assert_eq!(fs::read(layout)?, bytes);
    assert_eq!(fs::read(path)?, fs::read(root)?);
    Ok(())
}

#[test]
fn duplicate_saved_slot_preserves_original_bytes_and_disables_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let source = "fn difference(a: i64, b: i64) -> i64 { a - b }";
    fs::write(&path, source)?;
    let mut doc = Document::open(&path)?;
    let graph = doc.select_graph(0)?;
    doc.save_view(0, &graph, ([0., 0.], 1., None))?;
    let layout = sidecar_path(&path);
    let mut saved: SavedFile = serde_json::from_slice(&fs::read(&layout)?)?;
    let parameters = &mut saved.views[0].ports.parameters;
    parameters[1].slot = parameters[0].slot;
    let damaged = serde_json::to_vec(&saved)?;
    fs::write(&layout, &damaged)?;
    let mut reopened = Document::open(&path)?;
    assert!(
        reopened
            .read_only_reason()
            .unwrap_or_default()
            .contains("Duplicate parameter slot")
    );
    let graph = reopened.select_graph(0)?;
    assert!(reopened.save_graph(0, &graph).is_err());
    assert_eq!(fs::read(&layout)?, damaged);
    assert_eq!(fs::read_to_string(path)?, source);
    Ok(())
}

#[test]
fn v1_import_and_external_parameter_reorder_preserve_consumers_layout_and_spans() -> Result<()> {
    let root =
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("tests/fixtures/bp00/discount/src/main.rs");
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let layout = sidecar_path(&path);
    fs::create_dir(dir.path().join(".rust-blueprint"))?;
    fs::copy(&root, &path)?;
    fs::copy(sidecar_path(&root), &layout)?;
    let original_bytes = fs::read(&layout)?;
    let mut doc = Document::open(&path)?;
    let original = doc
        .sidecar
        .views
        .iter()
        .find(|v| v.name == "discount")
        .context("discount")?;
    let original_key = original.function_key;
    let amount_key = key(original, "amount")?;
    let percent_key = key(original, "percent")?;
    assert_ne!(amount_key, percent_key);
    assert_eq!(fs::read(&layout)?, original_bytes);
    let mut graph = doc.select_graph(0)?;
    let first = NodeId(0);
    graph.nodes.get_mut(&first).context("entry")?.position = [111., 222.];
    doc.save_view(0, &graph, ([1., 2.], 0.75, None))?;
    let saved: SavedFile = serde_json::from_slice(&fs::read(&layout)?)?;
    assert_eq!(saved.version, FORMAT);
    assert_ne!(saved.views[0].function_key, saved.views[1].function_key);
    let edited = doc
        .source
        .replace("amount: i32, percent: i32", "percent: i32, amount: i32")
        .replace("amount * percent", "amount  *   percent");
    fs::write(&path, &edited)?;
    let mut reopened = Document::open(&path)?;
    assert_eq!(reopened.read_only_reason(), None);
    let after = reopened.select_graph(0)?;
    assert_eq!(after.nodes[&first].position, [111., 222.]);
    assert_eq!(after.nodes[&first].entry_inputs[0].name, "percent");
    let mut checked = BTreeSet::new();
    for link in graph
        .links
        .iter()
        .filter(|l| l.from.node == first && l.from.slot > 0)
    {
        checked.insert(link.from.slot);
        assert!(after.links.iter().any(|new| new.from.node == first
            && new.from.slot == 3 - link.from.slot
            && new.to == link.to));
    }
    assert_eq!(checked, BTreeSet::from([1, 2]));
    let old_pos = doc.source.find("percent /").context("percent")?;
    let new_pos = edited.find("percent /").context("percent")?;
    let old_node = doc
        .source_spans(0, &graph)?
        .node_at(old_pos)
        .context("mapped node")?;
    assert_eq!(
        reopened.source_spans(0, &after)?.node_at(new_pos),
        Some(old_node)
    );
    reopened.save_graph(0, &after)?;
    let final_doc = Document::open(&path)?;
    let view = final_doc
        .sidecar
        .views
        .iter()
        .find(|v| v.name == "discount")
        .context("discount")?;
    assert_eq!(view.function_key, original_key);
    assert_eq!(key(view, "amount")?, amount_key);
    assert_eq!(key(view, "percent")?, percent_key);
    assert_eq!(final_doc.source, edited);
    let status = std::process::Command::new("rustfmt")
        .args(["--edition", "2024"])
        .arg(&path)
        .status()?;
    assert!(status.success());
    let formatted = fs::read_to_string(&path)?;
    assert_ne!(formatted, edited);
    let mut formatted_doc = Document::open(&path)?;
    let formatted_graph = formatted_doc.select_graph(0)?;
    assert_eq!(formatted_graph, after);
    formatted_doc.save_view(0, &formatted_graph, ([2., 3.], 1., None))?;
    assert_eq!(fs::read_to_string(&path)?, formatted);
    assert_eq!(final_doc.select_graph(0)?, after);
    Ok(())
}

#[test]
fn entry_and_typed_call_restore_by_key_when_slots_change() -> Result<()> {
    let mut graph = Graph::empty();
    graph.set_entry_inputs(
        ["a", "b"]
            .map(|name| EntryInput {
                name: name.into(),
                rust_type: "i64".into(),
            })
            .to_vec(),
    );
    let sig = syn::parse_str("fn subtract(left: i64, right: i64) -> i64")?;
    let function =
        crate::rust_nodes::RustFunction::from_signature("subtract".into(), &sig).context("call")?;
    let call = graph.place(Node::call(function), [100., 0.])?;
    let offset = graph.nodes[&call].kind.inputs().len();
    for i in 0..2 {
        graph.connect(Link {
            from: Pin {
                node: NodeId(0),
                slot: i + 1,
            },
            to: Pin {
                node: call,
                slot: i + offset,
            },
        })?;
    }
    let mut ports = Ports::default().capture(&graph, false)?;
    assert_eq!(ports.bindings.len(), 4);
    graph
        .nodes
        .get_mut(&NodeId(0))
        .context("start")?
        .entry_inputs
        .swap(0, 1);
    graph
        .nodes
        .get_mut(&call)
        .context("node")?
        .function
        .as_mut()
        .context("function")?
        .parameters
        .swap(0, 1);
    ports.restore(&mut graph)?;
    assert_eq!(graph.links[0].from.slot, 2);
    assert_eq!(graph.links[0].to.slot, offset + 1);
    assert_eq!(graph.links[1].from.slot, 1);
    assert_eq!(graph.links[1].to.slot, offset);
    let mut missing = ports.clone();
    missing.bindings.pop();
    assert!(missing.restore(&mut graph.clone()).is_err());
    graph
        .nodes
        .get_mut(&NodeId(0))
        .context("start")?
        .entry_inputs[0]
        .name = "a".into();
    assert!(ports.restore(&mut graph).is_err());
    Ok(())
}

#[test]
fn rename_retains_key_but_delete_and_recreate_allocates_a_new_one() -> Result<()> {
    let mut graph = Graph::empty();
    let input = |name: &str| {
        vec![EntryInput {
            name: name.into(),
            rust_type: "i64".into(),
        }]
    };
    graph.set_entry_inputs(input("first"));
    let original = Ports::default().capture(&graph, false)?;
    graph.set_entry_inputs(input("renamed"));
    let renamed = original.capture(&graph, true)?;
    assert_eq!(original.parameters[0].key, renamed.parameters[0].key);
    graph.set_entry_inputs(vec![]);
    let deleted = renamed.capture(&graph, true)?;
    graph.set_entry_inputs(input("renamed"));
    let recreated = deleted.capture(&graph, true)?;
    assert_ne!(renamed.parameters[0].key, recreated.parameters[0].key);
    Ok(())
}
