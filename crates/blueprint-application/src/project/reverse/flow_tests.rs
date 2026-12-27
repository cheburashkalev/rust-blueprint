use super::*;
use crate::graph::{ArmEdit, Kind, Link, LoopKind, Node, RustAction};
use anyhow::ensure;
use std::{fs, process::Command};

fn create(g: &mut Graph, kind: Kind) -> Result<NodeId> {
    ensure!(
        Kind::PALETTE.iter().any(|(_, kinds)| kinds.contains(&kind)),
        "Missing palette item: {kind:?}"
    );
    g.place(Node::palette(kind), [0., 0.])
}
fn connect(g: &mut Graph, a: NodeId, out: usize, b: NodeId) -> Result<Link> {
    let link = Link {
        from: Pin { node: a, slot: out },
        to: Pin { node: b, slot: 0 },
    };
    g.connect(link)?;
    Ok(link)
}
fn print(g: &mut Graph, from: NodeId, slot: usize, n: i64) -> Result<NodeId> {
    let id = create(g, Kind::Print)?;
    g.nodes
        .get_mut(&id)
        .context("print")?
        .set_default(1, Some(n.to_string()))?;
    connect(g, from, slot, id)?;
    Ok(id)
}
#[test]
fn print_debug_round_trip_for_non_display_values() -> Result<()> {
    let mut graph = Graph::empty();
    let id = print(&mut graph, NodeId(0), 0, 1)?;
    let legacy = serde_json::to_string(&graph)?;
    assert!(!legacy.contains("print_debug"));
    let mut graph: Graph = serde_json::from_str(&legacy)?;
    let node = graph.nodes.get_mut(&id).context("print")?;
    assert!(!node.print_debug);
    node.print_debug = true;
    node.set_default(1, Some("(1, 2)".into()))?;
    let saved = serde_json::from_str(&serde_json::to_string(&graph)?)?;
    let body = compiler::generate_body(&saved)?;
    assert_eq!(run(&format!("fn main() {{ {body} }}"))?, ["(1, 2)"]);
    Ok(())
}

fn run(source: &str) -> Result<Vec<String>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let exe = dir
        .path()
        .join(format!("demo{}", std::env::consts::EXE_SUFFIX));
    fs::write(&path, source)?;
    let result = Command::new("rustc")
        .args(["--edition", "2024", "-Awarnings"])
        .arg(&path)
        .arg("-o")
        .arg(&exe)
        .output()?;
    ensure!(
        result.status.success(),
        "{source}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = Command::new(exe).output()?;
    ensure!(output.status.success(), "{source}");
    Ok(String::from_utf8(output.stdout)?
        .lines()
        .map(str::to_owned)
        .collect())
}

#[test]
fn bp091_catalog_control_flow_runs_after_two_imports() -> Result<()> {
    let mut g = Graph::empty();
    let scan = create(&mut g, Kind::Loop(LoopKind::For, false))?;
    let node = g.nodes.get_mut(&scan).context("for")?;
    node.value = "index".into();
    node.loop_label = "'scan".into();
    node.set_default(1, Some("0_i64..4".into()))?;
    connect(&mut g, NodeId(0), 0, scan)?;
    let cases = create(&mut g, Kind::RustMatch(false))?;
    g.nodes.get_mut(&cases).context("match")?.value = "index".into();
    connect(&mut g, scan, 0, cases)?;
    let skip = create(&mut g, Kind::RustAction(RustAction::Continue))?;
    g.nodes
        .get_mut(&skip)
        .context("continue")?
        .set_jump_label("scan");
    connect(&mut g, cases, 1, skip)?;
    let exit = create(&mut g, Kind::RustAction(RustAction::Break(true)))?;
    g.nodes
        .get_mut(&exit)
        .context("break")?
        .set_jump_label("'scan");
    let old = connect(&mut g, cases, 2, exit)?;
    g.set_route(old, vec![[111., 222.]])?;
    g.edit_arm(cases, ArmEdit::Add)?;
    g.nodes.get_mut(&cases).context("match")?.match_arms[1].pattern = "n if n == 1".into();
    print(&mut g, cases, 2, 11)?;
    print(&mut g, cases, 0, 22)?;
    let cond = create(&mut g, Kind::Loop(LoopKind::While, false))?;
    g.nodes
        .get_mut(&cond)
        .context("while")?
        .set_default(1, Some("true".into()))?;
    connect(&mut g, scan, 1, cond)?;
    let stop = create(&mut g, Kind::RustAction(RustAction::Break(true)))?;
    connect(&mut g, cond, 0, stop)?;
    let branch = create(&mut g, Kind::Branch)?;
    g.nodes
        .get_mut(&branch)
        .context("branch")?
        .set_default(1, Some("false".into()))?;
    connect(&mut g, cond, 1, branch)?;
    print(&mut g, branch, 0, 99)?;
    print(&mut g, branch, 1, 33)?;
    let end = create(&mut g, Kind::RustAction(RustAction::Return(true)))?;
    connect(&mut g, branch, 2, end)?;
    print(&mut g, end, 0, 100)?;
    let saved = serde_json::to_string(&g)?;
    assert_eq!(g, serde_json::from_str(&saved)?);
    let mut source = format!("fn main() {{\n{}}}\n", compiler::generate_body(&g)?);
    let mut counts = Vec::new();
    for _ in 0..2 {
        assert_eq!(run(&source)?, ["11", "22", "33"]);
        let f = Functions::parse(&source)?;
        let main = f.items.first().context("main")?;
        let graph = main.graph(&source)?;
        counts.push((graph.nodes.len(), graph.links.len()));
        for kind in [
            Kind::RustIf,
            Kind::RustMatch(false),
            Kind::Loop(LoopKind::For, false),
            Kind::Loop(LoopKind::While, false),
            Kind::RustAction(RustAction::Continue),
            Kind::RustAction(RustAction::Break(true)),
            Kind::RustAction(RustAction::Return(true)),
        ] {
            ensure!(
                graph.nodes.values().any(|n| n.kind == kind),
                "Missing {kind:?} in {source}"
            );
        }
        source = main.replace_body(&source, &graph)?;
    }
    assert_eq!(counts[0], counts[1], "{source}");
    assert_eq!(run(&source)?, ["11", "22", "33"]);
    Ok(())
}

#[test]
fn bp091_match_operations_keep_body_routes_and_reject_invalid_patterns() -> Result<()> {
    let mut g = Graph::empty();
    let m = create(&mut g, Kind::RustMatch(false))?;
    connect(&mut g, NodeId(0), 0, m)?;
    let p = print(&mut g, m, 2, 77)?;
    let edge = Link {
        from: Pin { node: m, slot: 2 },
        to: Pin { node: p, slot: 0 },
    };
    let points = vec![[31., 12.], [45., 90.]];
    g.set_route(edge, points.clone())?;
    let before = g.clone();
    assert!(g.edit_arm(m, ArmEdit::Remove(1)).is_err());
    assert_eq!(before, g);
    g.edit_arm(m, ArmEdit::Add)?;
    g.edit_arm(m, ArmEdit::Swap(1, 2))?;
    assert_eq!(g.route_points(edge), points);
    assert_eq!(g.nodes[&m].match_arms[1].pattern, "_");
    g.edit_arm(m, ArmEdit::Remove(0))?;
    assert_eq!(g.routes[0].link.from.slot, 1);
    g.validate()?;
    for invalid in ["", "a if", "0 => (), 1"] {
        g.nodes.get_mut(&m).context("match")?.match_arms[0].pattern = invalid.into();
        assert!(compiler::generate_body(&g).is_err());
    }
    Ok(())
}

#[test]
fn bp091_compact_arms_and_value_exits_are_preserved() -> Result<()> {
    let source = "fn answer(n:i64)->i64 { match n { 1 => return 42, _ => 7 } }\nfn main(){ println!(\"{} {}\",answer(1),answer(3)); }";
    let f = Functions::parse(source)?;
    let g = f.items[0].graph(source)?;
    let updated = f.items[0].replace_body(source, &g)?;
    assert_eq!(run(&updated)?, ["42 7"]);
    let mut g = Graph::empty();
    let m = create(&mut g, Kind::RustMatch(false))?;
    connect(&mut g, NodeId(0), 0, m)?;
    print(&mut g, m, 1, 11)?;
    g.edit_arm(m, ArmEdit::ToggleBlock(0))?;
    assert!(compiler::generate_body(&g).is_err());
    g.edit_arm(m, ArmEdit::ToggleBlock(0))?;
    g.edit_arm(m, ArmEdit::Add)?;
    assert_eq!(g.nodes[&m].match_arms[1].pattern, "_ if false");
    let after = create(&mut g, Kind::RustAction(RustAction::Return(true)))?;
    g.nodes
        .get_mut(&after)
        .context("return")?
        .set_default(1, Some("13".into()))?;
    connect(&mut g, m, 0, after)?;
    let body = compiler::generate_body(&g)?;
    let code = format!("fn answer()->i64{{{body}}} fn main(){{println!(\"{{}}\",answer());}}");
    assert_eq!(run(&code)?, ["11", "13"]);
    Ok(())
}

#[path = "collection_tests.rs"]
mod collections;

fn check_two_imports(mut source: String, expected: &[&str]) -> Result<()> {
    let mut counts = None;
    for _ in 0..2 {
        assert_eq!(run(&source)?, expected);
        let funcs = Functions::parse(&source)?;
        let main = funcs.items.first().context("main")?;
        let graph = main.graph(&source)?;
        let size = (graph.nodes.len(), graph.links.len());
        if let Some(previous) = counts.replace(size) {
            assert_eq!(previous, size, "{source}");
        }
        source = main.replace_body(&source, &graph)?;
    }
    assert_eq!(run(&source)?, expected);
    Ok(())
}

#[test]
fn bp092_sequence_order_gaps_and_early_exit() -> Result<()> {
    let mut g = Graph::empty();
    let seq = create(&mut g, Kind::Sequence(2))?;
    connect(&mut g, NodeId(0), 0, seq)?;
    g.resize_sequence(seq, 6)?;
    g.resize_sequence(seq, 5)?;
    print(&mut g, seq, 4, 99)?;
    print(&mut g, seq, 2, 22)?;
    print(&mut g, seq, 0, 11)?;
    let end = create(&mut g, Kind::RustAction(RustAction::Return(true)))?;
    connect(&mut g, seq, 3, end)?;
    let saved = serde_json::to_string(&g)?;
    for count in [0, 4, 33] {
        assert!(g.resize_sequence(seq, count).is_err());
        assert_eq!(saved, serde_json::to_string(&g)?);
    }
    let restored: Graph = serde_json::from_str(&saved)?;
    restored.validate()?;
    assert_eq!(
        restored.nodes[&seq].pin(4, true).context("step")?.0,
        "Then 4"
    );
    let src = format!("fn main() {{\n{}}}\n", compiler::generate_body(&restored)?);
    check_two_imports(src, &["11", "22"])?;
    Ok(())
}

#[test]
fn bp092_select_lazy_connected_expressions_and_reimport() -> Result<()> {
    let mut g = Graph::empty();
    let select = create(&mut g, Kind::Select)?;
    let output = create(&mut g, Kind::Print)?;
    connect(&mut g, NodeId(0), 0, output)?;
    g.connect(Link {
        from: Pin {
            node: select,
            slot: 0,
        },
        to: Pin {
            node: output,
            slot: 1,
        },
    })?;
    assert!(compiler::generate_body(&g).is_err());
    for (slot, expr) in [
        (1, r#"{ println!("yes"); 10_i64 }"#),
        (2, r#"{ println!("no"); 20_i64 }"#),
    ] {
        let value = g.add(Kind::RustExpr, [0., 0.])?;
        g.nodes.get_mut(&value).context("expression")?.value = expr.into();
        let to = Pin { node: select, slot };
        g.connect(Link {
            from: Pin {
                node: value,
                slot: 0,
            },
            to,
        })?;
        assert!(g.evaluation_consumers(&[to]).is_err());
    }
    for (condition, expected) in [
        ("true", ["once", "yes", "10"]),
        ("false", ["once", "no", "20"]),
    ] {
        let node = g.nodes.get_mut(&select).context("Select")?;
        node.set_default(0, Some(format!(r#"{{ println!("once"); {condition} }}"#)))?;
        node.set_default(1, Some("panic!()".into()))?;
        let src = format!("fn main() {{\n{}}}\n", compiler::generate_body(&g)?);
        check_two_imports(src, &expected)?;
    }
    Ok(())
}

#[test]
fn bp092_select_unifies_branch_and_output_types() -> Result<()> {
    let mut g = Graph::empty();
    let choice = create(&mut g, Kind::Select)?;
    let int = create(&mut g, Kind::Integer)?;
    let boolean = create(&mut g, Kind::Boolean)?;
    let edge = |node, slot| Link {
        from: Pin { node, slot: 0 },
        to: Pin { node: choice, slot },
    };
    g.connect(edge(int, 1))?;
    assert_eq!(
        g.inferred_pins()?.label(
            Pin {
                node: choice,
                slot: 0
            },
            true
        ),
        Some("i64")
    );
    assert!(g.connect(edge(boolean, 2)).is_err());
    g.connect(edge(boolean, 0))?;
    Ok(())
}

#[test]
fn bp092_sequence_function_output_and_loop_jumps() -> Result<()> {
    let mut g = Graph::empty();
    let scan = create(&mut g, Kind::Loop(LoopKind::For, false))?;
    let node = g.nodes.get_mut(&scan).context("for")?;
    node.value = "index".into();
    node.set_default(1, Some("0..4".into()))?;
    connect(&mut g, NodeId(0), 0, scan)?;
    let inner = create(&mut g, Kind::Sequence(2))?;
    connect(&mut g, scan, 0, inner)?;
    let choice = create(&mut g, Kind::Branch)?;
    g.nodes
        .get_mut(&choice)
        .context("branch")?
        .set_default(1, Some("index == 0".into()))?;
    connect(&mut g, inner, 0, choice)?;
    let skip = create(&mut g, Kind::RustAction(RustAction::Continue))?;
    connect(&mut g, choice, 0, skip)?;
    let second = print(&mut g, inner, 1, 7)?;
    let stop = create(&mut g, Kind::RustAction(RustAction::Break(true)))?;
    connect(&mut g, second, 0, stop)?;
    g.resize_sequence(inner, 3)?;
    print(&mut g, inner, 2, 99)?;
    let outer = create(&mut g, Kind::Sequence(2))?;
    connect(&mut g, scan, 1, outer)?;
    let last = print(&mut g, outer, 0, 8)?;
    g.set_function_output(Some("i64"))?;
    let end = g
        .links
        .iter()
        .find(|l| l.from.node == last)
        .context("expected a return after the final connected step")?
        .to
        .node;
    g.nodes
        .get_mut(&end)
        .context("return")?
        .set_default(1, Some("9".into()))?;
    let src = format!(
        "fn example() -> i64 {{\n{}}}\nfn main() {{ println!(\"{{}}\", example()); }}",
        compiler::generate_body(&g)?
    );
    assert_eq!(run(&src)?, ["7", "8", "9"]);
    Ok(())
}

#[test]
fn bp095_preserve_opaque_macro_source_and_edit_neighbor() -> Result<()> {
    let expression = r#"compute! { "имя" => /* keep this */ 4_2_i64 ; }"#;
    let mut source = format!(
        r#"macro_rules! compute {{
        ($label:literal => $n:expr ;) => {{ $n }}
    }}
    fn main() {{
        println!("{{}}", {expression});
        println!("{{}}", 10_i64);
    }}"#
    );
    let mut size = None;
    for pass in 0..2 {
        let functions = Functions::parse(&source)?;
        let main = functions.items.first().context("main")?;
        let mut graph = main.graph(&source)?;
        let syntax = graph
            .nodes
            .values()
            .filter_map(|n| n.syntax.as_ref())
            .find(|s| s.title == "Macro · compute!")
            .context("missing opaque expression")?;
        assert_eq!(syntax.fragments, [expression]);
        assert!(syntax.inputs.is_empty() && syntax.variadic.is_none());
        if pass == 0 {
            let neighbor = graph
                .nodes
                .values_mut()
                .find(|n| n.kind == Kind::Literal && n.value == "10_i64")
                .context("neighbor")?;
            neighbor.value = "11_i64".into();
        }
        let counts = (graph.nodes.len(), graph.links.len());
        if let Some(previous) = size.replace(counts) {
            assert_eq!(counts, previous);
        }
        let stored: Graph = serde_json::from_str(&serde_json::to_string(&graph)?)?;
        source = main.replace_body(&source, &stored)?;
        assert_eq!(source.matches(expression).count(), 1);
        assert_eq!(run(&source)?, ["42", "11"]);
    }
    Ok(())
}

#[test]
fn for_item_clears_mutable_vector_in_place() -> Result<()> {
    use crate::graph::{Assignment, Operator};
    let mut g = Graph::empty();
    let scan = create(&mut g, Kind::Loop(LoopKind::For, false))?;
    let node = g.nodes.get_mut(&scan).context("for")?;
    node.value = "value".into();
    node.set_default(1, Some("&mut self.values".into()))?;
    let deref = create(&mut g, Kind::Operator(Operator::Dereference))?;
    let assign = create(&mut g, Kind::RustAssign(Assignment::Set, true))?;
    let default = create(&mut g, Kind::RustExpr)?;
    g.nodes.get_mut(&default).ok_or_else(||anyhow::anyhow!("Missing default node"))?.value = "T::default()".into();
    connect(&mut g, NodeId(0), 0, scan)?;
    connect(&mut g, scan, 2, deref)?;
    for (node, slot) in [(deref, 2), (default, 1)] {
        g.connect(Link {
            from: Pin { node, slot: 0 },
            to: Pin { node: assign, slot },
        })?;
    }
    connect(&mut g, scan, 0, assign)?;
    let body = compiler::generate_body(&g)?;
    let source = format!(
        r#"
        struct Matrix<T> {{ values: Vec<T> }}
        impl<T: Default> Matrix<T> {{ pub fn clear(&mut self) {{ {body} }} }}
        fn main() {{
            let mut m = Matrix {{ values: vec![String::from("a"), String::from("b")] }};
            m.clear();
            assert_eq!(m.values, ["", ""]);
        }}
    "#
    );
    run(&source)?;
    connect(&mut g, scan, 1, assign)?;
    assert!(compiler::generate_body(&g).is_err());
    Ok(())
}
