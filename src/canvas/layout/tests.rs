use super::*;
use crate::{canvas::wire_points, graph::Pin, project::reverse::Functions};

fn crossing_pairs(graph: &Graph) -> usize {
    let pin =
        |p: Pin, output| Card::new(Pos2::ZERO, &graph.nodes[&p.node], 1.0).pin(p.slot, output);
    let paths: Vec<Vec<_>> = graph
        .links
        .iter()
        .map(|edge| {
            let [a, b, c, d] = wire_points(pin(edge.from, true), pin(edge.to, false));
            (0_u16..=32)
                .map(|i| {
                    let t = f32::from(i) / 32.0;
                    let p = a.lerp(b, t).lerp(b.lerp(c, t), t);
                    let q = b.lerp(c, t).lerp(c.lerp(d, t), t);
                    p.lerp(q, t)
                })
                .collect()
        })
        .collect();
    let crosses = |a: &[Pos2], b: &[Pos2]| {
        let side =
            |p: Pos2, q: Pos2, r: Pos2| (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
        side(a[0], a[1], b[0]) * side(a[0], a[1], b[1]) < 0.0
            && side(b[0], b[1], a[0]) * side(b[0], b[1], a[1]) < 0.0
    };
    paths
        .iter()
        .enumerate()
        .map(|(i, a)| {
            paths
                .iter()
                .take(i)
                .enumerate()
                .filter(|(j, b)| {
                    graph.links[*j].from != graph.links[i].from
                        && a.windows(2).any(|s| b.windows(2).any(|t| crosses(s, t)))
                })
                .count()
        })
        .sum()
}

#[test]
fn nested_branches_and_shared_values_have_separate_cards_and_ordered_flow() -> anyhow::Result<()> {
    for (label, limit, source) in [
        (
            "if",
            7,
            "fn demo(x:i64){ if x>1 { if x>3 { a(x); } else { b(x); } } else { c(x); } d(x); }",
        ),
        (
            "match",
            12,
            "fn demo(x:i64){ match x { 0=>a(x), 1=>{if x>0 {b(x);} else {c(x);}}, _=>d(x) } e(x); }",
        ),
    ] {
        let (mut graph, _) = Functions::parse(source)?.items[0].graph_with_spans(source)?;
        let before = crossing_pairs(&graph);
        arrange(&mut graph);
        let after = crossing_pairs(&graph);
        println!(
            "{label}: {} nodes, {before} -> {after} crossing pairs",
            graph.nodes.len()
        );
        assert!(
            after <= limit && after <= before,
            "{label}: {after} crossing pairs after Arrange"
        );
        let cards: Vec<_> = graph
            .nodes
            .values()
            .map(|node| Card::new(Pos2::ZERO, node, 1.0).rect)
            .collect();
        for (i, rect) in cards.iter().enumerate() {
            assert!(cards[..i].iter().all(|other| !rect.intersects(*other)));
        }
        for edge in &graph.links {
            assert!(
                graph.nodes[&edge.from.node].position[0] < graph.nodes[&edge.to.node].position[0]
            );
        }
        let arranged = graph.clone();
        arrange(&mut graph);
        assert_eq!(graph, arranged);
    }
    Ok(())
}
