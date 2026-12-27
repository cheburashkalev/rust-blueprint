use std::path::Path;

use anyhow::Result;

use super::{ProjectBundle, plan_function_source};
use crate::graph::Graph;

pub(super) fn populate(plan: &mut ProjectBundle) -> Result<()> {
    let manifest = Path::new("Cargo.toml");
    let mut document = plan.text(manifest)?.parse::<toml_edit::DocumentMut>()?;
    document["package"]["metadata"]["rust-blueprint"]["template"] = toml_edit::value("http-api");
    document["dependencies"]["axum"] = toml_edit::value("0.8");
    document["dependencies"]["serde_json"] = toml_edit::value("1");
    let mut tokio = toml_edit::InlineTable::new();
    tokio.insert("version", "1".into());
    tokio.insert(
        "features",
        ["macros", "net", "rt-multi-thread", "signal", "sync", "time"]
            .into_iter()
            .collect::<toml_edit::Array>()
            .into(),
    );
    document["dependencies"]["tokio"] = toml_edit::value(tokio);
    plan.insert(manifest, document.to_string().into_bytes());
    let sources = Path::new("src");
    plan.extend(plan_function(sources, "main", Graph::http_main()?)?);
    plan.extend(plan_function(sources, "health", Graph::http_health()?)?);
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
pub fn write_function(sources: &Path, name: &str, graph: Graph) -> Result<()> {
    super::write_test_bundle(sources, &plan_function(Path::new(""), name, graph)?)
}

fn plan_function(sources: &Path, name: &str, graph: Graph) -> Result<ProjectBundle> {
    let (prefix, signature) = match name {
        "main" => (
            "mod health;\n\n",
            "#[tokio::main]\nasync fn main() -> Result<(), Box<dyn std::error::Error>>",
        ),
        "health" => ("", "pub async fn health() -> axum::response::Response"),
        _ => anyhow::bail!("Unknown HTTP template function {name}"),
    };
    plan_function_source(
        &sources.join(format!("{name}.rs")),
        &format!("{prefix}{signature}"),
        graph,
    )
}
