use super::canvas::node_size;
use crate::graph::{Graph, NodeId};
use std::collections::{BTreeMap, VecDeque};

pub(super) fn arrange(graph: &mut Graph) {
    let mut incoming: BTreeMap<NodeId, usize> = graph.nodes.keys().map(|&id| (id, 0)).collect();
    for link in &graph.links {
        if let Some(count) = incoming.get_mut(&link.to.node) {
            *count += 1;
        }
    }
    let mut ready: VecDeque<_> = incoming
        .iter()
        .filter_map(|(&id, &count)| (count == 0).then_some(id))
        .collect();
    let mut depth = BTreeMap::new();
    while let Some(id) = ready.pop_front() {
        let next_depth = depth.get(&id).copied().unwrap_or(0_u16).saturating_add(1);
        for link in graph.links.iter().filter(|link| link.from.node == id) {
            depth
                .entry(link.to.node)
                .and_modify(|level: &mut u16| *level = (*level).max(next_depth))
                .or_insert(next_depth);
            if let Some(count) = incoming.get_mut(&link.to.node) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    ready.push_back(link.to.node);
                }
            }
        }
    }
    let mut rows = BTreeMap::new();
    for (id, node) in &mut graph.nodes {
        let column = depth.get(id).copied().unwrap_or(0);
        let y = rows.entry(column).or_insert(40.);
        node.position = [40. + f32::from(column) * 300., *y];
        *y += node_size(node)[1] + 40.;
    }
}

pub(super) fn fit(graph: &Graph, available: [f32; 2]) -> ([f32; 2], f32) {
    fit_boxes(
        graph
            .nodes
            .values()
            .map(|n| (n.position, node_size(n)))
            .chain(graph.frames.iter().map(|f| (f.position, f.size))),
        available,
    )
    .unwrap_or(([0., 0.], 1.))
}

pub(super) fn fit_nodes<'a>(
    nodes: impl Iterator<Item = &'a crate::graph::Node>,
    available: [f32; 2],
) -> Option<([f32; 2], f32)> {
    fit_boxes(nodes.map(|n| (n.position, node_size(n))), available)
}

pub(super) fn fit_boxes(
    boxes: impl Iterator<Item = ([f32; 2], [f32; 2])>,
    available: [f32; 2],
) -> Option<([f32; 2], f32)> {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for (position, size) in boxes {
        for axis in 0..2 {
            min[axis] = min[axis].min(position[axis]);
            max[axis] = max[axis].max(position[axis] + size[axis]);
        }
    }
    if !min[0].is_finite() {
        return None;
    }
    let width = (max[0] - min[0]).max(1.);
    let height = (max[1] - min[1]).max(1.);
    let zoom = (((available[0] - 64.).max(1.) / width).min((available[1] - 64.).max(1.) / height))
        .clamp(0.1, 1.);
    Some((
        [
            (available[0] - width * zoom) * 0.5 - min[0] * zoom,
            (available[1] - height * zoom) * 0.5 - min[1] * zoom,
        ],
        zoom,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlapping_cards(graph: &Graph) -> usize {
        let nodes: Vec<_> = graph.nodes.values().collect();
        let mut overlaps = 0;
        for (index, a) in nodes.iter().enumerate() {
            let a_size = node_size(a);
            for b in nodes.iter().skip(index + 1) {
                let b_size = node_size(b);
                if a.position[0] < b.position[0] + b_size[0]
                    && b.position[0] < a.position[0] + a_size[0]
                    && a.position[1] < b.position[1] + b_size[1]
                    && b.position[1] < a.position[1] + a_size[1]
                {
                    overlaps += 1;
                }
            }
        }
        overlaps
    }

    #[test]
    fn framing_only_selected_nodes_ignores_distant_cards() -> anyhow::Result<()> {
        use anyhow::Context as _;
        let mut graph = Graph::demo();
        graph
            .nodes
            .get_mut(&NodeId(0))
            .context("demo entry")?
            .position = [-5000., -5000.];
        let size = [1024., 768.];
        let node = &graph.nodes[&NodeId(1)];
        let (pan, zoom) = fit_nodes(std::iter::once(node), size).context("one selected node")?;
        assert!(zoom > fit(&graph, size).1);
        for axis in 0..2 {
            let center = node.position[axis] + node_size(node)[axis] * 0.5;
            assert_eq!(center * zoom + pan[axis], size[axis] * 0.5);
        }
        assert!(fit_nodes(std::iter::empty(), size).is_none());
        Ok(())
    }

    #[test]
    fn fit_includes_nodes_above_and_left_of_origin() {
        let mut graph = Graph::demo();
        for node in graph.nodes.values_mut() {
            node.position[0] -= 700.;
            node.position[1] -= 500.;
        }
        let available = [800., 600.];
        let (pan, zoom) = fit(&graph, available);
        for node in graph.nodes.values() {
            for axis in 0..2 {
                let first = node.position[axis] * zoom + pan[axis];
                let last = first + node_size(node)[axis] * zoom;
                assert!(
                    first >= 0. && last <= available[axis],
                    "node extends outside fitted viewport"
                );
            }
        }
    }

    #[test]
    fn arrange_separates_cards_and_places_dependencies_before_consumers() {
        let mut graph = Graph::demo();
        arrange(&mut graph);
        let nodes: Vec<_> = graph.nodes.values().collect();
        for (index, a) in nodes.iter().enumerate() {
            for b in nodes.iter().skip(index + 1) {
                let separate = (0..2).any(|axis| {
                    a.position[axis] + node_size(a)[axis] <= b.position[axis]
                        || b.position[axis] + node_size(b)[axis] <= a.position[axis]
                });
                assert!(separate, "arranged cards overlap");
            }
        }
        for link in &graph.links {
            assert!(
                graph.nodes[&link.from.node].position[0] < graph.nodes[&link.to.node].position[0]
            );
        }
    }

    #[test]
    fn arrange_bp00_reference_project_graphs_without_card_overlaps() -> anyhow::Result<()> {
        use crate::project::reverse::Functions;
        use std::{fs, path::Path};

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let files = [
            "tests/fixtures/bp00/discount/src/main.rs",
            "tests/fixtures/bp00/handlers/src/main.rs",
            "tests/fixtures/bp00/http-health/src/main.rs",
            "tests/fixtures/bp00/http-health/src/health.rs",
            "tests/fixtures/bp00/http-health/src/echo.rs",
        ];
        let mut checked = 0;
        for relative in files {
            let path = root.join(relative);
            let source = fs::read_to_string(&path)?;
            let functions = Functions::parse(&source)?;
            for function in functions
                .items
                .iter()
                .filter(|function| function.has_body())
            {
                let mut graph = function.graph(&source)?;
                if graph.nodes.len() < 2 {
                    continue;
                }
                let before = overlapping_cards(&graph);
                arrange(&mut graph);
                let after = overlapping_cards(&graph);
                assert_eq!(
                    after,
                    0,
                    "Arrange left overlapping cards in {}::{} from {relative}",
                    function.module_path().join("::"),
                    function.name
                );
                for link in &graph.links {
                    assert!(
                        graph.nodes[&link.from.node].position[0]
                            < graph.nodes[&link.to.node].position[0],
                        "Arrange reversed a dependency in {} from {relative}",
                        function.name
                    );
                }
                println!(
                    "BP00 Arrange file={relative} function={} nodes={} card-overlaps={before}->{after}",
                    function.name,
                    graph.nodes.len()
                );
                checked += 1;
            }
        }
        assert!(checked >= 5, "expected several reference-project functions");
        Ok(())
    }
}
