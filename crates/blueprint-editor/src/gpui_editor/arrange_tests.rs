use super::*;
use crate::graph::{CommentFrame, Pin};
use anyhow::{Context as _, Result};

struct Fixture {
    graph: Graph,
    branch: NodeId,
    yes: NodeId,
    no: NodeId,
    tail: NodeId,
    condition: NodeId,
    add: NodeId,
    left: NodeId,
    right: NodeId,
    loose: NodeId,
    route: Link,
}

fn link(graph: &mut Graph, from: NodeId, out: usize, to: NodeId, input: usize) -> Result<Link> {
    let wire = Link {
        from: Pin {
            node: from,
            slot: out,
        },
        to: Pin {
            node: to,
            slot: input,
        },
    };
    graph.connect(wire)?;
    Ok(wire)
}

fn fixture(frame: bool) -> Result<Fixture> {
    let mut graph = Graph::empty();
    let start = NodeId(0);
    graph.nodes.get_mut(&start).context("entry")?.position = [100., 104.];
    let branch = graph.add(Kind::Branch, [278., 165.])?;
    let yes = graph.add(Kind::Print, [80., 395.])?;
    let no = graph.add(Kind::Print, [180., 250.])?;
    let tail = graph.add(Kind::Print, [400., 390.])?;
    let condition = graph.add(Kind::Boolean, [215., 150.])?;
    let add = graph.add(Kind::Add, [504., 194.])?;
    let left = graph.add(Kind::Integer, [93., 215.])?;
    let right = graph.add(Kind::Integer, [468., 100.])?;
    let finish = graph.add(Kind::Text, [260., 498.])?;
    let alternative = graph.add(Kind::Text, [200., 400.])?;
    let loose = graph.add(Kind::Integer, [-220., -560.])?;
    for (id, value) in [
        (left, "3"),
        (right, "4"),
        (finish, "done"),
        (alternative, "false"),
    ] {
        graph.nodes.get_mut(&id).context("node")?.value = value.into();
    }
    link(&mut graph, start, 0, branch, 0)?;
    link(&mut graph, condition, 0, branch, 1)?;
    let route = link(&mut graph, branch, 0, yes, 0)?;
    link(&mut graph, branch, 1, no, 0)?;
    link(&mut graph, yes, 0, tail, 0)?;
    link(&mut graph, left, 0, add, 0)?;
    link(&mut graph, right, 0, add, 1)?;
    link(&mut graph, add, 0, yes, 1)?;
    link(&mut graph, finish, 0, tail, 1)?;
    link(&mut graph, alternative, 0, no, 1)?;
    graph.set_route(route, vec![[646., 174.], [713., 247.]])?;
    if frame {
        graph.frames.push(CommentFrame {
            key: 1,
            title: "Result".into(),
            note: String::new(),
            color: 0x365c81,
            position: [44., 54.],
            size: [920., 685.],
            move_contents: true,
        });
    }
    Ok(Fixture {
        graph,
        branch,
        yes,
        no,
        tail,
        condition,
        add,
        left,
        right,
        loose,
        route,
    })
}

fn no_overlaps(graph: &Graph) {
    for (&id, node) in &graph.nodes {
        for (_, other) in graph
            .nodes
            .range((std::ops::Bound::Excluded(id), std::ops::Bound::Unbounded))
        {
            assert!(
                !Rect::new(node.position, node_size(node))
                    .touches(Rect::new(other.position, node_size(other)), 0.),
                "{} overlaps {}",
                node.name(),
                other.name(),
            );
        }
    }
}

#[test]
fn keeps_main_flow_horizontal_helixes_simple_inputs_and_packs_branching_inputs() -> Result<()> {
    let Fixture {
        mut graph,
        branch,
        yes,
        no,
        tail,
        condition,
        add,
        left,
        right,
        loose,
        route,
    } = fixture(true)?;
    let before = graph.clone();
    let visible = graph.nodes.keys().copied().collect();
    assert!(format(
        &mut graph,
        &visible,
        &Ids::new(),
        Mode::Connected,
        []
    ));
    let pos = |id| graph.nodes[&id].position;
    assert_eq!(pos(NodeId(0)), before.nodes[&NodeId(0)].position);
    assert_eq!(pos(loose), before.nodes[&loose].position);
    assert_eq!(pos(branch)[1], pos(NodeId(0))[1]);
    assert_eq!(pos(yes)[1], pos(branch)[1]);
    assert_eq!(pos(tail)[1], pos(yes)[1]);
    assert!(pos(no)[1] > pos(yes)[1] + BRANCH_Y);
    assert_eq!(
        pos(condition),
        add_offset(
            pos(branch),
            [-12., node_size(&graph.nodes[&branch])[1] + DATA_Y]
        )
    );
    assert!(pos(left)[0] < pos(add)[0] && pos(right)[0] < pos(add)[0] && pos(add)[0] < pos(yes)[0]);
    assert!(
        pos(left)[1] < pos(right)[1],
        "input pin order controls the left column"
    );
    assert!(graph.frames[0].contains(pos(tail), node_size(&graph.nodes[&tail])));
    assert!(!graph.frames[0].contains(pos(loose), node_size(&graph.nodes[&loose])));
    assert_eq!(graph.links, before.links);
    assert_eq!(graph.route_points(route).len(), 2);
    assert_ne!(graph.route_points(route), before.route_points(route));
    let bends = graph.route_points(route);
    assert!(pos(branch)[0] < bends[0][0] && bends[0][0] < bends[1][0] && bends[1][0] < pos(yes)[0]);
    assert_eq!(graph.frames[0].title, before.frames[0].title);
    no_overlaps(&graph);
    let arranged = graph.clone();
    assert!(!format(
        &mut graph,
        &visible,
        &Ids::new(),
        Mode::Connected,
        []
    ));
    assert_eq!(graph, arranged, "formatting must be idempotent");
    Ok(())
}

fn add_offset(p: [f32; 2], by: [f32; 2]) -> [f32; 2] {
    super::add(p, by)
}

#[test]
fn selective_keeps_unselected_and_hidden_nodes_and_their_partial_frame_fixed() -> Result<()> {
    let Fixture {
        mut graph,
        branch,
        yes,
        no,
        tail,
        loose,
        ..
    } = fixture(false)?;
    let mut visible: Ids = graph.nodes.keys().copied().collect();
    visible.remove(&loose);
    let before = graph.clone();
    let selected = Ids::from([yes, tail]);
    assert!(format(&mut graph, &visible, &selected, Mode::Selected, []));
    assert_ne!(graph.nodes[&tail].position, before.nodes[&tail].position);
    for id in visible.difference(&selected).chain([&loose]) {
        assert_eq!(graph.nodes[id].position, before.nodes[id].position);
    }

    let p = graph.nodes[&no].position;
    let size = node_size(&graph.nodes[&no]);
    graph.frames.push(CommentFrame {
        key: 1,
        title: "Don't move partial group".into(),
        note: String::new(),
        color: 0x365c81,
        position: [p[0] - 1., p[1] - 1.],
        size: [size[0] + 2., (size[1] + 2.).max(96.)],
        move_contents: true,
    });
    let frame = graph.frames[0].clone();
    format(
        &mut graph,
        &visible,
        &Ids::from([branch]),
        Mode::Connected,
        [],
    );
    assert_eq!(graph.nodes[&no].position, p);
    assert_eq!(graph.frames[0], frame);
    assert_eq!(graph.nodes[&loose], before.nodes[&loose]);
    Ok(())
}

#[test]
fn shared_parameter_stays_one_node_before_both_consumers_and_other_islands_stay_separate()
-> Result<()> {
    let mut graph = Graph::empty();
    let start = NodeId(0);
    let first = graph.add(Kind::Print, [20., 20.])?;
    let second = graph.add(Kind::Print, [20., 20.])?;
    let shared = graph.add(Kind::Integer, [20., 20.])?;
    let another = graph.add(Kind::Integer, [20., 20.])?;
    let floating_add = graph.add(Kind::Add, [20., 20.])?;
    link(&mut graph, start, 0, first, 0)?;
    link(&mut graph, first, 0, second, 0)?;
    link(&mut graph, shared, 0, first, 1)?;
    link(&mut graph, shared, 0, second, 1)?;
    link(&mut graph, another, 0, floating_add, 0)?;
    let original = graph.links.clone();
    let visible = graph.nodes.keys().copied().collect();
    format(&mut graph, &visible, &Ids::new(), Mode::Connected, []);
    assert_eq!(graph.links, original);
    assert!(graph.nodes[&shared].position[0] < graph.nodes[&first].position[0]);
    assert_eq!(
        graph.nodes[&first].position[1],
        graph.nodes[&second].position[1]
    );
    no_overlaps(&graph);
    assert!(!format(
        &mut graph,
        &visible,
        &Ids::new(),
        Mode::Connected,
        []
    ));
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "uses a hidden native GPUI editor and compiles an isolated Cargo project"]
fn native_arrange_uses_toolbar_command_undo_and_sidecar() -> Result<()> {
    use crate::gpui_editor::{Document, Editor, run_window_test, shell::Command};
    use gpui::{AnyWindowHandle, AppContext, WindowOptions};
    let dir = tempfile::tempdir()?;
    crate::project::write_project("fn main() {}\n", dir.path(), &Default::default())?;
    let path = dir.path().join("src/main.rs").canonicalize()?;
    run_window_test(
        |cx| {
            cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, cx| cx.new(|cx| Editor::new(w, cx)),
            )
        },
        move |cx, handle| {
            let (before, after) = handle.update(cx, |e, w, cx| -> Result<_> {
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?, Some(0))?;
                let Fixture { graph, branch, .. } = fixture(true)?;
                *e.session.fixture_graph_mut() = graph;
                e.selected = Some(branch);
                e.zoom = 0.79;
                e.pan = [44., 69.];
                e.record_change("Arrange fixture", Vec::new());
                e.save()?;
                let pan = e.pan;
                let zoom = e.zoom;
                let before = e.session.graph().clone();
                let source = std::fs::read(&path)?;
                e.dispatch(Command::Arrange(Mode::Connected), w, cx);
                let after = e.session.graph().clone();
                assert_ne!(before, after);
                assert_eq!(e.pan, pan);
                assert_eq!(e.zoom, zoom);
                assert_eq!(e.selected, Some(branch));
                assert_eq!(before.links, after.links);
                no_overlaps(&after);
                e.dispatch(Command::Arrange(Mode::Connected), w, cx);
                assert_eq!(e.session.graph(), &after);
                e.dispatch(Command::Undo(false), w, cx);
                assert_eq!(e.session.graph(), &before, "one Undo restores the previous layout");
                e.dispatch(Command::Undo(true), w, cx);
                assert_eq!(e.session.graph(), &after);
                e.save()?;
                assert_eq!(
                    std::fs::read(&path)?,
                    source,
                    "Arrange must not rewrite Rust"
                );
                assert_eq!(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?, after);
                let generated = dir.path().join("generated.exe");
                let output = std::process::Command::new("rustc")
                    .arg("--edition=2024")
                    .arg(&path)
                    .arg("-o")
                    .arg(&generated)
                    .output()?;
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                let run = std::process::Command::new(generated).output()?;
                assert!(run.status.success());
                assert_eq!(
                    String::from_utf8(run.stdout)?.lines().collect::<Vec<_>>(),
                    ["7", "done"]
                );
                Ok((before, after))
            })??;
            let window: AnyWindowHandle = handle.into();
            window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
            if std::env::var_os("BLUEPRINT_ARRANGE_LAYOUT_EVIDENCE").is_some() {
                let out = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
                    .join("target/blueprint-arrange-check");
                std::fs::write(out.join("before.json"), serde_json::to_vec_pretty(&before)?)?;
                std::fs::write(out.join("after.json"), serde_json::to_vec_pretty(&after)?)?;
            }
            Ok(())
        },
    )
}

#[cfg(windows)]
#[test]
#[ignore = "benchmarks an explicitly provided saved graph copy under target/arrange-dense-check"]
fn native_arrange_saved_dense_snapshot() -> Result<()> {
    use crate::gpui_editor::{Document, Editor, run_window_test, shell::Command};
    use gpui::{AnyWindowHandle, AppContext, WindowOptions};
    let base = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("target/arrange-dense-check");
    let Ok(report) = std::env::var("BLUEPRINT_DENSE_REPORT") else {
        return Ok(());
    };
    let persist = std::env::var_os("BLUEPRINT_DENSE_PERSIST").is_some();
    let folder = if persist {
        "snake-reopen"
    } else {
        "snake-saved"
    };
    let path = base.join(folder).join("src/main.rs").canonicalize()?;
    anyhow::ensure!(
        report.bytes().all(|c| c.is_ascii_lowercase() || c == b'-'),
        "report basename"
    );
    let dumps = |graph: &Graph| {
        let cards = graph.nodes.iter().map(|(&id,n)| {
            serde_json::json!({"id":id, "kind":n.kind, "title":n.name(), "at":n.position, "size":node_size(n)})
        }).collect::<Vec<_>>();
        let wires = graph
            .links
            .iter()
            .map(|&l| {
                let a = &graph.nodes[&l.from.node];
                let b = &graph.nodes[&l.to.node];
                serde_json::json!({"link":l,
                "a":pin_offset(a,l.from.slot,true), "b":pin_offset(b,l.to.slot,false),
                "flow":a.pin(l.from.slot,true).is_some_and(|(_,s)| s==Signal::Flow),
                "via":graph.route_points(l)})
            })
            .collect::<Vec<_>>();
        serde_json::json!({"cards":cards, "wires":wires})
    };
    run_window_test(
        |cx| {
            cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, cx| cx.new(|cx| Editor::new(w, cx)),
            )
        },
        move |cx, handle| {
            let (before, after) = handle.update(cx, |e, w, cx| -> Result<_> {
                let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                let main = doc
                    .functions
                    .items
                    .iter()
                    .position(|f| f.name == "main")
                    .context("main")?;
                e.install_document(doc, Some(main))?;
                e.selected = None;
                e.canvas_state.selection.clear();
                let before = e.session.graph().clone();
                let source = e.session.live_source()?;
                let camera = (e.pan, e.zoom);
                anyhow::ensure!(
                    before.nodes.len() >= 100 && before.links.len() >= 130,
                    "expected saved dense graph"
                );
                e.dispatch(Command::Arrange(Mode::Connected), w, cx);
                let after = e.session.graph().clone();
                assert_eq!(after.links, before.links);
                assert_eq!(e.session.live_source()?, source);
                assert_eq!((e.pan, e.zoom), camera);
                no_overlaps(&after);
                e.dispatch(Command::Arrange(Mode::Connected), w, cx);
                assert_eq!(e.session.graph(), &after, "idempotent on real dense graph");
                e.dispatch(Command::Undo(false), w, cx);
                assert_eq!(e.session.graph(), &before);
                e.dispatch(Command::Undo(true), w, cx);
                assert_eq!(e.session.graph(), &after);
                if persist {
                    let bytes = std::fs::read(&path)?;
                    e.save()?;
                    assert_eq!(
                        std::fs::read(&path)?,
                        bytes,
                        "arranging preserves saved Rust"
                    );
                    assert_eq!(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(main)?, after);
                }
                Ok((before, after))
            })??;
            let window: AnyWindowHandle = handle.into();
            window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
            std::fs::write(
                base.join(format!("{report}-before.json")),
                serde_json::to_vec_pretty(&dumps(&before))?,
            )?;
            std::fs::write(
                base.join(format!("{report}-after.json")),
                serde_json::to_vec_pretty(&dumps(&after))?,
            )?;
            Ok(())
        },
    )
}

#[test]
fn dense_fanout_does_not_send_shared_values_to_a_global_lower_left_shelf() -> Result<()> {
    let mut graph = Graph::empty();
    let root = NodeId(0);
    let branch = graph.add(Kind::Branch, [43., 47.])?;
    link(&mut graph, root, 0, branch, 0)?;
    let mut paths = [Vec::new(), Vec::new()];
    for (slot, path) in paths.iter_mut().enumerate() {
        let (mut parent, mut out) = (branch, slot);
        for _ in 0..13 {
            let print = graph.add(Kind::Print, [44., 71.])?;
            link(&mut graph, parent, out, print, 0)?;
            path.push(print);
            parent = print;
            out = 0;
        }
    }
    let shared = graph.add(Kind::Integer, [50., 60.])?;
    let related = graph.add(Kind::Integer, [25., 30.])?;
    let calc = graph.add(Kind::Add, [60., 50.])?;
    link(&mut graph, shared, 0, calc, 0)?;
    link(&mut graph, related, 0, calc, 1)?;
    let early = paths[0][0];
    let late = [
        paths[0][8],
        paths[0][9],
        paths[0][10],
        paths[1][9],
        paths[1][10],
    ];
    for target in std::iter::once(early).chain(late) {
        link(&mut graph, calc, 0, target, 1)?;
    }
    let visible = graph.nodes.keys().copied().collect();
    let topology = graph.links.clone();
    assert!(format(
        &mut graph,
        &visible,
        &Ids::new(),
        Mode::Connected,
        []
    ));
    assert_eq!(graph.links, topology);
    assert_eq!(graph.nodes.len(), visible.len());
    no_overlaps(&graph);
    for path in paths {
        for pair in path.windows(2) {
            let (a, b) = (&graph.nodes[&pair[0]], &graph.nodes[&pair[1]]);
            assert_eq!(pin_offset(a, 0, true)[1], pin_offset(b, 0, false)[1]);
            assert!(a.position[0] < b.position[0]);
        }
    }
    let x = |id| graph.nodes[&id].position[0];
    let ears = x(early);
    let far = x(late[0]);
    assert!(
        x(calc) > ears + (far - ears) * 0.55,
        "producer stays near five late uses, not pinned before the one early use"
    );
    assert!(x(shared) < x(calc) && x(related) < x(calc));
    let y = |id| graph.nodes[&id].position[1];
    let lowest_consumer = late
        .iter()
        .map(|&id| y(id))
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        y(calc) < lowest_consumer + 300.,
        "shared producer does not fall onto a global shelf"
    );
    let arranged = graph.clone();
    assert!(!format(
        &mut graph,
        &visible,
        &Ids::new(),
        Mode::Connected,
        []
    ));
    assert_eq!(graph, arranged);
    Ok(())
}
