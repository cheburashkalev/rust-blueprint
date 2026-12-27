use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::plugins::Plugins;

#[path = "migration_graph.rs"]
mod graphs;
#[path = "migration_startup.rs"]
mod startup;

/// Exports legacy HTTP graphs to a separate Cargo project, preserving the input file.
pub fn migrate_http_project(source: &Path, parent: &Path, plugins: &Plugins) -> Result<PathBuf> {
    let mut graph = super::open_with(source, plugins)?;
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
    let staging = tempfile::Builder::new()
        .prefix("blueprint-migrated-")
        .tempdir_in(parent)?;
    super::write_project(&code, staging.path(), &setup)?;
    let mut header = String::new();
    for route in routes {
        let name = format!("endpoint_{}", route.0);
        header.push_str(&format!("mod {name};\n"));
        let handler = graphs::handler(&graph, route)?;
        super::write_function_source(
            &staging.path().join("src").join(format!("{name}.rs")),
            &format!("pub async fn {name}(_request_body: String) -> axum::response::Response"),
            handler,
        )?;
    }
    header.push_str("\n#[tokio::main]\nasync fn main() -> Result<(), Box<dyn std::error::Error>>");
    super::write_function_source(&staging.path().join("src/main.rs"), &header, main)?;
    super::install_runtime_modules(staging.path(), "main.rs", false)?;
    let manifest = staging.path().join("Cargo.toml");
    let mut document = std::fs::read_to_string(&manifest)?.parse::<toml_edit::DocumentMut>()?;
    document["package"]["metadata"]["rust-blueprint"]["template"] = toml_edit::value("http-api");
    std::fs::write(&manifest, document.to_string())?;
    Ok(staging.keep().join("Cargo.toml"))
}
