use anyhow::{Context, Result, ensure};
use blueprint_compiler::generate_mapped;
use blueprint_domain::graph::{
    Assignment, Graph, Kind, Link, LoopKind, Node, NodeId, Operator, Pin, RustSyntax,
};
use std::{fs, process::Command};

fn node(g: &mut Graph, kind: Kind, value: &str) -> Result<NodeId> {
    let mut node = Node::new(kind);
    node.value = value.into();
    g.place(node, [0., 0.])
}

fn wire(g: &mut Graph, from: usize, source: NodeId, to: usize, target: NodeId) -> Result<()> {
    g.connect(Link {
        from: Pin {
            node: source,
            slot: from,
        },
        to: Pin {
            node: target,
            slot: to,
        },
    })
}

fn binary(g: &mut Graph, op: Operator, left: NodeId, right: NodeId) -> Result<NodeId> {
    let id = node(g, Kind::Operator(op), op.symbol())?;
    wire(g, 0, left, 0, id)?;
    wire(g, 0, right, 1, id)?;
    Ok(id)
}

#[test]
fn generated_operator_values_are_lint_clean_and_keep_their_graph_tree() -> Result<()> {
    let mut g = Graph::empty();
    let declare_n = node(&mut g, Kind::RustStatement, "let mut n = 0_i32;")?;
    let declare_out = node(&mut g, Kind::RustStatement, "let mut out = 0_i32;")?;
    let n = node(&mut g, Kind::RustExpr, "n")?;
    let one = node(&mut g, Kind::Literal, "1_i32")?;
    let condition = binary(&mut g, Operator::Less, n, one)?;
    let scan = node(&mut g, Kind::Loop(LoopKind::While, false), "")?;
    let increment = binary(&mut g, Operator::Add, n, one)?;
    let setter = node(&mut g, Kind::VariableSet, "")?;
    g.nodes.get_mut(&setter).context("Set node")?.syntax = Some(RustSyntax {
        title: "Set · n".into(),
        inputs: vec!["Value".into()],
        fragments: vec!["n = ".into(), ";".into()],
        input_types: Vec::new(),
        variadic: None,
        rust_type: None,
    });
    let twenty = node(&mut g, Kind::Literal, "20_i32")?;
    let twelve = node(&mut g, Kind::Literal, "12_i32")?;
    let three = node(&mut g, Kind::Literal, "3_i32")?;
    let nested = binary(&mut g, Operator::Subtract, twelve, three)?;
    let difference = binary(&mut g, Operator::Subtract, twenty, nested)?;
    let out = node(&mut g, Kind::RustExpr, "out")?;
    let assignment = node(&mut g, Kind::RustAssign(Assignment::Set, true), "")?;
    let report = node(&mut g, Kind::RustStatement, r#"println!("{n} {out}");"#)?;
    for (source, from, target, to) in [
        (NodeId(0), 0, declare_n, 0),
        (declare_n, 0, declare_out, 0),
        (declare_out, 0, scan, 0),
        (condition, 0, scan, 1),
        (scan, 0, setter, 0),
        (increment, 0, setter, 1),
        (scan, 1, assignment, 0),
        (difference, 0, assignment, 1),
        (out, 0, assignment, 2),
        (assignment, 0, report, 0),
    ] {
        wire(&mut g, from, source, to, target)?;
    }

    let code = generate_mapped(&g, None)?.code;
    let graph: Graph = serde_json::from_str(&serde_json::to_string(&g)?)?;
    let mapped = generate_mapped(&graph, None)?;
    assert_eq!(mapped.code, code);
    assert!(code.contains("while (n) < (1_i32) {"), "{code}");
    assert!(code.contains("n = (n) + (1_i32);"), "{code}");
    assert!(
        code.contains("out = (20_i32) - (((12_i32) - (3_i32)));"),
        "{code}"
    );
    let one_in_condition = code.find("1_i32").context("condition's right operand")?;
    assert_eq!(mapped.nodes.node_at(one_in_condition), Some(one));
    let twelve_in_difference = code.find("12_i32").context("nested subtract operand")?;
    assert_eq!(mapped.nodes.node_at(twelve_in_difference), Some(twelve));

    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("smoke.rs");
    let exe = tmp
        .path()
        .join(format!("smoke{}", std::env::consts::EXE_SUFFIX));
    fs::write(&source, &code)?;
    let compiled = Command::new("rustc")
        .args(["--edition=2024", "-Dunused-parens", "-Wunused-assignments"])
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()?;
    let errors = String::from_utf8_lossy(&compiled.stderr);
    ensure!(compiled.status.success(), "{code}\n{errors}");
    // The fix is syntactic: real warnings are not hidden.
    assert!(
        errors.contains("value assigned to `out` is never read"),
        "{errors}"
    );
    let run = Command::new(exe).output()?;
    assert!(run.status.success());
    assert_eq!(String::from_utf8(run.stdout)?.trim(), "1 11");
    Ok(())
}

#[test]
fn explicit_opaque_parentheses_are_not_the_operators_own_wrapper() -> Result<()> {
    let mut g = Graph::empty();
    let declare = node(&mut g, Kind::RustStatement, "let mut n = 0;")?;
    let place = node(&mut g, Kind::RustExpr, "n")?;
    let opaque = node(&mut g, Kind::RustExpr, "((20 - (12 - 3)))")?;
    let assignment = node(&mut g, Kind::RustAssign(Assignment::Set, true), "")?;
    for (source, target, to) in [
        (NodeId(0), declare, 0),
        (declare, assignment, 0),
        (opaque, assignment, 1),
        (place, assignment, 2),
    ] {
        wire(&mut g, 0, source, to, target)?;
    }
    let generated = generate_mapped(&g, None)?;
    assert!(
        generated.code.contains("n = ((20 - (12 - 3)));"),
        "{}",
        generated.code
    );
    Ok(())
}
