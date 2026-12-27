use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use anyhow::{Context as _, Result, ensure};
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

/// Provenance for a visual template expanded into this graph. The nodes stay
/// ordinary editable graph nodes; this record only keeps the source revision
/// and the place where the expansion lives.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct VisualTemplateUse {
    pub template_id: String,
    #[serde(default)]
    pub template_name: String,
    pub version: u32,
    pub root: NodeId,
    pub nodes: BTreeSet<NodeId>,
    #[serde(default)]
    pub source_nodes: BTreeMap<NodeId, NodeId>,
    #[serde(default)]
    pub constraint_check: Option<NodeId>,
    #[serde(default)]
    pub constraint_code: Option<String>,
    #[serde(default)]
    pub deferred_latest: Option<u32>,
    #[serde(default)]
    pub type_arguments: BTreeMap<String, String>,
    #[serde(default)]
    pub input_ports: Vec<VisualTemplatePort>,
    #[serde(default)]
    pub output_ports: Vec<VisualTemplatePort>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct VisualTemplatePort {
    pub name: String,
    pub pin: Pin,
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
pub use call_mode::CallEvaluation;
mod entry;
mod event;
mod function_return;
mod indexing;
pub use indexing::IndexMode;
mod http;
pub use api_validation::valid_route_path;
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
pub use event::{EventReentryPolicy, UserEvent};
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub print_debug: bool,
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
    /// New terminal Break nodes omit Then. Missing means legacy: retain any
    /// deliberately imported unreachable suffix, including comments and items.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub break_terminal: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub struct_type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub struct_fields: Vec<StructFieldPin>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub split_pin: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub input_defaults: BTreeMap<usize, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct StructFieldPin {
    /// Project by shared reference when a move would be illegal.
    #[serde(default)]
    pub borrow: bool,
    pub name: String,
    pub rust_type: String,
    #[serde(default)]
    pub selected: bool,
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

mod break_scopes;
pub use break_scopes::{BreakTarget, BreakTargetKind, BreakTargets};
mod flow_edit;
pub use flow_edit::ArmEdit;
mod adapters;
pub use adapters::{Adapter, Conversion};
mod collection_types;
pub use collection_types::CollectionShape;
mod inference;
mod pins;
mod splice;
mod templates;
mod types;
pub use inference::InferredPins;
pub use pins::OutputType;

#[derive(Debug)]
pub struct ConnectionPlan {
    pub links: Vec<Link>,
    pub replaces: bool,
    pub unknown: bool,
}
pub use templates::NODE_TEMPLATES;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Link {
    pub from: Pin,
    pub to: Pin,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct CommentFrame {
    pub key: u64,
    pub title: String,
    pub note: String,
    pub color: u32,
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub move_contents: bool,
}

impl CommentFrame {
    pub fn contains(&self, position: [f32; 2], size: [f32; 2]) -> bool {
        (0..2).all(|i| {
            position[i] >= self.position[i]
                && position[i] + size[i] <= self.position[i] + self.size[i]
        })
    }
    pub fn valid(&self) -> bool {
        self.size[0] >= 160.
            && self.size[1] >= 96.
            && self.color <= 0xffffff
            && (0..2).all(|i| {
                self.position[i].is_finite() && (self.position[i] + self.size[i]).is_finite()
            })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct CameraBookmark {
    pub title: String,
    pub pan: [f32; 2],
    pub zoom: f32,
    pub node: Option<NodeId>,
    pub frame: Option<u64>,
    pub anchor: Option<[f32; 2]>,
    pub parents: Vec<u64>,
}

/// Visual control points in graph coordinates. Compilation only follows links.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct WireRoute {
    pub link: Link,
    pub points: Vec<[f32; 2]>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Fold {
    pub key: u64,
    pub title: String,
    pub members: BTreeSet<NodeId>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Graph {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folds: Vec<Fold>,
    pub nodes: BTreeMap<NodeId, Node>,
    pub links: Vec<Link>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<WireRoute>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frames: Vec<CommentFrame>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bookmarks: Vec<CameraBookmark>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub notes: BTreeMap<NodeId, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visual_template_uses: Vec<VisualTemplateUse>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<RustModule>,
    #[serde(flatten)]
    pub cargo: CargoSetup,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_event: Option<UserEvent>,
}

impl Node {
    pub fn is_variable_read(&self) -> bool {
        self.kind == Kind::RustSyntax
            && self.syntax.as_ref().is_some_and(|syntax| {
                syntax.title.starts_with("Get · ")
                    && syntax.fragments.is_empty()
                    && syntax.inputs.is_empty()
            })
    }

    pub fn call(function: RustFunction) -> Self {
        Self {
            function: Some(function),
            ..Self::new(Kind::RustCallExec)
        }
    }

    /// A node that reads a structure field from a receiver supplied through
    /// its `Target` input pin. The receiver arrives from a real graph
    /// connection (e.g. the `self` pin), so nothing is hard-coded; the field
    /// access is emitted by the compiler from the connected value.
    pub fn field_get(name: &str, rust_type: &str) -> Self {
        let mut node = Self::new(Kind::RustSyntax);
        node.syntax = Some(RustSyntax {
            input_types: vec![rust_type.to_owned()],
            title: format!("Get Field · {name}"),
            inputs: vec!["Target".into()],
            // The connected receiver value, then the field access. Auto-deref
            // handles `&T`/`Box<T>` receivers at the call site.
            fragments: vec![String::new(), format!(".{name}")],
            variadic: None,
            rust_type: Some(rust_type.to_owned()),
        });
        node.value = name.to_string();
        node
    }

    /// A node that writes a value into a structure field. The receiver arrives
    /// through the `Target` input pin and the new value through `Value`; both
    /// are real graph connections. Requires a mutable receiver.
    pub fn field_set(name: &str, rust_type: &str) -> Self {
        let mut node = Self::new(Kind::VariableSet);
        node.syntax = Some(RustSyntax {
            input_types: vec![rust_type.to_owned(), rust_type.to_owned()],
            title: format!("Set Field · {name}"),
            inputs: vec!["Target".into(), "Value".into()],
            // VariableSet's Exec pin is slot 0; syntax inputs follow at slots
            // 1 (Target) and 2 (Value). The compiler interleaves fragments and
            // connected values, producing `<recv>.<name> = <value>;`.
            fragments: vec![String::new(), format!(".{name} = "), ";".into()],
            variadic: None,
            rust_type: Some(rust_type.to_owned()),
        });
        node.value = name.to_string();
        node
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
            | Kind::SetMembers
            | Kind::BreakStruct
            | Kind::RustLetElse
            | Kind::Operator(_) => "",
            Kind::Loop(LoopKind::For, _) => "item",
            Kind::RustIf | Kind::RustElseIf => "true",
            Kind::RustMatch(_) => "value",
            Kind::RustLoop => "loop",
            Kind::Start
            | Kind::Print
            | Kind::Println
            | Kind::Sequence(_)
            | Kind::Select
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
            print_debug: false,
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
            break_terminal: false,
            struct_type: String::new(),
            struct_fields: Vec::new(),
            split_pin: false,
            input_defaults: BTreeMap::new(),
        }
    }

    pub fn break_struct(struct_type: &str, fields: Vec<StructFieldPin>) -> Self {
        let mut node = Self::new(Kind::BreakStruct);
        node.struct_type = struct_type.to_owned();
        node.struct_fields = fields;
        node
    }

    pub fn set_members(struct_type: &str, fields: Vec<StructFieldPin>) -> Self {
        let mut node = Self::new(Kind::SetMembers);
        node.struct_type = struct_type.to_owned();
        node.struct_fields = fields;
        node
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
            routes: Vec::new(),
            folds: Vec::new(),
            frames: Vec::new(),
            bookmarks: Vec::new(),
            notes: BTreeMap::new(),
            visual_template_uses: Vec::new(),
            modules: Vec::new(),
            cargo: CargoSetup::default(),
            http_port: None,
            user_event: None,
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
                    print_debug: false,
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
                    break_terminal: false,
                    struct_type: String::new(),
                    struct_fields: Vec::new(),
                    split_pin: false,
                    input_defaults: BTreeMap::new(),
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
        self.prune_routes();
        Ok(())
    }

    pub fn available_frame_keys(&self) -> impl Iterator<Item = u64> + use<> {
        let keys: BTreeSet<_> = self
            .frames
            .iter()
            .map(|f| f.key)
            .chain(
                self.bookmarks
                    .iter()
                    .flat_map(|b| b.frame.into_iter().chain(b.parents.iter().copied())),
            )
            .collect();
        (1..=u64::MAX).filter(move |key| !keys.contains(key))
    }

    pub fn prune_routes(&mut self) {
        for mark in &mut self.bookmarks {
            if mark.node.is_some_and(|id| !self.nodes.contains_key(&id)) {
                mark.node = None;
            }
        }
        self.notes.retain(|id, _| self.nodes.contains_key(id));
        self.routes
            .retain(|r| !r.points.is_empty() && self.links.contains(&r.link));
    }

    pub fn route_points(&self, link: Link) -> &[[f32; 2]] {
        self.routes
            .iter()
            .find(|r| r.link == link)
            .map_or(&[], |r| &r.points)
    }

    pub fn set_route(&mut self, link: Link, points: Vec<[f32; 2]>) -> Result<()> {
        ensure!(self.links.contains(&link), "Missing wire");
        ensure!(
            points.iter().flatten().all(|v| v.is_finite()),
            "Invalid point"
        );
        self.routes.retain(|route| route.link != link);
        if !points.is_empty() {
            self.routes.push(WireRoute { link, points });
        }
        Ok(())
    }

    pub fn can_connect(&self, link: Link, inferred: Option<&str>) -> Result<()> {
        self.links_with_connection(link, inferred).map(|_| ())
    }

    fn links_with_connection(&self, link: Link, inferred: Option<&str>) -> Result<Vec<Link>> {
        self.connection_plan(link, inferred, None)
    }

    /// Plan a connection without changing the graph. A transferred wire is
    /// removed only from the candidate topology used to check for cycles.
    pub fn connection_plan(
        &self,
        link: Link,
        inferred: Option<&str>,
        moving: Option<Link>,
    ) -> Result<Vec<Link>> {
        self.plan_wire(link, inferred, moving)
            .map(|plan| plan.links)
    }

    pub fn plan_wire(
        &self,
        link: Link,
        inferred: Option<&str>,
        moving: Option<Link>,
    ) -> Result<ConnectionPlan> {
        if let Some(old) = moving {
            ensure!(self.links.contains(&old), "Original wire no longer exists");
            ensure!(
                link.from == old.from || link.to == old.to,
                "Both ends changed during wire transfer"
            );
            if old == link {
                return Ok(ConnectionPlan {
                    links: self.links.clone(),
                    replaces: false,
                    unknown: false,
                });
            }
            ensure!(
                !self.links.contains(&link),
                "These pins are already connected"
            );
        }
        let (signal, fit) = self.check_link_with_hint(link, inferred)?;
        let mut links = self.links.clone();
        links.retain(|old| {
            Some(*old) != moving
                && old.to != link.to
                && (signal != Signal::Flow || old.from != link.from)
        });
        ensure!(
            !reaches(link.to.node, link.from.node, &links),
            "This connection would create a cycle"
        );
        let replaces = links.len() + usize::from(moving.is_some()) < self.links.len();
        links.push(link);
        let unresolved = if signal == Signal::Flow {
            false
        } else {
            let types = self.infer_links(&links, inferred.map(|ty| (link.from, ty)))?;
            // The candidate topology has already replaced the old wire. Only
            // reject unequivocal scalar mismatches; Rust decides coercions.
            if self.nodes[&link.to.node].collection_shape().is_some()
                && let Some(expected) = types.label(link.to, false)
                && let Some(actual) = inferred.or_else(|| self.nodes[&link.from.node].pin_declared_type(link.from.slot, true))
            {
                let scalar = |ty: &str| matches!(ty, "bool" | "char" | "&str") || pins::primitive_number(ty);
                ensure!(
                    !scalar(actual) || !scalar(expected) || actual == expected,
                    "Incompatible collection item types: {actual} to {expected}"
                );
            }
            types.unresolved(link)
        };
        Ok(ConnectionPlan {
            links,
            replaces,
            unknown: unresolved || fit == pins::PinFit::Unknown,
        })
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_with(Self::check_link)?;
        self.inferred_pins().map(|_| ())
    }

    pub fn validate_saved(&self) -> Result<()> {
        self.validate_with(Self::check_saved_link)
    }

    pub fn prune_visual_template_uses(&mut self) -> usize {
        let previous = self.visual_template_uses.len();
        self.visual_template_uses.retain(|usage| {
            !usage.template_id.trim().is_empty()
                && usage.version > 0
                && usage.nodes.contains(&usage.root)
                && !usage.nodes.is_empty()
                && usage.nodes.iter().all(|id| self.nodes.contains_key(id))
                && usage
                    .source_nodes
                    .values()
                    .all(|id| usage.nodes.contains(id))
                && (usage.source_nodes.is_empty()
                    || (usage.source_nodes.len() == usage.nodes.len()
                        && usage.source_nodes.values().collect::<BTreeSet<_>>().len()
                            == usage.nodes.len()))
                && usage
                    .constraint_check
                    .is_none_or(|id| self.nodes.contains_key(&id))
                && usage
                    .deferred_latest
                    .is_none_or(|version| version > usage.version)
                && usage.input_ports.iter().all(|port| {
                    usage.nodes.contains(&port.pin.node)
                        && self
                            .nodes
                            .get(&port.pin.node)
                            .is_some_and(|node| node.pin(port.pin.slot, false).is_some())
                })
                && usage.output_ports.iter().all(|port| {
                    usage.nodes.contains(&port.pin.node)
                        && self
                            .nodes
                            .get(&port.pin.node)
                            .is_some_and(|node| node.pin(port.pin.slot, true).is_some())
                })
        });
        previous - self.visual_template_uses.len()
    }

    fn validate_with(&self, check: fn(&Self, Link) -> Result<Signal>) -> Result<()> {
        let mut fold_keys = BTreeSet::new();
        for (index, fold) in self.folds.iter().enumerate() {
            ensure!(
                fold_keys.insert(fold.key)
                    && !fold.members.is_empty()
                    && fold.members.iter().all(|id| self
                        .nodes
                        .get(id)
                        .is_some_and(|n| !n.kind.is_signature_node())),
                "Invalid collapsed graph"
            );
            for other in &self.folds[..index] {
                ensure!(
                    other.members != fold.members
                        && (other.members.is_disjoint(&fold.members)
                            || other.members.is_subset(&fold.members)
                            || fold.members.is_subset(&other.members)),
                    "Overlapping collapsed graphs"
                );
            }
        }
        ensure!(
            self.frames.iter().all(CommentFrame::valid),
            "Invalid comment frame"
        );
        ensure!(
            self.user_event
                .as_ref()
                .is_none_or(|event| (1..=1024).contains(&event.dispatch_limit)),
            "User event dispatch limit must be between 1 and 1024"
        );
        ensure!(
            self.notes.keys().all(|id| self.nodes.contains_key(id)),
            "Orphan node note"
        );
        ensure!(
            self.visual_template_uses.iter().all(|usage| {
                !usage.template_id.trim().is_empty()
                    && usage.version > 0
                    && !usage.nodes.is_empty()
                    && usage.nodes.contains(&usage.root)
                    && usage.nodes.iter().all(|id| self.nodes.contains_key(id))
                    && usage
                        .source_nodes
                        .values()
                        .all(|id| usage.nodes.contains(id))
                    && (usage.source_nodes.is_empty()
                        || (usage.source_nodes.len() == usage.nodes.len()
                            && usage.source_nodes.values().collect::<BTreeSet<_>>().len()
                                == usage.nodes.len()))
                    && usage
                        .constraint_check
                        .is_none_or(|id| self.nodes.contains_key(&id))
                    && usage
                        .deferred_latest
                        .is_none_or(|version| version > usage.version)
                    && usage.input_ports.iter().all(|port| {
                        usage.nodes.contains(&port.pin.node)
                            && self
                                .nodes
                                .get(&port.pin.node)
                                .is_some_and(|node| node.pin(port.pin.slot, false).is_some())
                    })
                    && usage.output_ports.iter().all(|port| {
                        usage.nodes.contains(&port.pin.node)
                            && self
                                .nodes
                                .get(&port.pin.node)
                                .is_some_and(|node| node.pin(port.pin.slot, true).is_some())
                    })
            }),
            "Invalid visual template use"
        );
        ensure!(
            self.nodes
                .values()
                .all(|n| !matches!(n.kind, Kind::Sequence(count) if !(1..=32).contains(&count))),
            "Sequence requires 1 to 32 outputs"
        );
        for node in self.nodes.values().filter(|n| !n.input_defaults.is_empty()) {
            for (&slot, value) in &node.input_defaults {
                ensure!(
                    node.pin(slot, false)
                        .is_some_and(|(_, s)| s != Signal::Flow),
                    "Missing literal input"
                );
                crate::rust_nodes::validate_expression(value).context("Invalid pin literal")?;
            }
        }
        let mut keys = BTreeSet::new();
        ensure!(
            self.frames.iter().all(|f| keys.insert(f.key)),
            "Duplicate frame key"
        );
        ensure!(
            self.bookmarks.iter().all(|b| b.zoom.is_finite()
                && (0.1..=2.5).contains(&b.zoom)
                && b.pan
                    .iter()
                    .chain(b.anchor.iter().flatten())
                    .all(|x| x.is_finite())),
            "Invalid camera bookmark"
        );
        let mut routed = BTreeSet::new();
        for route in &self.routes {
            ensure!(
                routed.insert((route.link.from, route.link.to))
                    && self.links.contains(&route.link)
                    && route.points.iter().flatten().all(|p| p.is_finite()),
                "Invalid wire route"
            );
        }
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
        for node in self
            .nodes
            .values()
            .filter(|node| matches!(node.kind, Kind::BreakStruct | Kind::SetMembers))
        {
            syn::parse_str::<syn::Type>(&node.struct_type)
                .context("Invalid struct type on a struct node")?;
            let mut names = BTreeSet::new();
            for field in &node.struct_fields {
                syn::parse_str::<syn::Member>(&field.name)
                    .context("Invalid struct field name on a struct node")?;
                ensure!(names.insert(&field.name), "Duplicate struct field pin");
                syn::parse_str::<syn::Type>(&field.rust_type)
                    .context("Invalid field type on a struct node")?;
            }
        }
        let mut inputs = BTreeSet::new();
        let mut flows = BTreeSet::new();
        let mut outgoing = HashMap::<NodeId, Vec<NodeId>>::with_capacity(self.nodes.len());
        let mut indegree = self
            .nodes
            .keys()
            .map(|&id| (id, 0usize))
            .collect::<HashMap<_, _>>();
        for &link in &self.links {
            let signal = check(self, link)?;
            ensure!(inputs.insert(link.to), "An input has multiple connections");
            ensure!(
                signal != Signal::Flow || flows.insert(link.from),
                "An execution output has multiple connections"
            );
            let Some(degree) = indegree.get_mut(&link.to.node) else {
                anyhow::bail!("Missing graph link target");
            };
            *degree += 1;
            outgoing
                .entry(link.from.node)
                .or_default()
                .push(link.to.node);
        }
        let mut ready = indegree
            .iter()
            .filter_map(|(&id, &degree)| (degree == 0).then_some(id))
            .collect::<VecDeque<_>>();
        let mut visited = 0;
        while let Some(id) = ready.pop_front() {
            visited += 1;
            if let Some(targets) = outgoing.get(&id) {
                for target in targets {
                    let Some(degree) = indegree.get_mut(target) else {
                        anyhow::bail!("Missing graph link target");
                    };
                    *degree -= 1;
                    if *degree == 0 {
                        ready.push_back(*target);
                    }
                }
            }
        }
        ensure!(visited == indegree.len(), "The graph contains a cycle");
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
