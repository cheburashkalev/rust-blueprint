use anyhow::{Context, Result};
use blueprint_domain::graph::*;
use blueprint_domain::graph::{Graph, JsonFieldEdit, Kind, Pin};

#[test]
fn removing_read_field_preserves_execution_and_remaps_data_links() -> Result<()> {
    let mut graph = Graph::http_echo()?;
    let (&read, node) = graph
        .nodes
        .iter()
        .find(|(_, node)| node.kind == Kind::HttpAction(HttpAction::ReadJson))
        .context("Missing reader")?;
    let fields = node.json_fields[1..].to_vec();
    let execution = graph
        .links
        .iter()
        .find(|link| {
            link.from
                == Pin {
                    node: read,
                    slot: 0,
                }
        })
        .copied()
        .context("Missing execution")?;
    let count_link = graph
        .links
        .iter()
        .find(|link| {
            link.from
                == Pin {
                    node: read,
                    slot: 2,
                }
        })
        .copied()
        .context("Missing count link")?;
    graph.apply_json_fields(
        read,
        JsonFieldEdit {
            fields,
            removed: Some(0),
        },
    );
    assert!(graph.links.contains(&execution));
    assert!(graph.links.iter().any(|link| link.from
        == Pin {
            node: read,
            slot: 1
        }
        && link.to == count_link.to));
    graph.validate()?;
    Ok(())
}

#[test]
fn response_requires_a_body_connection() -> Result<()> {
    let mut graph = Graph::http_health()?;
    let response = graph
        .nodes
        .iter()
        .find(|(_, node)| matches!(node.kind, Kind::HttpAction(HttpAction::Respond(_))))
        .map(|(id, _)| *id)
        .context("Missing response")?;
    graph.links.retain(|link| {
        link.to
            != Pin {
                node: response,
                slot: 1,
            }
    });
    let error = blueprint_compiler::generate_body(&graph)
        .err()
        .context("Missing body must fail compilation")?;
    assert!(error.to_string().contains("Connect `Body`"));
    Ok(())
}
