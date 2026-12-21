use std::{fs, path::Path};

use anyhow::Result;

use super::function_asset::write_function_source;
use crate::graph::Graph;

pub(super) fn write(root: &Path) -> Result<()> {
    let manifest = root.join("Cargo.toml");
    let mut document = fs::read_to_string(&manifest)?.parse::<toml_edit::DocumentMut>()?;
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
    fs::write(manifest, document.to_string())?;
    let sources = root.join("src");
    fs::create_dir(sources.join(".rust-blueprint"))?;
    write_function(&sources, "main", Graph::http_main()?)?;
    write_function(&sources, "health", Graph::http_health()?)?;
    Ok(())
}

fn write_function(sources: &Path, name: &str, graph: Graph) -> Result<()> {
    let (prefix, signature) = match name {
        "main" => (
            "mod health;\n\n",
            "#[tokio::main]\nasync fn main() -> Result<(), Box<dyn std::error::Error>>",
        ),
        "health" => ("", "pub async fn health() -> axum::response::Response"),
        _ => anyhow::bail!("Unknown HTTP template function {name}"),
    };
    write_function_source(
        &sources.join(format!("{name}.rs")),
        &format!("{prefix}{signature}"),
        graph,
    )
}

#[cfg(test)]
#[path = "http_template_tests.rs"]
mod tests;
