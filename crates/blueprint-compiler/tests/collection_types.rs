use anyhow::{Context as _, Result};
use blueprint_domain::graph::*;
use blueprint_domain::graph::{ArgumentEdit, LocalBinding, NODE_TEMPLATES};
use std::collections::BTreeMap;

fn new(graph: &mut Graph, name: &str) -> Result<NodeId> {
    let node = NODE_TEMPLATES
        .as_ref()
        .context("templates")?
        .iter()
        .find(|t| t.label == name)
        .context("collection")?
        .node
        .clone();
    graph.place(node, [0., 0.])
}
fn pin(node: NodeId, slot: usize) -> Pin {
    Pin { node, slot }
}
fn target(graph: &mut Graph, ty: &str) -> Result<NodeId> {
    let id = graph.add(Kind::RustLet, [0., 0.])?;
    graph.nodes.get_mut(&id).context("local")?.local_binding = Some(LocalBinding::Named {
        name: "items".into(),
        rust_type: ty.into(),
        mutable: false,
        by_ref: false,
    });
    Ok(id)
}
fn wire(graph: &mut Graph, from: Pin, to: Pin) -> Result<Link> {
    let l = Link { from, to };
    graph.connect(l)?;
    Ok(l)
}

#[test]
fn adding_an_array_pin_updates_its_length_even_with_an_older_type_hint() -> Result<()> {
    let mut graph = Graph::empty();
    let array = new(&mut graph, "Make Array")?;
    let set = target(&mut graph, "[i64; 2]")?;
    wire(&mut graph, pin(array, 0), pin(set, 1))?;
    graph.edit_arguments(array, ArgumentEdit::Add)?;
    let stale = BTreeMap::from([(pin(array, 0), "[i64; 2]".into())]);
    for types in [graph.inferred_pins()?, graph.inferred_pins_with(&stale)?] {
        assert_eq!(types.label(pin(array, 0), true), Some("[i64; 3]"));
        assert_eq!(types.label(pin(array, 2), false), Some("i64"));
    }
    Ok(())
}

#[test]
fn get_indexes_fixed_arrays_and_vectors_without_losing_its_default() -> Result<()> {
    use std::process::Command;

    let dir = tempfile::tempdir()?;
    for label in ["Make Array", "Make Vec"] {
        let mut graph = Graph::empty();
        let builder = new(&mut graph, label)?;
        graph.edit_arguments(builder, ArgumentEdit::Add)?;
        let number = graph.add(Kind::Integer, [0., 0.])?;
        graph.nodes.get_mut(&number).context("number")?.value = "18".into();
        wire(&mut graph, pin(number, 0), pin(builder, 0))?;
        let node = graph.nodes.get_mut(&builder).context("builder")?;
        node.set_default(1, Some("42".into()))?;
        node.set_default(2, Some("91".into()))?;

        let get = new(&mut graph, "Get Element")?;
        wire(&mut graph, pin(builder, 0), pin(get, 0))?;
        assert_eq!(graph.nodes[&get].default_at(1), Some("0"));
        assert_eq!(graph.nodes[&get].input_type(1), Some("usize"));
        assert_eq!(graph.inferred_pins()?.label(pin(get, 0), true), Some("i64"));
        assert!(
            graph
                .check_link(Link {
                    from: pin(number, 0),
                    to: pin(get, 1)
                })
                .is_err()
        );

        let mut index = Node::new(Kind::RustSyntax);
        index.syntax = Some(blueprint_domain::graph::RustSyntax {
            title: "Index producer".into(),
            fragments: vec!["1_usize".into()],
            rust_type: Some("usize".into()),
            inputs: Vec::new(),
            input_types: Vec::new(),
            variadic: None,
        });
        let index = graph.place(index, [0., 0.])?;
        let show = graph.add(Kind::Print, [0., 0.])?;
        wire(&mut graph, pin(NodeId(0), 0), pin(show, 0))?;
        wire(&mut graph, pin(get, 0), pin(show, 1))?;
        let fallback = blueprint_compiler::generate(&graph)?;
        let connected = wire(&mut graph, pin(index, 0), pin(get, 1))?;
        let wired = blueprint_compiler::generate(&graph)?;
        graph.links.retain(|l| *l != connected);
        assert_eq!(blueprint_compiler::generate(&graph)?, fallback);
        let reloaded: Graph = serde_json::from_str(&serde_json::to_string(&graph)?)?;
        assert_eq!(reloaded.nodes[&get].default_at(1), Some("0"));
        for (i, (code, output)) in [(fallback, "18"), (wired, "42")].into_iter().enumerate() {
            let source = dir.path().join(format!("get{i}.rs"));
            let binary = dir
                .path()
                .join(format!("get{i}{}", std::env::consts::EXE_SUFFIX));
            std::fs::write(&source, code)?;
            let compile = Command::new("rustc")
                .args(["--edition=2024"])
                .arg(source)
                .arg("-o")
                .arg(&binary)
                .output()?;
            assert!(
                compile.status.success(),
                "{}",
                String::from_utf8_lossy(&compile.stderr)
            );
            let run = Command::new(binary).output()?;
            assert!(
                run.status.success(),
                "{}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(String::from_utf8(run.stdout)?.trim(), output);
        }
    }
    Ok(())
}

#[test]
fn collection_inputs_use_concrete_context_and_refresh_after_arity_and_link_changes() -> Result<()> {
    let mut graph = Graph::empty();
    let id = new(&mut graph, "Make Vec")?;
    graph.nodes.get_mut(&id).context("vec")?.input_defaults =
        BTreeMap::from([(0, "209".into()), (1, "210".into())]);
    assert_eq!(
        graph.inferred_pins()?.label(pin(id, 0), false),
        None,
        "unsuffixed literals do not set an editor default"
    );
    let to = target(&mut graph, "::std::vec::Vec<i64>")?;
    let consumer = wire(&mut graph, pin(id, 0), pin(to, 1))?;
    assert_eq!(graph.inferred_pins()?.label(pin(id, 0), false), Some("i64"));
    graph.edit_arguments(id, ArgumentEdit::Add)?;
    let int = graph.add(Kind::Integer, [0., 0.])?;
    let bad = graph.add(Kind::Boolean, [0., 0.])?;
    assert!(
        graph
            .plan_wire(
                Link {
                    from: pin(bad, 0),
                    to: pin(id, 2)
                },
                None,
                None
            )
            .is_err()
    );
    let item = wire(&mut graph, pin(int, 0), pin(id, 2))?;
    let inferred = graph.inferred_pins()?;
    for slot in 0..3 {
        assert_eq!(inferred.label(pin(id, slot), false), Some("i64"));
    }
    graph.edit_arguments(id, ArgumentEdit::Remove(1))?;
    assert!(graph.links.contains(&Link {
        from: item.from,
        to: pin(id, 1)
    }));
    graph.links.clear();
    assert_eq!(graph.inferred_pins()?.label(pin(id, 0), false), None);
    graph.links.push(consumer);
    graph.nodes.get_mut(&to).context("target")?.local_binding = Some(LocalBinding::Named {
        name: "items".into(),
        rust_type: "::std::vec::Vec<&mut u32>".into(),
        mutable: false,
        by_ref: false,
    });
    assert_eq!(
        graph.inferred_pins()?.label(pin(id, 0), false),
        Some("&mut u32")
    );
    Ok(())
}

#[test]
fn collection_shape_and_semantic_types_respect_allocator_alias_and_each_tuple_slot() -> Result<()> {
    let mut graph = Graph::empty();
    let vec = new(&mut graph, "Make Vec")?;
    let custom = target(&mut graph, "my::Vec<i64>")?;
    wire(&mut graph, pin(vec, 0), pin(custom, 1))?;
    assert_eq!(graph.inferred_pins()?.label(pin(vec, 0), false), None);
    let alias = target(&mut graph, "Vec<bool>")?;
    graph.links.clear();
    wire(&mut graph, pin(vec, 0), pin(alias, 1))?;
    assert_eq!(
        graph.inferred_pins()?.label(pin(vec, 0), false),
        None,
        "bare Vec can be an alias"
    );
    let set = new(&mut graph, "Make HashSet")?;
    let map = new(&mut graph, "Make HashMap")?;
    let tuple = new(&mut graph, "Tuple")?;
    let array = new(&mut graph, "Make Array")?;
    let repeat = new(&mut graph, "Repeat array")?;
    let facts = BTreeMap::from([
        (pin(vec, 0), "Vec<&'a mut i16, Global>".into()),
        (pin(set, 0), "HashSet<u32, RandomState>".into()),
        (pin(map, 0), "HashMap<String, &u8, RandomState>".into()),
        (pin(tuple, 0), "(i64, bool)".into()),
        (pin(array, 0), "[&str; 2]".into()),
        (pin(repeat, 0), "[char; 8]".into()),
    ]);
    let inferred = graph.inferred_pins_with(&facts)?;
    for (id, a, b) in [
        (vec, "&'a mut i16", "&'a mut i16"),
        (set, "u32", "u32"),
        (map, "(String, &u8)", "(String, &u8)"),
        (tuple, "i64", "bool"),
        (array, "&str", "&str"),
        (repeat, "char", "usize"),
    ] {
        assert_eq!(inferred.label(pin(id, 0), false), Some(a));
        assert_eq!(inferred.label(pin(id, 1), false), Some(b));
    }
    let impostor = graph
        .nodes
        .get_mut(&vec)
        .context("node")?
        .syntax
        .as_mut()
        .context("syntax")?;
    impostor.fragments[0] = "other::Vec::from([".into();
    assert_eq!(
        graph.inferred_pins_with(&facts)?.label(pin(vec, 0), false),
        None,
        "no title-only inference"
    );
    Ok(())
}
