use std::fs;

use anyhow::ensure;

use super::*;
use crate::{
    graph::{
        ArgumentEdit, Assignment, Kind, Link, LocalBinding, LoopKind, Operator, RustAction, Signal,
    },
    project::CargoProject,
};

#[test]
fn println_from_palette_compiles_with_added_inputs_and_after_removal() -> Result<()> {
    let mut graph = Graph::empty();
    let println = graph.add(Kind::Println, [0.0, 0.0])?;
    let format = graph.add(Kind::Text, [0.0, 0.0])?;
    let number = graph.add(Kind::Integer, [0.0, 0.0])?;
    let entry = |node| Pin { node, slot: 0 };
    graph.connect(Link {
        from: entry(NodeId(0)),
        to: entry(println),
    })?;
    assert!(compiler::generate(&graph)?.contains("println!();"));
    graph
        .nodes
        .get_mut(&format)
        .context("Missing format")?
        .value = "Value: {}".into();
    graph
        .nodes
        .get_mut(&number)
        .context("Missing number")?
        .value = "42".into();
    for (index, value) in [format, number].into_iter().enumerate() {
        graph.edit_arguments(println, ArgumentEdit::Add)?;
        graph.connect(Link {
            from: entry(value),
            to: Pin {
                node: println,
                slot: index + 1,
            },
        })?;
    }
    assert!(
        graph
            .edit_arguments(println, ArgumentEdit::Remove(0))
            .is_err()
    );
    let output = super::super::run_program(&compiler::generate(&graph)?, &graph.cargo)?;
    assert!(output.lines().any(|line| line == "Value: 42"), "{output}");
    graph.edit_arguments(println, ArgumentEdit::Remove(1))?;
    graph.edit_arguments(println, ArgumentEdit::Remove(0))?;
    assert_eq!(graph.links.len(), 1);
    assert!(compiler::generate(&graph)?.contains("println!();"));
    Ok(())
}

#[test]
fn imported_formatting_arguments_keep_their_order_and_trivia_after_edits() -> Result<()> {
    let source = r#"
        fn main() {
            println!["{} {} {named}", /* first */ 11, /* second */ 22, named = 33, /* tail */];
        }
    "#;
    let functions = Functions::parse(source)?;
    let main = &functions.items[0];
    let mut graph = main.graph(source)?;
    let call = graph
        .nodes
        .iter()
        .find_map(|(&id, node)| (node.name() == "Macro · println!").then_some(id))
        .context("Missing println!")?;
    assert_eq!(
        graph.nodes[&call].pin(1, false),
        Some(("Format", Signal::Value))
    );
    let before = main.replace_body(source, &graph)?;
    assert!(before.contains(
        r#"println!["{} {} {named}", /* first */ 11, /* second */ 22, named = 33, /* tail */];"#
    ));

    graph.edit_arguments(call, ArgumentEdit::Remove(1))?;
    graph.edit_arguments(call, ArgumentEdit::Add)?;
    let number = graph.add(Kind::Integer, [0.0, 0.0])?;
    graph
        .nodes
        .get_mut(&number)
        .context("Missing number")?
        .value = "44".into();
    graph.connect(Link {
        from: Pin {
            node: number,
            slot: 0,
        },
        to: Pin {
            node: call,
            slot: 3,
        },
    })?;

    let stored = serde_json::from_str(&serde_json::to_string(&graph)?)?;
    let updated = main.replace_body(source, &stored)?;
    for retained in ["/* first */", "/* second */", "named = 33", "/* tail */"] {
        assert!(updated.contains(retained), "{updated}");
    }
    let output = super::super::run_program(&updated, &graph.cargo)?;
    assert!(output.lines().any(|line| line == "22 44 33"), "{output}");
    Ok(())
}

#[test]
fn imported_repetitions_and_extern_calls_resize_while_fixed_calls_keep_their_signature()
-> Result<()> {
    let source = r#"
        macro_rules! sum {
            ($($value:expr),+ $(,)?) => { 0 $(+ $value)+ };
        }
        macro_rules! println { ($value:expr) => { $value }; }
        unsafe extern "C" { fn variadic(first: i32, ...) -> i32; }
        fn fixed(value: i32) -> i32 { value }
        fn test() {
            let _ = sum!(1);
            let _ = println!(2);
            let _ = vec![3; 4];
            let _ = fixed(5);
            let _ = unsafe { variadic(6, 7) };
        }
    "#;
    let functions = Functions::parse(source)?;
    let function = functions.items.last().context("Missing test function")?;
    let mut graph = function.graph(source)?;
    let find = |name: &str| {
        graph
            .nodes
            .iter()
            .find_map(|(&id, node)| (node.name() == name).then_some(id))
            .with_context(|| format!("Missing {name}"))
    };
    let repeated = find("Macro · sum!")?;
    let foreign = find("Result · variadic")?;
    for name in ["Macro · println!", "Macro · vec!", "Result · fixed"] {
        assert!(
            graph.nodes[&find(name)?]
                .syntax
                .as_ref()
                .is_some_and(|syntax| syntax.variadic.is_none())
        );
    }
    assert!(
        graph
            .edit_arguments(repeated, ArgumentEdit::Remove(0))
            .is_err()
    );
    graph.edit_arguments(repeated, ArgumentEdit::Add)?;
    let other_input = graph
        .links
        .iter()
        .find(|link| {
            link.to
                == (Pin {
                    node: repeated,
                    slot: 0,
                })
        })
        .context("Missing first input")?
        .from;
    graph.connect(Link {
        from: other_input,
        to: Pin {
            node: repeated,
            slot: 1,
        },
    })?;

    assert_eq!(
        graph.nodes[&foreign].pin(0, false),
        Some(("first", Signal::Value))
    );
    assert!(
        graph
            .edit_arguments(foreign, ArgumentEdit::Remove(0))
            .is_err()
    );
    graph.edit_arguments(foreign, ArgumentEdit::Remove(1))?;
    let updated = function.replace_body(source, &graph)?;
    assert!(updated.contains("sum!(1, 1)"), "{updated}");
    assert!(updated.contains("unsafe { variadic(6"), "{updated}");
    assert!(!updated.contains("variadic(6, 7)"), "{updated}");
    Ok(())
}

#[test]
fn switching_a_nested_call_to_exec_and_back_keeps_its_arguments_and_result() -> Result<()> {
    use crate::graph::Link;

    let source = r#"
        fn old_api() { println!("first"); }
        fn broken(value: i64) -> i64 { println!("nested"); value * 2 }
        fn main() { old_api(); println!("{}", broken(21)); }
    "#;
    let functions = Functions::parse(source)?;
    let main = &functions.items[2];
    let mut graph = main.graph(source)?;
    let find = |name| {
        graph
            .nodes
            .iter()
            .find(|(_, node)| node.name() == name)
            .map(|(&id, _)| id)
            .with_context(|| format!("Missing {name}"))
    };
    let result = find("Result · broken")?;
    let prior = find("Call · old_api")?;
    let consumer = find("Macro · println!")?;
    let pin = |node, slot| Pin { node, slot };
    let original = graph.links.clone();
    let argument = graph
        .links
        .iter()
        .find(|link| link.to == pin(result, 0))
        .context("Missing argument")?
        .from;

    graph.switch_call_mode(result)?;
    assert_eq!(graph.nodes[&result].kind, Kind::RustCallExec);
    assert_eq!(
        graph.nodes[&result].pin(0, false),
        Some(("Exec", Signal::Flow))
    );
    for (from, to) in [
        (pin(prior, 0), pin(result, 0)),
        (argument, pin(result, 1)),
        (pin(result, 0), pin(consumer, 0)),
        (pin(result, 1), pin(consumer, 2)),
    ] {
        assert!(graph.links.contains(&Link { from, to }));
    }
    let updated = main.replace_body(source, &graph)?;
    let output = super::super::run_program(&updated, &graph.cargo)?;
    assert_eq!(
        output.lines().take(3).collect::<Vec<_>>(),
        ["first", "nested", "42"],
        "{output}"
    );

    graph.switch_call_mode(result)?;
    assert_eq!(graph.nodes[&result].kind, Kind::RustFunctionResult);
    assert_eq!(
        main.replace_body(source, &graph)?,
        main.replace_body(source, &main.graph(source)?)?
    );
    assert_eq!(graph.links, original);
    Ok(())
}

#[test]
fn switching_a_tail_call_to_value_preserves_the_function_return() -> Result<()> {
    let source = "fn value() -> i64 { 42 } fn wrap() -> i64 { value() }";
    let functions = Functions::parse(source)?;
    let wrap = &functions.items[1];
    let mut graph = wrap.graph(source)?;
    let call = graph
        .nodes
        .iter()
        .find_map(|(&id, node)| (node.name() == "Call · value").then_some(id))
        .context("Missing call")?;
    let before = wrap.replace_body(source, &graph)?;
    graph.switch_call_mode(call)?;
    assert_eq!(graph.nodes[&call].kind, Kind::RustFunctionResult);
    assert_eq!(wrap.replace_body(source, &graph)?, before);
    Ok(())
}

#[test]
fn imported_calls_and_macros_run_directly_in_the_execution_chain() -> Result<()> {
    let source = r#"
        fn old_api() { println!("before"); }
        fn nested() -> i64 { println!("during"); 42 }
        fn tail() -> i64 { nested() }
        fn main() {
            old_api() /* keep */;
            let mut text = String::new();
            text.push_str("value");
            println!("{}: {}", text, tail());
        }
    "#;
    let functions = Functions::parse(source)?;
    let main = &functions.items[3];
    let graph = main.graph(source)?;
    let chain: Vec<_> = ["Call · old_api", "Method · push_str", "Macro · println!"]
        .into_iter()
        .map(|name| {
            let (&id, node) = graph
                .nodes
                .iter()
                .find(|(_, node)| node.name() == name)
                .with_context(|| format!("Missing {name}"))?;
            assert_eq!(node.kind, Kind::RustInvoke);
            assert_eq!(node.pin(0, false), Some(("Exec", Signal::Flow)));
            assert_eq!(node.pin(0, true), Some(("Then", Signal::Flow)));
            assert!(
                graph
                    .links
                    .iter()
                    .any(|link| link.to == (Pin { node: id, slot: 0 }))
            );
            Ok(id)
        })
        .collect::<Result<_>>()?;
    assert!(graph.links.iter().any(|link| link.from
        == (Pin {
            node: chain[1],
            slot: 0
        })
        && link.to
            == (Pin {
                node: chain[2],
                slot: 0
            })));
    assert!(
        graph
            .nodes
            .values()
            .all(|node| !matches!(node.kind, Kind::RustAction(RustAction::Evaluate(_))))
    );
    let updated = main.replace_body(source, &graph)?;
    assert!(updated.contains("old_api() /* keep */;"));
    let tail = &functions.items[2];
    let updated = tail.replace_body(&updated, &tail.graph(source)?)?;
    let output = super::super::run_program(&updated, &graph.cargo)?;
    assert_eq!(
        output.lines().take(3).collect::<Vec<_>>(),
        ["before", "during", "value: 42"],
        "{output}"
    );
    Ok(())
}

#[test]
fn function_entry_pins_follow_parameters_and_leave_shadowed_bindings_local() -> Result<()> {
    let source = "fn calculate(value: i64, offset: i64, unused: bool) -> i64 {\n\
        let doubled = (|value: i64| value * 2)(3);\n\
        let value = value + offset;\n\
        doubled + value\n}\n\
        fn main() { println!(\"{}\", calculate(4, 5, true)); }";
    let functions = Functions::parse(source)?;
    let function = functions.items.first().context("Missing function")?;
    let mut graph = function.graph(source)?;
    let start = &graph.nodes[&crate::graph::NodeId(0)];
    assert_eq!(
        start
            .entry_inputs
            .iter()
            .map(|pin| pin.name.as_str())
            .collect::<Vec<_>>(),
        ["value", "offset", "unused"]
    );
    assert_eq!(
        start.pin(3, true),
        Some(("unused", crate::graph::Signal::Bool))
    );
    let links = graph
        .links
        .iter()
        .filter(|link| link.from.node == crate::graph::NodeId(0) && link.from.slot > 0);
    assert_eq!(links.map(|link| link.from.slot).collect::<Vec<_>>(), [1, 2]);

    let original = function.settings(source)?;
    let mut edited = original.clone();
    edited.inputs[0] = "argument: i64".into();
    assert_eq!(graph.set_entry_inputs(edited.entry_inputs()?), 0);
    let updated =
        function.replace_settings(function.replace_body(source, &graph)?, (&original, &edited))?;
    assert!(updated.contains("let value = argument + offset"));
    assert!(updated.contains("|value: i64| value * 2"));
    let output = super::super::run_program(&updated, &graph.cargo)?;
    assert!(output.lines().any(|line| line == "15"), "{output}");
    Ok(())
}

#[test]
fn edited_graph_runs_inside_original_cargo_package() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let manifest = directory.path().join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"rust-graph-roundtrip\"\nversion = \"0.1.0\"\nedition = \"2024\"",
    )?;
    fs::create_dir(directory.path().join("src"))?;
    fs::write(
        directory.path().join("src/helper.rs"),
        "pub fn value() -> i32 { 1 }",
    )?;
    let source = "\u{feff}#!/usr/bin/env rustx\n// проверка\nmod helper;\n\
        fn main() {\n    let mut sum = 0;\n    for n in 0..3 { sum += n + 0; }\n\
            let Some(limit) = Some(helper::value()) else { return; };\n\
            if sum < 0 { println!(\"negative\"); } else if sum > limit {\n\
                match sum { n if n == 3 => { println!(\"old {sum}\"); }, _ => println!(\"wrong arm\") };\n\
            } else { println!(\"wrong branch\"); }\n\
            println!(\"done\");\n}\n\
        fn keep() -> &'static str { \"unchanged\" }\n";
    let path = directory.path().join("src/main.rs");
    fs::write(&path, source)?;
    let project = CargoProject::open(&manifest)?;
    let (package, target) = project
        .preferred_target(&manifest)
        .context("Missing target")?;
    let package = &project.packages[package];
    let functions = Functions::parse(source)?;
    let main = functions.items.first().context("Missing main")?;
    let mut graph = main.graph(source)?;
    assert!(
        graph
            .nodes
            .values()
            .all(|node| node.kind != Kind::RustStatement)
    );
    let assignment_value = graph
        .links
        .iter()
        .find(|link| {
            link.to.slot == 1
                && graph.nodes[&link.to.node].kind == Kind::RustAssign(Assignment::Add, true)
        })
        .context("Missing assignment Value connection")?
        .from
        .node;
    let literal = graph
        .links
        .iter()
        .find(|link| link.to.node == assignment_value && link.to.slot == 1)
        .context("Missing right operand")?
        .from
        .node;
    graph.set_operator(assignment_value, Operator::Multiply)?;
    graph
        .nodes
        .get_mut(&literal)
        .context("Missing assignment value")?
        .value = "2".into();
    assert!(
        graph
            .nodes
            .values()
            .any(|node| node.kind == Kind::RustElseIf)
    );
    assert!(graph.nodes.values().all(|node| node.kind != Kind::RustExpr));
    let match_node = graph
        .nodes
        .values_mut()
        .find(|node| node.kind == Kind::RustMatch(true))
        .context("The match statement was not converted to arms")?;
    match_node.match_arms[0].pattern = "n if n == limit + 5".into();
    assert!(
        graph
            .nodes
            .values()
            .any(|node| node.kind == Kind::RustLetElse)
    );
    let print = graph
        .nodes
        .values_mut()
        .find(|node| node.value.contains("old {sum}"))
        .context("Missing print statement")?;
    print.value = "\"edited {sum}\"".into();
    let updated = main.replace_body(source, &graph)?;
    assert!(
        updated.starts_with("\u{feff}#!/usr/bin/env rustx\n// проверка\nmod helper;\nfn main() {")
    );
    assert!(updated.ends_with("fn keep() -> &'static str { \"unchanged\" }\n"));
    fs::write(&path, updated)?;
    let output = package
        .command(&package.targets[target])?
        .arg("--target-dir")
        .arg(directory.path().join("target"))
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)?
            .lines()
            .collect::<Vec<_>>(),
        ["edited 6", "done"]
    );
    Ok(())
}

#[test]
fn imported_loop_conditions_assignments_and_bindings_are_editable_graph_parts() -> Result<()> {
    let source = r#"
        fn main() {
            let mut y: usize = 0;
            let mut cells = [0; 4];
            let initial: usize;
            initial = 1;
            'scan: while y < 2 {
                cells[y] += initial;
                y += 1;
                if y == 4 { break 'scan; }
            }
            let mut total = 0;
            for (index, value) in cells.into_iter().enumerate() {
                total += index * value;
            };
            'finish: loop {
                println!("{y} {total}");
                break 'finish;
            }
        }
    "#;
    let functions = Functions::parse(source)?;
    let main = functions.items.first().context("Missing main")?;
    let mut graph = main.graph(source)?;
    assert!(graph.nodes.values().all(|node| !matches!(
        node.kind,
        Kind::RustLoop | Kind::RustAction(RustAction::Assign(_))
    )));
    let (&while_id, while_node) = graph
        .nodes
        .iter()
        .find(|(_, node)| node.kind == Kind::Loop(LoopKind::While, false))
        .context("Missing While node")?;
    assert_eq!(while_node.loop_label, "'scan");
    assert_eq!(while_node.pin(1, false), Some(("Condition", Signal::Bool)));
    let condition = graph
        .links
        .iter()
        .find(|link| link.to.node == while_id && link.to.slot == 1)
        .context("Missing While condition")?
        .from
        .node;
    assert_eq!(graph.nodes[&condition].kind, Kind::Operator(Operator::Less));
    let limit = graph
        .links
        .iter()
        .find(|link| link.to.node == condition && link.to.slot == 1)
        .context("Missing condition limit")?
        .from
        .node;
    graph
        .nodes
        .get_mut(&limit)
        .context("Missing limit node")?
        .value = "3".into();
    let binding = graph
        .nodes
        .values()
        .find_map(|node| {
            let binding = node.local_binding.as_ref()?;
            matches!(binding, LocalBinding::Named { name, .. } if name == "y").then_some(binding)
        })
        .context("Missing variable binding")?;
    assert_eq!(
        binding,
        &LocalBinding::Named {
            name: "y".into(),
            rust_type: "usize".into(),
            mutable: true,
            by_ref: false,
        }
    );
    let (&assignment_id, assignment) = graph
        .nodes
        .iter_mut()
        .find(|(_, node)| node.kind == Kind::RustAssign(Assignment::Add, true))
        .context("Missing assignment node")?;
    assert_eq!(assignment.pin(2, false), Some(("Target", Signal::Value)));
    assignment.kind = Kind::RustAssign(Assignment::Set, true);
    let target = graph
        .links
        .iter()
        .find(|link| link.to.node == assignment_id && link.to.slot == 2)
        .context("Missing assignment target")?
        .from
        .node;
    assert_eq!(graph.nodes[&target].name(), "Index");
    let updated = main.replace_body(source, &graph)?;
    let output = super::super::run_program(&updated, &graph.cargo)?;
    assert!(output.lines().any(|line| line == "3 3"), "{output}");

    #[cfg(not(feature = "gpui-ui"))]
    {
        use eframe::egui;
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 900.0),
            )),
            ..Default::default()
        };
        let mut canvas = crate::canvas::Canvas::arrange_imported(&mut graph);
        canvas.fit_graph();
        let mut drawn = Ok(());
        let frame = ctx.run(input, |ctx| {
            drawn = egui::CentralPanel::default()
                .show(ctx, |ui| {
                    canvas
                        .show(
                            ui,
                            &mut graph,
                            Default::default(),
                            "main",
                            &Default::default(),
                            &Default::default(),
                        )
                        .1
                })
                .inner;
        });
        drawn?;
        let labels: std::collections::BTreeSet<_> = frame
            .shapes
            .iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape {
                    Some(text.galley.text())
                } else {
                    None
                }
            })
            .collect();
        for label in [
            "While",
            "Condition",
            "Target",
            "+=",
            "y",
            "For",
            "Iterable",
            "Loop",
        ] {
            assert!(labels.contains(label), "Missing canvas label {label:?}");
        }
        for raw in ["let mut y", "while y <", "cells[y] +=", "y +="] {
            assert!(
                !labels.iter().any(|label| label.starts_with(raw)),
                "Raw syntax on canvas: {raw}"
            );
        }
    }
    Ok(())
}
#[test]
fn function_return_tracks_the_signature_and_runs_the_connected_value() -> Result<()> {
    let source = "fn plus(a: i16, b: i64) -> i16 { let _x = 1; } fn main() { println!(\"{}\", plus(12, 90)); }";
    let parsed = Functions::parse(source)?;
    let function = &parsed.items[0];
    let mut graph = function.graph(source)?;
    let (&id, node) = graph
        .nodes
        .iter()
        .find(|(_, node)| node.name() == "Return")
        .context("Missing Return")?;
    assert_eq!(node.pin(1, false), Some(("i16", Signal::Rust)));
    assert_eq!(node.pin_count(true), 0);
    assert!(function.replace_body(source, &graph).is_err());
    let result = Pin { node: id, slot: 1 };
    let arg = |slot| Pin {
        node: NodeId(0),
        slot,
    };
    assert!(
        graph
            .connect(Link {
                from: arg(2),
                to: result
            })
            .is_err()
    );
    graph.connect(Link {
        from: arg(1),
        to: result,
    })?;
    let updated = function.replace_body(source, &graph)?;
    assert_eq!(
        super::super::run_program(&updated, &graph.cargo)?
            .lines()
            .next(),
        Some("12")
    );
    let reloaded = Functions::parse(&updated)?.items[0].graph(&updated)?;
    assert_eq!(
        reloaded
            .nodes
            .values()
            .filter(|n| n.name() == "Return")
            .count(),
        1
    );
    graph.set_function_output(Some("i64"))?;
    assert!(!graph.links.iter().any(|link| link.to == result));
    graph.set_function_output(None)?;
    assert!(!graph.nodes.contains_key(&id));
    graph.set_function_output(Some("i16"))?;
    assert!(
        graph
            .nodes
            .values()
            .any(|n| n.pin(1, false) == Some(("i16", Signal::Rust)))
    );
    Ok(())
}
