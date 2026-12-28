use super::*;
use crate::{
    compiler,
    graph::{Kind, Link, NodeId, Operator, Pin},
};

#[test]
fn logical_operators_skip_the_right_operand() -> Result<()> {
    let mut graph = Graph::empty();
    let right = graph.add(Kind::RustExpr, [0.0, 0.0])?;
    graph
        .nodes
        .get_mut(&right)
        .context("Missing right operand")?
        .value = "panic!(\"right operand evaluated\")".into();
    let mut previous = NodeId(0);
    for (operator, value) in [(Operator::And, "false"), (Operator::Or, "true")] {
        let left = graph.add(Kind::Boolean, [0.0, 0.0])?;
        graph
            .nodes
            .get_mut(&left)
            .context("Missing left operand")?
            .value = value.into();
        let logical = graph.add(Kind::Operator(operator), [0.0, 0.0])?;
        let print = graph.add(Kind::Print, [0.0, 0.0])?;
        for (from, to, slot) in [
            (left, logical, 0),
            (right, logical, 1),
            (previous, print, 0),
            (logical, print, 1),
        ] {
            graph.connect(Link {
                from: Pin {
                    node: from,
                    slot: 0,
                },
                to: Pin { node: to, slot },
            })?;
        }
        previous = print;
    }
    let output = run_program(&compiler::generate(&graph)?, &graph.cargo)?;
    assert!(
        output
            .lines()
            .collect::<Vec<_>>()
            .windows(2)
            .any(|lines| lines == ["false", "true"]),
        "{output}"
    );
    Ok(())
}

#[test]
fn saved_blueprint_runs_only_the_selected_branch() -> Result<()> {
    let mut graph = Graph::empty();
    let branch = graph.add(Kind::Branch, [200.0, 0.0])?;
    let condition = graph.add(Kind::Boolean, [0.0, 120.0])?;
    let print_true = graph.add(Kind::Print, [400.0, 0.0])?;
    let print_false = graph.add(Kind::Print, [390.0, 140.0])?;
    let yes = graph.add(Kind::Text, [0.0, 240.0])?;
    let no = graph.add(Kind::Integer, [0.0, 360.0])?;
    let text = "Selected \"true\" {branch}\\";
    graph
        .nodes
        .get_mut(&yes)
        .context("Missing text node")?
        .value = text.into();
    for (from, output, to, input) in [
        (NodeId(0), 0, branch, 0),
        (condition, 0, branch, 1),
        (branch, 0, print_true, 0),
        (branch, 1, print_false, 0),
        (yes, 0, print_true, 1),
        (no, 0, print_false, 1),
    ] {
        graph.connect(Link {
            from: Pin {
                node: from,
                slot: output,
            },
            to: Pin {
                node: to,
                slot: input,
            },
        })?;
    }
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("main.blueprint");
    save(&graph, &file)?;
    let selected = open(&file)?;
    assert_eq!(selected, graph);
    let output = run_program(&compiler::generate(&selected)?, &CargoSetup::default())?;
    assert_eq!(output.lines().next(), Some(text), "{output}");
    assert!(!output.lines().any(|line| line == "0"), "{output}");

    graph
        .nodes
        .get_mut(&condition)
        .context("Missing condition")?
        .value = "false".into();
    save(&graph, &file)?;
    let reopened = open(&file)?;
    let output = run_program(&compiler::generate(&reopened)?, &reopened.cargo)?;
    assert_eq!(output.lines().next(), Some("0"), "{output}");
    assert!(!output.contains(text), "{output}");
    Ok(())
}

#[test]
fn imported_function_runs_from_saved_graph() -> Result<()> {
    let mut graph = Graph::empty();
    let module = crate::rust_nodes::import(
        "math.rs".into(),
        "fn scale(value: i64, times: i64) -> i64 { value * times }",
        0,
    )?;
    let mut signature = module
        .functions
        .first()
        .cloned()
        .context("Missing imported function")?;
    assert_eq!(
        signature
            .parameters
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["value", "times"]
    );
    signature
        .parameters
        .get_mut(1)
        .context("Missing scale parameter")?
        .value = "3".into();
    graph.modules.push(module);
    let call = graph.add(Kind::RustCall, [200.0, 0.0])?;
    graph
        .nodes
        .get_mut(&call)
        .context("Missing call node")?
        .function = Some(signature);
    let expr = graph.add(Kind::RustExpr, [0.0, 120.0])?;
    graph
        .nodes
        .get_mut(&expr)
        .context("Missing expression node")?
        .value = "std::cmp::max(14, 9)".into();
    let print = graph.add(Kind::RustBlock, [400.0, 0.0])?;
    graph
        .nodes
        .get_mut(&print)
        .context("Missing block node")?
        .value = "println!(\"{input}\");".into();
    for (from, to, slot) in [(NodeId(0), print, 0), (expr, call, 0), (call, print, 1)] {
        graph.connect(Link {
            from: Pin {
                node: from,
                slot: 0,
            },
            to: Pin { node: to, slot },
        })?;
    }
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("imported.blueprint");
    save(&graph, &file)?;
    let code = compiler::generate(&open(&file)?)?;
    let output = run_program(&code, &CargoSetup::default())?;
    assert_eq!(output.lines().next(), Some("42"), "{output}");
    Ok(())
}

#[test]
fn an_exec_call_runs_once_and_its_result_is_reused() -> Result<()> {
    let mut graph = Graph::empty();
    let module = crate::rust_nodes::import(
        "counter.rs".into(),
        "fn calculate(value: i64) -> i64 { println!(\"called\"); value * 2 }",
        0,
    )?;
    let signature = module
        .functions
        .first()
        .cloned()
        .context("Missing function")?;
    graph.modules.push(module);
    let call = graph.add(Kind::RustCallExec, [200.0, 0.0])?;
    graph
        .nodes
        .get_mut(&call)
        .context("Missing call node")?
        .function = Some(signature);
    let input = graph.add(Kind::Integer, [0.0, 130.0])?;
    graph
        .nodes
        .get_mut(&input)
        .context("Missing integer node")?
        .value = "21".into();
    let first = graph.add(Kind::Print, [400.0, 0.0])?;
    let second = graph.add(Kind::Print, [600.0, 0.0])?;
    for (from, out, to, slot) in [
        (NodeId(0), 0, call, 0),
        (input, 0, call, 1),
        (call, 0, first, 0),
        (first, 0, second, 0),
        (call, 1, first, 1),
        (call, 1, second, 1),
    ] {
        graph.connect(Link {
            from: Pin {
                node: from,
                slot: out,
            },
            to: Pin { node: to, slot },
        })?;
    }
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("exec-call.blueprint");
    save(&graph, &file)?;
    let code = compiler::generate(&open(&file)?)?;
    let output = run_program(&code, &graph.cargo)?;
    assert_eq!(
        output.lines().take(3).collect::<Vec<_>>(),
        ["called", "42", "42"],
        "{output}"
    );
    Ok(())
}

#[test]
fn comparison_nodes_run_with_equal_and_ordered_operands() -> Result<()> {
    for (kind, expected) in [
        (Kind::Less, [true, false]),
        (Kind::Greater, [false, false]),
        (Kind::Equal, [false, true]),
        (Kind::NotEqual, [true, false]),
        (Kind::LessEqual, [true, true]),
        (Kind::GreaterEqual, [false, true]),
    ] {
        let mut graph = Graph::demo();
        graph
            .nodes
            .get_mut(&NodeId(3))
            .context("Missing operation node")?
            .kind = kind;
        for (rhs, expected) in [("23", expected[0]), ("19", expected[1])] {
            graph
                .nodes
                .get_mut(&NodeId(2))
                .context("Missing right operand")?
                .value = rhs.into();
            let output = run_program(&compiler::generate(&graph)?, &CargoSetup::default())?;
            let expected = if expected { "true" } else { "false" };
            assert_eq!(output.lines().next(), Some(expected), "{kind:?}: {output}");
        }
    }
    Ok(())
}

#[test]
fn variant_nodes_run_with_connected_values_and_explicit_types() -> Result<()> {
    use crate::graph::Variant;

    let mut graph = Graph::empty();
    let number = graph.add(Kind::Integer, [0.0, 120.0])?;
    graph
        .nodes
        .get_mut(&number)
        .context("Missing number")?
        .value = "42".into();
    let block = graph.add(Kind::RustBlock, [400.0, 0.0])?;
    graph
        .nodes
        .get_mut(&block)
        .context("Missing Rust block")?
        .value = "println!(\"{input:?}\");".into();
    let sink = Pin {
        node: block,
        slot: 1,
    };
    graph.connect(Link {
        from: Pin {
            node: NodeId(0),
            slot: 0,
        },
        to: Pin {
            node: block,
            slot: 0,
        },
    })?;
    for (variant, hint, expected) in [
        (Variant::Some, "", "Some(42)"),
        (Variant::None, "i64", "None"),
        (Variant::Ok, "String", "Ok(42)"),
        (Variant::Err, "()", "Err(42)"),
    ] {
        let id = graph.add(Kind::Variant(variant), [200.0, 120.0])?;
        graph.nodes.get_mut(&id).context("Missing variant")?.value = hint.into();
        if variant != Variant::None {
            graph.connect(Link {
                from: Pin {
                    node: number,
                    slot: 0,
                },
                to: Pin { node: id, slot: 0 },
            })?;
        }
        graph.connect(Link {
            from: Pin { node: id, slot: 0 },
            to: sink,
        })?;
        let output = run_program(&compiler::generate(&graph)?, &CargoSetup::default())?;
        assert_eq!(
            output.lines().next(),
            Some(expected),
            "{variant:?}: {output}"
        );
    }
    Ok(())
}

#[test]
fn saved_dependencies_are_recognized_by_cargo_after_export() -> Result<()> {
    let mut graph = Graph::empty();
    graph.cargo.dependencies.insert(
        "regex".into(),
        crate::dependencies::Dependency {
            version: "1".into(),
            features: vec!["std".into()],
            default_features: false,
        },
    )?;
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("libraries.blueprint");
    save(&graph, &file)?;
    let reopened = open(&file)?;
    let exported = export(
        &compiler::generate(&reopened)?,
        temp.path(),
        &reopened.cargo,
    )?;
    let output = cargo_command(&exported)
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    #[derive(Deserialize)]
    struct Metadata {
        packages: Vec<Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        dependencies: Vec<CargoDependency>,
    }
    #[derive(Deserialize)]
    struct CargoDependency {
        name: String,
        req: String,
        features: Vec<String>,
        uses_default_features: bool,
    }
    let metadata: Metadata = serde_json::from_slice(&output.stdout)?;
    let dep = metadata
        .packages
        .first()
        .and_then(|package| package.dependencies.first())
        .context("Cargo did not recognize the exported dependency")?;
    assert_eq!(dep.name, "regex");
    assert_eq!(dep.req, "^1");
    assert_eq!(dep.features, ["std"]);
    assert!(!dep.uses_default_features);
    Ok(())
}

#[test]
fn http_project_plan_contains_only_in_memory_artifacts() -> Result<()> {
    let plan = new_project_plan("artifact_fixture", ProjectKind::HttpApi)?;
    let manifest = plan.text(Path::new("Cargo.toml"))?.parse::<toml_edit::DocumentMut>()?;
    assert_eq!(manifest["package"]["metadata"]["rust-blueprint"]["template"].as_str(), Some("http-api"));
    assert_eq!(manifest["dependencies"]["axum"].as_str(), Some("0.8"));
    for path in ["src/main.rs", "src/health.rs"] {
        let source = plan.text(Path::new(path))?;
        let name = Path::new(path).file_name().context("Missing template name")?.to_string_lossy();
        let sidecar = format!("src/.rust-blueprint/{name}.json");
        let json: serde_json::Value = serde_json::from_str(plan.text(Path::new(&sidecar))?)?;
        assert_eq!(json["version"], serde_json::json!(1));
        let saved_source = json["views"][0]["source"].as_str().context("Missing stored source")?;
        assert!(source.contains(saved_source));
        assert!(json["views"][0]["spans"].as_array().is_some_and(|spans| !spans.is_empty()));
    }
    assert!(plan.text(Path::new("src/main.rs"))?.contains("pub mod request_events;"));
    Ok(())
}

#[test]
fn blank_project_opens_on_an_empty_runnable_main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = create_cargo_project(dir.path(), "blank-fixture", ProjectKind::Blank)?;
    let root = manifest.parent().unwrap();
    let source = std::fs::read_to_string(root.join("src/main.rs"))?;
    let file = syn::parse_file(&source)?;
    assert!(matches!(&file.items[0], syn::Item::Fn(main) if main.sig.ident == "main" && main.block.stmts.is_empty()));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(
        root.join("src/.rust-blueprint/main.rs.json"),
    )?)?;
    let view = &saved["views"][0];
    assert_eq!(view["name"], "main");
    assert_eq!(view["active"], true);
    assert!(source.contains(view["source"].as_str().unwrap()));
    let graph: Graph = serde_json::from_value(view["graph"].clone())?;
    assert_eq!(graph.nodes.len(), 1);
    assert!(graph.notes.is_empty());
    let output = std::process::Command::new("cargo")
        .args(["run", "--quiet", "--offline"])
        .current_dir(root)
        .output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stdout.is_empty());
    Ok(())
}
