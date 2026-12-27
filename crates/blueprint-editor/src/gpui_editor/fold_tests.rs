use super::*;
use crate::gpui_editor::Document;
use std::fs;

fn group(key: u64, ids: &[u32]) -> Fold {
    Fold {
        key,
        title: format!("Graph {key}"),
        members: ids.iter().copied().map(NodeId).collect(),
    }
}

#[test]
fn bp112_boundary_keeps_fanout_and_routes_without_synthetic_links() -> Result<()> {
    let mut g = Graph::demo();
    let extra = g.add(Kind::Add, [860., 290.])?;
    let out = Pin {
        node: NodeId(3),
        slot: 0,
    };
    g.connect(Link {
        from: out,
        to: Pin {
            node: extra,
            slot: 0,
        },
    })?;
    let inside = g
        .links
        .iter()
        .find(|l| l.from.node == NodeId(1))
        .copied()
        .context("internal wire")?;
    g.set_route(inside, vec![[250., 177.]])?;
    let before = g.clone();
    let fold = group(1, &[1, 3]);
    let [inputs, outputs] = boundary(&g, &fold);
    assert_eq!(
        inputs,
        vec![Pin {
            node: NodeId(3),
            slot: 1
        }]
    );
    assert_eq!(outputs, vec![out]);
    g.folds.push(fold);
    let root = View::new(&g, None);
    let inner = View::new(&g, Some(1));
    assert_eq!(root.cards.len(), 1);
    assert_eq!(inner.cards.len(), 2);
    assert!(root.endpoints(inside, [0.; 2], [0.; 2]).is_none());
    assert!(inner.direct(inside));
    let wires = projected_wires(&g, None, None, &root, None, None, 0, &g.inferred_pins()?, |_| None).wires;
    assert_eq!(wires.len(), 4);
    let start = root.ends[&(1, true, out)];
    assert_eq!(root.port_at(start), Some((true, out)));
    assert_eq!(root.port_point(true, out), Some(start));
    assert_eq!(inner.port_at(inner.ends[&(1, false, out)]), None);
    assert_eq!(wires.iter().filter(|w| w.curve.0[0] == start).count(), 2);
    assert_eq!(projected_wires(&g, None, None, &inner, None, None, 0, &g.inferred_pins()?, |_| None).wires.len(), 5);
    g.folds.clear();
    assert_eq!(g, before);
    Ok(())
}

#[test]
fn bp112_nested_shapes_and_invalid_members_are_checked_on_load() -> Result<()> {
    let mut graph = Graph::demo();
    graph.folds = vec![group(1, &[1, 3]), group(2, &[1, 2, 3])];
    graph.validate_saved()?;
    assert_eq!(View::new(&graph, None).cards[0].key, 2);
    let inner = View::new(&graph, Some(2));
    assert!(inner.visible(NodeId(2)));
    assert!(!inner.visible(NodeId(1)) && !inner.visible(NodeId(4)));
    assert!(inner.cards.iter().any(|c| c.key == 1 && !c.tunnel));
    for invalid in [
        group(1, &[4]),
        group(3, &[2, 3]),
        group(3, &[0, 4]),
        group(3, &[99]),
        group(3, &[]),
        group(4, &[1, 3]),
    ] {
        graph.folds.push(invalid);
        assert!(graph.validate_saved().is_err());
        graph.folds.pop();
    }
    let old = serde_json::to_value(Graph::demo())?;
    assert!(old.get("folds").is_none());
    assert_eq!(serde_json::from_value::<Graph>(old)?, Graph::demo());
    Ok(())
}

#[test]
fn bp112_saved_view_roundtrip_preserves_rust_bytes_and_spans() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("billing.rs");
    let text = "pub fn discount(price:i64) -> i64 {\r\n    // точность\r\n    let rate = 2_i64;\r\n    price * rate\r\n}\r\n";
    fs::write(&path, text)?;
    let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    let before = doc.select_graph(0)?;
    let mut g = before.clone();
    let members = g
        .nodes
        .iter()
        .filter_map(|(&id, n)| (!n.kind.is_signature_node()).then_some(id))
        .collect::<BTreeSet<_>>();
    assert!(members.len() >= 2);
    g.folds.push(Fold {
        key: 1,
        title: "Discount".into(),
        members,
    });
    let ranges = |doc: &Document, g: &Graph| -> Result<Vec<_>> {
        Ok(doc
            .source_spans(0, g)?
            .entries()
            .map(|(r, id)| (r.clone(), id))
            .collect())
    };
    let expected = ranges(&doc, &before)?;
    doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &g)?;
    assert_eq!(fs::read(&path)?, text.as_bytes());
    let mut reopened = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    let mut current = reopened.select_graph(0)?;
    assert_eq!(current, g);
    assert_eq!(ranges(&reopened, &current)?, expected);
    current.folds.clear();
    reopened.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &current)?;
    assert_eq!(fs::read(&path)?, text.as_bytes());
    assert_eq!(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?, before);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "GPUI history and nested canvas navigation"]
fn bp112_window_enter_edit_duplicate_undo_expand() -> Result<()> {
    use crate::gpui_editor::run_window_test;
    use gpui::AppContext;
    run_window_test(
        move |cx| {
            cx.open_window(
                gpui::WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                move |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.welcome = false;
                        e.set_graph(Graph::demo());
                        e
                    })
                },
            )
        },
        move |cx, h| {
            let check = |e: &mut Editor| -> Result<()> {
                let internal = e.session.graph()
                    .links
                    .iter()
                    .find(|l| l.from.node == NodeId(1))
                    .copied()
                    .context("internal wire")?;
                e.session.fixture_graph_mut().set_route(internal, vec![[220., 214.]])?;
                e.changed();
                let before = e.session.graph().clone();
                e.canvas_state.selection = BTreeSet::from([NodeId(0), NodeId(1)]);
                assert!(e.collapse_selection().is_err());
                assert_eq!(e.session.graph(), &before);
                e.canvas_state.selection = BTreeSet::from([NodeId(1), NodeId(3)]);
                e.collapse_selection()?;
                assert_eq!(e.selected_fold(), Some(1));
                e.zoom = 1.;
                e.begin_drag(Some(NodeId(1)), point(px(10.), px(20.)));
                e.update_drag(point(px(44.), px(107.)), true);
                e.finish_canvas_drag();
                for id in [NodeId(1), NodeId(3)] {
                    let [x, y] = before.nodes[&id].position;
                    assert_eq!(e.session.graph().nodes[&id].position, [x + 34., y + 87.]);
                }
                assert_eq!(e.session.graph().route_points(internal), &[[254., 301.]]);
                e.history(false);
                assert_eq!(
                    e.session.graph().route_points(internal),
                    before.route_points(internal)
                );
                e.duplicate_nodes()?;
                assert_eq!(e.session.graph().folds.len(), 2);
                assert!(
                    e.session.graph().folds[0]
                        .members
                        .is_disjoint(&e.session.graph().folds[1].members)
                );
                e.history(false);
                e.canvas_state.selection = BTreeSet::from([NodeId(1), NodeId(2), NodeId(3)]);
                e.selected = None;
                e.collapse_selection()?;
                e.enter_fold(Some(2));
                e.enter_fold(Some(1));
                assert_eq!(
                    e.fold_path().iter().map(|p| p.0).collect::<Vec<_>>(),
                    vec![2, 1]
                );
                let new = e.session.fixture_graph_mut().add(Kind::Integer, [123., 321.])?;
                e.changed();
                assert!(e.session.graph().folds.iter().all(|f| f.members.contains(&new)));
                e.history(false);
                assert!(e.session.graph().folds.iter().all(|f| !f.members.contains(&new)));
                e.expand_fold(1)?;
                assert_eq!(e.fold_path().len(), 1);
                e.expand_fold(2)?;
                assert_eq!(e.session.graph(), &before);
                e.history(false);
                assert_eq!(e.session.graph().folds.len(), 1);
                e.history(true);
                assert_eq!(e.session.graph(), &before);
                Ok(())
            };
            h.update(cx, |e, _, _| check(e))??;
            Ok(())
        },
    )
}
