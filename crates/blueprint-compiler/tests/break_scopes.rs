use anyhow::{Context, Result};
use blueprint_compiler::compiler::generate_body;
use blueprint_domain::graph::{Graph, Kind, Link, LoopKind, NodeId, Pin, RustAction};

fn node(g: &mut Graph, kind: Kind, value: &str) -> Result<NodeId> {
    let id = g.add(kind, [0., 0.])?;
    g.nodes.get_mut(&id).context("new node")?.value = value.into();
    Ok(id)
}

fn flow(g: &mut Graph, from: NodeId, slot: usize, to: NodeId) -> Result<()> {
    g.connect(Link {
        from: Pin { node: from, slot },
        to: Pin { node: to, slot: 0 },
    })
    .map(|_| ())
}

fn label(g: &mut Graph, id: NodeId, value: &str) -> Result<()> {
    g.nodes.get_mut(&id).context("loop")?.loop_label = value.into();
    Ok(())
}

fn input(g: &mut Graph, id: NodeId, value: &str) -> Result<()> {
    g.nodes
        .get_mut(&id)
        .context("value pin")?
        .set_default(1, Some(value.to_owned()))
}

#[test]
fn nearest_target_is_lexical_across_branch_body_and_loop_then() -> Result<()> {
    let mut g = Graph::empty();
    let outer = node(&mut g, Kind::Loop(LoopKind::While, false), "")?;
    let inner = node(&mut g, Kind::Loop(LoopKind::Infinite, true), "")?;
    let branch = node(&mut g, Kind::RustIf, "true")?;
    let nearest = node(&mut g, Kind::RustAction(RustAction::Break(true)), "break")?;
    let named = node(
        &mut g,
        Kind::RustAction(RustAction::Break(true)),
        "break /* comment */ 'game",
    )?;
    let after_inner = node(&mut g, Kind::RustAction(RustAction::Break(true)), "break")?;
    label(&mut g, outer, "'game")?;
    input(&mut g, outer, "true")?;
    flow(&mut g, NodeId(0), 0, outer)?;
    flow(&mut g, outer, 0, inner)?;
    flow(&mut g, inner, 0, branch)?;
    flow(&mut g, branch, 0, nearest)?;
    flow(&mut g, branch, 1, named)?;
    flow(&mut g, inner, 1, after_inner)?;

    let index = g.break_target_index();
    assert_eq!(
        index[&nearest].resolved.as_ref().map(|target| target.id),
        Some(inner)
    );
    assert_eq!(
        index[&named].resolved.as_ref().map(|target| target.id),
        Some(outer)
    );
    assert_eq!(
        index[&after_inner]
            .resolved
            .as_ref()
            .map(|target| target.id),
        Some(outer)
    );
    assert_eq!(
        index[&named]
            .resolved
            .as_ref()
            .context("outer target")?
            .caption(),
        "While 'game"
    );
    let code = generate_body(&g)?;
    assert!(code.contains("'game: while true"));
    assert!(code.contains("break /* comment */ 'game;"));

    // A loop continuation is outside the loop, even if the cards overlap.
    let missing = node(
        &mut g,
        Kind::RustAction(RustAction::Break(true)),
        "break 'game",
    )?;
    flow(&mut g, outer, 1, missing)?;
    assert!(g.break_target_index()[&missing].resolved.is_none());
    let err = generate_body(&g)
        .err()
        .context("out-of-scope label must fail")?;
    assert!(
        err.to_string()
            .contains("no enclosing loop or block labeled 'game")
    );
    Ok(())
}

#[test]
fn exact_label_shadowing_and_value_checked_against_resolved_scope() -> Result<()> {
    let mut g = Graph::empty();
    let outer = node(&mut g, Kind::Loop(LoopKind::Infinite, false), "")?;
    let inner = node(&mut g, Kind::Loop(LoopKind::While, false), "")?;
    let jump = node(
        &mut g,
        Kind::RustAction(RustAction::Break(true)),
        "break 'exit",
    )?;
    label(&mut g, outer, "'exit")?;
    label(&mut g, inner, "'exit")?;
    input(&mut g, inner, "true")?;
    input(&mut g, jump, "42")?;
    flow(&mut g, NodeId(0), 0, outer)?;
    flow(&mut g, outer, 0, inner)?;
    flow(&mut g, inner, 0, jump)?;
    let targets = g.break_targets(jump).context("break")?;
    assert_eq!(
        targets.resolved.as_ref().map(|target| target.id),
        Some(inner)
    );
    assert!(!targets.targets[1].addressable);
    assert!(
        generate_body(&g)
            .err()
            .context("value for while must fail")?
            .to_string()
            .contains("While 'exit cannot receive a break value")
    );

    label(&mut g, inner, "'inner")?;
    assert_eq!(
        g.break_targets(jump)
            .and_then(|targets| targets.resolved)
            .map(|target| target.id),
        Some(outer)
    );
    assert!(generate_body(&g)?.contains("break 'exit 42;"));
    Ok(())
}

#[test]
fn legacy_labeled_block_and_loop_header_preserve_rust() -> Result<()> {
    let mut g = Graph::empty();
    let outer = node(
        &mut g,
        Kind::RustLoop,
        "'outside: /* header comment */ loop",
    )?;
    let block = node(&mut g, Kind::RustLoop, "'done:")?;
    let jump = node(
        &mut g,
        Kind::RustAction(RustAction::Break(true)),
        "break 'done",
    )?;
    let after = node(
        &mut g,
        Kind::RustAction(RustAction::Break(true)),
        "break 'outside",
    )?;
    let continuation = node(
        &mut g,
        Kind::RustAction(RustAction::Comment),
        "// preserved unreachable comment",
    )?;
    input(&mut g, jump, "7")?;
    flow(&mut g, NodeId(0), 0, outer)?;
    flow(&mut g, outer, 0, block)?;
    flow(&mut g, block, 0, jump)?;
    flow(&mut g, block, 1, after)?;
    flow(&mut g, after, 0, continuation)?;

    let target = g
        .break_targets(jump)
        .and_then(|targets| targets.resolved)
        .context("labeled block")?;
    assert_eq!(target.id, block);
    assert!(target.supports_value());
    assert!(!target.can_label());
    let code = generate_body(&g)?;
    assert!(code.contains("'outside: /* header comment */ loop"));
    assert!(code.contains("break 'done 7;"));
    assert!(code.contains("// preserved unreachable comment"));
    g.nodes.get_mut(&jump).context("break")?.value = "break".into();
    assert!(
        g.break_targets(jump)
            .context("break")?
            .nearest_unlabeled
            .is_none()
    );
    assert!(
        generate_body(&g)
            .err()
            .context("missing explicit block target must fail")?
            .to_string()
            .contains("explicit label is required")
    );
    Ok(())
}

#[test]
fn opaque_rust_and_detached_break_are_not_rewritten() -> Result<()> {
    let mut g = Graph::empty();
    let source = "'done: { break 'done 3; };";
    let statement = node(&mut g, Kind::RustStatement, source)?;
    let detached = node(
        &mut g,
        Kind::RustAction(RustAction::Break(true)),
        "break 'missing",
    )?;
    flow(&mut g, NodeId(0), 0, statement)?;
    assert!(
        g.break_targets(detached)
            .context("detached")?
            .diagnostic
            .is_some()
    );
    let code = generate_body(&g)?;
    assert!(code.contains(source));
    assert!(!code.contains("'missing"));
    Ok(())
}

#[test]
fn legacy_closure_header_does_not_borrow_outer_loop_scope() -> Result<()> {
    let mut g = Graph::empty();
    let outer = node(&mut g, Kind::Loop(LoopKind::Infinite, false), "")?;
    let closure = node(&mut g, Kind::RustLoop, "||")?;
    let jump = node(&mut g, Kind::RustAction(RustAction::Break(true)), "break")?;
    flow(&mut g, NodeId(0), 0, outer)?;
    flow(&mut g, outer, 0, closure)?;
    flow(&mut g, closure, 0, jump)?;
    let targets = g.break_targets(jump).context("break")?;
    assert!(targets.reachable);
    assert!(targets.resolved.is_none());
    assert!(generate_body(&g).is_err());
    Ok(())
}
