use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use super::ProjectArtifactStore;
use crate::{plugins::Plugins, ports::DocumentStore};

#[path = "migration_graph.rs"]
mod graphs;
#[path = "migration_startup.rs"]
mod startup;

/// Exports legacy HTTP graphs to a separate Cargo project, preserving the input file.
pub fn migrate_http_project_using(
    source: &Path,
    parent: &Path,
    plugins: &Plugins,
    documents: &dyn DocumentStore,
    artifacts: &dyn ProjectArtifactStore,
) -> Result<PathBuf> {
    let mut graph = super::open_using(documents, source, plugins)?;
    ensure!(
        graph.plugin_id() == Some("http"),
        "This blueprint has no HTTP nodes"
    );
    crate::http_api::graph::migrate_http(&mut graph)?;
    let code = plugins
        .compile(&graph)
        .context("Could not migrate legacy HTTP nodes")?;
    let setup = plugins.setup(&graph)?;
    let (main, routes) = startup::startup(&graph)?;
    let mut bundle = super::package_plan("blueprint-program", "main.rs", &code, &setup)?;
    let mut header = String::new();
    for route in routes {
        let name = format!("endpoint_{}", route.0);
        header.push_str(&format!("mod {name};\n"));
        let handler = graphs::handler(&graph, route)?;
        bundle.extend(super::plan_function_source(
            &Path::new("src").join(format!("{name}.rs")),
            &format!("pub async fn {name}(_request_body: String) -> axum::response::Response"),
            handler,
        )?);
    }
    header.push_str("\n#[tokio::main]\nasync fn main() -> Result<(), Box<dyn std::error::Error>>");
    bundle.extend(super::plan_function_source(
        Path::new("src/main.rs"),
        &header,
        main,
    )?);
    super::add_runtime_modules(&mut bundle, "main.rs", false)?;
    let manifest = Path::new("Cargo.toml");
    let mut document = bundle.text(manifest)?.parse::<toml_edit::DocumentMut>()?;
    document["package"]["metadata"]["rust-blueprint"]["template"] = toml_edit::value("http-api");
    bundle.insert(manifest, document.to_string().into_bytes());
    Ok(artifacts
        .publish(parent, "blueprint-migrated-", &bundle)?
        .join(manifest))
}
