use super::*;
use crate::graph::{ArmEdit, LoopKind, RustAction};
use std::{fmt::Write, fs};

#[test]
fn bp091_static_catalog_inventory_and_persistence() -> Result<()> {
    let mut entries = Vec::new();
    for (group, kinds) in Kind::PALETTE {
        for &kind in kinds {
            entries.push((group, kind.name(), Node::palette(kind)));
        }
    }
    for a in HTTP_ACTIONS {
        let kind = Kind::HttpAction(a);
        entries.push(("HTTP API", kind.name(), Node::new(kind)));
    }
    for template in NODE_TEMPLATES.as_ref().context("templates")? {
        entries.push((template.group, template.label, template.node.clone()));
    }
    let mut inventory = String::from(
        "# Статические ноды каталога Rust Blueprint\n\n[Матрица операций](README.md) · Число портов указано для новой ноды до изменения параметров. Включены расширенные ноды Rust.\n\n",
    );
    writeln!(inventory, "Всего позиций — {}.\n", entries.len())?;
    inventory.push_str("| Группа | Нода | Входы | Выходы |\n| --- | --- | ---: | ---: |\n");
    for (group, name, node) in entries {
        let mut graph = Graph::empty();
        let id = graph.place(node, [40., 60.])?;
        let node = &graph.nodes[&id];
        for output in [false, true] {
            for slot in 0..node.pin_count(output) {
                anyhow::ensure!(
                    node.pin(slot, output).is_some(),
                    "Missing {name} port {slot}"
                );
            }
        }
        let stored = serde_json::to_string(&graph)?;
        let loaded: Graph = serde_json::from_str(&stored)?;
        assert_eq!(loaded, graph, "{group} / {name}");
        loaded
            .validate_saved()
            .with_context(|| format!("{group} / {name}"))?;
        writeln!(
            inventory,
            "| {group} | {} | {} | {} |",
            name.replace('|', "&#124;"),
            node.pin_count(false),
            node.pin_count(true)
        )?;
    }
    let dest = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("docs/bp09/catalog.md");
    if std::env::var_os("UPDATE_BP09_MATRIX").is_some() {
        fs::write(&dest, &inventory)?;
    }
    assert_eq!(
        fs::read_to_string(dest)?.replace("\r\n", "\n"),
        inventory,
        "Refresh the catalog with UPDATE_BP09_MATRIX=1"
    );
    Ok(())
}

#[test]
fn bp091_document_round_trip_preserves_edited_control_flow() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let source = "fn main() {\n 'scan: for n in [0,1,2] { match n { 0 => {continue 'scan;}, _ => {break 'scan;} } }\n while false { return; }\n if true { return; }\n}\n";
    fs::write(&path, source)?;
    let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    let mut graph = doc.select_graph(0)?;
    let m = *graph
        .nodes
        .iter()
        .find(|(_, n)| matches!(n.kind, Kind::RustMatch(_)))
        .context("match")?
        .0;
    graph.edit_arm(m, ArmEdit::Add)?;
    graph.nodes.get_mut(&m).context("match")?.match_arms[1].pattern = "v if v == 1".into();
    for n in graph.nodes.values_mut() {
        match n.kind {
            Kind::Loop(LoopKind::For, _) => {
                n.loop_label = "'items".into();
                n.value = "n".into();
            }
            Kind::RustAction(RustAction::Break(_) | RustAction::Continue) => {
                n.set_jump_label("items")
            }
            _ => {}
        }
    }
    let before = graph.clone();
    for _ in 0..2 {
        doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &graph)?;
        doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        graph = doc.select_graph(0)?;
        assert_eq!(graph, before);
        assert!(doc.source.contains("v if v == 1"));
        assert!(doc.source.contains("continue 'items;"));
        assert!(doc.source.contains("break 'items;"));
    }
    let result = std::process::Command::new("rustc")
        .arg(&path)
        .arg("--out-dir")
        .arg(dir.path())
        .output()?;
    anyhow::ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[test]
fn bp092_document_keeps_sequence_and_select() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    fs::write(&path, "fn main() {}\n")?;
    let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    let mut g = doc.select_graph(0)?;
    let start = *g
        .nodes
        .iter()
        .find(|(_, n)| n.kind == Kind::Start)
        .context("start")?
        .0;
    let sequence = g.add(Kind::Sequence(2), [190., 10.])?;
    g.resize_sequence(sequence, 4)?;
    let choice = g.add(Kind::Select, [190., 212.])?;
    for (slot, expr) in ["true", "42_i64", "panic!()"].into_iter().enumerate() {
        g.nodes
            .get_mut(&choice)
            .context("Select")?
            .set_default(slot, Some(expr.into()))?;
    }
    let output = g.add(Kind::Print, [505., 15.])?;
    for (a, s, b, t) in [
        (start, 0, sequence, 0),
        (sequence, 3, output, 0),
        (choice, 0, output, 1),
    ] {
        g.connect(crate::graph::Link {
            from: crate::graph::Pin { node: a, slot: s },
            to: crate::graph::Pin { node: b, slot: t },
        })?;
    }
    for _ in 0..2 {
        doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &g)?;
        doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        assert_eq!(doc.select_graph(0)?, g);
    }
    Ok(())
}
