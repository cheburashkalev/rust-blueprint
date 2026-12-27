use crate::graph::{Graph, HttpAction, Kind, Link, NodeId, Pin};
use anyhow::{Context, Result, ensure};

pub(super) fn startup(source: &Graph) -> Result<(Graph, Vec<NodeId>)> {
    let servers: Vec<_> = source
        .nodes
        .iter()
        .filter(|(_, node)| node.kind == Kind::HttpServe)
        .collect();
    ensure!(
        servers.len() == 1,
        "Legacy HTTP migration requires exactly one server"
    );
    let (serve, _) = servers[0];
    let start = source
        .nodes
        .iter()
        .find(|(_, node)| node.kind == Kind::Start)
        .context("Missing startup entry")?
        .0;
    let startup_link = source
        .links
        .iter()
        .find(|link| {
            link.from
                == (Pin {
                    node: *start,
                    slot: 0,
                })
        })
        .context("Missing startup execution")?;
    ensure!(
        startup_link.to.node == *serve,
        "Startup actions at node #{} require manual migration",
        startup_link.to.node.0
    );
    let input = |node, slot| {
        source
            .links
            .iter()
            .find(|link| link.to == (Pin { node, slot }))
            .map(|link| link.from.node)
            .with_context(|| format!("Missing input {slot} on legacy node #{}", node.0))
    };
    let listener = input(*serve, 2)?;
    ensure!(
        source.nodes[&listener].kind == Kind::HttpBind,
        "Unsupported listener at node #{}",
        listener.0
    );
    let mut router = input(*serve, 1)?;
    let mut routes = Vec::new();
    while source.nodes[&router].kind == Kind::HttpRegister {
        routes.push(input(router, 1)?);
        router = input(router, 0)?;
    }
    ensure!(
        source.nodes[&router].kind == Kind::HttpRouter,
        "Unsupported router at node #{}",
        router.0
    );
    routes.reverse();
    let mut graph = Graph::empty();
    let create = graph.add(Kind::HttpAction(HttpAction::CreateServer), [0.0, 0.0])?;
    graph.connect(Link {
        from: Pin {
            node: NodeId(0),
            slot: 0,
        },
        to: Pin {
            node: create,
            slot: 0,
        },
    })?;
    let mut previous = create;
    for route in &routes {
        let node = &source.nodes[route];
        let Kind::HttpRoute(method) = node.kind else {
            anyhow::bail!("Invalid handler at node #{}", route.0);
        };
        let next = graph.add(Kind::HttpAction(HttpAction::AddRoute(method)), [0.0, 0.0])?;
        let new = graph.nodes.get_mut(&next).context("Missing route")?;
        new.value.clone_from(&node.value);
        new.http_handler = format!("endpoint_{}::endpoint_{}", route.0, route.0);
        chain(&mut graph, previous, next)?;
        previous = next;
    }
    let end = graph.add(Kind::HttpAction(HttpAction::Serve), [0.0, 0.0])?;
    graph.nodes.get_mut(&end).context("Missing server")?.value =
        format!("127.0.0.1:{}", source.nodes[&listener].value);
    chain(&mut graph, previous, end)?;
    Ok((graph, routes))
}

fn chain(graph: &mut Graph, from: NodeId, to: NodeId) -> Result<()> {
    for slot in [0, 1] {
        graph.connect(Link {
            from: Pin { node: from, slot },
            to: Pin { node: to, slot },
        })?;
    }
    Ok(())
}
