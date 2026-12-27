use super::*;
use crate::graph::{EntryInput, Link, Node};

#[test]
fn entry_and_typed_call_restore_by_key_when_slots_change() -> Result<()> {
    let mut graph = Graph::empty();
    graph.set_entry_inputs(
        ["a", "b"]
            .map(|name| EntryInput {
                name: name.into(),
                rust_type: "i64".into(),
            })
            .to_vec(),
    );
    let sig = syn::parse_str("fn subtract(left: i64, right: i64) -> i64")?;
    let function =
        crate::rust_nodes::RustFunction::from_signature("subtract".into(), &sig).context("call")?;
    let call = graph.place(Node::call(function), [100., 0.])?;
    let offset = graph.nodes[&call].kind.inputs().len();
    for i in 0..2 {
        graph.connect(Link {
            from: Pin {
                node: NodeId(0),
                slot: i + 1,
            },
            to: Pin {
                node: call,
                slot: i + offset,
            },
        })?;
    }
    let mut ports = Ports::default().capture(&graph, false)?;
    assert_eq!(ports.bindings.len(), 4);
    graph
        .nodes
        .get_mut(&NodeId(0))
        .context("start")?
        .entry_inputs
        .swap(0, 1);
    graph
        .nodes
        .get_mut(&call)
        .context("node")?
        .function
        .as_mut()
        .context("function")?
        .parameters
        .swap(0, 1);
    ports.restore(&mut graph)?;
    assert_eq!(graph.links[0].from.slot, 2);
    assert_eq!(graph.links[0].to.slot, offset + 1);
    assert_eq!(graph.links[1].from.slot, 1);
    assert_eq!(graph.links[1].to.slot, offset);
    let mut missing = ports.clone();
    missing.bindings.pop();
    assert!(missing.restore(&mut graph.clone()).is_err());
    graph
        .nodes
        .get_mut(&NodeId(0))
        .context("start")?
        .entry_inputs[0]
        .name = "a".into();
    assert!(ports.restore(&mut graph).is_err());
    Ok(())
}

#[test]
fn rename_retains_key_but_delete_and_recreate_allocates_a_new_one() -> Result<()> {
    let mut graph = Graph::empty();
    let input = |name: &str| {
        vec![EntryInput {
            name: name.into(),
            rust_type: "i64".into(),
        }]
    };
    graph.set_entry_inputs(input("first"));
    let original = Ports::default().capture(&graph, false)?;
    graph.set_entry_inputs(input("renamed"));
    let renamed = original.capture(&graph, true)?;
    assert_eq!(original.parameters[0].key, renamed.parameters[0].key);
    graph.set_entry_inputs(vec![]);
    let deleted = renamed.capture(&graph, true)?;
    graph.set_entry_inputs(input("renamed"));
    let recreated = deleted.capture(&graph, true)?;
    assert_ne!(renamed.parameters[0].key, recreated.parameters[0].key);
    Ok(())
}
