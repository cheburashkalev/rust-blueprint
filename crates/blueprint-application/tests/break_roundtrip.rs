//! Native-independent regression checks for saved/imported Break graphs.
use anyhow::{Context, Result};
use blueprint_application::project::reverse::Functions;
use blueprint_compiler::compiler;
use blueprint_domain::graph::{Graph, Kind, LoopKind, NodeId, RustAction};
use syn::visit::{self, Visit};

fn import(source: &str) -> Result<Graph> {
    let functions = Functions::parse(source)?;
    functions.items.first().context("expected test function")?.graph(source)
}

fn emit(graph: &Graph) -> Result<String> {
    let body = compiler::generate_body(graph)?;
    syn::parse_file(&format!("fn probe(flag: bool) {{\n{body}\n}}"))?;
    Ok(body)
}

#[derive(Default)]
struct RustBreaks {
    entries: Vec<(Option<String>, bool)>,
}

impl<'ast> Visit<'ast> for RustBreaks {
    fn visit_expr_break(&mut self, jump: &'ast syn::ExprBreak) {
        self.entries.push((jump.label.as_ref().map(ToString::to_string), jump.expr.is_some()));
        visit::visit_expr_break(self, jump);
    }
}

fn rust_breaks(body: &str) -> Result<Vec<(Option<String>, bool)>> {
    let file = syn::parse_file(&format!("fn probe(flag: bool) {{\n{body}\n}}"))?;
    let mut result = RustBreaks::default();
    result.visit_file(&file);
    Ok(result.entries)
}

#[test]
fn imported_nested_loops_preserve_labeled_and_unlabeled_rust() -> Result<()> {
    let source = r#"
        fn probe(flag: bool) {
            'game: while flag {
                'scan: for _index in 0..4 {
                    if flag { break 'game; }
                    break;
                }
                break;
            }
        }
    "#;
    let initial = import(source)?;
    assert_eq!(initial.nodes.values().filter(|n| matches!(n.kind, Kind::Loop(LoopKind::While, _) | Kind::Loop(LoopKind::For, _))).count(), 2);
    let metadata = initial.break_target_index();
    assert_eq!(metadata.len(), 3);
    let mut targets = [0, 0];
    for (&id, entry) in &metadata {
        assert!(entry.diagnostic.is_none(), "node {id:?}: {:?}", entry.diagnostic);
        let target = entry.resolved.as_ref().context("nested Break needs a target")?;
        match initial.nodes[&target.id].kind {
            Kind::Loop(LoopKind::While, _) => targets[0] += 1,
            Kind::Loop(LoopKind::For, _) => targets[1] += 1,
            other => anyhow::bail!("unexpected target {other:?}"),
        }
        if initial.nodes[&id].value.contains("'game") {
            assert_eq!(target.label.as_deref(), Some("'game"));
            assert_ne!(entry.nearest_unlabeled, Some(target.id));
        }
        assert!(!target.supports_value());
    }
    assert_eq!(targets, [2, 1]);

    let body = emit(&initial)?;
    let want = vec![(Some("'game".to_owned()), false), (None, false), (None, false)];
    assert_eq!(rust_breaks(&body)?, want);
    let again = import(&format!("fn probe(flag: bool) {{\n{body}\n}}"))?;
    assert_eq!(rust_breaks(&emit(&again)?)?, want);
    Ok(())
}

#[test]
fn legacy_serialized_break_continuation_remains_readable_and_emittable() -> Result<()> {
    let source = r#"
        fn probe(flag: bool) {
            while flag {
                break;
                // preserve this post-break comment
                let _typechecked: i64 = 9;
            }
        }
    "#;
    let original = import(source)?;
    let break_id = original.nodes.iter().find_map(|(&id, n)|
        matches!(n.kind, Kind::RustAction(RustAction::Break(_))).then_some(id)
    ).context("expected Break")?;
    assert_ne!(break_id, NodeId(0));
    // The old graph format could record the syntactically unreachable
    // statements through output slot zero. Keep their IDs and bytes.
    assert!(original.links.iter().any(|wire| wire.from.node == break_id && wire.from.slot == 0));
    let bytes = serde_json::to_vec(&original)?;
    assert!(!std::str::from_utf8(&bytes)?.contains("break_terminal"));
    let decoded: Graph = serde_json::from_slice(&bytes)?;
    decoded.validate_saved()?;
    assert_eq!(decoded, original);
    let body = emit(&decoded)?;
    assert!(body.contains("// preserve this post-break comment"), "{body}");
    assert!(body.contains("_typechecked"), "{body}");
    assert_eq!(rust_breaks(&body)?, vec![(None, false)]);
    Ok(())
}

#[test]
fn loop_break_values_and_opaque_labeled_block_values_survive_roundtrip() -> Result<()> {
    let source = r#"
        fn probe(flag: bool) {
            loop { break 42_i32; };
            let _score: i32 = 'fallback: {
                if flag { break 'fallback 64; }
                32
            };
        }
    "#;
    let graph = import(source)?;
    // The labeled block remains an opaque expression, not a second visual
    // Break erroneously resolved against the graph's preceding loop.
    assert_eq!(graph.nodes.values().filter(|n|
        matches!(n.kind, Kind::RustAction(RustAction::Break(_)))
    ).count(), 1);
    let body = emit(&graph)?;
    let expected = vec![(None, true), (Some("'fallback".to_owned()), true)];
    assert_eq!(rust_breaks(&body)?, expected);
    let restored = import(&format!("fn probe(flag: bool) {{\n{body}\n}}"))?;
    assert_eq!(rust_breaks(&emit(&restored)?)?, expected);
    Ok(())
}

#[test]
fn imported_comment_bearing_headers_and_labels_are_not_rewritten() -> Result<()> {
    let source = r#"
        fn probe(flag: bool) {
            'outer: while /* preserve header */ flag {
                break /* preserve jump */ 'outer;
            }
        }
    "#;
    let graph = import(source)?;
    assert!(graph.nodes.values().any(|n| n.kind == Kind::RustLoop));
    let body = emit(&graph)?;
    assert!(body.contains("/* preserve header */"), "{body}");
    assert!(body.contains("/* preserve jump */"), "{body}");
    assert_eq!(rust_breaks(&body)?, vec![(Some("'outer".to_owned()), false)]);
    Ok(())
}

#[test]
fn imported_value_scope_and_unterminated_match_arm_do_not_capture_outer_loop() -> Result<()> {
    let source = r#"
        fn probe(flag: bool) {
            'outer: loop {
                let _score = 'block: {
                    if flag { break 'outer; }
                    break 'block 7;
                };
                match flag { true => break, false => () }
            }
        }
    "#;
    let graph = import(source)?;
    let body = emit(&graph)?;
    assert_eq!(
        rust_breaks(&body)?,
        vec![(Some("'outer".to_owned()), false), (Some("'block".to_owned()), true), (None, false)]
    );
    Ok(())
}
