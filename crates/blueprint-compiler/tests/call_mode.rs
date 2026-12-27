use anyhow::{Context, Result, ensure};
use blueprint_domain::graph::Operator;
use blueprint_domain::graph::*;
use blueprint_domain::rust_nodes::{Parameter, RustFunction};
use std::{fs, process::Command};

fn call(path: &str, ty: &str, exec: bool) -> Node {
    let mut n = Node::call(RustFunction {
        path: path.into(),
        returns: ty.into(),
        method: false,
        parameters: vec![],
        docs: Default::default(),
    });
    if !exec {
        n.kind = Kind::RustFunctionResult;
    }
    n
}
fn wire(g: &mut Graph, a: NodeId, out: usize, b: NodeId, input: usize) -> Result<()> {
    g.connect(Link {
        from: Pin { node: a, slot: out },
        to: Pin {
            node: b,
            slot: input,
        },
    })
}

const HELPERS: &str = r#"
use std::sync::atomic::{AtomicI64,Ordering};
static N:AtomicI64=AtomicI64::new(0);
fn tick()->i64{N.fetch_add(1,Ordering::SeqCst)+1}
fn check()->bool{tick()>0}
fn make()->String{String::from("x")}
fn consume(_:String){}
"#;
fn run(body: &str, move_error: bool) -> Result<String> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let exe = dir
        .path()
        .join(format!("demo{}", std::env::consts::EXE_SUFFIX));
    fs::write(
        &path,
        format!(
            "{HELPERS}\nfn main(){{\n{body}\nprintln!(\"calls={{}}\",N.load(Ordering::SeqCst));\n}}"
        ),
    )?;
    let result = Command::new("rustc")
        .args(["--edition", "2024", "-Awarnings"])
        .arg(&path)
        .arg("-o")
        .arg(&exe)
        .output()?;
    let err = String::from_utf8(result.stderr)?;
    if move_error {
        ensure!(
            !result.status.success() && err.contains("E0382"),
            "{body}\n{err}"
        );
        return Ok("E0382".into());
    }
    ensure!(result.status.success(), "{body}\n{err}");
    let output = Command::new(exe).output()?;
    ensure!(output.status.success(), "{body}");
    Ok(String::from_utf8(output.stdout)?)
}

#[test]
fn bp081_evaluation_is_independent_of_result_type() {
    for ty in ["i64", "()", "!", "Result<String, Error>"] {
        let node = call("unknown", ty, true);
        assert_eq!(node.call_evaluation(), Some(CallEvaluation::OnExec));
    }
    let mut n = call("tick", "i64", false);
    assert_eq!(n.call_evaluation(), Some(CallEvaluation::PerUse));
    n.kind = Kind::RustCall;
    assert_eq!(n.call_evaluation(), Some(CallEvaluation::LegacyValue));
    assert_eq!(Node::new(Kind::Integer).call_evaluation(), None);
}

#[test]
fn bp082_fanout_shares_only_explicit_execution_and_preserves_order() -> Result<()> {
    let mut graph = Graph::empty();
    let earlier = graph.place(call("tick", "i64", true), [20., 0.])?;
    let producer = graph.place(call("tick", "i64", false), [50., 100.])?;
    let a = graph.add(Kind::Print, [300., 0.])?;
    let b = graph.add(Kind::Print, [600., 0.])?;
    wire(&mut graph, NodeId(0), 0, earlier, 0)?;
    wire(&mut graph, earlier, 0, a, 0)?;
    wire(&mut graph, a, 0, b, 0)?;
    wire(&mut graph, producer, 0, b, 1)?;
    wire(&mut graph, producer, 0, a, 1)?;
    let inline = blueprint_compiler::generate_body(&graph)?;
    assert_eq!(
        run(&inline, false)?,
        run(
            r#"tick();println!("{}",tick());println!("{}",tick());"#,
            false
        )?
    );
    graph.switch_call_mode(producer)?;
    let shared = blueprint_compiler::generate_body(&graph)?;
    assert_eq!(shared.matches("tick()").count(), 2, "{shared}");
    assert_eq!(
        run(&shared, false)?,
        run(
            r#"tick();let n=tick();println!("{n}");println!("{n}");"#,
            false
        )?
    );
    graph.switch_call_mode(producer)?;
    assert_eq!(blueprint_compiler::generate_body(&graph)?, inline);
    Ok(())
}

#[test]
fn bp082_short_circuit_and_skipped_branch_do_not_call() -> Result<()> {
    for (op, left) in [(Operator::And, false), (Operator::Or, true)] {
        let mut g = Graph::empty();
        let check = g.place(call("check", "bool", false), [0., 0.])?;
        let condition = g.add(Kind::Operator(op), [0., 0.])?;
        g.nodes
            .get_mut(&condition)
            .context("condition")?
            .set_default(0, Some(left.to_string()))?;
        let print = g.add(Kind::Print, [0., 0.])?;
        wire(&mut g, NodeId(0), 0, print, 0)?;
        wire(&mut g, check, 0, condition, 1)?;
        wire(&mut g, condition, 0, print, 1)?;
        let before = g.clone();
        assert!(g.switch_call_mode(check).is_err());
        assert_eq!(g, before);
        let code = blueprint_compiler::generate_body(&g)?;
        assert_eq!(run(&code, false)?, format!("{left}\ncalls=0\n"), "{code}");
    }
    let mut g = Graph::empty();
    let branch = g.add(Kind::Branch, [0., 0.])?;
    g.nodes
        .get_mut(&branch)
        .context("branch")?
        .set_default(1, Some("false".into()))?;
    let tick = g.place(call("tick", "i64", false), [0., 0.])?;
    let print = g.add(Kind::Print, [0., 0.])?;
    wire(&mut g, NodeId(0), 0, branch, 0)?;
    wire(&mut g, branch, 0, print, 0)?;
    wire(&mut g, tick, 0, print, 1)?;
    g.switch_call_mode(tick)?;
    assert_eq!(
        run(&blueprint_compiler::generate_body(&g)?, false)?,
        "calls=0\n"
    );
    Ok(())
}

#[test]
fn bp082_two_string_consumers_report_the_same_move_as_rust() -> Result<()> {
    let mut g = Graph::empty();
    let make = g.place(call("make", "String", false), [0., 0.])?;
    let mut consume = call("consume", "()", true);
    consume
        .function
        .as_mut()
        .context("signature")?
        .parameters
        .push(Parameter {
            name: "s".into(),
            rust_type: "String".into(),
            value: String::new(),
        });
    let a = g.place(consume.clone(), [300., 0.])?;
    let b = g.place(consume, [600., 0.])?;
    wire(&mut g, NodeId(0), 0, a, 0)?;
    wire(&mut g, a, 0, b, 0)?;
    wire(&mut g, make, 0, a, 1)?;
    wire(&mut g, make, 0, b, 1)?;
    g.switch_call_mode(make)?;
    let code = blueprint_compiler::generate_body(&g)?;
    assert!(
        !code.contains("clone") && code.matches("make()").count() == 1,
        "{code}"
    );
    assert_eq!(
        run(&code, true)?,
        run("let s=make(); consume(s); consume(s);", true)?
    );
    Ok(())
}

#[test]
fn bp082_rejects_cross_branch_sharing_and_argument_reordering() -> Result<()> {
    let mut g = Graph::empty();
    let branch = g.add(Kind::Branch, [0., 0.])?;
    let a = g.add(Kind::Print, [0., 0.])?;
    let b = g.add(Kind::Print, [0., 0.])?;
    let tick = g.place(call("tick", "i64", false), [0., 0.])?;
    wire(&mut g, NodeId(0), 0, branch, 0)?;
    wire(&mut g, branch, 0, a, 0)?;
    wire(&mut g, branch, 1, b, 0)?;
    wire(&mut g, tick, 0, a, 1)?;
    wire(&mut g, tick, 0, b, 1)?;
    let before = g.clone();
    assert!(g.switch_call_mode(tick).is_err());
    assert_eq!(g, before);

    let mut g = Graph::empty();
    let first = g.place(call("tick", "i64", false), [0., 0.])?;
    let second = g.place(call("tick", "i64", false), [0., 0.])?;
    let sum = g.add(Kind::Operator(Operator::Add), [0., 0.])?;
    let print = g.add(Kind::Print, [0., 0.])?;
    wire(&mut g, NodeId(0), 0, print, 0)?;
    wire(&mut g, first, 0, sum, 0)?;
    wire(&mut g, second, 0, sum, 1)?;
    wire(&mut g, sum, 0, print, 1)?;
    let before = g.clone();
    assert!(g.switch_call_mode(second).is_err());
    assert_eq!(g, before);
    g.switch_call_mode(first)?;
    g.switch_call_mode(second)?;
    assert_eq!(
        run(&blueprint_compiler::generate_body(&g)?, false)?,
        "3\ncalls=2\n"
    );
    Ok(())
}
