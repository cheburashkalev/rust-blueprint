use anyhow::{Context, Result};

use super::*;
use crate::plugins::Plugins;


#[test]
fn opening_legacy_api_materializes_its_startup_graph() -> Result<()> {
    use crate::graph::{HttpMethod, Kind, Link, NodeId, Pin, ResponseFormat};

    let mut graph = Graph::empty();
    graph.http_port = Some(8123);
    let route = graph.add(Kind::HttpRoute(HttpMethod::Get), [20.0, 160.0])?;
    graph
        .nodes
        .get_mut(&route)
        .context("Missing legacy route")?
        .value = "/health".into();
    let response = graph.add(Kind::HttpResponse(ResponseFormat::Json), [240.0, 160.0])?;
    graph.connect(Link {
        from: Pin {
            node: route,
            slot: 0,
        },
        to: Pin {
            node: response,
            slot: 0,
        },
    })?;
    let old_links = graph.links.clone();
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("legacy.blueprint");
    std::fs::write(&file, serde_json::to_vec(&Document { version: 1, graph })?)?;

    let migrated = open_with(&file, &installed_plugin()?)?;
    assert!(migrated.links.starts_with(&old_links));
    let (&serve, _) = migrated
        .nodes
        .iter()
        .find(|(_, node)| node.kind == Kind::HttpServe)
        .context("Missing serve node")?;
    assert!(migrated.links.contains(&Link {
        from: Pin {
            node: NodeId(0),
            slot: 0
        },
        to: Pin {
            node: serve,
            slot: 0
        },
    }));
    let bind = migrated
        .nodes
        .values()
        .find(|node| node.kind == Kind::HttpBind)
        .context("Missing listener")?;
    assert_eq!(bind.value, "8123");
    installed_plugin()?.compile(&migrated)?;
    Ok(())
}

fn installed_plugin() -> Result<Plugins> {
    Ok(Plugins::default())
}

#[test]
fn builtin_http_requires_no_plugin_and_keeps_console_dependencies_empty() -> Result<()> {
    let plugins = installed_plugin()?;
    let graph = Graph::demo();
    plugins.compile(&graph)?;
    assert!(plugins.setup(&graph)?.dependencies.is_empty());
    let graph = crate::http_api::graph::api_demo()?;
    plugins.compile(&graph)?;
    assert!(
        plugins
            .setup(&graph)?
            .dependencies
            .iter()
            .any(|(name, _)| name == "axum")
    );
    assert!(plugins.items.is_empty());
    Ok(())
}
#[test]
fn json_nodes_run_without_a_server() -> Result<()> {
    use crate::graph::{JsonField, JsonFieldType, Kind, Link, NodeId, Pin};

    let plugins = installed_plugin()?;
    let mut graph = Graph::empty();
    let text = graph.add(Kind::Text, [0.0, 0.0])?;
    let read = graph.add(Kind::HttpJsonRead, [0.0, 0.0])?;
    let object = graph.add(Kind::HttpJsonObject, [0.0, 0.0])?;
    let print = graph.add(Kind::Print, [0.0, 0.0])?;
    graph.nodes.get_mut(&text).context("Missing text")?.value = r#"{"value":42}"#.into();
    for id in [read, object] {
        graph
            .nodes
            .get_mut(&id)
            .context("Missing JSON node")?
            .json_fields = vec![JsonField {
            name: "value".into(),
            kind: JsonFieldType::Integer,
        }];
    }
    for (from, to, slot) in [
        (NodeId(0), print, 0),
        (text, read, 0),
        (read, object, 0),
        (object, print, 1),
    ] {
        graph.connect(Link {
            from: Pin {
                node: from,
                slot: 0,
            },
            to: Pin { node: to, slot },
        })?;
    }
    let setup = plugins.setup(&graph)?;
    assert_eq!(
        setup
            .dependencies
            .iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        ["serde_json"]
    );
    let output = run_program(&plugins.compile(&graph)?, &setup)?;
    assert_eq!(output.lines().next(), Some(r#"{"value":42}"#));
    graph.nodes.get_mut(&text).context("Missing text")?.value = "bad JSON".into();
    let output = run_program(&plugins.compile(&graph)?, &setup)?;
    assert!(output.contains("Expected a JSON object"), "{output}");
    Ok(())
}
