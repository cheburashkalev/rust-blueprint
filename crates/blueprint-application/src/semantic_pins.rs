//! Semantic types of live graph expressions. Facts are never written into a graph.
use crate::{
    analyzer::Snapshot,
    compiler::NodeSpans,
    graph::{InferredPins, Kind, LoopKind, Pin, Signal},
};
use crate::{
    graph::{Graph, NodeId},
    pin_types::{self, Nominal},
    session::EditorSession,
};

use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::{Path, PathBuf},
    sync::mpsc,
};

type Types = BTreeMap<Pin, String>;
type ContextKey = (PathBuf, u64, usize);
type Nominals = BTreeMap<Pin, Nominal>;

#[derive(Default)]
struct AnalysisResult {
    types: Types,
    input_types: Types,
    nominals: Nominals,
    input_nominals: Nominals,
    empty_strings: BTreeSet<NodeId>,
}

#[derive(Default)]
pub struct Analysis {
    context: Option<ContextKey>,
    generation: u64,
    requested: bool,
    pending: Option<(u64, mpsc::Receiver<AnalysisResult>)>,
    types: Types,
    input_types: Types,
    nominals: Nominals,
    input_nominals: Nominals,
    converted: BTreeSet<(PathBuf, usize, NodeId)>,
}

impl Analysis {
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.requested = false;
        self.types.clear();
        self.input_types.clear();
        self.nominals.clear();
        self.input_nominals.clear();
        // Let one outstanding request finish before queuing the next snapshot.
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

pub fn standard_replace_pattern(node: &crate::graph::Node) -> Option<(usize, usize)> {
    let function = node.function.as_ref()?;
    let names = function.parameters.iter().map(|p| p.name.as_str());
    if function.path != "str::replace"
        || !function.method
        || !names.eq(["self", "from", "to"])
        || !function.docs.url.as_deref().is_some_and(|url| {
            url.starts_with("https://doc.rust-lang.org/")
                && url.ends_with("/std/primitive.str.html#method.replace")
        })
    {
        return None;
    }
    let receiver = node.kind.inputs().len();
    Some((receiver, receiver + 1))
}

impl EditorSession {
    pub fn semantic_wire_hint(&self, pin: Pin) -> Option<&str> {
        self.semantic_pins
            .types
            .get(&pin)
            .map(String::as_str)
            .filter(|ty| is_concrete(ty))
    }

    pub fn pin_nominal(&self, pin: Pin, output: bool) -> Nominal {
        let facts = if output {
            &self.semantic_pins.nominals
        } else {
            &self.semantic_pins.input_nominals
        };
        facts.get(&pin).copied().unwrap_or_default()
    }

    pub fn entry_parameter_nominal(&self, name: &str) -> Nominal {
        self.graph
            .nodes
            .iter()
            .find_map(|(&node, start)| {
                if start.kind != Kind::Start {
                    return None;
                }
                let index = start
                    .entry_inputs
                    .iter()
                    .position(|entry| entry.name == name)?;
                Some(self.pin_nominal(
                    Pin {
                        node,
                        slot: index + 1,
                    },
                    true,
                ))
            })
            .unwrap_or_default()
    }

    pub fn graph_pin_types(&self) -> InferredPins {
        let mut types = self
            .graph
            .inferred_pins_with(&self.semantic_pins.types)
            .unwrap_or_default();
        for (&pin, ty) in &self.semantic_pins.input_types {
            if types.label(pin, false).is_none() {
                types.observe_input(pin, ty.clone());
            }
        }
        types
    }

    pub fn refresh_pin_analysis(&mut self) {
        let key = self
            .document
            .as_ref()
            .map(|doc| (doc.identity.clone(), doc.revision().value(), self.function));
        if key != self.semantic_pins.context {
            self.semantic_pins.invalidate();
            self.semantic_pins.context = key;
        }
        if self.semantic_pins.requested || self.semantic_pins.busy() || !self.has_canvas() {
            return;
        }
        let Some(doc) = &self.document else { return };
        self.semantic_pins.requested = true;
        let mut candidates = candidates(&self.graph);
        let mut proof_only = BTreeSet::new();
        for link in &self.graph.links {
            let pin = link.from;
            let Some(node) = self.graph.nodes.get(&pin.node) else {
                continue;
            };
            if node.kind != Kind::Start
                && (0..node.pin_count(true))
                    .filter(|&i| {
                        node.pin(i, true)
                            .is_some_and(|(_, signal)| signal != Signal::Flow)
                    })
                    .count()
                    == 1
                && node
                    .pin_declared_type(pin.slot, true)
                    .is_some_and(pin_types::needs_definition)
                && let std::collections::btree_map::Entry::Vacant(slot) = candidates.entry(pin.node)
            {
                slot.insert(Target::Expression(pin));
                proof_only.insert(pin);
            }
        }
        let mut constructors = super::empty_string::candidates(&self.graph);
        self.semantic_pins.converted.retain(|(path, function, id)| {
            *path != doc.identity
                || *function != self.function
                || constructors.contains(id)
                || self
                    .graph
                    .nodes
                    .get(id)
                    .is_some_and(|node| node.empty_string_card_source().is_some())
        });
        let function = doc.functions.items.get(self.function);
        let start = function.and_then(|f| f.body_range()).map(|r| r.start);
        let entry = function.and_then(|f| {
            let locations = entry_nominal_locations(&self.graph, f, &doc.source);
            (!locations.is_empty()).then(|| (doc.source.clone(), locations))
        });
        let detached = detached_probes(&self.graph);
        let probes = start
            .filter(|_| !detached.is_empty())
            .map(|start| (doc.source.clone(), start, detached));
        let input_sites = nominal_inputs(&self.graph);
        let calls = contextual_arguments(&self.graph);
        let local_parameters = function
            .map(|caller| {
                local_parameter_locations(&self.graph, caller, &doc.functions, &doc.source)
            })
            .unwrap_or_default();
        let parameter_proof =
            (!local_parameters.is_empty()).then(|| (doc.source.clone(), local_parameters));
        if candidates.is_empty()
            && constructors.is_empty()
            && probes.is_none()
            && entry.is_none()
            && input_sites.is_empty()
            && calls.is_empty()
            && parameter_proof.is_none()
        {
            return;
        }
        let mut restore_source = None;
        let (source, spans) = if candidates.is_empty()
            && constructors.is_empty()
            && input_sites.is_empty()
            && calls.is_empty()
        {
            (doc.source.clone(), NodeSpans::default())
        } else if let Ok(snapshot) = doc.live_snapshot(self.function, &self.graph) {
            snapshot
        } else if let Some((snapshot, targets)) = collection_probe(&self.graph)
            .into_iter()
            .chain(pattern_receiver_probe(&self.graph))
            .find_map(|(sketch, targets)| {
                Some((doc.live_snapshot(self.function, &sketch).ok()?, targets))
            })
        {
            restore_source = Some(doc.source.clone());
            candidates = targets;
            constructors.clear();
            snapshot
        } else {
            (doc.source.clone(), NodeSpans::default())
        };
        let input_locations = input_nominal_locations(&source, &spans, &input_sites);
        let input_probe = (input_locations.len() < input_sites.len())
            .then(|| nominal_input_probe(&self.graph, &input_sites))
            .flatten()
            .and_then(|sketch| doc.live_snapshot(self.function, &sketch).ok())
            .map(|(text, spans)| {
                let locations = input_nominal_locations(&text, &spans, &input_sites);
                (text, locations)
            });
        let path = doc.identity.clone();
        let Ok(snapshot) = self
            .analyzer
            .snapshot(&path, &source, doc.revision().value())
        else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("graph-pin-types".into())
            .spawn(move || {
                let (mut facts, mut nominals) =
                    resolve_with_nominals(&snapshot, &path, &source, &spans, &candidates, true)
                        .unwrap_or_default();
                facts.retain(|pin, _| !proof_only.contains(pin));
                let (mut input_types, mut input_nominals) = if restore_source.is_none() {
                    resolve_argument_facts(&snapshot, &path, &source, &spans, &calls)
                } else {
                    (Types::new(), Nominals::new())
                };
                if restore_source.is_some() {
                    facts.retain(|_, ty| is_concrete(ty) && !ty.contains('!'));
                }
                if let Some((base, offset, detached)) = probes
                    && let Some((probe, spans, targets)) =
                        probe_source(&base, offset, detached, &facts)
                {
                    if let Ok((inferred, nominal)) =
                        resolve_with_nominals(&snapshot, &path, &probe, &spans, &targets, true)
                    {
                        facts.extend(inferred);
                        nominals.extend(nominal);
                        let (arguments, identities) =
                            resolve_argument_facts(&snapshot, &path, &probe, &spans, &calls);
                        input_types.extend(arguments);
                        input_nominals.extend(identities);
                    }
                    // Do not leave the language server looking at the virtual probe.
                    let _ = snapshot.request_many(&path, &source, &[]);
                }
                let empty_strings =
                    super::empty_string::resolve(&snapshot, &path, &source, &spans, &constructors);
                input_nominals.extend(resolve_nominal_locations(
                    &snapshot,
                    &path,
                    &source,
                    &input_locations,
                ));
                let mut changed_overlay = false;
                if let Some((original, locations)) = parameter_proof {
                    input_nominals.extend(resolve_nominal_locations(
                        &snapshot, &path, &original, &locations,
                    ));
                    changed_overlay = true;
                }
                if let Some((text, locations)) = input_probe {
                    input_nominals.extend(resolve_nominal_locations(
                        &snapshot, &path, &text, &locations,
                    ));
                    changed_overlay = !locations.is_empty();
                }
                if let Some((original, locations)) = entry {
                    nominals.extend(resolve_nominal_locations(
                        &snapshot, &path, &original, &locations,
                    ));
                    changed_overlay = true;
                }
                if changed_overlay || restore_source.is_some() {
                    let _ = snapshot.request_many(
                        &path,
                        restore_source.as_deref().unwrap_or(&source),
                        &[],
                    );
                }
                let _ = tx.send(AnalysisResult {
                    types: facts,
                    input_types,
                    nominals,
                    input_nominals,
                    empty_strings,
                });
            })
            .is_ok()
        {
            self.semantic_pins.pending = Some((self.semantic_pins.generation, rx));
        }
    }

    pub fn poll_pin_analysis(&mut self) -> Option<PinUpdate> {
        let mut update = PinUpdate::default();
        let Some((generation, rx)) = self.semantic_pins.pending.as_ref() else {
            return None;
        };
        let latest = *generation == self.semantic_pins.generation;
        let facts = match rx.try_recv() {
            Ok(facts) => facts,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => AnalysisResult::default(),
        };
        self.semantic_pins.pending = None;
        if latest {
            self.semantic_pins.nominals = facts.nominals;
            let nominal_changed = self.semantic_pins.input_nominals != facts.input_nominals;
            self.semantic_pins.input_nominals = facts.input_nominals;
            if nominal_changed
                || self.semantic_pins.types != facts.types
                || self.semantic_pins.input_types != facts.input_types
            {
                self.semantic_pins.types = facts.types;
                self.semantic_pins.input_types = facts.input_types;
                update.types_changed = true;
            }
            update.converted = self.apply_empty_strings(facts.empty_strings);
        }
        Some(update)
    }

    fn apply_empty_strings(&mut self, ids: BTreeSet<NodeId>) -> bool {
        let Some(doc) = &self.document else {
            return false;
        };
        if ids.is_empty() || doc.read_only_reason().is_some() || self.edit_history.can_redo() {
            return false;
        }
        let mut changed = false;
        for id in ids {
            // An Undo must leave the original representation in place. A
            // saved/reopened converted node already has explicit metadata.
            let key = (doc.identity.clone(), self.function, id);
            if self.semantic_pins.converted.contains(&key)
                || self.graph.links.iter().any(|l| l.to.node == id)
            {
                continue;
            }
            let Some(node) = self.graph.nodes.get_mut(&id) else {
                continue;
            };
            let Some(spelling) = node.string_new_source() else {
                continue;
            };
            node.use_empty_string(spelling.to_owned());
            self.semantic_pins.converted.insert(key);
            changed = true;
        }
        changed
    }
}

#[derive(Default)]
pub struct PinUpdate {
    pub types_changed: bool,
    pub converted: bool,
}

#[derive(Clone, Debug)]
pub enum Target {
    Expression(Pin),
    Invocation(Pin),
    Fields(BTreeMap<String, Pin>),
    ForItem {
        pin: Pin,
        binding: String,
        iterable: Option<NodeId>,
    },
    Match {
        scrutinee: Option<MatchSource>,
        payloads: Vec<MatchPayload>,
    },
}

#[derive(Clone, Debug)]
pub struct MatchSource {
    node: NodeId,
    entry_name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct MatchPayload {
    pub pin: Pin,
    arm: usize,
    name: &'static str,
    constructor: String,
}

pub type Targets = BTreeMap<NodeId, Target>;

pub fn entry_nominal_locations(
    graph: &Graph,
    function: &crate::project::reverse::Function,
    source: &str,
) -> Vec<(Pin, usize)> {
    let Some((&node, start)) = graph.nodes.iter().find(|(_, n)| n.kind == Kind::Start) else {
        return Vec::new();
    };
    let mut candidates = start
        .entry_inputs
        .iter()
        .enumerate()
        .filter(|(_, input)| pin_types::needs_definition(&input.rust_type))
        .peekable();
    if candidates.peek().is_none() {
        return Vec::new();
    }
    let bindings: BTreeMap<_, _> = function.parameter_binding_offsets(source).collect();
    candidates
        .filter_map(|(index, input)| {
            let offset = *bindings.get(&input.name)?;
            Some((
                Pin {
                    node,
                    slot: index + 1,
                },
                offset,
            ))
        })
        .take(64)
        .collect()
}

fn local_parameter_locations(
    graph: &Graph,
    caller: &crate::project::reverse::Function,
    functions: &crate::project::reverse::Functions,
    source: &str,
) -> Vec<(Pin, usize)> {
    // Look at the actual declaration, not a possibly incompatible default.
    // This also works for a new local call with its String field still empty.
    let definitions: BTreeMap<_, _> = functions
        .items
        .iter()
        .filter_map(|callee| {
            let call = callee.call_from(caller)?;
            (!call.method).then_some((call.path, (callee, call.parameters)))
        })
        .collect();
    let mut locations = Vec::new();
    for (&id, node) in &graph.nodes {
        let Some(call) = node.function.as_ref().filter(|f| !f.method) else {
            continue;
        };
        let Some((callee, parameters)) = definitions.get(&call.path) else {
            continue;
        };
        let offsets: BTreeMap<_, _> = callee.parameter_binding_offsets(source).collect();
        for (i, parameter) in call.parameters.iter().enumerate() {
            if pin_types::needs_definition(&parameter.rust_type)
                && parameters
                    .get(i)
                    .is_some_and(|p| p.name == parameter.name && p.rust_type == parameter.rust_type)
                && let Some(&offset) = offsets.get(&parameter.name)
            {
                locations.push((
                    Pin {
                        node: id,
                        slot: node.kind.inputs().len() + i,
                    },
                    offset,
                ));
            }
        }
    }
    locations
}

pub fn resolve_nominal_locations(
    snapshot: &Snapshot,
    path: &Path,
    source: &str,
    locations: &[(Pin, usize)],
) -> Nominals {
    if locations.is_empty() {
        return Nominals::new();
    }
    let requests: Vec<_> = locations
        .iter()
        .map(|&(_, offset)| (offset, "textDocument/typeDefinition", json!({})))
        .collect();
    let Ok(replies) = snapshot.request_many(path, source, &requests) else {
        return Nominals::new();
    };
    locations
        .iter()
        .zip(replies)
        .filter_map(|(&(pin, _), reply)| {
            let known = pin_types::definition(snapshot, &reply);
            (known.string || known.vec).then_some((pin, known))
        })
        .collect()
}

#[derive(Clone, Copy)]
pub enum InputSite {
    Binding,
    Assignment,
}

pub type InputSites = BTreeMap<NodeId, InputSite>;

pub fn nominal_inputs(graph: &Graph) -> InputSites {
    graph
        .nodes
        .iter()
        .filter_map(|(&id, node)| {
            let site = match node.kind {
                Kind::RustLet | Kind::RustLetElse if node.local_binding.is_some() => {
                    InputSite::Binding
                }
                Kind::VariableSet => InputSite::Assignment,
                _ => return None,
            };
            node.pin_declared_type(1, false)
                .is_some_and(pin_types::needs_definition)
                .then_some((id, site))
        })
        .take(64)
        .collect()
}

pub fn nominal_input_probe(graph: &Graph, sites: &InputSites) -> Option<Graph> {
    let linked: BTreeSet<_> = graph.links.iter().map(|link| link.to).collect();
    let missing: Vec<_> = sites
        .keys()
        .copied()
        .filter(|&id| {
            !linked.contains(&Pin { node: id, slot: 1 }) && graph.nodes[&id].default_at(1).is_none()
        })
        .collect();
    if missing.is_empty() {
        return None;
    }
    let mut sketch = graph.clone();
    for id in missing {
        // This placeholder is used only in a temporary rust-analyzer overlay.
        // It exposes the declaration/target's type even if Value has no wire.
        sketch
            .nodes
            .get_mut(&id)?
            .input_defaults
            .insert(1, "::core::unreachable!()".into());
    }
    Some(sketch)
}

pub fn input_nominal_locations(
    source: &str,
    spans: &NodeSpans,
    sites: &InputSites,
) -> Vec<(Pin, usize)> {
    use syn::{Expr, Pat, Stmt, parse::Parser, spanned::Spanned};

    spans
        .entries()
        .filter_map(|(range, node)| {
            let site = sites.get(&node)?;
            let text = source.get(range.clone())?;
            let stmt = syn::Block::parse_within.parse_str(text).ok()?.pop()?;
            // The declared input belongs to the binding or left-hand side, not to
            // the RHS. A same-spelled, incompatible RHS must not lend it a color.
            let local_range = match (*site, stmt) {
                (InputSite::Binding, Stmt::Local(local)) => {
                    let Pat::Type(typed) = local.pat else {
                        return None;
                    };
                    let Pat::Ident(binding) = *typed.pat else {
                        return None;
                    };
                    binding.ident.span().byte_range()
                }
                (InputSite::Assignment, Stmt::Expr(Expr::Assign(assign), _)) => {
                    match *assign.left {
                        Expr::Path(path) if path.qself.is_none() => {
                            path.path.segments.last()?.ident.span().byte_range()
                        }
                        Expr::Field(field) => field.member.span().byte_range(),
                        _ => return None,
                    }
                }
                _ => return None,
            };
            Some((Pin { node, slot: 1 }, range.start + local_range.start))
        })
        .collect()
}

fn collection_probe(graph: &Graph) -> Option<(Graph, Targets)> {
    let incoming: BTreeSet<_> = graph.links.iter().map(|link| link.to).collect();
    let ids: BTreeSet<_> = graph
        .links
        .iter()
        .filter(|link| {
            link.from.slot == 0
                && graph
                    .nodes
                    .get(&link.to.node)
                    .and_then(|n| n.input_type(link.to.slot))
                    .is_some_and(is_concrete)
                && graph
                    .nodes
                    .get(&link.from.node)
                    .and_then(crate::graph::Node::collection_shape)
                    .is_some()
        })
        .map(|l| l.from.node)
        .take(32)
        .collect();
    let mut sketch = graph.clone();
    let mut targets = Targets::new();
    let mut changed = false;
    for id in ids {
        let Some(node) = sketch.nodes.get_mut(&id) else {
            continue;
        };
        for slot in 0..node.pin_count(false) {
            let pin = Pin { node: id, slot };
            if !incoming.contains(&pin)
                && node
                    .input_defaults
                    .get(&slot)
                    .is_none_or(|s| s.trim().is_empty())
            {
                // A diverging expression lets Rust use the downstream type
                // without inventing a value. This text is never saved or run.
                node.input_defaults
                    .insert(slot, "::std::unreachable!()".into());
                changed = true;
            }
        }
        targets.insert(id, Target::Expression(Pin { node: id, slot: 0 }));
    }
    changed.then_some((sketch, targets))
}

fn pattern_receiver_probe(graph: &Graph) -> Option<(Graph, Targets)> {
    let incoming: BTreeMap<_, _> = graph
        .links
        .iter()
        .map(|link| (link.to, link.from))
        .collect();
    let mut sketch = graph.clone();
    let mut receivers = Targets::new();
    for (&id, node) in &graph.nodes {
        let Some((receiver, pattern)) = standard_replace_pattern(node) else {
            continue;
        };
        if node.default_at(pattern).is_some()
            || incoming.contains_key(&Pin {
                node: id,
                slot: pattern,
            })
        {
            continue;
        }
        let Some(&from) = incoming.get(&Pin {
            node: id,
            slot: receiver,
        }) else {
            continue;
        };
        let source = &graph.nodes[&from.node];
        if source.kind == Kind::Start
            || (0..source.pin_count(true))
                .filter(|&i| {
                    source
                        .pin(i, true)
                        .is_some_and(|(_, signal)| signal != Signal::Flow)
                })
                .count()
                != 1
        {
            continue;
        }
        // Temporary text only makes this invocation parseable. Query the
        // original receiver, not the placeholder or the Pattern type.
        sketch
            .nodes
            .get_mut(&id)?
            .set_default(pattern, Some("\"\"".into()))
            .ok()?;
        let target = if source.kind == Kind::RustCallExec {
            Target::Invocation(from)
        } else {
            Target::Expression(from)
        };
        receivers.insert(from.node, target);
    }
    (!receivers.is_empty()).then_some((sketch, receivers))
}

pub fn candidates(graph: &Graph) -> Targets {
    use syn::parse::Parser;

    let used: BTreeSet<_> = graph.links.iter().map(|link| link.from).collect();
    let mut targets: Targets = graph
        .nodes
        .iter()
        .filter_map(|(&id, node)| {
            if node.kind == Kind::Start {
                return None;
            }
            if node.kind == Kind::BreakStruct {
                let fields: BTreeMap<_, _> = node
                    .struct_fields
                    .iter()
                    .enumerate()
                    .filter_map(|(slot, field)| {
                        let pin = Pin { node: id, slot };
                        used.contains(&pin).then_some((field.name.clone(), pin))
                    })
                    .collect();
                return (!fields.is_empty()).then_some((id, Target::Fields(fields)));
            }
            // NodeSpans identify a node, not an output. A single data output
            // remains unambiguous even when the node also has an Exec output.
            let mut values = (0..node.pin_count(true)).filter(|&slot| {
                node.pin(slot, true)
                    .is_some_and(|(_, signal)| signal != Signal::Flow)
            });
            let pin = Pin {
                node: id,
                slot: values.next()?,
            };
            if values.next().is_some() {
                return None;
            }
            if !used.contains(&pin) && node.kind != Kind::RustCallExec {
                return None;
            }
            let raw = node.pin_declared_type(pin.slot, true);
            // Rustdoc types are signatures, not instantiated invocation types.
            // A syntactically valid T, Self, alias or associated type is not
            // evidence that this exact call has that type.
            (node.function.is_some()
                || node.syntax.is_some()
                || raw.is_none_or(|ty| !is_concrete(ty)))
            .then_some((
                id,
                if node.kind == Kind::RustCallExec {
                    Target::Invocation(pin)
                } else {
                    Target::Expression(pin)
                },
            ))
        })
        .collect();
    let inputs: BTreeMap<_, _> = graph
        .links
        .iter()
        .map(|link| (link.to, link.from))
        .collect();
    for (&id, node) in &graph.nodes {
        if let Kind::Loop(LoopKind::For, _) = node.kind
            && inputs.contains_key(&Pin { node: id, slot: 0 })
            && let Ok(syn::Pat::Ident(pat)) = syn::Pat::parse_single.parse_str(&node.value)
        {
            targets.insert(
                id,
                Target::ForItem {
                    pin: Pin { node: id, slot: 2 },
                    binding: pat.ident.to_string(),
                    iterable: inputs.get(&Pin { node: id, slot: 1 }).map(|pin| pin.node),
                },
            );
        }
        if matches!(node.kind, Kind::RustMatch(_))
            && inputs.contains_key(&Pin { node: id, slot: 0 })
        {
            let payloads: Vec<_> = (0..node.pin_count(true))
                .filter_map(|slot| {
                    let (name, arm) = node.payload(slot)?;
                    let pattern = node.match_arms.get(arm - 1)?.pattern.trim();
                    let constructor = pattern.split_once('(')?.0.to_owned();
                    Some(MatchPayload {
                        pin: Pin { node: id, slot },
                        arm: arm - 1,
                        name,
                        constructor,
                    })
                })
                .collect();
            if !payloads.is_empty() {
                targets.insert(
                    id,
                    Target::Match {
                        scrutinee: inputs
                            .get(&Pin { node: id, slot: 1 })
                            .map(|pin| MatchSource {
                                node: pin.node,
                                entry_name: graph.nodes[&pin.node]
                                    .entry_input(pin.slot)
                                    .map(|entry| entry.name.clone()),
                            }),
                        payloads,
                    },
                );
            }
        }
    }
    targets
}

pub struct CallArguments {
    pub name: String,
    pub method: bool,
    pub count: usize,
    pub inputs: Vec<(usize, usize)>,
}

fn contextual_arguments(graph: &Graph) -> BTreeMap<NodeId, CallArguments> {
    use syn::visit::Visit;
    // The filter only decides what to ask rust-analyzer about. A short
    // capitalized type or impl parameter is never substituted by spelling.
    struct NeedsContext<'a>(&'a [String], bool);
    impl<'ast> Visit<'ast> for NeedsContext<'_> {
        fn visit_type_path(&mut self, path: &'ast syn::TypePath) {
            if path.qself.is_some()
                || path.path.get_ident().is_some_and(|name| {
                    let name = name.to_string();
                    name == "Self"
                        || self.0.contains(&name)
                        || (name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase())
                })
            {
                self.1 = true;
            }
            syn::visit::visit_type_path(self, path);
        }
        fn visit_type_infer(&mut self, _: &'ast syn::TypeInfer) {
            self.1 = true;
        }
    }
    graph
        .nodes
        .iter()
        .filter_map(|(&id, node)| {
            let f = node.function.as_ref()?;
            let name = syn::parse_str::<syn::ExprPath>(&f.path)
                .ok()?
                .path
                .segments
                .last()?
                .ident
                .to_string();
            let first = node.kind.inputs().len();
            use syn::parse::Parser;
            let signature = |input: syn::parse::ParseStream<'_>| {
                let _: syn::Visibility = input.parse()?;
                input.parse::<syn::Signature>()
            };
            let parameters = signature
                .parse_str(f.docs.signature.trim().trim_end_matches([',', ';']))
                .ok()
                .map(|s| {
                    s.generics
                        .type_params()
                        .map(|p| p.ident.to_string())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let inputs: Vec<_> = f
                .parameters
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    if p.name == "self" {
                        return None; // the part already carried by the receiver wire
                    }
                    let ty = syn::parse_str::<syn::Type>(&p.rust_type).ok()?;
                    let mut needs = NeedsContext(&parameters, false);
                    needs.visit_type(&ty);
                    needs.1.then_some((i, first + i))
                })
                .collect();
            (!inputs.is_empty()).then_some((
                id,
                CallArguments {
                    name,
                    method: f.method,
                    count: f.parameters.len(),
                    inputs,
                },
            ))
        })
        .collect()
}

pub fn invocation_range(source: &str, span: &Range<usize>, id: NodeId) -> Option<Range<usize>> {
    use syn::{Expr, Stmt, spanned::Spanned};
    expression_range(source, span, id).or_else(|| {
        // Exec calls can discard their return value. Hover the invocation,
        // not the semicolon, even if no wire consumes the value yet.
        let Stmt::Expr(expr @ (Expr::Call(_) | Expr::MethodCall(_)), Some(_)) =
            syn::parse_str::<Stmt>(source.get(span.clone())?).ok()?
        else {
            return None;
        };
        let local = expr.span().byte_range();
        Some(span.start + local.start..span.start + local.end)
    })
}

pub fn argument_ranges(
    source: &str,
    span: &Range<usize>,
    id: NodeId,
    call: &CallArguments,
) -> Option<Vec<(Pin, Range<usize>)>> {
    use syn::{Expr, spanned::Spanned};
    let range = invocation_range(source, span, id)?;
    let expr = syn::parse_str::<Expr>(source.get(range.clone())?).ok()?;
    let mut inner = &expr;
    while let Expr::Paren(p) = inner {
        inner = &p.expr;
    }
    let arguments: Vec<_> = match inner {
        Expr::MethodCall(m) if call.method && m.method == call.name.as_str() => {
            std::iter::once(&*m.receiver).chain(m.args.iter()).collect()
        }
        Expr::Call(c)
            if !call.method
                && matches!(&*c.func,
            Expr::Path(p) if p.path.segments.last().is_some_and(|seg| seg.ident == call.name.as_str())) =>
        {
            c.args.iter().collect()
        }
        _ => return None,
    };
    if arguments.len() != call.count {
        return None;
    }
    Some(
        call.inputs
            .iter()
            .filter_map(|&(index, slot)| {
                let local = arguments.get(index)?.span().byte_range();
                Some((
                    Pin { node: id, slot },
                    range.start + local.start..range.start + local.end,
                ))
            })
            .collect(),
    )
}

pub fn resolve_argument_facts(
    snapshot: &Snapshot,
    path: &Path,
    source: &str,
    spans: &NodeSpans,
    calls: &BTreeMap<NodeId, CallArguments>,
) -> (Types, Nominals) {
    let mut by_pin = BTreeMap::<Pin, BTreeSet<(usize, usize)>>::new();
    for (span, id) in spans.entries() {
        if let Some(call) = calls.get(&id)
            && let Some(ranges) = argument_ranges(source, span, id, call)
        {
            for (pin, range) in ranges {
                by_pin
                    .entry(pin)
                    .or_default()
                    .insert((range.start, range.end));
            }
        }
    }
    let lines = crate::project::SourceLocation::line_starts(source);
    let position = |offset: usize| -> Option<Value> {
        let line = lines
            .partition_point(|start| *start <= offset)
            .checked_sub(1)?;
        Some(
            json!({"line":line, "character":source.get(lines[line]..offset)?.encode_utf16().count()}),
        )
    };
    let mut requests = Vec::new();
    let mut checks = Vec::new();
    for (pin, ranges) in by_pin {
        for (a, b) in ranges {
            let (Some(start), Some(end)) = (position(a), position(b)) else {
                continue;
            };
            let range = json!({"start":start, "end":end});
            requests.push((a, "textDocument/hover", json!({"position":range})));
            checks.push((pin, range, b));
        }
    }
    if requests.is_empty() {
        return (Types::new(), Nominals::new());
    }
    let Ok(replies) = request_pin_batches(snapshot, path, source, &requests) else {
        return (Types::new(), Nominals::new());
    };
    let mut found = BTreeMap::<Pin, Option<String>>::new();
    let mut definitions = Vec::new();
    let mut identity_pins = Vec::new();
    for ((pin, range, definition_at), reply) in checks.into_iter().zip(replies) {
        let ty = (reply.get("range") == Some(&range))
            .then(|| hover_type(&reply))
            .flatten();
        if ty.as_deref().is_some_and(pin_types::needs_definition) {
            definitions.push((definition_at, "textDocument/typeDefinition", json!({})));
            identity_pins.push(pin);
        }
        found
            .entry(pin)
            .and_modify(|old| {
                if *old != ty {
                    *old = None;
                }
            })
            .or_insert(ty);
    }
    let types: Types = found
        .into_iter()
        .filter_map(|(p, ty)| Some((p, ty?)))
        .collect();
    let mut identities = Nominals::new();
    if !definitions.is_empty()
        && let Ok(replies) = request_pin_batches(snapshot, path, source, &definitions)
    {
        for (pin, reply) in identity_pins.into_iter().zip(replies) {
            let proof = pin_types::definition(snapshot, &reply);
            identities
                .entry(pin)
                .and_modify(|old| {
                    old.string &= proof.string;
                    old.vec &= proof.vec;
                })
                .or_insert(proof);
        }
        identities.retain(|pin, proof| types.contains_key(pin) && (proof.string || proof.vec));
    }
    (types, identities)
}

pub enum Probe {
    Expression(String),
    EntryFor { parameter: String, pattern: String },
}

pub fn detached_probes(graph: &Graph) -> Vec<(Pin, Probe)> {
    use syn::parse::Parser;

    let linked: std::collections::BTreeSet<_> = graph
        .links
        .iter()
        .flat_map(|link| [link.from.node, link.to.node])
        .collect();
    let inputs: BTreeMap<_, _> = graph.links.iter().map(|l| (l.to, l.from)).collect();
    let used: BTreeSet<_> = graph.links.iter().map(|l| l.from).collect();
    graph
        .nodes
        .iter()
        .filter_map(|(&id, node)| {
            if let Kind::Loop(LoopKind::For, _) = node.kind
                && !inputs.contains_key(&Pin { node: id, slot: 0 })
            {
                // A direct entry parameter is in scope at the function's
                // opening brace even if this loop has no execution parent.
                let from = inputs.get(&Pin { node: id, slot: 1 })?;
                let parameter = &graph.nodes.get(&from.node)?.entry_input(from.slot)?.name;
                syn::parse_str::<syn::Ident>(parameter).ok()?;
                let syn::Pat::Ident(_) =
                    syn::Pat::parse_single.parse_str(node.value.trim()).ok()?
                else {
                    return None;
                };
                return Some((
                    Pin { node: id, slot: 2 },
                    Probe::EntryFor {
                        parameter: parameter.clone(),
                        pattern: node.value.trim().into(),
                    },
                ));
            }
            let output = Pin { node: id, slot: 0 };
            if matches!(node.kind, Kind::RustCall | Kind::RustFunctionResult)
                && node.function.is_some()
                && node.pin_count(true) == 1
                && !used.contains(&output)
            {
                // This expression has no generated anchor yet. A closed
                // chain of calls, literals and entry bindings can still be
                // checked in the function's lexical scope, without making a
                // placement or execution assumption about local values.
                let expr = crate::compiler::analysis_value_expression(graph, output)?;
                return Some((output, Probe::Expression(expr)));
            }
            if node.kind != Kind::RustExpr
                || node.pin_declared_type(0, true).is_some()
                || linked.contains(&id)
            {
                return None;
            }
            // Without a compiled use we cannot reconstruct local value scope.
            // A zero-argument associated call needs only the surrounding type/module namespace.
            let syn::Expr::Call(call) = syn::parse_str::<syn::Expr>(&node.value).ok()? else {
                return None;
            };
            let syn::Expr::Path(path) = &*call.func else {
                return None;
            };
            (call.args.is_empty() && path.qself.is_none() && path.path.segments.len() >= 2).then(
                || {
                    (
                        Pin { node: id, slot: 0 },
                        Probe::Expression(node.value.trim().to_owned()),
                    )
                },
            )
        })
        .take(32)
        .collect()
}

fn probe_source(
    base: &str,
    at: usize,
    probes: Vec<(Pin, Probe)>,
    known: &Types,
) -> Option<(String, NodeSpans, Targets)> {
    use syn::parse::Parser;

    let mut text = base.get(..at)?.to_owned();
    let mut spans = NodeSpans::default();
    let mut nodes = BTreeMap::new();
    // Analyzer-only text; no workspace file is written, and no expression is executed.
    for (pin, probe) in probes
        .into_iter()
        .filter(|(pin, _)| !known.contains_key(pin))
    {
        match probe {
            Probe::Expression(expr) => {
                text.push_str("\n    let _ = || { ");
                let start = text.len();
                text.push_str(&expr);
                spans.insert(start..text.len(), pin.node);
                nodes.insert(pin.node, Target::Expression(pin));
                text.push_str(" };\n");
            }
            Probe::EntryFor { parameter, pattern } => {
                let syn::Pat::Ident(binding) = syn::Pat::parse_single.parse_str(&pattern).ok()?
                else {
                    continue;
                };
                text.push_str("\n    let _ = || { for ");
                let at = text.len();
                let ident = binding.ident.span().byte_range();
                text.push_str(&pattern);
                text.push_str(" in ");
                text.push_str(&parameter);
                text.push_str(" {} };\n");
                spans.insert(at + ident.start..at + ident.end, pin.node);
                nodes.insert(
                    pin.node,
                    Target::ForItem {
                        pin,
                        binding: binding.ident.to_string(),
                        iterable: None,
                    },
                );
            }
        }
    }
    if nodes.is_empty() {
        return None;
    }
    text.push_str(base.get(at..)?);
    Some((text, spans, nodes))
}

pub fn expression_range(source: &str, span: &Range<usize>, id: NodeId) -> Option<Range<usize>> {
    use syn::spanned::Spanned;
    let text = source.get(span.clone())?;
    let start = span.start + text.len() - text.trim_start().len();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if syn::parse_str::<syn::Expr>(trimmed).is_ok() {
        return Some(start..start + trimmed.len());
    }
    // Materialized graph values are emitted as 'let vN = EXPR;'. Never query
    // a statement's nearest token or a different node's initializer.
    let syn::Stmt::Local(local) = syn::parse_str::<syn::Stmt>(trimmed).ok()? else {
        return None;
    };
    let syn::Pat::Ident(name) = &local.pat else {
        return None;
    };
    if name.ident != format!("v{}", id.0) {
        return None;
    }
    let range = local.init?.expr.span().byte_range();
    (range.end <= trimmed.len()).then_some(start + range.start..start + range.end)
}

#[derive(Debug)]
struct ForBinding {
    name: String,
    start: usize,
    identifier: Range<usize>,
    iterable: Range<usize>,
}

#[derive(Default)]
struct ControlBindings {
    loops: Vec<ForBinding>,
    matches: Vec<MatchBinding>,
}

struct MatchBinding {
    start: usize,
    scrutinee: Range<usize>,
    arms: Vec<Option<ArmBinding>>,
}

struct ArmBinding {
    constructor: String,
    name: Option<String>,
    range: Range<usize>,
}

impl<'a> syn::visit::Visit<'a> for ControlBindings {
    fn visit_expr_for_loop(&mut self, loop_: &'a syn::ExprForLoop) {
        use syn::spanned::Spanned;

        if let syn::Pat::Ident(pattern) = &*loop_.pat {
            self.loops.push(ForBinding {
                name: pattern.ident.to_string(),
                start: loop_.span().byte_range().start,
                identifier: pattern.ident.span().byte_range(),
                iterable: loop_.expr.span().byte_range(),
            });
        }
        syn::visit::visit_expr_for_loop(self, loop_);
    }

    fn visit_expr_match(&mut self, expr: &'a syn::ExprMatch) {
        use syn::spanned::Spanned;

        let arms = expr
            .arms
            .iter()
            .map(|arm| {
                let syn::Pat::TupleStruct(pat) = &arm.pat else {
                    return None;
                };
                if pat.elems.len() != 1 {
                    return None;
                }
                let constructor = pat.path.get_ident()?.to_string();
                let (name, range) = match pat.elems.first()? {
                    syn::Pat::Ident(p) => (Some(p.ident.to_string()), p.ident.span().byte_range()),
                    syn::Pat::Wild(p) => (None, p.span().byte_range()),
                    _ => return None,
                };
                Some(ArmBinding {
                    constructor,
                    name,
                    range,
                })
            })
            .collect();
        self.matches.push(MatchBinding {
            start: expr.match_token.span.byte_range().start,
            scrutinee: expr.expr.span().byte_range(),
            arms,
        });
        syn::visit::visit_expr_match(self, expr);
    }
}

fn control_bindings(source: &str) -> ControlBindings {
    use syn::visit::Visit;

    let mut bindings = ControlBindings::default();
    if let Ok(file) = syn::parse_file(source) {
        bindings.visit_file(&file);
    }
    bindings
}

fn find_for_binding<'a>(
    source: &str,
    spans: &BTreeMap<NodeId, Vec<&Range<usize>>>,
    bindings: &'a [ForBinding],
    node: NodeId,
    binding: &str,
    iterable: Option<NodeId>,
) -> Option<&'a Range<usize>> {
    if let Some(mapped) = spans.get(&node) {
        // Generated code maps the header to the For itself. Fresh source
        // imports also map the actual binding, independent of the input node.
        return bindings
            .iter()
            .filter(|b| b.name == binding)
            .find(|b| {
                mapped.iter().any(|span| {
                    **span == b.identifier
                        || (span.start <= b.start
                            && span.end >= b.identifier.end
                            && source
                                .get(span.start..b.start)
                                .is_some_and(|prefix| prefix.trim().is_empty()))
                })
            })
            .map(|b| &b.identifier);
    }
    // Older imported sidecars recorded only the exact iterable expression.
    // Recover by its span, never by the binding name or loop order alone.
    let mapped = spans.get(&iterable?)?;
    let mut matched = bindings
        .iter()
        .filter(|b| b.name == binding && mapped.iter().any(|span| **span == b.iterable));
    let first = matched.next()?;
    matched.next().is_none().then_some(&first.identifier)
}

fn find_match_binding<'a>(
    source: &str,
    spans: &BTreeMap<NodeId, Vec<&Range<usize>>>,
    bindings: &'a [MatchBinding],
    node: NodeId,
    scrutinee: Option<&MatchSource>,
) -> Option<&'a MatchBinding> {
    if let Some(mapped) = spans.get(&node)
        && let Some(site) = bindings.iter().find(|b| {
            mapped.iter().any(|span| {
                (span.start == b.start && span.end <= b.scrutinee.start)
                    || (span.start <= b.start
                        && span.end >= b.scrutinee.end
                        && source
                            .get(span.start..b.start)
                            .is_some_and(|p| p.trim().is_empty()))
            })
        })
    {
        return Some(site);
    }
    // Sidecars produced before match headers were mapped contain the
    // scrutinee span only. Reject ambiguous matches instead of using arm order
    // globally or borrowing a coincidentally named binding from another node.
    let scrutinee = scrutinee?;
    let mapped = spans.get(&scrutinee.node)?;
    let mut matched = bindings.iter().filter(|b| {
        mapped.iter().any(|span| **span == b.scrutinee)
            && scrutinee.entry_name.as_ref().is_none_or(|name| {
                source
                    .get(b.scrutinee.clone())
                    .is_some_and(|expr| expr == name)
            })
    });
    let first = matched.next()?;
    matched.next().is_none().then_some(first)
}

fn projection_member(text: &str) -> Option<String> {
    // A Break Struct node can emit more than one distinct projection. The
    // compiler maps the whole expression; use the actual top-level member
    // rather than guessing an output slot by span order.
    let expr = syn::parse_str::<syn::Expr>(text).ok()?;
    let mut inner = &expr;
    loop {
        inner = match inner {
            syn::Expr::Paren(p) => &p.expr,
            syn::Expr::Group(g) => &g.expr,
            syn::Expr::Reference(r) => &r.expr,
            syn::Expr::Field(field) => {
                return Some(match &field.member {
                    syn::Member::Named(name) => name.to_string(),
                    syn::Member::Unnamed(index) => index.index.to_string(),
                });
            }
            _ => return None,
        };
    }
}

struct Query<'a> {
    pin: Pin,
    range: Range<usize>,
    binding: Option<&'a str>,
    restore: bool,
}

// Empty template match arms can compile as Ok(_) or Err(_), avoiding an
// unused local in saved Rust. Restore the binding only in analyzer text and
// translate all query offsets together. No graph or source file is changed.
fn restore_match_patterns<'a>(
    source: &'a str,
    queries: &mut [Query<'_>],
) -> std::borrow::Cow<'a, str> {
    let edits: BTreeMap<_, _> = queries
        .iter()
        .filter(|q| q.restore)
        .filter_map(|q| Some((q.range.start, (q.range.end, q.binding?))))
        .collect();
    if edits.is_empty() {
        return source.into();
    }
    let mut text = String::new();
    let mut offsets = Vec::new();
    let mut last = 0;
    for (start, (end, name)) in edits {
        text.push_str(&source[last..start]);
        text.push_str(name);
        offsets.push((end, text.len() - end));
        last = end;
    }
    text.push_str(&source[last..]);
    let offset = |at| {
        let n = offsets.partition_point(|&(end, _)| end <= at);
        at + n.checked_sub(1).map_or(0, |i| offsets[i].1)
    };
    for q in queries {
        q.range = offset(q.range.start)..offset(q.range.end);
    }
    text.into()
}

#[cfg(feature = "test-support")]
pub fn resolve(
    snapshot: &Snapshot,
    path: &Path,
    source: &str,
    spans: &NodeSpans,
    candidates: &Targets,
) -> anyhow::Result<Types> {
    Ok(resolve_with_nominals(snapshot, path, source, spans, candidates, false)?.0)
}

pub fn resolve_with_nominals(
    snapshot: &Snapshot,
    path: &Path,
    source: &str,
    spans: &NodeSpans,
    candidates: &Targets,
    with_nominals: bool,
) -> anyhow::Result<(Types, Nominals)> {
    let mut queries = Vec::new();
    if candidates
        .values()
        .any(|target| matches!(target, Target::ForItem { .. } | Target::Match { .. }))
    {
        let mut indexed_spans = BTreeMap::<NodeId, Vec<&Range<usize>>>::new();
        for (range, id) in spans.entries() {
            indexed_spans.entry(id).or_default().push(range);
        }
        let bindings = control_bindings(source);
        for (&id, target) in candidates {
            match target {
                Target::ForItem {
                    pin,
                    binding,
                    iterable,
                } => {
                    if let Some(range) = find_for_binding(
                        source,
                        &indexed_spans,
                        &bindings.loops,
                        id,
                        binding,
                        *iterable,
                    ) {
                        // The graph binding can have any supported Rust identifier.
                        queries.push((*pin, range.clone(), Some(binding.as_str()), false));
                    }
                }
                Target::Match {
                    scrutinee,
                    payloads,
                } => {
                    if let Some(site) = find_match_binding(
                        source,
                        &indexed_spans,
                        &bindings.matches,
                        id,
                        scrutinee.as_ref(),
                    ) {
                        for payload in payloads {
                            if let Some(Some(arm)) = site.arms.get(payload.arm)
                                && arm.constructor == payload.constructor
                                && arm.name.as_deref().is_none_or(|name| name == payload.name)
                            {
                                queries.push((
                                    payload.pin,
                                    arm.range.clone(),
                                    Some(payload.name),
                                    arm.name.is_none(),
                                ));
                            }
                        }
                    }
                }
                Target::Expression(_) | Target::Invocation(_) | Target::Fields(_) => {}
            }
        }
    }
    let mut occurrences = BTreeMap::<Pin, (Option<Range<usize>>, Vec<Range<usize>>)>::new();
    for (span, id) in spans.entries() {
        let Some(target) = candidates.get(&id) else {
            continue;
        };
        let range = if matches!(target, Target::Invocation(_)) {
            invocation_range(source, span, id)
        } else {
            expression_range(source, span, id)
        };
        let Some(range) = range else { continue };
        let pin = match target {
            Target::Expression(pin) | Target::Invocation(pin) => *pin,
            Target::Fields(fields) => {
                let Some(name) = projection_member(source.get(range.clone()).unwrap_or("")) else {
                    continue;
                };
                let Some(&pin) = fields.get(&name) else {
                    continue;
                };
                pin
            }
            _ => continue,
        };
        let (definition, uses) = occurrences.entry(pin).or_default();
        if source
            .get(span.clone())
            .is_some_and(|s| s.trim_start().starts_with("let "))
        {
            *definition = Some(range);
        } else if !uses.contains(&range) {
            uses.push(range);
        }
    }
    for (pin, (definition, uses)) in occurrences {
        if let Some(range) = definition {
            // A materialized node always has one value. Its initializer is
            // the source of truth, not every later use of the local.
            queries.push((pin, range, None, false));
        } else {
            // Each-use nodes are allowed to instantiate differently. Query
            // all occurrences before claiming one shared displayed type.
            queries.extend(uses.into_iter().map(|range| (pin, range, None, false)));
        }
    }
    let mut queries: Vec<_> = queries
        .into_iter()
        .map(|(pin, range, binding, restore)| Query {
            pin,
            range,
            binding,
            restore,
        })
        .collect();
    let analysis_source = restore_match_patterns(source, &mut queries);
    let lines = crate::project::SourceLocation::line_starts(&analysis_source);
    let position = |offset: usize| -> Option<Value> {
        let line = lines
            .partition_point(|start| start <= &offset)
            .checked_sub(1)?;
        Some(
            json!({"line":line, "character":analysis_source.get(lines[line]..offset)?.encode_utf16().count()}),
        )
    };
    let mut requests = Vec::new();
    let mut indexed = Vec::new();
    for q in queries {
        let (Some(start), Some(end)) = (position(q.range.start), position(q.range.end)) else {
            continue;
        };
        let range = json!({"start":start,"end":end});
        // Point hover on a declaration returns 'let name: Type'. Range
        // hover on an expression returns its type directly.
        let params = if q.binding.is_some() {
            json!({"position":start})
        } else {
            json!({"position":range})
        };
        requests.push((q.range.start, "textDocument/hover", params));
        let definition_at = if q.binding.is_some() {
            q.range.start
        } else {
            q.range.end
        };
        indexed.push((q.pin, range, q.binding, definition_at));
    }
    if requests.is_empty() {
        return Ok((Types::new(), Nominals::new()));
    }
    let reply = request_pin_batches(snapshot, path, &analysis_source, &requests);
    if reply.is_err() && matches!(analysis_source, std::borrow::Cow::Owned(_)) {
        let _ = snapshot.request_many(path, source, &[]);
    }
    let reply = reply?;
    let mut proof_requests = Vec::new();
    let mut proof_pins = Vec::new();
    let mut found = BTreeMap::<Pin, Option<String>>::new();
    for ((pin, range, binding, definition_at), item) in indexed.into_iter().zip(reply) {
        let ty = (item.get("range") == Some(&range))
            .then(|| match binding {
                Some(name) => binding_hover_type(&item, name),
                None => hover_type(&item),
            })
            .flatten();
        if with_nominals
            && proof_requests.len() < 64
            && ty.as_deref().is_some_and(pin_types::needs_definition)
        {
            proof_requests.push((definition_at, "textDocument/typeDefinition", json!({})));
            proof_pins.push(pin);
        }
        found
            .entry(pin)
            .and_modify(|old| {
                if *old != ty {
                    *old = None;
                }
            })
            .or_insert(ty);
    }
    let mut nominals = Nominals::new();
    if !proof_requests.is_empty()
        && let Ok(replies) = snapshot.request_many(path, &analysis_source, &proof_requests)
    {
        for (pin, reply) in proof_pins.into_iter().zip(replies) {
            let known = pin_types::definition(snapshot, &reply);
            nominals
                .entry(pin)
                .and_modify(|old| {
                    old.string &= known.string;
                    old.vec &= known.vec;
                })
                .or_insert(known);
        }
    }
    if matches!(analysis_source, std::borrow::Cow::Owned(_)) {
        let _ = snapshot.request_many(path, source, &[]);
    }
    nominals.retain(|pin, known| {
        (known.string || known.vec) && found.get(pin).is_some_and(|ty| ty.is_some())
    });
    Ok((
        found
            .into_iter()
            .filter_map(|(p, ty)| Some((p, ty?)))
            .collect(),
        nominals,
    ))
}

// Keep individual LSP requests bounded without silently ignoring the rest
// of a large graph. Each batch uses the same immutable analysis overlay.
fn request_pin_batches(
    snapshot: &Snapshot,
    path: &Path,
    source: &str,
    requests: &[(usize, &str, Value)],
) -> anyhow::Result<Vec<Value>> {
    let mut replies = Vec::with_capacity(requests.len());
    for batch in requests.chunks(128) {
        match snapshot.request_many(path, source, batch) {
            Ok(batch) => replies.extend(batch),
            Err(error) if replies.is_empty() => return Err(error),
            Err(_) => {
                // Keep completed pins; every unobserved occurrence must
                // still look unknown, not accidentally agree with its peers.
                replies.resize(requests.len(), Value::Null);
                break;
            }
        }
    }
    Ok(replies)
}

pub fn is_concrete(ty: &str) -> bool {
    use syn::visit::Visit;
    struct Placeholder(bool);
    impl<'ast> Visit<'ast> for Placeholder {
        fn visit_type_infer(&mut self, _: &'ast syn::TypeInfer) {
            self.0 = true;
        }
    }
    let Ok(ty) = syn::parse_str::<syn::Type>(ty) else {
        return false;
    };
    let mut unknown = Placeholder(false);
    unknown.visit_type(&ty);
    !unknown.0
}

fn binding_hover_type(reply: &Value, expected: &str) -> Option<String> {
    use syn::spanned::Spanned;
    let contents = reply.get("contents")?;
    let text = contents
        .get("value")
        .and_then(Value::as_str)
        .or_else(|| contents.as_str())?;
    let (_, rust) = text.split_once("```rust\n")?;
    let raw = rust.split_once("\n```")?.0.trim().replace("{unknown}", "_");
    let syn::Stmt::Local(local) = syn::parse_str::<syn::Stmt>(&format!("{raw};")).ok()? else {
        return None;
    };
    let syn::Pat::Type(pattern) = local.pat else {
        return None;
    };
    let syn::Pat::Ident(binding) = *pattern.pat else {
        return None;
    };
    if binding.ident != expected || local.init.is_some() {
        return None;
    }
    let ty = raw.get(pattern.ty.span().byte_range())?;
    (ty != "_" && !ty.contains("...")).then(|| ty.to_owned())
}

fn hover_type(reply: &Value) -> Option<String> {
    let contents = reply.get("contents")?;
    let text = contents
        .get("value")
        .and_then(Value::as_str)
        .or_else(|| contents.as_str())?;
    let (head, rest) = text.trim_start().split_once('\n')?;
    let raw = match head.trim() {
        "```rust" => rest.split_once("\n```")?.0.trim(),
        "```text" => {
            let block = rest.split_once("\n```")?.0;
            block
                .lines()
                .find_map(|line| {
                    line.trim()
                        .strip_prefix("Type:")
                        .or_else(|| line.trim().strip_prefix("To type:"))
                })?
                .trim()
        }
        _ => return None,
    };
    let ty = raw.replace("{unknown}", "_");
    if ty == "_" || ty.contains("{closure") || ty.contains("...") {
        return None;
    }
    syn::parse_str::<syn::Type>(&ty).ok()?;
    Some(ty)
}

#[cfg(feature = "test-support")]
impl Analysis {
    pub fn wait_for_request(&mut self, timeout: std::time::Duration) -> anyhow::Result<bool> {
        let Some((generation, job)) = self.pending.take() else {
            return Ok(false);
        };
        let reply = job.recv_timeout(timeout)?;
        if generation != self.generation {
            return Ok(false);
        }
        self.types = reply.types;
        self.input_types = reply.input_types;
        Ok(true)
    }
}
