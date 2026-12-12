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
    let mut templates: Vec<_> = definitions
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
        .collect();
    for (label, subject, patterns) in [
        ("Match Option", "None::<i64>", ["Some(value)", "None"]),
        (
            "Match Result",
            "Ok::<i64, String>(0)",
            ["Ok(value)", "Err(error)"],
        ),
    ] {
        let mut node = Node::new(Kind::RustMatch(false));
        node.value = subject.into();
        node.match_arms = patterns
            .map(|pattern| super::MatchArm {
                pattern: pattern.into(),
                block: true,
            })
            .into();
        templates.push(NodeTemplate {
            group: "Option & Result",
            label,
            node,
        });
    }
    Ok(templates)
});

impl Node {
    pub fn lazy_default(&self) -> bool {
        self.kind == Kind::RustSyntax
            && self.syntax.as_ref().is_some_and(|s| {
                matches!(
                    s.title.as_str(),
                    "Option · Value or Default" | "Result · Value or Default"
                ) && s.inputs.len() == 2
            })
    }

    pub fn collection_help(&self) -> Option<&'static str> {
        if self.kind != Kind::RustSyntax && self.kind != Kind::RustInvoke {
            return None;
        }
        Some(match self.syntax.as_ref()?.title.as_str() {
            "Make Vec" | "Make HashSet" => {
                "Add or remove items in the node menu. Empty collections need a type from context."
            }
            "Make HashMap" => {
                "Each input is a (key, value) pair. Later duplicates replace earlier values."
            }
            "Vec · Push" | "HashMap · Insert" | "HashSet · Insert" => {
                "Changes a mutable collection in place. The previous value or insertion flag is discarded."
            }
            "Vec · Get" => {
                "Returns Some(&item) or None for an out-of-range usize index. The vector is borrowed."
            }
            "HashMap · Get" => {
                "Takes a key by shared reference. Returns Some(&value) or None for a missing key."
            }
            "HashSet · Contains" => "Checks membership without consuming the set.",
            "Iterate by Reference" => {
                "Connect to For → Iterable. Items are borrowed. A map yields (&key, &value)."
            }
            "Iterate by Value" => {
                "Connect to For → Iterable. An owned collection is consumed. A map yields (key, value)."
            }
            "Length" | "Is Empty" => "Reads the collection without consuming it.",
            "Option · Copied" => "Turns Option<&T> into Option<T> for Copy values.",
            "Option · Cloned" => "Clones a present value. Requires Clone.",
            "Option · As Ref" | "Result · As Ref" => {
                "Borrows the payload and preserves the original container."
            }
            _ if self.lazy_default() => {
                "Default runs only for None or Err. A connected wire overrides the Rust expression."
            }
            _ => return None,
        })
    }
}
