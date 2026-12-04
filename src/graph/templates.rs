use super::{Kind, Node, RustSyntax};
use serde::Deserialize;
use std::sync::LazyLock;

pub struct NodeTemplate {
    pub group: &'static str,
    pub label: &'static str,
    pub node: Node,
}

#[derive(Deserialize)]
struct Definition<'a> {
    group: &'a str,
    label: &'a str,
    kind: Option<Kind>,
    #[serde(default)]
    value: String,
    #[serde(flatten)]
    syntax: RustSyntax,
}

pub static NODE_TEMPLATES: LazyLock<serde_json::Result<Vec<NodeTemplate>>> = LazyLock::new(|| {
    let definitions: Vec<Definition<'static>> =
        serde_json::from_str(include_str!("node_templates.json"))?;
    Ok(definitions
        .into_iter()
        .map(|d| NodeTemplate {
            group: d.group,
            label: d.label,
            node: Node {
                value: d.value,
                syntax: Some(d.syntax),
                ..Node::new(d.kind.unwrap_or(Kind::RustSyntax))
            },
        })
        .collect())
});
