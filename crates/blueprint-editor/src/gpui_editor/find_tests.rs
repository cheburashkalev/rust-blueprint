use super::*;
use crate::graph::{CommentFrame, EntryInput};
use std::fs;

#[test]
fn bp101_live_graph_indexes_pin_types_notes_variables_and_frames() -> Result<()> {
    let mut g = Graph::demo();
    g.set_entry_inputs(vec![EntryInput {
        name: "стоимость".into(),
        rust_type: "Invoice".into(),
    }]);
    g.notes.insert(NodeId(2), "Сумма заказа".into());
    g.frames.push(CommentFrame {
        key: 77,
        title: "Checkout".into(),
        note: "Before tax".into(),
        color: 0,
        position: [20., 30.],
        size: [420., 320.],
        move_contents: true,
    });
    let hits = index::graph_hits(
        &g,
        Location::new(None, None, None, "orders::total".into(), 0),
    );
    for (filter, query, target) in [
        (Filter::Pin, "стоимОСТЬ", Target::Node(NodeId(0))),
        (Filter::Type, "invoice", Target::Node(NodeId(0))),
        (Filter::Variable, "стоимость", Target::Node(NodeId(0))),
        (Filter::Node, "integer #2", Target::Node(NodeId(2))),
        (Filter::Note, "зАКАЗА сумма", Target::Node(NodeId(2))),
        (Filter::Note, "checkout tax", Target::Frame(77)),
        (Filter::Call, "print", Target::Node(NodeId(4))),
        (Filter::Function, "orders::total", Target::Function),
    ] {
        let results = index::matches(&hits, filter, query);
        assert_eq!(results.len(), 1, "{query} {results:?}");
        assert_eq!(hits[results[0]].target, target);
    }
    assert!(index::matches(&hits, Filter::Note, "integer").is_empty());
    Ok(())
}

#[test]
fn bp102_module_identity_disk_layout_live_overlay_and_partial_failures() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let path = root.join("lib.rs");
    fs::write(
        &path,
        "mod east {pub fn calculate(a:i64){let subtotal = a; crate::west::calculate(subtotal);}}\nmod west {pub struct Invoice; pub fn calculate(b:i64){println!(\"{}\",b);}}",
    )?;
    let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    let mut active = doc.select_graph(0)?;
    active.notes.insert(NodeId(0), "obsolete".into());
    doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &active)?;
    let mut other = doc.select_graph(1)?;
    other.notes.insert(NodeId(0), "saved note".into());
    doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 1, &other)?;
    active.notes.insert(NodeId(0), "fresh note".into());
    let invalid = root.join("broken.rs");
    fs::write(&invalid, "fn fail( {")?;
    let stamp = doc.search_stamp();
    let mut hits = index::graph_hits(
        &active,
        Location::new(
            Some(&path),
            Some(&root),
            Some(0),
            doc.functions.items[0].name.clone(),
            stamp,
        ),
    );
    let store = blueprint_infrastructure::services().documents;
    let batches = index::build(
        store,
        vec![path.clone(), invalid],
        Some(root.clone()),
        Some((path.clone(), 0, stamp)),
        22,
    )
    .into_iter()
    .collect::<Vec<_>>();
    assert_eq!(batches.len(), 2);
    assert!(batches[0].errors.is_empty(), "{:?}", batches[0].errors);
    assert_eq!(batches[1].errors.len(), 1);
    hits.extend(batches.into_iter().flat_map(|b| b.hits));
    assert_eq!(
        index::matches(&hits, Filter::Function, "calculate").len(),
        2
    );
    for (filter, term, expected) in [
        (Filter::Note, "fresh", 0),
        (Filter::Note, "saved", 1),
        (Filter::Function, "west::calculate", 1),
        (Filter::Call, "west::calculate", 0),
    ] {
        let rows = index::matches(&hits, filter, term);
        assert_eq!(rows.len(), 1, "{term} {rows:?}");
        assert_eq!(hits[rows[0]].location.function, Some(expected));
    }
    assert!(index::matches(&hits, Filter::Note, "obsolete").is_empty());
    assert!(!index::matches(&hits, Filter::Variable, "subtotal").is_empty());
    assert_eq!(
        index::matches(&hits, Filter::Type, "west::Invoice").len(),
        1
    );
    fs::write(&path, "fn replacement(){}")?;
    let stale = index::build(store, vec![path.clone()], Some(root), Some((path, 0, stamp)), 23).recv()?;
    assert!(stale.hits.is_empty() && !stale.errors.is_empty());
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "uses a native GPUI window and a temporary Cargo project"]
fn bp102_native_search_refresh_jump_and_stale_rejection() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let manifest = crate::project::create_cargo_project(
        temp.path(),
        "search_project",
        crate::project::ProjectKind::Binary,
    )?;
    let main = manifest
        .parent()
        .context("root")?
        .join("src/main.rs")
        .canonicalize()?;
    let child = main.with_file_name("billing.rs");
    fs::write(&main, "mod billing;\nfn main(){billing::send(42);}\n")?;
    let source =
        "pub struct Invoice {pub total:i64}\npub fn send(amount:i64){println!(\"{}\", amount);}\n";
    fs::write(&child, source)?;
    let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &child)?;
    let mut g = doc.select_graph(0)?;
    let id = *g
        .nodes
        .iter()
        .find(|(_, n)| n.kind != Kind::Start)
        .context("node")?
        .0;
    g.nodes.get_mut(&id).context("node")?.position = [3890., -1760.];
    g.notes.insert(id, "check invoice".into());
    doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &g)?;
    let project = CargoProject::open(&manifest)?;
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
                        e.session.project = Some(project);
                        e
                    })
                },
            )
        },
        move |cx, h| {
            h.update(cx, |e, w, cx| -> Result<()> {
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?, Some(0))?;
                e.open_find(false, w, cx);
                assert!(!e.find.busy());
                assert!(
                    e.find
                        .session
                        .as_ref()
                        .context("graph")?
                        .hits
                        .iter()
                        .all(|h| h.location.path.as_ref() == Some(&main))
                );
                e.open_find(true, w, cx);
                let first = e.find.version;
                assert!(
                    e.find
                        .session
                        .as_ref()
                        .context("project")?
                        .progress(first)
                        .contains("partial")
                );
                e.open_find(true, w, cx);
                assert!(e.find.version > first);
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while e.find.busy() && std::time::Instant::now() < deadline {
                    e.find.poll();
                    std::thread::sleep(Duration::from_millis(5));
                }
                ensure!(!e.find.busy(), "index timed out");
                let session = e.find.session.as_ref().context("session")?;
                ensure!(session.errors.is_empty(), "{:?}", session.errors);
                let hit = session
                    .hits
                    .iter()
                    .find(|h| h.kind == Filter::Note && h.label.contains("check invoice"))
                    .context("saved child note")?
                    .clone();
                let ty = session
                    .hits
                    .iter()
                    .find(|h| matches!(&h.target,Target::Type(key) if key=="Invoice"))
                    .context("type")?
                    .clone();
                let bytes = fs::read(&child)?;
                fs::write(&child, "fn changed() {}")?;
                assert!(e.jump_find(&hit, cx).is_err());
                assert_eq!(e.session.document.as_ref().context("main")?.identity, main);
                fs::write(&child, bytes)?;
                e.bounds = [840., 620.];
                e.jump_find(&hit, cx)?;
                assert_eq!(e.session.document.as_ref().context("child")?.identity, child);
                assert_eq!(e.selected, Some(id));
                assert_eq!(
                    (e.pan, e.zoom),
                    layout::fit_nodes(std::iter::once(&e.session.graph().nodes[&id]), e.bounds)
                        .context("camera")?
                );
                e.jump_find(&ty, cx)?;
                assert!(e.panel.outline.is_some());
                e.session.fixture_graph_mut().notes.insert(id, "draft only".into());
                e.changed();
                e.open_find(true, w, cx);
                let session = e.find.session.as_ref().context("live")?;
                assert_eq!(
                    index::matches(&session.hits, Filter::Note, "draft only").len(),
                    1
                );
                assert!(index::matches(&session.hits, Filter::Note, "check invoice").is_empty());
                e.find.close();
                assert!(e.session.graph_needs_save());
                Ok(())
            })??;
            Ok(())
        },
    )
}
