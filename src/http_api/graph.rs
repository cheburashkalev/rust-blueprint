use crate::graph::{Graph, HttpMethod, Kind, Link, NodeId, Pin, ResponseFormat};
use anyhow::{Context, Result};

pub fn routes(graph: &Graph) -> impl Iterator<Item = (NodeId, HttpMethod, &str)> {
    graph
        .nodes
        .iter()
        .filter_map(|(&id, node)| match node.kind {
            Kind::HttpRoute(method) => Some((id, method, node.value.as_str())),
            _ => None,
        })
}

pub fn migrate_http(graph: &mut Graph) -> Result<()> {
    if routes(graph).next().is_none()
        || graph
            .nodes
            .values()
            .any(|node| node.kind == Kind::HttpServe)
    {
        return Ok(());
    }
    let top = graph
        .nodes
        .values()
        .map(|node| node.position[1])
        .fold(0.0_f32, f32::max)
        + 150.0;
    add_http_startup(graph, top)
}

fn add_http_startup(graph: &mut Graph, top: f32) -> Result<()> {
    let routes: Vec<_> = routes(graph).map(|(id, _, _)| id).collect();
    let router = graph.add(Kind::HttpRouter, [28.0, top + 116.0])?;
    let bind = graph.add(Kind::HttpBind, [690.0, top + 147.0])?;
    let port = graph.http_port.take().unwrap_or(3000);
    graph
        .nodes
        .get_mut(&bind)
        .context("Missing listener node")?
        .value = port.to_string();
    let serve = graph.add(Kind::HttpServe, [690.0, top])?;
    let mut router_pin = Pin {
        node: router,
        slot: 0,
    };
    let mut x = 248.0;
    for route in routes {
        let register = graph.add(Kind::HttpRegister, [x, top + 116.0])?;
        graph.connect(Link {
            from: router_pin,
            to: Pin {
                node: register,
                slot: 0,
            },
        })?;
        graph.connect(Link {
            from: Pin {
                node: route,
                slot: 2,
            },
            to: Pin {
                node: register,
                slot: 1,
            },
        })?;
        router_pin = Pin {
            node: register,
            slot: 0,
        };
        x += 220.0;
    }
    graph.connect(Link {
        from: router_pin,
        to: Pin {
            node: serve,
            slot: 1,
        },
    })?;
    graph.connect(Link {
        from: Pin {
            node: bind,
            slot: 0,
        },
        to: Pin {
            node: serve,
            slot: 2,
        },
    })?;

    let mut entry = graph
        .nodes
        .iter()
        .find(|(_, node)| node.kind == Kind::Start)
        .map(|(&id, _)| id)
        .context("Missing Start node")?;
    while let Some(link) = graph.links.iter().find(|link| {
        link.from
            == (Pin {
                node: entry,
                slot: 0,
            })
    }) {
        entry = link.to.node;
        if graph
            .nodes
            .get(&entry)
            .is_some_and(|node| node.kind == Kind::Branch)
        {
            // Branching legacy startup needs an explicit choice of where to launch the server.
            return Ok(());
        }
    }
    graph.connect(Link {
        from: Pin {
            node: entry,
            slot: 0,
        },
        to: Pin {
            node: serve,
            slot: 0,
        },
    })
}

pub fn api_demo() -> Result<Graph> {
    let mut graph = Graph::empty();
    if let Some(start) = graph.nodes.get_mut(&NodeId(0)) {
        start.position = [28.0, 24.0];
    }
    let health = graph.add(Kind::HttpRoute(HttpMethod::Get), [28.0, 276.0])?;
    graph
        .nodes
        .get_mut(&health)
        .context("Missing health route")?
        .value = super::default_value(Kind::HttpRoute(HttpMethod::Get)).into();
    let health_response = graph.add(Kind::HttpResponse(ResponseFormat::Json), [248.0, 276.0])?;
    let json = graph.add(Kind::Text, [28.0, 540.0])?;
    graph
        .nodes
        .get_mut(&json)
        .context("Missing health body")?
        .value = r#"{"ok":true}"#.into();
    graph.connect(Link {
        from: Pin {
            node: json,
            slot: 0,
        },
        to: Pin {
            node: health_response,
            slot: 1,
        },
    })?;
    let echo = graph.add(Kind::HttpRoute(HttpMethod::Post), [28.0, 417.0])?;
    let echo_response = graph.add(Kind::HttpResponse(ResponseFormat::Text), [248.0, 417.0])?;
    graph
        .nodes
        .get_mut(&echo)
        .context("Missing echo route")?
        .value = "/echo".into();
    for (from, to, slot) in [
        (health, health_response, 0),
        (echo, echo_response, 0),
        (echo, echo_response, 1),
    ] {
        graph.connect(Link {
            from: Pin { node: from, slot },
            to: Pin { node: to, slot },
        })?;
    }
    add_http_startup(&mut graph, 24.0)?;
    Ok(graph)
}

pub fn needs_server(graph: &Graph) -> bool {
    graph.nodes.values().any(|node| {
        matches!(
            node.kind,
            Kind::HttpRoute(_)
                | Kind::HttpResponse(_)
                | Kind::HttpRouter
                | Kind::HttpRegister
                | Kind::HttpBind
                | Kind::HttpServe
        )
    })
}
