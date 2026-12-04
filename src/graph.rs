use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::dependencies::CargoSetup;
use crate::rust_nodes::{RustFunction, RustModule};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pin {
    pub node: NodeId,
    pub slot: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Flow,
    Int,
    Float,
    Text,
    Bool,
    Value,
    Rust,
    Router,
    Route,
    Listener,
    Json,
    JsonInput,
}

mod api_nodes;
mod api_templates;
mod api_validation;
mod call_mode;
mod entry;
mod function_return;
mod http;
pub(crate) use api_validation::valid_route_path;
#[cfg(test)]
mod api_validation_tests;
pub use api_nodes::HttpAction;
mod json;
mod json_ops;
pub use json_ops::JsonOp;
mod kinds;
mod operators;
mod variadic;
pub use entry::EntryInput;
pub use http::{HttpMethod, ResponseFormat};
pub use json::{JsonField, JsonFieldEdit, JsonFieldType};
pub use kinds::{Assignment, Kind, LoopKind, RustAction, Variant};
pub use operators::Operator;
pub use variadic::{ArgumentEdit, CallTarget, VariadicArgs};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Node {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub http_handler: String,
    #[serde(default)]
    pub http_raw_json: bool,
    pub kind: Kind,
    pub position: [f32; 2],
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<RustFunction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub json_fields: Vec<JsonField>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub match_arms: Vec<MatchArm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syntax: Option<RustSyntax>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entry_inputs: Vec<EntryInput>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub return_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_binding: Option<LocalBinding>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub loop_label: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum LocalBinding {
    Named {
        name: String,
        rust_type: String,
        mutable: bool,
        by_ref: bool,
    },
    Pattern(String),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct RustSyntax {
    pub title: String,
    pub inputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_types: Vec<String>,
    pub fragments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variadic: Option<VariadicArgs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_type: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct MatchArm {
    pub pattern: String,
    pub block: bool,
}

mod pins;
mod templates;
mod types;
pub use pins::OutputType;
pub use templates::NODE_TEMPLATES;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Link {
    pub from: Pin,
    pub to: Pin,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Graph {
    pub nodes: BTreeMap<NodeId, Node>,
    pub links: Vec<Link>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<RustModule>,
    #[serde(flatten)]
    pub cargo: CargoSetup,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_port: Option<u16>,
}

impl Node {
    pub fn call(function: RustFunction) -> Self {
        Self {
            function: Some(function),
            ..Self::new(Kind::RustCallExec)
        }
    }

    pub fn new(kind: Kind) -> Self {
        let value = match kind {
            Kind::HttpAction(HttpAction::Serve) => "127.0.0.1:3000",
            Kind::HttpAction(HttpAction::AddRoute(_)) => "/health",
            Kind::JsonOp(op) if op.has_field_name() => "field",
            Kind::JsonOp(_) | Kind::HttpAction(_) => "",
            Kind::Literal => r#""Hello, Rust!""#,
            Kind::Integer => "0",
            Kind::Text => "Hello, Rust!",
            Kind::Boolean => "true",
            Kind::Variant(_) | Kind::Unit => "",
            Kind::RustExpr => "42_i64",
            Kind::HttpRoute(_)
            | Kind::HttpBind
            | Kind::HttpRouter
            | Kind::HttpRegister
            | Kind::HttpServe
            | Kind::HttpResponse(_)
            | Kind::HttpJsonObject
            | Kind::HttpJsonRead => "",
            Kind::RustBlock => "println!(\"Hello, Rust!\");",
            Kind::RustAction(RustAction::Return(_)) => "return",
            Kind::RustAction(RustAction::Break(_)) => "break",
            Kind::RustAction(RustAction::Continue) => "continue;",
            Kind::RustAction(RustAction::Comment) => "// Comment",
            Kind::RustAction(RustAction::Item) => "const VALUE: usize = 0;",
            Kind::RustStatement
            | Kind::RustInvoke
            | Kind::RustSyntax
            | Kind::RustAction(_)
            | Kind::RustAssign(_, _)
            | Kind::Loop(LoopKind::While | LoopKind::Infinite, _)
            | Kind::RustLet
            | Kind::VariableSet
            | Kind::RustLetElse
            | Kind::Operator(_) => "",
            Kind::Loop(LoopKind::For, _) => "item",
            Kind::RustIf | Kind::RustElseIf => "true",
            Kind::RustMatch(_) => "value",
            Kind::RustLoop => "loop",
            Kind::Start
            | Kind::Print
            | Kind::Println
            | Kind::Branch
            | Kind::Add
            | Kind::Less
            | Kind::Greater
            | Kind::Equal
            | Kind::NotEqual
            | Kind::LessEqual
            | Kind::GreaterEqual
            | Kind::RustCallExec
            | Kind::RustFunctionResult
            | Kind::RustCall => "",
        };
        Self {
            http_handler: String::new(),
            http_raw_json: false,
            kind,
            position: [0., 0.],
            value: value.into(),
            function: None,
            http_status: None,
            json_fields: Vec::new(),
            match_arms: Vec::new(),
            syntax: (kind == Kind::Println).then(RustSyntax::println),
            entry_inputs: Vec::new(),
            return_type: String::new(),
            local_binding: match kind {
                Kind::RustLetElse => Some(LocalBinding::Pattern("Some(value)".into())),
                Kind::RustLet | Kind::RustAction(RustAction::Declaration) => {
                    Some(LocalBinding::Named {
                        name: "value".into(),
                        rust_type: String::new(),
                        mutable: false,
                        by_ref: false,
                    })
                }
                _ => None,
            },
            loop_label: String::new(),
        }
    }
}

impl Graph {
    pub fn plugin_id(&self) -> Option<&'static str> {
        self.nodes.values().find_map(|node| node.kind.plugin_id())
    }

    pub fn empty() -> Self {
        Self {
            nodes: BTreeMap::from([(
                NodeId(0),
                Node {
                    position: [44.0, 45.0],
                    ..Node::new(Kind::Start)
                },
            )]),
            links: Vec::new(),
            modules: Vec::new(),
            cargo: CargoSetup::default(),
            http_port: None,
        }
    }

    pub fn demo() -> Self {
        let mut graph = Self::empty();
        for (id, kind, position, value) in [
            (1, Kind::Integer, [44.0, 190.0], "19"),
            (2, Kind::Integer, [44.0, 318.0], "23"),
            (3, Kind::Add, [288.0, 210.0], ""),
            (4, Kind::Print, [532.0, 102.0], ""),
        ] {
            graph.nodes.insert(
                NodeId(id),
                Node {
                    http_handler: String::new(),
                    http_raw_json: false,
                    kind,
                    position,
                    value: value.into(),
                    function: None,
                    http_status: None,
                    json_fields: Vec::new(),
                    match_arms: Vec::new(),
                    syntax: None,
                    entry_inputs: Vec::new(),
                    return_type: String::new(),
                    local_binding: None,
                    loop_label: String::new(),
                },
            );
        }
        graph.links = [(0, 4, 0), (1, 3, 0), (2, 3, 1), (3, 4, 1)]
            .map(|(from, to, slot)| Link {
                from: Pin {
                    node: NodeId(from),
                    slot: 0,
                },
                to: Pin {
                    node: NodeId(to),
                    slot,
                },
            })
            .into();
        graph
    }

    pub fn add(&mut self, kind: Kind, position: [f32; 2]) -> Result<NodeId> {
        self.place(Node::new(kind), position)
    }

    pub fn place(&mut self, mut node: Node, position: [f32; 2]) -> Result<NodeId> {
        let last = self.nodes.last_key_value().map_or(0, |(id, _)| id.0);
        let id = NodeId(
            last.checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("Node ID limit reached"))?,
        );
        node.position = position;
        self.nodes.insert(id, node);
        Ok(id)
    }

    pub fn connect(&mut self, link: Link) -> Result<()> {
        self.connect_with_hint(link, None)
    }

    pub fn connect_with_hint(&mut self, link: Link, inferred: Option<&str>) -> Result<()> {
        self.links = self.links_with_connection(link, inferred)?;
        Ok(())
    }

    pub fn can_connect(&self, link: Link, inferred: Option<&str>) -> Result<()> {
        self.links_with_connection(link, inferred).map(|_| ())
    }

    fn links_with_connection(&self, link: Link, inferred: Option<&str>) -> Result<Vec<Link>> {
        let signal = self.check_link_with_hint(link, inferred)?;
        let mut links = self.links.clone();
        links.retain(|old| old.to != link.to && (signal != Signal::Flow || old.from != link.from));
        ensure!(
            !reaches(link.to.node, link.from.node, &links),
            "This connection would create a cycle"
        );
        links.push(link);
        Ok(links)
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_with(Self::check_link)
    }

    pub fn validate_saved(&self) -> Result<()> {
        self.validate_with(Self::check_saved_link)
    }

    fn validate_with(&self, check: fn(&Self, Link) -> Result<Signal>) -> Result<()> {
        ensure!(
            self.nodes
                .values()
                .filter(|n| n.kind == Kind::Start)
                .count()
                == 1,
            "The graph must contain exactly one Start node"
        );
        ensure!(
            self.nodes.values().all(|node| match node.kind {
                Kind::RustCall => node.function.is_some(),
                Kind::RustCallExec | Kind::RustFunctionResult =>
                    node.function.is_some() != node.syntax.is_some(),
                _ => node.function.is_none(),
            }),
            "A Rust function node is missing its signature"
        );
        ensure!(
            self.nodes.values().all(|node| match &node.syntax {
                Some(syntax) =>
                    (node.kind.has_syntax_pins() || matches!(node.kind, Kind::Operator(_)))
                        && (syntax.fragments.is_empty() && syntax.inputs.is_empty()
                            || syntax.fragments.len() == syntax.inputs.len() + 1)
                        && (syntax.input_types.is_empty()
                            || (syntax.input_types.len() == syntax.inputs.len()
                                && syntax.variadic.is_none()))
                        && syntax
                            .variadic
                            .as_ref()
                            .is_none_or(|args| args.valid(syntax)),
                None => !matches!(
                    node.kind,
                    Kind::RustSyntax | Kind::Println | Kind::VariableSet
                ),
            }),
            "Invalid Rust syntax node"
        );
        let mut inputs = BTreeSet::new();
        let mut flows = BTreeSet::new();
        for &link in &self.links {
            let signal = check(self, link)?;
            ensure!(inputs.insert(link.to), "An input has multiple connections");
            ensure!(
                signal != Signal::Flow || flows.insert(link.from),
                "An execution output has multiple connections"
            );
            ensure!(
                !reaches(link.to.node, link.from.node, &self.links),
                "The graph contains a cycle"
            );
        }
        Ok(())
    }
}

fn reaches(start: NodeId, end: NodeId, links: &[Link]) -> bool {
    let mut pending = vec![start];
    let mut visited = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if id == end {
            return true;
        }
        if visited.insert(id) {
            pending.extend(
                links
                    .iter()
                    .filter(|link| link.from.node == id)
                    .map(|link| link.to.node),
            );
        }
    }
    false
}
