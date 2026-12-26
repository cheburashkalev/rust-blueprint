use super::*;
use crate::rust_nodes::RustFunction;
use anyhow::Context;

fn add(g: &mut Graph, signature: &str) -> Result<NodeId> {
    let sig: syn::Signature = syn::parse_str(signature)?;
    let f = RustFunction::from_signature(sig.ident.to_string(), &sig).context("signature")?;
    g.place(Node::call(f), [0., 0.])
}
fn pin(node: NodeId, slot: usize) -> Pin {
    Pin { node, slot }
}
fn link(from: NodeId, to: NodeId, slot: usize) -> Link {
    Link {
        from: pin(from, 1),
        to: pin(to, slot),
    }
}

#[test]
fn option_payload_survives_arm_reordering() -> Result<()> {
    let mut g = Graph::empty();
    let source = add(&mut g, "fn key() -> ::std::option::Option<KeyEvent>")?;
    let template = crate::graph::NODE_TEMPLATES.as_ref().context("templates")?
        .iter().find(|t| t.label == "Match Option").context("option")?;
    let id = g.place(template.node.clone(), [0., 0.])?;
    g.connect(link(source, id, 1))?;
    let print = g.add(crate::graph::Kind::Print, [0., 0.])?;
    g.connect(Link { from: pin(id, 3), to: pin(print, 1) })?;
    g.edit_arm(id, crate::graph::ArmEdit::Swap(0, 1))?;
    assert_eq!(g.nodes[&id].payload(3), Some(("value", 2)));
    assert_eq!(g.inferred_pins()?.label(pin(id, 3), true), Some("KeyEvent"));
    assert!(g.links.iter().any(|l| l.from == pin(id, 3)));
    Ok(())
}

#[test]
fn result_payload_types_follow_the_scrutinee() -> Result<()> {
    for (signature, value, error) in [
        ("fn read() -> Result<Event>", None, None),
        ("fn read() -> other::result::Result<Event, Fault>", None, None),
        ("fn read() -> std::io::Result<Event>", None, None),
        ("fn read() -> ::std::result::Result<Event, Fault>", Some("Event"), Some("Fault")),
    ] {
        let mut g = Graph::empty();
        let source = add(&mut g, signature)?;
        let template = crate::graph::NODE_TEMPLATES.as_ref().context("templates")?
            .iter().find(|t| t.label == "Match Result").context("result")?;
        let id = g.place(template.node.clone(), [0., 0.])?;
        g.connect(link(source, id, 1))?;
        let inferred = g.inferred_pins()?;
        assert_eq!(inferred.label(pin(id, 3), true), value);
        assert_eq!(inferred.label(pin(id, 4), true), error);
    }
    Ok(())
}

#[test]
fn bp083_shared_parameter_replacement_and_disconnect() -> Result<()> {
    let mut g = Graph::empty();
    let a = add(&mut g, "fn a() -> i64")?;
    let b = add(&mut g, "fn b() -> bool")?;
    let choice = add(&mut g, "fn choose<Item>(a: Item, b: Item) -> Item")?;
    let other = add(&mut g, "fn choose<Item>(a: Item, b: Item) -> Item")?;
    let original = g.nodes[&choice].clone();
    g.connect(link(a, choice, 1))?;
    g.connect(link(b, other, 1))?;
    let types = g.inferred_pins()?;
    assert_eq!(types.label(pin(choice, 2), false), Some("i64"));
    assert_eq!(types.label(pin(choice, 1), true), Some("i64"));
    assert_eq!(types.label(pin(other, 1), true), Some("bool"));
    assert!(g.can_connect(link(b, choice, 2), None).is_err());
    g.connect(link(a, choice, 2))?;
    g.set_route(link(a, choice, 2), vec![[2., 3.]])?;
    let before = g.clone();
    assert!(g.connect(link(b, choice, 2)).is_err());
    assert_eq!(g, before);
    g.links.retain(|l| *l != link(a, choice, 1));
    g.connect(link(b, choice, 2))?;
    assert_eq!(g.inferred_pins()?.label(pin(choice, 1), true), Some("bool"));
    g.links.retain(|l| l.to.node != choice);
    assert_eq!(g.inferred_pins()?.label(pin(choice, 1), true), None);
    assert_eq!(g.nodes[&choice], original);
    Ok(())
}

#[test]
fn bp083_backwards_nested_constraints_survive_reordering() -> Result<()> {
    let mut g = Graph::empty();
    let a = add(&mut g, "fn wrap<T>(x:T)->Option<Vec<T>>")?;
    let b = add(&mut g, "fn id<U>(x:U)->U")?;
    let c = add(&mut g, "fn consume(x:Option<Vec<String>>)")?;
    let d = add(&mut g, "fn wrong()->bool")?;
    assert!(g.plan_wire(link(a, b, 1), None, None)?.unknown);
    g.connect(link(a, b, 1))?;
    g.connect(link(b, c, 1))?;
    for _ in 0..2 {
        let types = g.inferred_pins()?;
        assert_eq!(types.label(pin(a, 1), false), Some("String"));
        assert_eq!(types.label(pin(b, 1), true), Some("Option<Vec<String>>"));
        assert!(g.connect(link(d, a, 1)).is_err());
        g.links.reverse();
    }
    g.validate()?;
    g.links.push(link(d, a, 1));
    assert!(g.validate().is_err());
    Ok(())
}

#[test]
fn bp083_unknown_output_does_not_bypass_conflicts() -> Result<()> {
    let mut g = Graph::empty();
    let src = add(&mut g, "fn unknown() -> _")?;
    let a = add(&mut g, "fn one(x: String)")?;
    let b = add(&mut g, "fn two(x: bool)")?;
    assert!(g.plan_wire(link(src, a, 1), None, None)?.unknown);
    g.connect(link(src, a, 1))?;
    assert!(g.connect(link(src, b, 1)).is_err());
    assert!(
        g.plan_wire(link(src, b, 1), None, Some(link(src, a, 1)))
            .is_ok()
    );
    Ok(())
}

#[test]
fn bp083_repeated_nested_parameter_and_recursive_constraint() -> Result<()> {
    let mut g = Graph::empty();
    let pair = add(&mut g, "fn pair() -> (String, i64)")?;
    let same = add(&mut g, "fn same<T>(x:(T,T))->T")?;
    assert!(g.connect(link(pair, same, 1)).is_err());
    let src = add(&mut g, "fn make<T>()->T")?;
    let fork = add(&mut g, "fn fork<U>(a:U,b:Vec<U>)")?;
    g.connect(link(src, fork, 1))?;
    assert!(g.connect(link(src, fork, 2)).is_err());
    Ok(())
}

#[test]
fn bp083_splice_checks_both_halves_and_existing_constraints() -> Result<()> {
    let mut g = Graph::empty();
    let n = add(&mut g, "fn n()->i64")?;
    let flag = add(&mut g, "fn flag()->bool")?;
    let sink = add(&mut g, "fn sink(n:i64)")?;
    let mid = add(&mut g, "fn choose<T>(a:T,b:T)->T")?;
    let wire = link(n, sink, 1);
    g.connect(wire)?;
    g.connect(link(flag, mid, 2))?;
    let before = g.clone();
    assert!(g.insert_into_wire(wire, mid, (1, 1)).is_err());
    assert_eq!(g, before);
    g.connect(link(n, mid, 2))?;
    g.insert_into_wire(wire, mid, (1, 1))?;
    assert_eq!(
        g.inferred_pins()?.signal(pin(mid, 1), true),
        Some(Signal::Int)
    );
    g.validate()
}

#[test]
fn bp083_exec_and_value_calls_share_no_slot_offsets() -> Result<()> {
    let mut g = Graph::empty();
    let src = add(&mut g, "fn n()->i64")?;
    let id = add(&mut g, "fn id<Number>(n:Number)->Number")?;
    g.switch_call_mode(id)?;
    g.connect(link(src, id, 0))?;
    assert_eq!(g.inferred_pins()?.label(pin(id, 0), true), Some("i64"));
    let sink = add(&mut g, "fn sink(n:bool)")?;
    assert!(
        g.connect(Link {
            from: pin(id, 0),
            to: pin(sink, 1)
        })
        .is_err()
    );
    let data = serde_json::to_string(&g)?;
    let loaded: Graph = serde_json::from_str(&data)?;
    assert_eq!(loaded.inferred_pins()?.label(pin(id, 0), true), Some("i64"));
    Ok(())
}


#[test]
fn an_observed_instantiation_flows_through_more_than_one_generic_call() -> Result<()> {
    let mut graph = Graph::empty();
    let first = add(&mut graph, "fn source() -> Alias")?;
    let pack = add(&mut graph, "fn pack<Element>(value: Element) -> (Vec<Element>, Element)")?;
    let pass = add(&mut graph, "fn pass<T>(value: T) -> T")?;
    graph.connect(link(first, pack, 1))?;
    graph.connect(link(pack, pass, 1))?;
    let before = serde_json::to_vec(&graph)?;
    let data = BTreeMap::from([(pin(first, 1), "bool".into())]);
    let inferred = graph.inferred_pins_with(&data)?;
    assert_eq!(inferred.label(pin(pack, 1), false), Some("bool"));
    assert_eq!(inferred.label(pin(pass, 1), false), Some("(Vec<bool>, bool)"));
    assert_eq!(inferred.label(pin(pass, 1), true), Some("(Vec<bool>, bool)"));
    assert_eq!(serde_json::to_vec(&graph)?, before);
    graph.links.clear();
    let inferred = graph.inferred_pins_with(&BTreeMap::from([(
        pin(pack, 1), "(Vec<i64>, i64)".into(),
    )]))?;
    assert_eq!(inferred.label(pin(pack, 1), false), Some("i64"));
    assert_eq!(inferred.label(pin(pass, 1), true), None);
    Ok(())
}

#[test]
fn one_unrepresentable_semantic_constraint_does_not_erase_other_proven_types() -> Result<()> {
    let mut graph = Graph::empty();
    let make = add(&mut graph, "fn make<T>() -> T")?;
    let use_value = add(&mut graph, "fn consume(value: Alias)")?;
    let separate = add(&mut graph, "fn unrelated() -> DeclaredAlias")?;
    graph.connect(link(make, use_value, 1))?;
    let data = BTreeMap::from([
        (pin(make, 1), "bool".into()),
        (pin(separate, 1), "Vec<i64>".into()),
    ]);
    let inferred = graph.inferred_pins_with(&data)?;
    assert_eq!(inferred.label(pin(separate, 1), true), Some("Vec<i64>"));
    assert_eq!(inferred.label(pin(make, 1), true), Some("bool"));
    graph.validate()?; // no compatibility rule or on-disk signature was changed
    Ok(())
}


#[test]
fn partial_observations_do_not_overwrite_a_resolved_generic_pin() -> Result<()> {
    let mut graph = Graph::empty();
    let make = add(&mut graph, "fn make<T>() -> Vec<T>")?;
    let consume = add(&mut graph, "fn consume(values: Vec<i64>)")?;
    graph.connect(link(make, consume, 1))?;
    let facts = BTreeMap::from([(pin(make, 1), "Vec<_>".into())]);
    assert_eq!(graph.inferred_pins_with(&facts)?.label(pin(make, 1), true), Some("Vec<i64>"));
    graph.links.clear();
    assert_eq!(graph.inferred_pins_with(&facts)?.label(pin(make, 1), true), Some("Vec<_>"));
    Ok(())
}
