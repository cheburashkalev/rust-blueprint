use super::{Graph, HttpAction, HttpMethod, Kind, Link, NodeId, Pin, RustAction};
use anyhow::{Context, Result};

#[test]
fn templates_pass_preflight_and_signature_updates_keep_http_terminals() -> Result<()> {
    for (mut graph, output) in [
        (
            Graph::http_main()?,
            "Result<(), Box<dyn std::error::Error>>",
        ),
        (Graph::http_health()?, "axum::response::Response"),
        (Graph::http_echo()?, "axum::response::Response"),
    ] {
        assert!(graph.http_issues(&["health::health".into()]).is_empty());
        graph.set_function_output(Some(output))?;
        assert!(!graph.nodes.values().any(|node| matches!(
            node.kind,
            Kind::RustAction(RustAction::FunctionReturn { .. })
        )));
    }
    Ok(())
}

#[test]
fn http_starter_graphs_show_contextual_editing_hints() -> Result<()> {
    let main = Graph::http_main()?;
    let create = main
        .nodes
        .iter()
        .find(|(_, node)| node.kind == Kind::HttpAction(HttpAction::CreateServer))
        .map(|(&id, _)| id)
        .context("Missing server node")?;
    let route = main
        .nodes
        .iter()
        .find(|(_, node)| matches!(node.kind, Kind::HttpAction(HttpAction::AddRoute(_))))
        .map(|(&id, _)| id)
        .context("Missing starter route")?;
    assert!(main.notes[&create].contains("адрес и порт"));
    assert!(main.notes[&route].contains("метод, путь и обработчик"));

    let health = Graph::http_health()?;
    assert!(
        health
            .notes
            .values()
            .any(|note| note.contains("JSON-полей"))
    );
    Ok(())
}

#[test]
fn duplicate_routes_mark_both_registrations() -> Result<()> {
    let mut graph = Graph::http_main()?;
    let first = graph
        .nodes
        .iter()
        .find(|(_, node)| matches!(node.kind, Kind::HttpAction(HttpAction::AddRoute(_))))
        .map(|(&id, _)| id)
        .context("Missing route")?;
    let duplicate = graph.add(
        Kind::HttpAction(HttpAction::AddRoute(HttpMethod::Get)),
        [0.0, 0.0],
    )?;
    graph
        .nodes
        .get_mut(&duplicate)
        .context("Missing duplicate")?
        .http_handler = "health::health".into();
    // Dormant actions cannot register routes. Insert the duplicate in the
    // actual execution and router chains before checking both diagnostics.
    assert!(graph.http_issues(&["health::health".into()]).is_empty());
    for link in &mut graph.links {
        if link.from.node == first {
            link.from.node = duplicate;
        }
    }
    for slot in [0, 1] {
        graph.connect(Link {
            from: Pin { node: first, slot },
            to: Pin {
                node: duplicate,
                slot,
            },
        })?;
    }
    let issues = graph.http_issues(&["health::health".into()]);
    for id in [first, duplicate] {
        assert!(
            issues
                .iter()
                .any(|(node, message)| *node == id && message.starts_with("Duplicate route"))
        );
    }
    Ok(())
}

#[test]
fn disconnected_json_execution_is_reported_at_its_consumer() -> Result<()> {
    let mut graph = Graph::http_echo()?;
    let response = graph
        .nodes
        .iter()
        .find(|(_, node)| matches!(node.kind, Kind::HttpAction(HttpAction::Respond(_))))
        .map(|(&id, _)| id)
        .context("Missing response")?;
    graph.connect(Link {
        from: Pin {
            node: NodeId(0),
            slot: 0,
        },
        to: Pin {
            node: response,
            slot: 0,
        },
    })?;
    let issues = graph.http_issues(&[]);
    assert!(
        issues
            .iter()
            .any(|(node, message)| *node == response && message.starts_with("Execute Read JSON"))
    );
    Ok(())
}

#[test]
fn json_fields_reject_wrong_types_and_response_rejects_server_values() -> Result<()> {
    let mut graph = Graph::http_echo()?;
    let find = |kind| {
        graph
            .nodes
            .iter()
            .find(|(_, node)| node.kind == kind)
            .map(|(&id, _)| id)
            .context("Missing node")
    };
    let read = find(Kind::HttpAction(HttpAction::ReadJson))?;
    let object = find(Kind::HttpAction(HttpAction::MakeJson))?;
    let response = find(Kind::HttpAction(HttpAction::Respond(
        super::ResponseFormat::Json,
    )))?;
    let server = graph.add(Kind::HttpAction(HttpAction::CreateServer), [0.0, 0.0])?;
    let original = graph.links.clone();
    assert!(
        graph
            .connect(Link {
                from: Pin {
                    node: read,
                    slot: 2
                },
                to: Pin {
                    node: object,
                    slot: 0
                }
            })
            .is_err()
    );
    for format in [super::ResponseFormat::Json, super::ResponseFormat::Text] {
        graph
            .nodes
            .get_mut(&response)
            .context("Missing response")?
            .kind = Kind::HttpAction(HttpAction::Respond(format));
        assert!(
            graph
                .connect(Link {
                    from: Pin {
                        node: server,
                        slot: 1
                    },
                    to: Pin {
                        node: response,
                        slot: 1
                    }
                })
                .is_err()
        );
    }
    assert_eq!(graph.links, original);
    Ok(())
}
