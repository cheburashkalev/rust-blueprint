use anyhow::{Context, Result, ensure};
use blueprint_domain::graph::EntryInput;
use blueprint_domain::graph::*;
use blueprint_domain::rust_nodes::RustFunction;
use std::{fs, process::Command};

fn sample(src: &str, dst: &str) -> Result<(Graph, Link)> {
    let mut g = Graph::empty();
    let start = NodeId(0);
    g.set_entry_inputs(vec![EntryInput {
        name: "input".into(),
        rust_type: src.into(),
    }]);
    let f = RustFunction::from_signature(
        "take".into(),
        &syn::parse_str(&format!("fn take(x:{dst})"))?,
    )
    .context("signature")?;
    let sink = g.place(Node::call(f), [540., 0.])?;
    g.connect(Link {
        from: Pin {
            node: start,
            slot: 0,
        },
        to: Pin {
            node: sink,
            slot: 0,
        },
    })?;
    Ok((
        g,
        Link {
            from: Pin {
                node: start,
                slot: 1,
            },
            to: Pin {
                node: sink,
                slot: 1,
            },
        },
    ))
}

fn run(source: &str) -> Result<String> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let exe = dir
        .path()
        .join(format!("test{}", std::env::consts::EXE_SUFFIX));
    fs::write(&path, source)?;
    let out = Command::new("rustc")
        .args(["--edition", "2024", "-Awarnings"])
        .arg(path)
        .arg("-o")
        .arg(&exe)
        .output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(exe).output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?)
}

#[test]
fn bp084_compile_and_execute_conversions() -> Result<()> {
    use Conversion::*;
    let mut src = "fn main(){\n".to_owned();
    for (from, to, value, kind) in [
        ("String", "&String", "String::from(\"borrow\")", Borrow),
        (
            "&mut String",
            "&String",
            "&mut String::from(\"shared\")",
            Reborrow,
        ),
        ("String", "String", "String::from(\"owned\")", Clone),
        ("&String", "String", "&String::from(\"copy\")", CloneRef),
        ("&str", "String", "\"text\"", OwnString),
        (
            "Vec<String>",
            "Vec<String>",
            "vec![String::from(\"a\")]",
            Clone,
        ),
        ("u8", "i16", "255", From),
        ("i64", "u8", "255", Checked),
        ("i64", "u8", "-1", Checked),
        (
            "i64",
            "Result<u8,std::num::TryFromIntError>",
            "256",
            CheckedResult,
        ),
        ("i64", "f32", "16777217", FloatCast),
    ] {
        let (mut g, wire) = sample(from, to)?;
        let adapter = g
            .adapter_for(wire, None)
            .with_context(|| format!("missing {from} -> {to}"))?;
        assert_eq!(adapter.conversion, kind);
        let id = g.insert_adapter(wire, None, &adapter, [270., 0.])?;
        if kind == Checked {
            assert_eq!(g.nodes[&id].default_at(1), Some("0"));
            g.nodes
                .get_mut(&id)
                .context("adapter")?
                .set_default(1, Some("37".into()))?;
        }
        let saved = serde_json::to_string(&g)?;
        let loaded: Graph = serde_json::from_str(&saved)?;
        let body = blueprint_compiler::generate_body(&loaded)?;
        let reuse = if matches!(kind, Clone | Reborrow) {
            "drop(input);"
        } else {
            ""
        };
        let report = if kind == CheckedResult {
            "println!(\"{}\",x.is_err());"
        } else {
            "println!(\"{x:?}\");"
        };
        src.push_str(&format!(
            "{{fn take(x:{to}){{{report}}} let input:{from}={value};\n{body}\n{reuse}}}\n"
        ));
    }
    src.push('}');
    let output = run(&src)?;
    assert_eq!(
        output.lines().collect::<Vec<_>>(),
        [
            "\"borrow\"",
            "\"shared\"",
            "\"owned\"",
            "\"copy\"",
            "\"text\"",
            "[\"a\"]",
            "255",
            "255",
            "37",
            "true",
            "16777216.0"
        ]
    );
    Ok(())
}

#[test]
fn bp084_integer_matrix_is_accepted_by_rustc() -> Result<()> {
    let mut code = "fn main() {\n".to_owned();
    let names = [
        "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
        "f32", "f64",
    ];
    for a in names {
        for b in names {
            let (g, l) = sample(a, b)?;
            let Some(action) = g.adapter_for(l, None) else {
                continue;
            };
            let syntax = action.node()?.syntax.context("syntax")?;
            let expr = syntax.fragments.join("0");
            code.push_str(&format!(
                "let input:{a}=0 as {a}; let _:{b}={};\n",
                expr.replacen("0", "input", 1)
            ));
            if action.conversion == Conversion::Checked {
                let result = format!("Result<{b},std::num::TryFromIntError>");
                let (g, l) = sample(a, &result)?;
                let ac = g.adapter_for(l, None).context("Result")?;
                let expr = ac.node()?.syntax.context("syntax")?.fragments.join("input");
                code.push_str(&format!("let _:{result}={expr};\n"));
            }
        }
    }
    code.push('}');
    run(&code)?;
    Ok(())
}

#[test]
fn bp084_no_guessing_or_silent_replacement() -> Result<()> {
    for (a, b) in [
        ("_", "&i64"),
        ("Unknown", "Unknown"),
        ("Vec<Opaque>", "Vec<Opaque>"),
        ("i64", "&'static i64"),
        ("u8", "bool"),
        ("String", "&mut String"),
        ("i64", "Result<u8,String>"),
    ] {
        let (g, l) = sample(a, b)?;
        assert!(g.adapter_for(l, None).is_none(), "{a} -> {b}");
    }
    let (mut g, l) = sample("String", "String")?;
    g.connect(l)?;
    g.set_route(l, vec![[40., 30.], [390., 75.]])?;
    let offer = g.adapter_for(l, Some(l)).context("clone")?;
    let mut stale = g.clone();
    stale
        .nodes
        .get_mut(&l.to.node)
        .context("sink")?
        .function
        .as_mut()
        .context("fn")?
        .parameters[0]
        .rust_type = "bool".into();
    let before = stale.clone();
    assert!(
        stale
            .insert_adapter(l, Some(l), &offer, [240., 0.])
            .is_err()
    );
    assert_eq!(before, stale);
    g.insert_adapter(l, Some(l), &offer, [240., 0.])?;
    assert_eq!(g.routes.len(), 2);
    assert!(!g.links.contains(&l));
    g.validate()
}

#[test]
fn bp084_fallback_is_lazy_and_cannot_be_hoisted() -> Result<()> {
    let (mut g, wire) = sample("i64", "u8")?;
    let offer = g.adapter_for(wire, None).context("TryFrom")?;
    let id = g.insert_adapter(wire, None, &offer, [250., 0.])?;
    assert_eq!(g.nodes[&id].adapter(), Some(offer));
    let f = RustFunction::from_signature("recover".into(), &syn::parse_str("fn recover()->u8")?)
        .context("recover")?;
    let mut n = Node::call(f);
    n.kind = Kind::RustFunctionResult;
    let callback = g.place(n, [0., 180.])?;
    let target = Pin { node: id, slot: 1 };
    g.connect(Link {
        from: Pin {
            node: callback,
            slot: 0,
        },
        to: target,
    })?;
    let before = g.clone();
    assert!(g.evaluation_consumers(&[target]).is_err());
    assert!(g.switch_call_mode(callback).is_err());
    assert_eq!(g, before);
    let body = blueprint_compiler::generate_body(&g)?;
    let code = format!(
        r#"fn take(x:u8){{println!("{{}}",x);}}
fn recover()->u8{{println!("recovered");42}}
fn main(){{for input in [7i64,300]{{{body}}}}}"#
    );
    let output = run(&code)?;
    assert_eq!(output.lines().collect::<Vec<_>>(), ["7", "recovered", "42"]);
    Ok(())
}
