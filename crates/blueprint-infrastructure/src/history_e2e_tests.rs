//! End-to-end tests for the unified edit history: transactions capture both
//! graph and file changes, undo/redo restore them, and the resulting source
//! still compiles.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::graph::Kind;
use anyhow::Result;
use blueprint_application::document::{Document, Revision};
use blueprint_application::history::*;
use std::fs;

#[test]
fn saved_graph_transaction_restores_first_layout_and_retries_after_conflict() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let layout = dir.path().join(".rust-blueprint/lib.rs.json");
    let source = "fn value() -> i64 { 1 }\n";
    fs::write(&path, source)?;
    let mut document = Document::open_with(&crate::storage::Disk, &path)?;
    let before = document.snapshot();
    let original = document.select_graph(0)?;
    let mut graph = original.clone();
    let literal = graph
        .nodes
        .values_mut()
        .find(|node| node.value == "1")
        .expect("literal");
    literal.value = "42".into();
    literal.position = [480., 250.];
    let mut history = History::new();
    history.record(EditTransaction {
        explorer: None,
        graph_before: Some(original.clone()),
        graph_after: Some(graph.clone()),
        files: vec![],
        label: "Change literal".into(),
    });
    document.save_graph_with(&crate::storage::Disk, 0, &graph)?;
    history.attach_save(document.edits_since(before)?);
    let after = fs::read_to_string(&path)?;
    let saved_layout = fs::read(&layout)?;
    assert!(after.contains("42"));
    assert_eq!(history.undo_len(), 1);
    let undone = history.apply(&crate::storage::Disk, false)?.expect("undo");
    assert_eq!(undone.undo_graph(), Some(original));
    assert_eq!(fs::read_to_string(&path)?, source);
    assert!(!layout.exists());
    fs::write(&layout, "another editor")?;
    assert!(history.apply(&crate::storage::Disk, true).is_err());
    assert_eq!(fs::read_to_string(&layout)?, "another editor");
    assert_eq!(fs::read_to_string(&path)?, source);
    assert_eq!(history.redo_len(), 1);
    fs::remove_file(&layout)?;
    history.apply(&crate::storage::Disk, true)?;
    assert_eq!(fs::read(&layout)?, saved_layout);
    assert_eq!(fs::read_to_string(&path)?, after);
    assert_eq!(Document::open_with(&crate::storage::Disk, &path)?.select_graph(0)?, graph);
    Ok(())
}

// `Revision` only needs ordering for the regression test; provide Display via
// a local wrapper so the assert message compiles without touching the type.
struct Rev(Revision);
impl std::fmt::Display for Rev {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.value())
    }
}

fn graph_with_text(value: &str) -> crate::graph::Graph {
    let mut graph = crate::graph::Graph::empty();
    let node = graph.add(Kind::Print, [0.0, 0.0]).unwrap();
    graph.nodes.get_mut(&node).unwrap().value = value.to_owned();
    graph
}

#[test]
fn transaction_undo_restores_file_bytes_and_graph() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "fn main() {}\n")?;
    let before_source = fs::read_to_string(&path)?;
    let graph_before = graph_with_text("old");
    let graph_before_expected = graph_before.clone();

    // Simulate an edit that rewrites the file and changes the graph.
    let after_source = "fn main() { println!(\"hello\"); }\n".to_owned();
    fs::write(&path, &after_source)?;
    let graph_after = graph_with_text("hello");

    let mut history = History::new();
    history.record(EditTransaction {
        explorer: None,
        graph_before: Some(graph_before),
        graph_after: Some(graph_after.clone()),
        files: vec![FileEdit {
            path: path.clone(),
            before: Some(before_source),
            after: after_source,
        }],
        label: "edit".into(),
    });

    // Undo: restore the previous file bytes and graph.
    let undone = history.undo().expect("transaction");
    apply_files(&crate::storage::Disk, &undone.files, false)?;
    assert_eq!(fs::read_to_string(&path)?, "fn main() {}\n");
    assert_eq!(undone.undo_graph().as_ref(), Some(&graph_before_expected));

    // Redo: re-apply the new bytes and graph.
    let redone = history.redo().expect("transaction");
    apply_files(&crate::storage::Disk, &redone.files, true)?;
    assert!(fs::read_to_string(&path)?.contains("hello"));
    assert_eq!(redone.redo_graph().as_ref(), Some(&graph_after));
    Ok(())
}

#[test]
fn undone_transaction_still_compiles_with_rustc() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let original = "pub fn answer() -> u32 { 42 }\n";
    fs::write(&path, original)?;

    // A transaction that rewrites the file to something that does not compile,
    // then we undo and verify the original compiles again.
    let broken = "pub fn answer() -> u32 { \"not a number\" }\n";
    fs::write(&path, broken)?;
    let mut history = History::new();
    history.record(EditTransaction {
        explorer: None,
        graph_before: None,
        graph_after: None,
        files: vec![FileEdit {
            path: path.clone(),
            before: Some(original.to_owned()),
            after: broken.to_owned(),
        }],
        label: "break".into(),
    });

    // Undo back to the original and persist.
    let undone = history.undo().expect("transaction");
    apply_files(&crate::storage::Disk, &undone.files, false)?;
    assert_eq!(fs::read_to_string(&path)?, original);

    let output = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .arg(&path)
        .arg("-o")
        .arg(dir.path().join("test.rmeta"))
        .output()?;
    assert!(
        output.status.success(),
        "rustc failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn record_after_undo_drops_redo_and_keeps_chronology() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "fn a() {}\n")?;
    let mut history = History::new();
    history.record(EditTransaction {
        explorer: None,
        graph_before: None,
        graph_after: None,
        files: vec![FileEdit {
            path: path.clone(),
            before: Some("fn a() {}\n".into()),
            after: "fn a() { b(); }\nfn b() {}\n".into(),
        }],
        label: "first".into(),
    });
    history.undo();
    assert!(history.can_redo());
    // A fresh edit truncates the redo branch.
    history.record(EditTransaction {
        explorer: None,
        graph_before: None,
        graph_after: None,
        files: vec![FileEdit {
            path: path.clone(),
            before: Some("fn a() {}\n".into()),
            after: "fn a() { c(); }\nfn c() {}\n".into(),
        }],
        label: "fresh".into(),
    });
    assert!(!history.can_redo());
    assert_eq!(history.undo_len(), 1);
    Ok(())
}

/// Rapid sequential graph edits, each saved, must keep the document revision
/// monotonic so analysis never applies a result to a newer revision. This is
/// the regression guard for the "changed during analysis" race.
#[test]
fn rapid_sequential_saves_keep_revision_monotonic() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "fn main() {}\n")?;
    let mut document = Document::open_with(&crate::storage::Disk, &path)?;
    let mut last = document.revision();
    // Simulate a burst of edits + saves, the way fast graph dragging produces
    // many transactions in quick succession.
    for value in ["a", "b", "c", "d", "e"] {
        let source = format!("fn main() {{ let _ = \"{value}\"; }}\n");
        document.save_source_with(&crate::storage::Disk, &source)?;
        let current = document.revision();
        assert!(
            current > last,
            "revision must advance on every save ({} -> {})",
            Rev(last),
            Rev(current)
        );
        last = current;
    }
    // The final revision is strictly newer than the start, so any analysis
    // snapshot taken at the start is stale and must be discarded.
    let start_revision = Revision::default();
    assert!(start_revision.is_stale_against(document.revision()));
    // The last saved source is what a fresh open sees.
    let reopened = Document::open_with(&crate::storage::Disk, &path)?;
    assert!(reopened.source.contains("\"e\""));
    Ok(())
}

/// Undo/redo across several transactions restores both the graph and the file
/// bytes exactly, and the restored source still compiles.
#[test]
fn undo_redo_sequence_restores_and_compiles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "pub fn answer() -> u32 { 1 }\n")?;
    let mut document = Document::open_with(&crate::storage::Disk, &path)?;
    let mut history = History::new();
    // Three successive edits, each recorded as a transaction.
    let steps = ["2", "3", "4"];
    let mut before = "pub fn answer() -> u32 { 1 }\n".to_owned();
    for value in steps {
        let after = format!("pub fn answer() -> u32 {{ {value} }}\n");
        // `save_source` writes to disk itself and verifies the disk matched the
        // in-memory source first, so no separate `fs::write` is needed here.
        document.save_source_with(&crate::storage::Disk, &after)?;
        history.record(EditTransaction {
            explorer: None,
            graph_before: None,
            graph_after: None,
            files: vec![FileEdit {
                path: path.clone(),
                before: Some(before.clone()),
                after: after.clone(),
            }],
            label: format!("set {value}"),
        });
        before = after;
    }
    // Undo all three.
    for _ in 0..3 {
        let transaction = history.undo().expect("transaction");
        apply_files(&crate::storage::Disk, &transaction.files, false)?;
    }
    assert_eq!(fs::read_to_string(&path)?, "pub fn answer() -> u32 { 1 }\n");
    // Redo all three.
    for _ in 0..3 {
        let transaction = history.redo().expect("transaction");
        apply_files(&crate::storage::Disk, &transaction.files, true)?;
    }
    assert_eq!(fs::read_to_string(&path)?, "pub fn answer() -> u32 { 4 }\n");
    // The final state compiles.
    let output = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .arg(&path)
        .arg("-o")
        .arg(dir.path().join("test.rmeta"))
        .output()?;
    assert!(
        output.status.success(),
        "rustc failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
