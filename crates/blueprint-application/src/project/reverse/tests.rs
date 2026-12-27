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

    let named = *graph
        .links
        .iter()
        .find(|l| l.to.node == call && l.to.slot == 4)
        .context("Missing named argument")?;
    graph.set_route(named, vec![[15., 22.]])?;
    graph.edit_arguments(call, ArgumentEdit::Remove(1))?;
    assert_eq!(graph.routes[0].link.to.slot, 3);
    graph.edit_arguments(call, ArgumentEdit::Add)?;
    assert_eq!(graph.route_points(named), &[[15., 22.]]);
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
fn trait_methods_track_defaults_and_generate_matching_impl_signatures() -> Result<()> {
    use quote::ToTokens;

    let source = r#"
trait Transform {
    fn required(&self, value: u32) -> String;
    fn label<T: std::fmt::Display>(&self, value: T) -> String
    where
        Self: Sized,
    {
        value.to_string()
    }
}

struct Counter;
impl Transform for Counter {
    fn required(&self, value: u32) -> String { value.to_string() }
}
"#;
    let functions = Functions::parse(source)?;
    assert_eq!(functions.traits.len(), 1);
    assert_eq!(functions.traits[0].name, "Transform");
    assert_eq!(functions.trait_implementations.len(), 1);
    let implementation = &functions.trait_implementations[0];
    assert_eq!(implementation.owner, "Counter");
    assert_eq!(implementation.trait_path, "Transform");
    assert_eq!(implementation.methods, ["required".to_owned()].into());

    let required = functions
        .items
        .iter()
        .find(|function| function.name == "Transform::required")
        .context("required trait method")?;
    let defaulted = functions
        .items
        .iter()
        .find(|function| function.name == "Transform::label")
        .context("default trait method")?;
    assert!(required.is_trait_declaration());
    assert!(required.body_range().is_none());
    assert!(defaulted.is_trait_declaration());
    assert!(defaulted.body_range().is_some());

    let trait_item = syn::parse_str::<syn::TraitItemFn>(
        source
            .get(defaulted.item_range.clone())
            .context("trait method source")?,
    )?;
    let signature = trait_item.sig.to_token_stream().to_string();
    let attributes = trait_item
        .attrs
        .iter()
        .map(ToTokens::to_token_stream)
        .map(|tokens| tokens.to_string())
        .collect::<Vec<_>>();
    let (updated, inserted) =
        implementation.insert_method(source, &signature, &attributes, "label", "\n")?;
    let updated_functions = Functions::parse(&updated)?;
    let generated = updated_functions
        .items
        .iter()
        .find(|function| {
            function.owner.as_deref() == Some("Counter")
                && function.implementation_trait.as_deref() == Some("Transform")
                && function.name.ends_with("::label")
                && inserted.contains(&function.item_range.start)
        })
        .context("generated trait method")?;
    let generated_item = syn::parse_str::<syn::ImplItemFn>(
        updated
            .get(generated.item_range.clone())
            .context("generated method source")?,
    )?;
    assert_eq!(generated_item.sig.to_token_stream().to_string(), signature);
    assert_eq!(
        generated
            .settings(&updated)?
            .inputs
            .iter()
            .map(|input| input.replace(' ', ""))
            .collect::<Vec<_>>(),
        ["&self", "value:T"]
    );
    assert!(generated.item_range.end <= inserted.end);

    let dir = tempfile::tempdir()?;
    let source_path = dir.path().join("trait_impl.rs");
    std::fs::write(&source_path, &updated)?;
    let compilation = std::process::Command::new("rustc")
        .current_dir(dir.path())
        .args(["--edition=2024", "--crate-type=lib"])
        .arg(&source_path)
        .output()?;
    assert!(
        compilation.status.success(),
        "Generated trait method did not compile:\n{}",
        String::from_utf8_lossy(&compilation.stderr)
    );

    let duplicate = updated_functions
        .trait_implementations
        .first()
        .context("generated impl")?;
    assert!(
        duplicate
            .insert_method(&updated, &signature, &[], "label", "\n")
            .is_err()
    );

    let inline_source =
        "trait Marker { fn mark(&self); }\nstruct Empty;\nimpl Marker for Empty {}\n";
    let inline_functions = Functions::parse(inline_source)?;
    let marker = inline_functions
        .items
        .iter()
        .find(|function| function.is_trait_declaration())
        .context("Marker method")?;
    let marker_item = syn::parse_str::<syn::TraitItemFn>(
        inline_source
            .get(marker.item_range.clone())
            .context("Marker signature")?,
    )?;
    let (inline_updated, inline_range) = inline_functions.trait_implementations[0].insert_method(
        inline_source,
        &marker_item.sig.to_token_stream().to_string(),
        &[],
        "mark",
        "\n",
    )?;
    let inline_reparsed = Functions::parse(&inline_updated)?;
    assert!(inline_reparsed.items.iter().any(|function| {
        function.owner.as_deref() == Some("Empty")
            && function.implementation_trait.as_deref() == Some("Marker")
            && function.item_range.start >= inline_range.start
            && function.item_range.start < inline_range.end
    }));
    let source_path = dir.path().join("inline_impl.rs");
    std::fs::write(&source_path, inline_updated)?;
    let compilation = std::process::Command::new("rustc")
        .current_dir(dir.path())
        .args(["--edition=2024", "--crate-type=lib"])
        .arg(&source_path)
        .output()?;
    assert!(
        compilation.status.success(),
        "Generated inline trait method did not compile:\n{}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    Ok(())
}

#[test]
fn trait_implementation_ranges_keep_each_contract_with_its_own_methods() -> Result<()> {
    let source = r#"
trait Read { fn read(&self) -> u8; }
trait Reset { fn reset(&mut self); }
struct Device;
impl Read for Device { fn read(&self) -> u8 { 1 } }
impl Reset for Device { fn reset(&mut self) {} }
"#;
    let functions = Functions::parse(source)?;
    assert_eq!(functions.trait_implementations.len(), 2);

    for implementation in &functions.trait_implementations {
        let methods: std::collections::BTreeSet<_> = functions
            .items
            .iter()
            .filter(|function| {
                implementation.range.contains(&function.item_range.start)
                    && function.owner.as_deref() == Some("Device")
                    && function.implementation_trait.as_deref()
                        == Some(implementation.trait_path.as_str())
            })
            .map(|function| function.name.rsplit("::").next().unwrap_or(&function.name))
            .collect();
        let trait_name = implementation.trait_path.as_str();
        let expected = match trait_name {
            "Read" => "read",
            "Reset" => "reset",
            other => anyhow::bail!("Unexpected trait implementation `{other}`"),
        };
        assert_eq!(methods, [expected].into());
    }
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

    let data = Link {
        from: argument,
        to: pin(result, 0),
    };
    graph.set_route(data, vec![[50., 24.]])?;
    graph.switch_call_mode(result)?;
    assert_eq!(graph.routes[0].link.to, pin(result, 1));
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
    assert_eq!(graph.route_points(data), &[[50., 24.]]);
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

#[test]
fn vec_mode_round_trip() -> Result<()> {
    let source = "fn main() { let xs = vec![7usize, 2 * 3,]; assert_eq!(xs.len(), 6); }";
    let functions = Functions::parse(source)?;
    let f = &functions.items[0];
    let mut g = f.graph(source)?;
    let find = |g: &Graph| {
        g.nodes
            .iter()
            .find_map(|(&id, n)| (n.name() == "Macro · vec!").then_some(id))
            .context("missing vec!")
    };
    let id = find(&g)?;
    let links = g.links.clone();
    g.set_vec_repeat(id, true)?;
    assert_eq!(g.links, links);
    assert!(g.edit_arguments(id, ArgumentEdit::Add).is_err());
    let out = f.replace_body(source, &g)?;
    assert!(out.contains("7usize;"), "{out}");
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    fs::write(&path, &out)?;
    let exe = dir.path().join("check.exe");
    let result = std::process::Command::new("rustc")
        .arg(path)
        .arg("-o")
        .arg(&exe)
        .output()?;
    assert!(
        result.status.success(),
        "{} {out}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(std::process::Command::new(exe).status()?.success());
    let parsed = Functions::parse(&out)?;
    let f = &parsed.items[0];
    let mut g = f.graph(&out)?;
    let id = find(&g)?;
    assert_eq!(
        g.nodes[&id].syntax.as_ref().and_then(|syntax|syntax.vec_repeat()),
        Some(true)
    );
    g.set_vec_repeat(id, false)?;
    assert!(f.replace_body(&out, &g)?.contains("7usize,"));
    g.edit_arguments(id, ArgumentEdit::Add)?;
    let before = g.clone();
    assert!(g.set_vec_repeat(id, true).is_err());
    assert_eq!(before, g);
    Ok(())
}

#[test]
fn index_mode_codegen_reopen() -> Result<()> {
    use crate::graph::IndexMode;
    let source = "fn get(xs: &mut [u32], i: usize) -> u32 { xs[i] }";
    let functions = Functions::parse(source)?;
    let f = &functions.items[0];
    let mut graph = f.graph(source)?;
    let find = |g: &Graph| {
        g.nodes
            .iter()
            .find_map(|(&id, n)| n.syntax.as_ref()?.index_mode().map(|m| (id, m)))
            .context("missing Index")
    };
    let (id, _) = find(&graph)?;
    let mut code = String::new();
    for (mode, ty, name) in [
        (IndexMode::Value, "u32", "val"),
        (IndexMode::Shared, "&u32", "shared"),
        (IndexMode::Mutable, "&mut u32", "write"),
    ] {
        graph.set_function_output(Some(ty))?;
        graph.set_index_mode(id, mode)?;
        let rendered = f
            .replace_body(source, &graph)?
            .replace("-> u32", &format!("-> {ty}"))
            .replace("fn get", &format!("fn {name}"));
        let parsed = Functions::parse(&rendered)?;
        assert_eq!(
            find(&parsed.items[0].graph(&rendered)?)?.1,
            mode,
            "{rendered}"
        );
        code.push_str(&rendered);
    }
    code.push_str("fn main(){let mut xs=[3u32]; *write(&mut xs,0)=8; assert_eq!(val(&mut xs,0),8); assert_eq!(*shared(&mut xs,0),8);}");
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("main.rs");
    let exe = dir.path().join("test.exe");
    fs::write(&src, &code)?;
    let out = std::process::Command::new("rustc")
        .arg(src)
        .arg("-o")
        .arg(&exe)
        .output()?;
    assert!(
        out.status.success(),
        "{code} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(std::process::Command::new(exe).status()?.success());
    Ok(())
}
