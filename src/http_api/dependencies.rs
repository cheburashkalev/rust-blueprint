use anyhow::Result;

use crate::{
    dependencies::{CargoSetup, Dependency},
    graph::Graph,
};

pub fn setup_for(graph: &Graph) -> Result<CargoSetup> {
    let mut setup = graph.cargo.clone();
    if graph.plugin_id() != Some("http") && !graph.uses_json_values() {
        return Ok(setup);
    }
    let server = super::graph::needs_server(graph);
    let has_json = graph.uses_json_values()
        || graph.nodes.values().any(|node| {
            matches!(
                node.kind,
                crate::graph::Kind::HttpJsonObject | crate::graph::Kind::HttpJsonRead
            )
        });
    for (name, version, features) in [
        ("axum", "0.8", &["http1", "tokio"][..]),
        (
            "tokio",
            "1",
            &["macros", "net", "rt-multi-thread", "signal", "sync", "time"][..],
        ),
        ("serde_json", "1", &["std"][..]),
    ] {
        if !(if name == "serde_json" {
            has_json
        } else {
            server
        }) {
            continue;
        }
        let existing = setup
            .dependencies
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, dep)| dep.clone());
        let mut required = existing.clone().unwrap_or_else(|| Dependency {
            version: version.into(),
            features: Vec::new(),
            default_features: false,
        });
        for &feature in features {
            if !required.features.iter().any(|enabled| enabled == feature) {
                required.features.push(feature.into());
            }
        }
        if existing.as_ref() != Some(&required) {
            setup.dependencies.insert(name.into(), required)?;
            setup.cargo_lock = None;
        }
    }
    Ok(setup)
}
