use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};

use crate::graph::{EntryInput, Graph, HttpAction, Kind, Link, NodeId, Pin, Signal};

pub(super) fn handler(source: &Graph, route: NodeId) -> Result<Graph> {
    let mut selected = BTreeSet::from([route]);
    let mut pending = vec![route];
    while let Some(id) = pending.pop() {
        for link in source.links.iter().filter(|link| link.from.node == id) {
            if source.nodes[&id]
                .pin(link.from.slot, true)
                .is_some_and(|(_, signal)| signal == Signal::Flow)
                && selected.insert(link.to.node)
            {
                pending.push(link.to.node);
            }
        }
    }
    let execution = selected.clone();
    ensure!(
        execution
            .iter()
            .any(|id| matches!(source.nodes[id].kind, Kind::HttpResponse(_))),
        "Handler node #{} needs an explicit response before migration",
        route.0
    );
    pending.extend(selected.iter().copied());
    while let Some(id) = pending.pop() {
        for link in source.links.iter().filter(|link| link.to.node == id) {
            if selected.insert(link.from.node) {
                ensure!(
                    !matches!(
                        source.nodes[&link.from.node].kind,
                        Kind::HttpRoute(_) | Kind::Start
                    ),
                    "Ambiguous cross-handler connection from node #{} to node #{}",
                    link.from.node.0,
                    id.0
                );
                pending.push(link.from.node);
            }
        }
    }
    let mut graph = source.clone();
    graph.nodes.retain(|id, _| selected.contains(id));
    graph
        .links
        .retain(|link| selected.contains(&link.from.node) && selected.contains(&link.to.node));
    graph.http_port = None;
    let mut readers = Vec::new();
    let mut defaults = Vec::new();
    for (&id, node) in &mut graph.nodes {
        node.kind = match node.kind {
            Kind::HttpRoute(_) => Kind::Start,
            Kind::HttpResponse(format) => {
                node.http_raw_json = format == crate::graph::ResponseFormat::Json;
                if !graph
                    .links
                    .iter()
                    .any(|link| link.to == (Pin { node: id, slot: 1 }))
                {
                    defaults.push((id, node.value.clone()));
                }
                Kind::HttpAction(HttpAction::Respond(format))
            }
            Kind::HttpJsonObject => Kind::HttpAction(HttpAction::MakeJson),
            Kind::HttpJsonRead => {
                readers.push(id);
                Kind::HttpAction(HttpAction::ReadJson)
            }
            kind => kind,
        };
    }
    graph
        .nodes
        .get_mut(&route)
        .context("Missing handler entry")?
        .entry_inputs = vec![EntryInput {
        name: "_request_body".into(),
        rust_type: "String".into(),
    }];
    for link in &mut graph.links {
        if readers.contains(&link.from.node) {
            link.from.slot += 1;
        }
        if readers.contains(&link.to.node) {
            link.to.slot += 1;
        }
    }
    if !readers.is_empty() {
        for id in &execution {
            let node = &source.nodes[id];
            ensure!(
                (0..node.pin_count(true))
                    .filter(|&slot| node
                        .pin(slot, true)
                        .is_some_and(|(_, signal)| signal == Signal::Flow))
                    .count()
                    <= 1,
                "JSON evaluation across branches is ambiguous at node #{}",
                id.0
            );
        }
        for reader in &readers {
            let mut dependencies = vec![*reader];
            let mut seen = BTreeSet::new();
            while let Some(id) = dependencies.pop() {
                for link in source.links.iter().filter(|link| link.to.node == id) {
                    ensure!(
                        link.from.node == route
                            || (!execution.contains(&link.from.node)
                                && !readers.contains(&link.from.node)),
                        "JSON evaluation order is ambiguous between nodes #{} and #{}",
                        link.from.node.0,
                        reader.0
                    );
                    if link.from.node != route && seen.insert(link.from.node) {
                        dependencies.push(link.from.node);
                    }
                }
            }
        }
        let first = graph
            .links
            .iter()
            .position(|link| {
                link.from
                    == (Pin {
                        node: route,
                        slot: 0,
                    })
            })
            .context("Missing handler execution connection")?;
        let tail = graph.links.remove(first).to;
        let mut previous = route;
        for reader in readers {
            graph.links.push(Link {
                from: Pin {
                    node: previous,
                    slot: 0,
                },
                to: Pin {
                    node: reader,
                    slot: 0,
                },
            });
            previous = reader;
        }
        graph.links.push(Link {
            from: Pin {
                node: previous,
                slot: 0,
            },
            to: tail,
        });
    }
    for (response, value) in defaults {
        let text = graph.add(Kind::Text, [0.0, 0.0])?;
        graph
            .nodes
            .get_mut(&text)
            .context("Missing default body")?
            .value = value;
        graph.connect(Link {
            from: Pin {
                node: text,
                slot: 0,
            },
            to: Pin {
                node: response,
                slot: 1,
            },
        })?;
    }
    // Function source spans and entry navigation use node zero for the signature.
    if route != NodeId(0) {
        let entry = graph
            .nodes
            .remove(&route)
            .context("Missing migrated entry")?;
        if let Some(other) = graph.nodes.insert(NodeId(0), entry) {
            graph.nodes.insert(route, other);
        }
        for link in &mut graph.links {
            for pin in [&mut link.from, &mut link.to] {
                if pin.node == route {
                    pin.node = NodeId(0);
                } else if pin.node == NodeId(0) {
                    pin.node = route;
                }
            }
        }
    }
    Ok(graph)
}
