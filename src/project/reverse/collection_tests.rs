use super::*;
use crate::graph::{ArgumentEdit, NODE_TEMPLATES, Operator};

fn template(g: &mut Graph, label: &str, values: &[&str]) -> Result<NodeId> {
    let mut node = NODE_TEMPLATES
        .as_ref()
        .context("templates")?
        .iter()
        .find(|t| t.label == label)
        .with_context(|| format!("Missing {label}"))?
        .node
        .clone();
    let start = node.kind.inputs().len();
    for (i, v) in values.iter().enumerate() {
        if !v.is_empty() {
            node.set_default(i + start, Some((*v).into()))?;
        }
    }
    g.place(node, [0., 0.])
}
fn wire(g: &mut Graph, source: NodeId, target: NodeId, slot: usize) -> Result<()> {
    g.connect(Link {
        from: Pin {
            node: source,
            slot: 0,
        },
        to: Pin { node: target, slot },
    })
}
fn show(g: &mut Graph, from: NodeId, slot: usize, expr: &str) -> Result<NodeId> {
    let print = create(g, Kind::Print)?;
    connect(g, from, slot, print)?;
    if !expr.is_empty() {
        g.nodes
            .get_mut(&print)
            .context("print")?
            .set_default(1, Some(expr.into()))?;
    }
    Ok(print)
}
fn main_source(g: &Graph, prefix: &str) -> Result<String> {
    let saved: Graph = serde_json::from_str(&serde_json::to_string(g)?)?;
    assert_eq!(g, &saved);
    Ok(format!(
        "fn main() {{\n{prefix}\n{}}}\n",
        compiler::generate_body(&saved)?
    ))
}

#[test]
fn bp094_iterate_empty_borrow_and_consume() -> Result<()> {
    let mut g = Graph::empty();
    let mut previous = NodeId(0);
    let mut slot = 0;
    for (mode, collection) in [
        ("Iterate by Reference", "empty"),
        ("Iterate by Reference", "entries"),
        ("Iterate by Value", "entries"),
    ] {
        let iter = template(&mut g, mode, &[collection])?;
        let scan = create(&mut g, Kind::Loop(LoopKind::For, false))?;
        connect(&mut g, previous, slot, scan)?;
        wire(&mut g, iter, scan, 1)?;
        let output = show(&mut g, scan, 0, "item")?;
        assert!(
            g.pattern_bindings(Pin {
                node: output,
                slot: 1
            })
            .contains("item")
        );
        previous = scan;
        slot = 1;
    }
    let end = show(&mut g, previous, slot, "99")?;
    assert!(g.pattern_bindings(Pin { node: end, slot: 1 }).is_empty());
    check_two_imports(
        main_source(
            &g,
            r#"let empty: Vec<String> = vec![];
let entries = vec![String::from("A"), String::from("B")];"#,
        )?,
        &["A", "B", "A", "B", "99"],
    )
}

#[test]
fn bp094_mutate_then_lookup_missing_key_index_and_duplicate() -> Result<()> {
    let mut g = Graph::empty();
    let mut prev = NodeId(0);
    for (name, args) in [
        ("Vec · Push", vec!["v", "9_i64"]),
        ("HashMap · Insert", vec!["map", "1_i64", "42_i64"]),
        ("HashSet · Insert", vec!["set", "8_i64"]),
        ("HashSet · Insert", vec!["set", "8_i64"]),
    ] {
        let id = template(&mut g, name, &args)?;
        connect(&mut g, prev, 0, id)?;
        prev = id;
    }
    for (name, container, index) in [
        ("Vec · Get", "v", "0_usize"),
        ("Vec · Get", "v", "1_usize"),
        ("HashMap · Get", "map", "1_i64"),
        ("HashMap · Get", "map", "2_i64"),
    ] {
        let get = template(&mut g, name, &[container, index])?;
        let copy = template(&mut g, "Option · Copied", &[])?;
        wire(&mut g, get, copy, 0)?;
        let fallback = template(
            &mut g,
            "Option · Value or Default",
            &["", r#"{ println!("missing"); -1_i64 }"#],
        )?;
        wire(&mut g, copy, fallback, 0)?;
        assert!(
            g.evaluation_consumers(&[Pin {
                node: fallback,
                slot: 1
            }])
            .is_err()
        );
        prev = show(&mut g, prev, 0, "")?;
        wire(&mut g, fallback, prev, 1)?;
    }
    for (label, args) in [
        ("HashSet · Contains", vec!["set", "8_i64"]),
        ("Length", vec!["set"]),
        ("Is Empty", vec!["set"]),
    ] {
        let value = template(&mut g, label, &args)?;
        prev = show(&mut g, prev, 0, "")?;
        wire(&mut g, value, prev, 1)?;
    }
    check_two_imports(
        main_source(
            &g,
            "let mut v = Vec::new();\nlet mut map = std::collections::HashMap::new();\nlet mut set = std::collections::HashSet::new();",
        )?,
        &[
            "9", "missing", "-1", "42", "missing", "-1", "true", "1", "false",
        ],
    )
}

#[test]
fn result_output_is_scoped_to_its_arm() -> Result<()> {
    let mut g = Graph::empty();
    let id = template(&mut g, "Match Result", &[])?;
    connect(&mut g, NodeId(0), 0, id)?;
    let empty = main_source(&g, "")?;
    assert!(empty.contains("Ok(_)") && empty.contains("Err(_)"));
    for (arm, binding) in [(1, "value"), (2, "error")] {
        let print = show(&mut g, id, arm, "")?;
        let to = Pin { node: print, slot: 1 };
        g.connect(Link { from: Pin { node: id, slot: arm + 2 }, to })?;
        assert!(main_source(&g, "")?.contains(binding));
        let mut invalid = g.clone();
        if invalid.connect(Link { from: Pin { node: id, slot: 5 - arm }, to }).is_ok() {
            assert!(main_source(&invalid, "").is_err());
        }
    }
    Ok(())
}

#[test]
fn bp094_match_both_variants_and_scoped_names() -> Result<()> {
    let mut g = Graph::empty();
    let mut prev = NodeId(0);
    for (name, expr) in [
        ("Match Option", "Some(3_i64)"),
        ("Match Option", "None::<i64>"),
        ("Match Result", "Ok::<i64,i64>(4)"),
        ("Match Result", "Err::<i64,i64>(5)"),
    ] {
        let id = template(&mut g, name, &[])?;
        g.nodes.get_mut(&id).context("match")?.value = expr.into();
        connect(&mut g, prev, 0, id)?;
        let yes = show(&mut g, id, 1, "value")?;
        let other = show(
            &mut g,
            id,
            2,
            if name == "Match Result" { "error" } else { "0" },
        )?;
        let names = |node| g.pattern_bindings(Pin { node, slot: 1 });
        assert!(names(yes).contains("value"));
        assert!(!names(other).contains("value"));
        assert_eq!(names(other).contains("error"), name == "Match Result");
        prev = id;
    }
    check_two_imports(main_source(&g, "")?, &["3", "0", "4", "5"])
}

#[test]
fn bp094_constructors_resize_and_result_lazy_fallback() -> Result<()> {
    let mut g = Graph::empty();
    let mut prev = NodeId(0);
    for (label, a, b) in [
        ("Make Vec", "1", "2"),
        ("Make HashMap", "(1,2)", "(1,3)"),
        ("Make HashSet", "1", "1"),
    ] {
        let id = template(&mut g, label, &[a, b])?;
        for i in [1, 0] {
            g.edit_arguments(id, ArgumentEdit::Remove(i))?;
        }
        for (i, text) in [a, b].into_iter().enumerate() {
            g.edit_arguments(id, ArgumentEdit::Add)?;
            g.nodes
                .get_mut(&id)
                .context("make")?
                .set_default(i, Some(text.into()))?;
        }
        assert_eq!(
            g.nodes[&id].pin(1, false).context("second")?.0,
            if label == "Make HashMap" {
                "Pair 2"
            } else {
                "Item 2"
            }
        );
        let len = template(&mut g, "Length", &[])?;
        wire(&mut g, id, len, 0)?;
        prev = show(&mut g, prev, 0, "")?;
        wire(&mut g, len, prev, 1)?;
    }
    for expr in ["Ok::<i64,i64>(123)", "Err::<i64,i64>(7)"] {
        let id = template(
            &mut g,
            "Result · Value or Default",
            &[expr, r#"{println!("fallback"); 8}"#],
        )?;
        prev = show(&mut g, prev, 0, "")?;
        wire(&mut g, id, prev, 1)?;
    }
    check_two_imports(
        main_source(&g, "")?,
        &["2", "1", "1", "123", "fallback", "8"],
    )
}

#[test]
fn bp094_question_mark_propagates_before_later_steps() -> Result<()> {
    for (ty, success, failure, end, expected) in [
        (
            "Option<i64>",
            "Some(4)",
            "None",
            "Some(7)",
            ["4", "after", "Some(7)", "None"],
        ),
        (
            "Result<i64,i64>",
            "Ok(4)",
            "Err(8)",
            "Ok(7)",
            ["4", "after", "Ok(7)", "Err(8)"],
        ),
    ] {
        let mut g = Graph::empty();
        let question = create(&mut g, Kind::Operator(Operator::Try))?;
        g.nodes
            .get_mut(&question)
            .context("try")?
            .set_default(0, Some("input".into()))?;
        let out = show(&mut g, NodeId(0), 0, "")?;
        wire(&mut g, question, out, 1)?;
        show(&mut g, out, 0, "\"after\"")?;
        let body = compiler::generate_body(&g)?;
        let src = format!(
            "fn read(input:{ty})->{ty} {{\n{body}\n{end}\n}}\nfn main() {{ println!(\"{{:?}}\",read({success})); println!(\"{{:?}}\",read({failure})); }}"
        );
        check_two_imports(src, &expected)?;
    }
    Ok(())
}

#[test]
fn bp094_iterate_map_set_and_borrow_variant_payloads() -> Result<()> {
    let mut g = Graph::empty();
    let mut prev = NodeId(0);
    let mut slot = 0;
    for (collection, pattern, expr) in [
        ("prices", "(key, amount)", "amount"),
        ("names", "name", "name"),
    ] {
        for mode in ["Iterate by Reference", "Iterate by Value"] {
            let iter = template(&mut g, mode, &[collection])?;
            let scan = create(&mut g, Kind::Loop(LoopKind::For, false))?;
            g.nodes.get_mut(&scan).context("loop")?.value = pattern.into();
            wire(&mut g, iter, scan, 1)?;
            connect(&mut g, prev, slot, scan)?;
            let out = show(&mut g, scan, 0, expr)?;
            assert!(
                g.pattern_bindings(Pin { node: out, slot: 1 })
                    .contains(expr)
            );
            prev = scan;
            slot = 1;
        }
    }
    let option = template(&mut g, "Option · As Ref", &["label"])?;
    let cloned = template(&mut g, "Option · Cloned", &[])?;
    wire(&mut g, option, cloned, 0)?;
    let value = template(&mut g, "Option · Value or Default", &["", "panic!()"])?;
    wire(&mut g, cloned, value, 0)?;
    prev = show(&mut g, prev, slot, "")?;
    wire(&mut g, value, prev, 1)?;
    prev = show(&mut g, prev, 0, "label.unwrap()")?;
    let result = template(&mut g, "Result · As Ref", &["outcome"])?;
    let cases = template(&mut g, "Match Result", &[])?;
    wire(&mut g, result, cases, 1)?;
    connect(&mut g, prev, 0, cases)?;
    show(&mut g, cases, 1, "value")?;
    show(&mut g, cases, 2, "error")?;
    show(&mut g, cases, 0, "outcome.unwrap_err()")?;
    check_two_imports(
        main_source(
            &g,
            r#"let prices = std::collections::HashMap::from([("x", 42_i64)]);
let names = std::collections::HashSet::from([String::from("Ada")]);
let label = Some(String::from("report"));
let outcome: Result<String,String> = Err(String::from("invalid"));"#,
        )?,
        &[
            "42", "42", "Ada", "Ada", "report", "report", "invalid", "invalid",
        ],
    )
}

#[test]
fn bp094_map_lookup_on_temporary_matches_reference_sheet() -> Result<()> {
    for (key, expected) in [("7_i64", "42"), ("8_i64", "-1")] {
        let mut g = Graph::empty();
        let src = template(
            &mut g,
            "Make HashMap",
            &["(1_i64,10_i64)", "(7_i64,42_i64)"],
        )?;
        let get = template(&mut g, "HashMap · Get", &["", key])?;
        wire(&mut g, src, get, 0)?;
        let branch = template(&mut g, "Match Option", &[])?;
        wire(&mut g, get, branch, 1)?;
        connect(&mut g, NodeId(0), 0, branch)?;
        show(&mut g, branch, 1, "value")?;
        show(&mut g, branch, 2, "-1")?;
        check_two_imports(main_source(&g, "")?, &[expected])?;
    }
    Ok(())
}
