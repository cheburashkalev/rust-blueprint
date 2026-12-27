use super::*;
use crate::graph::{Kind, LoopKind, Node, Pin, RustAction};
use anyhow::ensure;
use quote::ToTokens;
use std::{collections::BTreeSet, fs, process::Command};

fn definition(fragment: Fragment, type_parameters: Vec<TypeParameter>) -> Definition {
    Definition {
        id: "visual-template:test-template".into(),
        version: 1,
        name: "Test Template".into(),
        fragment,
        inputs: Vec::new(),
        outputs: Vec::new(),
        input_ports: Vec::new(),
        output_ports: Vec::new(),
        type_parameters,
        dependencies: Vec::new(),
    }
}

fn connect(
    graph: &mut Graph,
    from: NodeId,
    from_slot: usize,
    to: NodeId,
    to_slot: usize,
) -> Result<()> {
    graph.connect(Link {
        from: Pin {
            node: from,
            slot: from_slot,
        },
        to: Pin {
            node: to,
            slot: to_slot,
        },
    })
}

fn compile(source: &str) -> Result<(bool, String)> {
    let directory = tempfile::tempdir()?;
    let source_path = directory.path().join("main.rs");
    let executable = directory
        .path()
        .join(if cfg!(windows) { "main.exe" } else { "main" });
    fs::write(&source_path, source)?;
    let output = Command::new("rustc")
        .arg("--edition=2024")
        .arg(&source_path)
        .arg("-o")
        .arg(&executable)
        .output()?;
    Ok((
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

fn compile_graph(graph: &Graph, preamble: &str) -> Result<(bool, String)> {
    let body = crate::compiler::generate_body(graph)?;
    compile(&format!("{preamble}\nfn main() {{\n{body}\n}}\n"))
}

fn compile_and_run(source: &str) -> Result<(bool, String)> {
    let directory = tempfile::tempdir()?;
    let source_path = directory.path().join("main.rs");
    let executable = directory
        .path()
        .join(if cfg!(windows) { "main.exe" } else { "main" });
    fs::write(&source_path, source)?;
    let compilation = Command::new("rustc")
        .arg("--edition=2024")
        .arg(&source_path)
        .arg("-o")
        .arg(&executable)
        .output()?;
    if !compilation.status.success() {
        return Ok((
            false,
            String::from_utf8_lossy(&compilation.stderr).into_owned(),
        ));
    }
    let execution = Command::new(executable).output()?;
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&execution.stdout),
        String::from_utf8_lossy(&execution.stderr)
    );
    Ok((execution.status.success(), output))
}

#[test]
fn bp122_generic_parameters_and_arguments_are_parsed_by_name() -> Result<()> {
    let parameters = parse_type_parameters("T: Clone + Send, E: std::fmt::Debug")?;
    assert_eq!(parameters.len(), 2);
    assert_eq!(parameters[0].name, "T");
    assert_eq!(parameters[0].bounds, ["Clone", "Send"]);
    assert_eq!(parameters[1].name, "E");
    assert!(parse_type_parameters("'a, T").is_err());
    assert!(parse_type_parameters("const N: usize").is_err());
    assert!(parse_type_parameters("T, T").is_err());

    let arguments = parse_type_arguments(&parameters, "E = String, T = i64")?;
    assert_eq!(arguments["T"].to_token_stream().to_string(), "i64");
    assert_eq!(arguments["E"].to_token_stream().to_string(), "String");
    assert!(parse_type_arguments(&parameters, "T = i64").is_err());
    assert!(parse_type_arguments(&parameters, "T = i64, E = String, X = bool").is_err());
    assert!(parse_type_arguments(&parameters, "T = i64, T = u64, E = String").is_err());
    Ok(())
}

#[test]
fn bp122_boundary_interface_keeps_named_typed_ports_and_both_flow_exits() -> Result<()> {
    let mut graph = Graph::empty();
    let branch = graph.add(Kind::Branch, [260.0, 100.0])?;
    let add = graph.add(Kind::Add, [260.0, 260.0])?;
    let condition = graph.add(Kind::Boolean, [40.0, 230.0])?;
    let amount = graph.add(Kind::Integer, [40.0, 360.0])?;
    let success = graph.add(Kind::RustStatement, [500.0, 100.0])?;
    let failure = graph.add(Kind::RustStatement, [500.0, 260.0])?;
    connect(&mut graph, NodeId(0), 0, branch, 0)?;
    connect(&mut graph, condition, 0, branch, 1)?;
    connect(&mut graph, amount, 0, add, 0)?;
    connect(&mut graph, branch, 0, success, 0)?;
    connect(&mut graph, branch, 1, failure, 0)?;

    let selected = BTreeSet::from([branch, add]);
    let (inputs, outputs) = boundary_ports(&graph, &selected)?;
    assert_eq!(inputs.len(), 3);
    assert_eq!(outputs.len(), 2);
    assert!(outputs.iter().all(|port| port.kind == PortKind::Execution));
    assert!(inputs.iter().any(|port| {
        port.node == branch
            && port.slot == 0
            && port.name == "Exec"
            && port.kind == PortKind::Execution
    }));
    assert!(inputs.iter().any(|port| {
        port.node == branch
            && port.slot == 1
            && port.name == "Condition"
            && port.type_constraint.as_deref() == Some("bool")
    }));
    assert!(inputs.iter().any(|port| {
        port.node == add
            && port.slot == 0
            && port.name == "A"
            && port.type_constraint.as_deref() == Some("i64")
    }));
    let fragment = Fragment::capture(&graph, selected)?;
    let mut definition = definition(fragment, Vec::new());
    definition.input_ports = inputs;
    definition.output_ports = outputs;
    let expanded = expand_graph(
        &Graph::empty(),
        &definition,
        [400.0, 200.0],
        &BTreeMap::new(),
    )?;
    assert_eq!(expanded.remap.len(), 2);
    for port in &definition.output_ports {
        let inserted = expanded.remap[&port.node];
        assert!(
            expanded.graph.nodes[&inserted]
                .pin(port.slot, true)
                .is_some()
        );
    }
    Ok(())
}

#[test]
fn bp122_type_substitution_rewrites_associated_paths_and_syntax_pins() -> Result<()> {
    let mut node = Node::new(Kind::RustSyntax);
    node.syntax = Some(crate::graph::RustSyntax {
        title: "Generic value".into(),
        inputs: vec!["value".into()],
        input_types: vec!["T".into()],
        fragments: vec!["T::default() + ".into(), "".into()],
        variadic: None,
        rust_type: Some("Option<T>".into()),
    });
    let arguments = parse_type_arguments(&parse_type_parameters("T")?, "T = i64")?;
    update_node(&mut node, NodeId(8), &arguments, &BTreeMap::new())?;
    let syntax = node.syntax.context("syntax")?;
    assert_eq!(syntax.input_types, ["i64"]);
    assert_eq!(
        syn::parse_str::<syn::Type>(syntax.rust_type.as_deref().context("output type")?)?
            .to_token_stream()
            .to_string(),
        "Option < i64 >"
    );
    assert!(syntax.fragments.join("").contains("<i64>::default()"));
    assert!(!syntax.fragments.join("").contains("T::default"));

    let mut statement = Node::new(Kind::RustStatement);
    statement.value = "println!(\"{}\", std::any::type_name::<T>());".into();
    update_node(&mut statement, NodeId(9), &arguments, &BTreeMap::new())?;
    assert!(statement.value.contains("type_name::<i64>()"));
    Ok(())
}

#[test]
fn bp122_trait_bounds_are_enforced_and_type_arguments_substitute_in_the_graph() -> Result<()> {
    let mut template = Graph::empty();
    let mut statement = Node::new(Kind::RustStatement);
    statement.value = "let _value: T = T::default();".into();
    let template_node = template.place(statement, [280.0, 140.0])?;
    let fragment = Fragment::capture(&template, BTreeSet::from([template_node]))?;
    let parameters = parse_type_parameters("T: Default + std::fmt::Display")?;
    let definition = definition(fragment, parameters);
    let good_arguments = parse_type_arguments(&definition.type_parameters, "T = String")?;
    let mut base = Graph::empty();
    let mut preceding = Node::new(Kind::RustStatement);
    preceding.value = "let _before = ();".into();
    let preceding = base.place(preceding, [180.0, 100.0])?;
    connect(&mut base, NodeId(0), 0, preceding, 0)?;
    let mut good = expand_graph(&base, &definition, [300.0, 150.0], &good_arguments)?;
    let check = good
        .constraint_check
        .context("trait bounds should create a compile-time check")?;
    let expanded_node = good.remap[&template_node];
    assert!(good.graph.links.contains(&crate::graph::Link {
        from: Pin {
            node: check,
            slot: 0,
        },
        to: Pin {
            node: preceding,
            slot: 0,
        },
    }));
    connect(&mut good.graph, preceding, 0, expanded_node, 0)?;
    let generated = crate::compiler::generate_body(&good.graph)?;
    assert!(generated.contains("String"), "{generated}");
    assert!(generated.contains("<String>::default()"), "{generated}");
    let (success, stderr) = compile_graph(&good.graph, "")?;
    assert!(success, "{stderr}");

    let bad_arguments = parse_type_arguments(&definition.type_parameters, "T = NoDisplay")?;
    let mut bad = expand_graph(&base, &definition, [300.0, 150.0], &bad_arguments)?;
    bad.constraint_check.context("bound check")?;
    let expanded_node = bad.remap[&template_node];
    connect(&mut bad.graph, preceding, 0, expanded_node, 0)?;
    let (success, stderr) = compile_graph(&bad.graph, "#[derive(Default)] struct NoDisplay;")?;
    ensure!(!success, "an unsatisfied trait bound compiled successfully");
    assert!(stderr.contains("Display"), "{stderr}");
    Ok(())
}

#[test]
fn bp122_two_expansions_hygienically_rename_locals_and_compiler_temporaries() -> Result<()> {
    let mut template = Graph::demo();
    let mut declaration = Node::new(Kind::RustStatement);
    declaration.value = "let item = 42_i64;".into();
    let declaration = template.place(declaration, [780.0, 200.0])?;
    let mut display = Node::new(Kind::RustStatement);
    display.value = concat!(
        "println!(\"println {item}\"); ",
        "assert_eq!(item, 42_i64, \"assert_eq {item}\"); ",
        "assert!(item > 0, \"assert {item}\"); ",
        "use std::fmt::Write as _; let mut output = String::new(); ",
        "write!(&mut output, \"write {item}\").unwrap();"
    )
    .into();
    let display = template.place(display, [980.0, 200.0])?;
    let print = NodeId(4);
    let add = NodeId(3);
    connect(&mut template, print, 0, declaration, 0)?;
    connect(&mut template, declaration, 0, display, 0)?;
    let selection = template
        .nodes
        .keys()
        .copied()
        .filter(|id| *id != NodeId(0))
        .collect();
    let fragment = Fragment::capture(&template, selection)?;
    let definition = definition(fragment, Vec::new());

    let mut graph = Graph::empty();
    let first = expand_graph(&graph, &definition, [300.0, 100.0], &BTreeMap::new())?;
    let first_print = first.remap[&print];
    let first_add = first.remap[&add];
    let first_instance = first.selected.first().copied().context("first instance")?;
    let first_display = first.remap[&display];
    graph = first.graph;
    let second = expand_graph(&graph, &definition, [700.0, 100.0], &BTreeMap::new())?;
    let second_print = second.remap[&print];
    let second_add = second.remap[&add];
    let second_instance = second
        .selected
        .first()
        .copied()
        .context("second instance")?;
    graph = second.graph;
    connect(&mut graph, NodeId(0), 0, first_print, 0)?;
    connect(&mut graph, first_display, 0, second_print, 0)?;

    let body = crate::compiler::generate_body(&graph)?;
    let first_local = format!("__rbm{}_item", first_instance.0);
    let second_local = format!("__rbm{}_item", second_instance.0);
    assert_ne!(first_local, second_local);
    assert!(body.contains(&first_local), "{body}");
    assert!(body.contains(&second_local), "{body}");
    assert_ne!(first_add, second_add);
    assert!(body.contains(&format!("let v{} =", first_add.0)), "{body}");
    assert!(body.contains(&format!("let v{} =", second_add.0)), "{body}");
    assert!(compile(&format!("fn main() {{\n{body}\n}}\n"))?.0);
    Ok(())
}

#[test]
fn bp123_template_use_sites_survive_graph_and_fragment_round_trips() -> Result<()> {
    let mut source = Graph::empty();
    let node = source.add(Kind::RustStatement, [200.0, 100.0])?;
    let fragment = Fragment::capture(&source, BTreeSet::from([node]))?;
    let template = definition(fragment, Vec::new());
    let expanded = expand_graph(&Graph::empty(), &template, [300.0, 100.0], &BTreeMap::new())?;
    let root = expanded
        .selected
        .first()
        .copied()
        .context("template root")?;
    assert_eq!(expanded.graph.visual_template_uses.len(), 1);
    assert_eq!(expanded.graph.visual_template_uses[0].root, root);
    assert_eq!(expanded.graph.visual_template_uses[0].version, 1);
    let instance_node = expanded.remap[&node];
    let origin = definition_origin(&expanded.graph, instance_node).context("template origin")?;
    assert_eq!(origin.name, template.name);
    assert_eq!(origin.definition_node, node);
    let location =
        diagnostic_location(&expanded.graph, instance_node).context("diagnostic location")?;
    assert!(location.contains("Test Template"), "{location}");
    assert!(location.contains("v1"), "{location}");
    assert!(location.contains(&format!("definition node #{}", node.0)));

    let saved: Graph = serde_json::from_str(&serde_json::to_string(&expanded.graph)?)?;
    let copied = Fragment::capture(&saved, expanded.selected.clone())?;
    assert_eq!(copied.visual_template_uses.len(), 1);
    let mut destination = Graph::empty();
    destination.add(Kind::Integer, [20.0, 20.0])?;
    let (selected, _) = copied.insert_mapped(&mut destination, [700.0, 100.0])?;
    let copied_root = selected.first().copied().context("copied root")?;
    assert_ne!(copied_root, root);
    assert_eq!(destination.visual_template_uses[0].root, copied_root);
    assert_eq!(destination.visual_template_uses[0].template_id, template.id);
    let copied_node = *destination.visual_template_uses[0]
        .source_nodes
        .get(&node)
        .context("copied definition mapping")?;
    assert_eq!(
        definition_origin(&destination, copied_node)
            .context("copied template origin")?
            .definition_node,
        node
    );

    let usage = expanded.graph.visual_template_uses[0].clone();
    let mut kept = expanded.graph.clone();
    assert!(update_available(&usage, 2));
    keep_template_revision(&mut kept, &usage, 2)?;
    assert!(!update_available(&kept.visual_template_uses[0], 2));
    assert!(update_available(&kept.visual_template_uses[0], 3));
    kept.validate_saved()?;

    let mut local = expanded.graph.clone();
    make_template_local(&mut local, &usage)?;
    assert!(local.visual_template_uses.is_empty());
    assert!(usage.nodes.iter().all(|id| local.nodes.contains_key(id)));
    Ok(())
}

#[test]
fn bp123_template_revisions_update_instances_and_preserve_named_connections() -> Result<()> {
    let mut source = Graph::empty();
    let left = source.add(Kind::Integer, [20.0, 120.0])?;
    let right = source.add(Kind::Integer, [20.0, 240.0])?;
    let add = source.add(Kind::Add, [260.0, 180.0])?;
    let print = source.add(Kind::Print, [520.0, 180.0])?;
    connect(&mut source, left, 0, add, 0)?;
    connect(&mut source, right, 0, add, 1)?;
    connect(&mut source, add, 0, print, 1)?;
    let (inputs, outputs) = boundary_ports(&source, &BTreeSet::from([add]))?;
    let fragment = Fragment::capture(&source, BTreeSet::from([add]))?;
    let mut old = definition(fragment, Vec::new());
    old.input_ports = inputs;
    old.output_ports = outputs;
    let mut latest = old.clone();
    latest.version = 2;

    let mut graph = Graph::empty();
    let first = graph.add(Kind::Integer, [20.0, 120.0])?;
    let second = graph.add(Kind::Integer, [20.0, 240.0])?;
    let print = graph.add(Kind::Print, [720.0, 180.0])?;
    let old_expansion = expand_graph(&graph, &old, [360.0, 180.0], &BTreeMap::new())?;
    graph = old_expansion.graph;
    let old_add = old_expansion.remap[&add];
    connect(&mut graph, first, 0, old_add, 0)?;
    connect(&mut graph, second, 0, old_add, 1)?;
    connect(&mut graph, old_add, 0, print, 1)?;
    graph = serde_json::from_str(&serde_json::to_string(&graph)?)?;
    let usage = graph.visual_template_uses[0].clone();
    let updated = update_graph_instance(&graph, &usage, &latest, &BTreeMap::new())?;
    let updated_root = updated.selected.first().copied().context("updated root")?;
    let latest_use = updated
        .graph
        .visual_template_uses
        .iter()
        .find(|usage| usage.root == updated_root)
        .context("updated template use")?;
    assert_eq!(latest_use.version, 2);
    let new_add = *updated.remap.get(&add).context("updated Add node")?;
    for (from, to) in [(first, 0), (second, 1)] {
        assert!(updated.graph.links.contains(&Link {
            from: Pin {
                node: from,
                slot: 0
            },
            to: Pin {
                node: new_add,
                slot: to,
            },
        }));
    }
    assert!(updated.graph.links.contains(&Link {
        from: Pin {
            node: new_add,
            slot: 0,
        },
        to: Pin {
            node: print,
            slot: 1,
        },
    }));
    assert_eq!(latest_use.input_ports.len(), 2);
    assert_eq!(latest_use.output_ports.len(), 1);

    let mut incompatible = latest.clone();
    incompatible.output_ports[0].name = "Renamed output".into();
    assert!(update_graph_instance(&graph, &usage, &incompatible, &BTreeMap::new()).is_err());
    assert!(graph.nodes.contains_key(&old_add));
    Ok(())
}

#[test]
fn bp123_template_update_replaces_the_generated_trait_contract() -> Result<()> {
    let mut source = Graph::empty();
    let mut statement = Node::new(Kind::RustStatement);
    statement.value = "let _value: T = T::default();".into();
    let node = source.place(statement, [240.0, 120.0])?;
    let fragment = Fragment::capture(&source, BTreeSet::from([node]))?;
    let mut old = definition(fragment, parse_type_parameters("T: Default")?);
    old.id = "visual-template:contract".into();
    old.name = "Contract".into();
    let mut latest = old.clone();
    latest.version = 2;
    latest.type_parameters = parse_type_parameters("T: Default + Copy")?;
    let arguments = parse_type_arguments(&old.type_parameters, "T = i64")?;
    let expanded = expand_graph(&Graph::empty(), &old, [300.0, 120.0], &arguments)?;
    let usage = expanded.graph.visual_template_uses[0].clone();
    let old_check = usage
        .constraint_check
        .context("old revision must include a type contract")?;
    assert_eq!(
        definition_origin(&expanded.graph, old_check)
            .context("type contract origin")?
            .definition_node,
        node
    );

    let updated = update_graph_instance(&expanded.graph, &usage, &latest, &arguments)?;
    let updated_use = updated
        .graph
        .visual_template_uses
        .iter()
        .find(|usage| usage.version == 2)
        .context("updated revision use site")?;
    let new_check = updated_use
        .constraint_check
        .context("new revision must include a type contract")?;
    assert_eq!(updated.graph.notes.len(), 1);
    assert!(updated.graph.nodes.contains_key(&new_check));
    assert!(!updated.graph.nodes.contains_key(&old_check) || old_check == new_check);
    assert!(compile_graph(&updated.graph, "")?.0);
    Ok(())
}

#[test]
fn bp123_template_library_rejects_cycles_and_excessive_nesting() -> Result<()> {
    let mut graph = Graph::empty();
    let node = graph.add(Kind::RustStatement, [200.0, 100.0])?;
    let base = Fragment::capture(&graph, BTreeSet::from([node]))?;
    let mut first = definition(base.clone(), Vec::new());
    first.id = "template:first".into();
    first.name = "First".into();
    let expanded_first = expand_graph(&Graph::empty(), &first, [300.0, 100.0], &BTreeMap::new())?;
    let second_fragment = Fragment::capture(&expanded_first.graph, expanded_first.selected)?;
    let mut second = definition(second_fragment, Vec::new());
    second.id = "template:second".into();
    second.name = "Second".into();
    second.dependencies = vec![TemplateDependency {
        template_id: first.id.clone(),
        version: first.version,
    }];
    let valid = Library {
        version: LIBRARY_VERSION,
        macros: vec![first.clone(), second.clone()],
    };
    validate_library(&valid)?;
    let mut first_v2 = first.clone();
    first_v2.version = 2;
    let revisions = Library {
        version: LIBRARY_VERSION,
        macros: vec![first.clone(), first_v2],
    };
    assert_eq!(latest_definitions(&revisions)[0].version, 2);

    let mut cyclic_first = first.clone();
    cyclic_first.dependencies = vec![TemplateDependency {
        template_id: second.id.clone(),
        version: second.version,
    }];
    let cycle_node = *cyclic_first
        .fragment
        .nodes
        .keys()
        .next()
        .context("cycle node")?;
    cyclic_first
        .fragment
        .visual_template_uses
        .push(VisualTemplateUse {
            template_id: second.id.clone(),
            template_name: second.name.clone(),
            version: second.version,
            root: cycle_node,
            nodes: BTreeSet::from([cycle_node]),
            source_nodes: BTreeMap::new(),
            constraint_check: None,
            constraint_code: None,
            deferred_latest: None,
            type_arguments: BTreeMap::new(),
            input_ports: Vec::new(),
            output_ports: Vec::new(),
        });
    let cyclic = Library {
        version: LIBRARY_VERSION,
        macros: vec![cyclic_first, second],
    };
    assert!(
        validate_library(&cyclic)
            .err()
            .is_some_and(|error| error.to_string().contains("cycle"))
    );

    let mut chain: Vec<Definition> = Vec::new();
    for index in 0..=MAX_TEMPLATE_EXPANSION_DEPTH {
        let mut item = definition(base.clone(), Vec::new());
        item.id = format!("template:chain-{index}");
        item.version = 1;
        item.name = format!("Chain {index}");
        if index > 0 {
            let previous = &chain[index - 1];
            item.dependencies = vec![TemplateDependency {
                template_id: previous.id.clone(),
                version: previous.version,
            }];
            let root = *item.fragment.nodes.keys().next().context("chain node")?;
            item.fragment.visual_template_uses.push(VisualTemplateUse {
                template_id: previous.id.clone(),
                template_name: previous.name.clone(),
                version: previous.version,
                root,
                nodes: BTreeSet::from([root]),
                source_nodes: BTreeMap::new(),
                constraint_check: None,
                constraint_code: None,
                deferred_latest: None,
                type_arguments: BTreeMap::new(),
                input_ports: Vec::new(),
                output_ports: Vec::new(),
            });
        }
        chain.push(item);
    }
    let too_deep = Library {
        version: LIBRARY_VERSION,
        macros: chain,
    };
    assert!(
        validate_library(&too_deep)
            .err()
            .is_some_and(|error| error.to_string().contains("nesting"))
    );

    let legacy = Library {
        version: LIBRARY_VERSION,
        macros: vec![definition(base, Vec::new())],
    };
    let mut legacy_json = serde_json::to_value(legacy)?;
    let item = legacy_json["macros"][0]
        .as_object_mut()
        .context("legacy template JSON")?;
    item.remove("id");
    item.remove("version");
    item.remove("dependencies");
    let directory = tempfile::tempdir()?;
    let library_path = directory.path().join("visual-macros.json");
    fs::write(&library_path, serde_json::to_vec(&legacy_json)?)?;
    let migrated = decode(&library_path, &fs::read_to_string(&library_path)?)?;
    assert_eq!(migrated.macros[0].id, template_id("Test Template"));
    assert_eq!(migrated.macros[0].version, 1);
    Ok(())
}

#[test]
fn bp124_option_template_checks_before_using_the_value() -> Result<()> {
    let mut source_graph = Graph::empty();
    let mut check = Node::new(Kind::RustStatement);
    check.value = "let Some(value) = input else { return; }; println!(\"{value}\");".into();
    let check = source_graph.place(check, [280.0, 160.0])?;
    let fragment = Fragment::capture(&source_graph, BTreeSet::from([check]))?;
    let mut template = definition(fragment, Vec::new());
    template.id = "visual-template:option-require".into();
    template.name = "Option · Require Value".into();

    let mut graph = Graph::empty();
    let mut prefix = Node::new(Kind::RustStatement);
    prefix.value = "let input = Some(7_i64);".into();
    let prefix = graph.place(prefix, [40.0, 160.0])?;
    connect(&mut graph, NodeId(0), 0, prefix, 0)?;
    let expanded = expand_graph(&graph, &template, [400.0, 160.0], &BTreeMap::new())?;
    let instance = expanded
        .selected
        .first()
        .copied()
        .context("Option instance")?;
    let location = diagnostic_location(&expanded.graph, instance).context("Option diagnostic")?;
    assert!(location.contains("Option · Require Value"), "{location}");
    assert!(location.contains("v1"), "{location}");
    assert!(location.contains(&format!("definition node #{}", check.0)));
    graph = expanded.graph;
    connect(&mut graph, prefix, 0, instance, 0)?;
    let body = crate::compiler::generate_body(&graph)?;
    let (success, output) = compile_and_run(&format!("fn main() {{\n{body}\n}}\n"))?;
    assert!(success, "{output}");
    assert_eq!(output.trim(), "7");
    Ok(())
}

#[test]
fn bp124_collection_template_stops_at_the_first_matching_item() -> Result<()> {
    let mut source = Graph::empty();
    let mut scan = Node::new(Kind::Loop(LoopKind::For, false));
    scan.value = "item".into();
    scan.set_default(1, Some("values".into()))?;
    let scan = source.place(scan, [220.0, 100.0])?;
    let mut match_item = Node::new(Kind::Branch);
    match_item.set_default(1, Some("item >= target".into()))?;
    let match_item = source.place(match_item, [440.0, 180.0])?;
    let mut remember = Node::new(Kind::RustStatement);
    remember.value = "found = Some(item);".into();
    let remember = source.place(remember, [660.0, 120.0])?;
    let stop = source.place(
        Node::new(Kind::RustAction(RustAction::Break(true))),
        [880.0, 120.0],
    )?;
    let after = source.place(Node::new(Kind::RustStatement), [440.0, 360.0])?;
    connect(&mut source, NodeId(0), 0, scan, 0)?;
    connect(&mut source, scan, 0, match_item, 0)?;
    connect(&mut source, match_item, 0, remember, 0)?;
    connect(&mut source, remember, 0, stop, 0)?;
    connect(&mut source, scan, 1, after, 0)?;

    let selected = BTreeSet::from([scan, match_item, remember, stop]);
    let (inputs, outputs) = boundary_ports(&source, &selected)?;
    let mut template = definition(Fragment::capture(&source, selected)?, Vec::new());
    template.id = "visual-template:first-match".into();
    template.name = "Collection · First Match".into();
    template.input_ports = inputs;
    template.output_ports = outputs;

    let mut graph = Graph::empty();
    let mut prefix = Node::new(Kind::RustStatement);
    prefix.value =
        "let values = vec![1_i64, 2, 3]; let target = 2_i64; let mut found = None;".into();
    let prefix = graph.place(prefix, [40.0, 180.0])?;
    let mut assertion = Node::new(Kind::RustStatement);
    assertion.value = "assert_eq!(found, Some(target));".into();
    let assertion = graph.place(assertion, [980.0, 360.0])?;
    connect(&mut graph, NodeId(0), 0, prefix, 0)?;
    let expanded = expand_graph(&graph, &template, [420.0, 140.0], &BTreeMap::new())?;
    let inserted_scan = expanded.remap[&scan];
    graph = expanded.graph;
    connect(&mut graph, prefix, 0, inserted_scan, 0)?;
    connect(&mut graph, inserted_scan, 1, assertion, 0)?;
    let body = crate::compiler::generate_body(&graph)?;
    let (success, output) = compile_and_run(&format!("fn main() {{\n{body}\n}}\n"))?;
    assert!(success, "{output}\n{body}");
    Ok(())
}

#[test]
fn save_macro_uses_injected_storage_and_records_only_successful_transactions() -> Result<()> {
    use crate::{analysis::Analyzer, history::FileEdit, plugins::Plugins, ports::SaveDocument};
    use std::{
        io,
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    #[derive(Default)]
    struct MemoryLibrary {
        contents: Mutex<Option<String>>,
        write_fails: AtomicBool,
    }

    impl DocumentStore for MemoryLibrary {
        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            if path.extension().is_some_and(|ext|ext=="rs"){ return Ok(b"fn main() {}".to_vec()); }
            self.contents
                .lock()
                .map_err(|_| io::Error::other("test lock"))?
                .as_ref()
                .map(|text| text.as_bytes().to_vec())
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }

        fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
            Ok(path.to_owned())
        }
        fn is_file(&self, path: &Path) -> bool {
            self.read(path).is_ok()
        }
        fn recover_document(&self, _: &Path, _: crate::ports::ValidateRecovery) -> Result<()> {
            Ok(())
        }
        fn save_document(&self, _: SaveDocument<'_>) -> Result<()> {
            anyhow::bail!("unexpected source/layout write")
        }

        fn check(&self, edit: &FileEdit, redo: bool) -> Result<()> {
            let contents = self
                .contents
                .lock()
                .map_err(|_| anyhow::anyhow!("test lock"))?;
            let expected = if redo {
                edit.before.as_deref()
            } else {
                Some(edit.after.as_str())
            };
            ensure!(expected == contents.as_deref(), "concurrent edit");
            Ok(())
        }

        fn write(&self, edit: &FileEdit, redo: bool) -> Result<()> {
            self.check(edit, redo)?;
            ensure!(
                !self.write_fails.load(Ordering::Relaxed),
                "injected failure"
            );
            let mut contents = self
                .contents
                .lock()
                .map_err(|_| anyhow::anyhow!("test lock"))?;
            *contents = if redo {
                Some(edit.after.clone())
            } else {
                edit.before.clone()
            };
            Ok(())
        }
    }

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let store = MemoryLibrary::default();
    let document = Document::open_with(&store,&path)?;
    let mut graph = document.select_graph(0)?;
    let node = graph.add(Kind::Integer, [40., 40.])?;
    let fragment = Fragment::capture(&graph, BTreeSet::from([node]))?;
    let mut session = EditorSession::new(graph, Plugins::default(), Analyzer::default());
    session.document = Some(document);

    store.write_fails.store(true, Ordering::Relaxed);
    assert!(
        session
            .save_macro(&store, "Stored", "", fragment.clone())
            .is_err()
    );
    assert_eq!(session.edit_history.undo_len(), 0);
    assert!(read(&store, &library_path(&session)?)?.0.macros.is_empty());

    store.write_fails.store(false, Ordering::Relaxed);
    let first = session.save_macro(&store, "Stored", "", fragment.clone())?;
    let second = session.save_macro(&store, "Stored", "", fragment)?;
    assert_eq!(first.definition.id, second.definition.id);
    assert_eq!(
        (first.definition.version, second.definition.version),
        (1, 2)
    );
    assert_eq!(session.edit_history.undo_len(), 2);
    assert_eq!(read(&store, &library_path(&session)?)?.0.macros.len(), 2);
    assert!(session.edit_history.apply(&store, false)?.is_some());
    assert_eq!(read(&store, &library_path(&session)?)?.0.macros.len(), 1);
    assert!(session.edit_history.apply(&store, true)?.is_some());
    assert_eq!(read(&store, &library_path(&session)?)?.0.macros.len(), 2);
    Ok(())
}
