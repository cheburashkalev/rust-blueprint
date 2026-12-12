use serde::{Deserialize, Serialize};

use super::{Graph, HttpAction, Kind, Node, NodeId, Signal};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct JsonField {
    pub name: String,
    pub kind: JsonFieldType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum JsonFieldType {
    Text,
    Integer,
    Boolean,
    Number,
    Object,
    Array,
    Json,
}

impl JsonFieldType {
    pub const ALL: [Self; 7] = [
        Self::Text,
        Self::Integer,
        Self::Number,
        Self::Boolean,
        Self::Object,
        Self::Array,
        Self::Json,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Integer => "Integer",
            Self::Boolean => "Boolean",
            Self::Number => "Number",
            Self::Array => "Array",
            Self::Object => "Object",
            Self::Json => "JSON",
        }
    }

    pub fn extraction(self) -> &'static str {
        match self {
            Self::Text => "and_then(serde_json::Value::as_str).map(str::to_owned)",
            Self::Integer => "and_then(serde_json::Value::as_i64)",
            Self::Boolean => "and_then(serde_json::Value::as_bool)",
            Self::Number => "and_then(serde_json::Value::as_f64)",
            Self::Object => "filter(|v| v.is_object()).cloned()",
            Self::Array => "filter(|v| v.is_array()).cloned()",
            Self::Json => "cloned()",
        }
    }

    pub const fn signal(self) -> Signal {
        match self {
            Self::Text => Signal::Text,
            Self::Integer => Signal::Int,
            Self::Boolean => Signal::Bool,
            Self::Number => Signal::Float,
            Self::Json | Self::Object | Self::Array => Signal::Json,
        }
    }
}

pub struct JsonFieldEdit {
    pub fields: Vec<JsonField>,
    pub removed: Option<usize>,
}

impl Node {
    pub(super) fn has_json_fields(&self, output: bool) -> bool {
        matches!(
            (self.kind, output),
            (
                Kind::HttpJsonRead | Kind::HttpAction(HttpAction::ReadJson),
                true
            ) | (
                Kind::HttpJsonObject | Kind::HttpAction(HttpAction::MakeJson),
                false
            )
        )
    }
}

impl Graph {
    pub fn apply_json_fields(&mut self, id: NodeId, edit: JsonFieldEdit) -> usize {
        let Some(node) = self.nodes.get_mut(&id) else {
            return 0;
        };
        let output = matches!(
            node.kind,
            Kind::HttpJsonRead | Kind::HttpAction(HttpAction::ReadJson)
        );
        let offset = usize::from(node.kind == Kind::HttpAction(HttpAction::ReadJson));
        if !node.has_json_fields(output) {
            return 0;
        }
        if !output {
            if let Some(index) = edit.removed {
                node.shift_defaults(index, false);
            }
            node.input_defaults.retain(|&index, _| {
                let old = index + usize::from(edit.removed.is_some_and(|removed| index >= removed));
                node.json_fields
                    .get(old)
                    .zip(edit.fields.get(index))
                    .is_some_and(|(a, b)| a.kind == b.kind)
            });
        }
        node.json_fields = edit.fields;
        let previous = self.links.len();
        let mut links = std::mem::take(&mut self.links);
        let remap = |link: &mut super::Link| {
            let pin = if output { &mut link.from } else { &mut link.to };
            if pin.node != id {
                return true;
            }
            if let Some(removed) = edit.removed {
                let removed = removed + offset;
                if pin.slot == removed {
                    return false;
                }
                if pin.slot > removed {
                    pin.slot -= 1;
                }
            }
            true
        };
        links.retain_mut(|link| remap(link) && self.check_link(*link).is_ok());
        self.routes.retain_mut(|route| remap(&mut route.link));
        self.links = links;
        self.prune_routes();
        previous - self.links.len()
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};

    use super::*;
    use crate::graph::{Link, Pin};

    #[test]
    fn field_removal_remaps_other_links_and_type_changes_drop_invalid_links() -> Result<()> {
        let mut graph = Graph::empty();
        let read = graph.add(Kind::HttpJsonRead, [0.0, 0.0])?;
        let add = graph.add(Kind::Add, [0.0, 0.0])?;
        let fields = vec![
            JsonField {
                name: "label".into(),
                kind: JsonFieldType::Text,
            },
            JsonField {
                name: "count".into(),
                kind: JsonFieldType::Integer,
            },
        ];
        graph
            .nodes
            .get_mut(&read)
            .context("Missing read node")?
            .json_fields = fields;
        let target = Pin { node: add, slot: 0 };
        graph.connect(Link {
            from: Pin {
                node: read,
                slot: 1,
            },
            to: target,
        })?;

        graph.set_route(graph.links[0], vec![[15., 17.]])?;
        let update = |kind, removed| JsonFieldEdit {
            fields: vec![JsonField {
                name: "renamed".into(),
                kind,
            }],
            removed,
        };
        assert_eq!(
            graph.apply_json_fields(read, update(JsonFieldType::Integer, Some(0))),
            0
        );
        assert_eq!(
            graph.links,
            [Link {
                from: Pin {
                    node: read,
                    slot: 0
                },
                to: target
            }]
        );
        assert_eq!(graph.route_points(graph.links[0]), &[[15., 17.]]);
        assert_eq!(
            graph.apply_json_fields(read, update(JsonFieldType::Boolean, None)),
            1
        );
        assert!(graph.links.is_empty());
        assert!(graph.routes.is_empty());
        Ok(())
    }
}
