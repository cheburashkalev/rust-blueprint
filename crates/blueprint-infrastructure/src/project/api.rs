use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use reqwest::{StatusCode, blocking::Client, header::CONTENT_TYPE};

use super::*;
use blueprint_application::plugins::Plugins;
use crate::graph::Graph;

#[path = "api_runtime.rs"]
mod runtime;

fn installed_plugin() -> Result<Plugins> {
    let dir = tempfile::tempdir()?;
    Ok(crate::plugins::load_from(dir.path()))
}

fn configure_json_echo(graph: &mut Graph) -> Result<()> {
    use crate::graph::{JsonField, JsonFieldType, Kind, Link, Pin, ResponseFormat};

    let (&route, _) = graph
        .nodes
        .iter()
        .find(|(_, node)| node.value == "/echo")
        .context("Missing echo route")?;
    let response = graph
        .links
        .iter()
        .find(|link| {
            link.from
                == (Pin {
                    node: route,
                    slot: 0,
                })
        })
        .context("Missing echo response link")?
        .to
        .node;
    graph
        .nodes
        .get_mut(&response)
        .context("Missing echo response")?
        .kind = Kind::HttpResponse(ResponseFormat::Json);
    let read = graph.add(Kind::HttpJsonRead, [0.0, 0.0])?;
    let build = graph.add(Kind::HttpJsonObject, [0.0, 0.0])?;
    for (id, keys) in [
        (read, ["message", "count", "enabled", "extra"]),
        (build, ["text", "total", "active", "metadata"]),
    ] {
        graph
            .nodes
            .get_mut(&id)
            .context("Missing JSON node")?
            .json_fields = keys
            .into_iter()
            .zip([
                JsonFieldType::Text,
                JsonFieldType::Integer,
                JsonFieldType::Boolean,
                JsonFieldType::Json,
            ])
            .map(|(name, kind)| JsonField {
                name: name.into(),
                kind,
            })
            .collect();
    }
    graph.connect(Link {
        from: Pin {
            node: route,
            slot: 1,
        },
        to: Pin {
            node: read,
            slot: 0,
        },
    })?;
    for slot in 0..4 {
        graph.connect(Link {
            from: Pin { node: read, slot },
            to: Pin { node: build, slot },
        })?;
    }
    graph.connect(Link {
        from: Pin {
            node: build,
            slot: 0,
        },
        to: Pin {
            node: response,
            slot: 1,
        },
    })
}

