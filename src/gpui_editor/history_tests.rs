//! Tests for the unified edit history.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::graph::{Graph, Kind};

fn graph() -> Graph {
    let mut graph = Graph::empty();
    graph.add(Kind::Print, [0.0, 0.0]).unwrap();
    graph
}

#[test]
fn revisiting_a_function_drops_stale_history_on_source_or_layout_change() -> Result<()> {
    use crate::gpui_editor::Document;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let mut cache = GraphHistories::default();
    for change_source in [true, false] {
        fs::write(&path, "fn example() {}")?;
        let mut doc = Document::open(&path)?;
        let graph = doc.select_graph(0)?;
        let mut history = History::new();
        history.record(EditTransaction {
            explorer: None,
            graph_before: Some(graph.clone()),
            graph_after: Some(graph.clone()),
            files: vec![],
            label: "edit".into(),
        });
        cache.park(&doc, 0, history);
        if change_source {
            fs::write(&path, "fn another() {}")?;
        } else {
            doc.save_view(0, &graph, ([10., 20.], 1., None))?;
        }
        assert!(cache.resume(&Document::open(&path)?, 0).is_none());
    }
    Ok(())
}

#[test]
fn record_then_undo_restores_previous_transaction() {
    let mut history = History::new();
    let before = graph();
    history.record(EditTransaction {
        explorer: None,
        graph_before: Some(before.clone()),
        graph_after: Some(before.clone()),
        files: vec![FileEdit {
            path: "a.rs".into(),
            before: Some("fn a() {}".into()),
            after: "fn a() { println!(); }".into(),
        }],
        label: "edit".into(),
    });
    assert!(history.can_undo());
    assert!(!history.can_redo());

    let undone = history.undo().expect("transaction");
    assert_eq!(undone.files.len(), 1);
    assert_eq!(undone.files[0].before.as_deref(), Some("fn a() {}"));
    assert!(history.can_redo());
    assert!(!history.can_undo());

    let redone = history.redo().expect("transaction");
    assert_eq!(redone.files[0].after, "fn a() { println!(); }");
    assert!(history.can_undo());
    assert!(!history.can_redo());
}

#[test]
fn record_after_undo_drops_redo_branch() {
    let mut history = History::new();
    history.record(EditTransaction {
        explorer: None,
        graph_before: None,
        graph_after: None,
        files: vec![FileEdit {
            path: "a.rs".into(),
            before: Some("1".into()),
            after: "2".into(),
        }],
        label: "first".into(),
    });
    history.record(EditTransaction {
        explorer: None,
        graph_before: None,
        graph_after: None,
        files: vec![FileEdit {
            path: "a.rs".into(),
            before: Some("2".into()),
            after: "3".into(),
        }],
        label: "second".into(),
    });
    history.undo();
    assert!(history.can_redo());
    history.record(EditTransaction {
        explorer: None,
        graph_before: None,
        graph_after: None,
        files: vec![FileEdit {
            path: "a.rs".into(),
            before: Some("1".into()),
            after: "9".into(),
        }],
        label: "fresh".into(),
    });
    assert!(!history.can_redo());
    assert_eq!(history.undo_len(), 2);
}

#[test]
fn empty_transactions_are_ignored() {
    let mut history = History::new();
    history.record(EditTransaction {
        explorer: None,
        graph_before: None,
        graph_after: None,
        files: vec![],
        label: "noop".into(),
    });
    assert!(history.is_empty());
    assert!(!history.can_undo());
}

#[test]
fn history_is_capped() {
    let mut history = History::new();
    for _ in 0..LIMIT + 10 {
        history.record(EditTransaction {
            explorer: None,
            graph_before: None,
            graph_after: None,
            files: vec![FileEdit {
                path: "a.rs".into(),
                before: Some("x".into()),
                after: "y".into(),
            }],
            label: "edit".into(),
        });
    }
    assert_eq!(history.undo_len(), LIMIT);
}
