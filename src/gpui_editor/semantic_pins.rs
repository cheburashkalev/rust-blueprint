//! Semantic types of live graph expressions. Facts are never written into a graph.
use super::{Editor, Graph, NodeId, pin_palette::{self, Nominal}};
use crate::{
    analyzer::Snapshot,
    compiler::NodeSpans,
    graph::{InferredPins, Kind, LoopKind, Pin, Signal},
};
use gpui::Context;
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
pub(super) struct Analysis {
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
    pub(super) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.requested = false;
        self.types.clear();
        self.input_types.clear();
        self.nominals.clear();
        self.input_nominals.clear();
        // Let one outstanding request finish before queuing the next snapshot.
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

impl Editor {
    #[cfg(test)]
    pub(super) fn pin_analysis_busy(&self) -> bool {
        self.semantic_pins.busy()
    }

    pub(super) fn semantic_wire_hint(&self, pin: Pin) -> Option<&str> {
        self.semantic_pins
            .types
            .get(&pin)
            .map(String::as_str)
            .filter(|ty| is_concrete(ty))
    }

    pub(super) fn pin_nominal(&self, pin: Pin, output: bool) -> Nominal {
        let facts = if output { &self.semantic_pins.nominals } else { &self.semantic_pins.input_nominals };
        facts.get(&pin).copied().unwrap_or_default()
    }

    pub(super) fn entry_parameter_nominal(&self, name: &str) -> Nominal {
        self.graph.nodes.iter().find_map(|(&node, start)| {
            if start.kind != Kind::Start {
                return None;
            }
            let index = start.entry_inputs.iter().position(|entry| entry.name == name)?;
            Some(self.pin_nominal(Pin { node, slot: index + 1 }, true))
        }).unwrap_or_default()
    }

    pub(super) fn graph_pin_types(&self) -> InferredPins {
        let mut types = self.graph
            .inferred_pins_with(&self.semantic_pins.types)
            .unwrap_or_default();
        for (&pin, ty) in &self.semantic_pins.input_types {
            if types.label(pin, false).is_none() {
                types.observe_input(pin, ty.clone());
            }
        }
        types
    }

    pub(super) fn refresh_pin_analysis(&mut self, cx: &mut Context<Self>) {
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
            let Some(node) = self.graph.nodes.get(&pin.node) else { continue };
            if node.kind != Kind::Start
                && (0..node.pin_count(true)).filter(|&i| node.pin(i, true)
                    .is_some_and(|(_, signal)| signal != Signal::Flow)).count() == 1
                && node.pin_declared_type(pin.slot, true).is_some_and(pin_palette::needs_definition)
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
        let local_parameters = function.map(|caller| local_parameter_locations(
            &self.graph, caller, &doc.functions, &doc.source,
        )).unwrap_or_default();
        let parameter_proof = (!local_parameters.is_empty()).then(|| (doc.source.clone(), local_parameters));
        if candidates.is_empty() && constructors.is_empty() && probes.is_none()
            && entry.is_none() && input_sites.is_empty() && calls.is_empty() && parameter_proof.is_none()
        {
            return;
        }
        let mut restore_source = None;
        let (source, spans) = if candidates.is_empty() && constructors.is_empty() && input_sites.is_empty() && calls.is_empty() {
            (doc.source.clone(), NodeSpans::default())
        } else if let Ok(snapshot) = doc.live_snapshot(self.function, &self.graph) {
            snapshot
        } else if let Some((snapshot, targets)) = collection_probe(&self.graph)
            .into_iter().chain(pattern_receiver_probe(&self.graph))
            .find_map(|(sketch, targets)| Some((doc.live_snapshot(self.function, &sketch).ok()?, targets)))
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
                        let (arguments, identities) = resolve_argument_facts(&snapshot, &path, &probe, &spans, &calls);
                        input_types.extend(arguments);
                        input_nominals.extend(identities);
                    }
                    // Do not leave the language server looking at the virtual probe.
                    let _ = snapshot.request_many(&path, &source, &[]);
                }
                let empty_strings =
                    super::empty_string::resolve(&snapshot, &path, &source, &spans, &constructors);
                input_nominals.extend(resolve_nominal_locations(&snapshot, &path, &source, &input_locations));
                let mut changed_overlay = false;
                if let Some((original, locations)) = parameter_proof {
                    input_nominals.extend(resolve_nominal_locations(&snapshot, &path, &original, &locations));
                    changed_overlay = true;
                }
                if let Some((text, locations)) = input_probe {
                    input_nominals.extend(resolve_nominal_locations(&snapshot, &path, &text, &locations));
                    changed_overlay = !locations.is_empty();
                }
                if let Some((original, locations)) = entry {
                    nominals.extend(resolve_nominal_locations(&snapshot, &path, &original, &locations));
                    changed_overlay = true;
                }
                if changed_overlay || restore_source.is_some() {
                    let _ = snapshot.request_many(&path, restore_source.as_deref().unwrap_or(&source), &[]);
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
            self.watch_jobs(cx);
        }
    }

    pub(super) fn poll_pin_analysis(&mut self) -> bool {
        let Some((generation, rx)) = self.semantic_pins.pending.as_ref() else {
            return false;
        };
        let latest = *generation == self.semantic_pins.generation;
        let facts = match rx.try_recv() {
            Ok(facts) => facts,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => AnalysisResult::default(),
        };
        self.semantic_pins.pending = None;
        if latest {
            self.semantic_pins.nominals = facts.nominals;
            let nominal_changed = self.semantic_pins.input_nominals != facts.input_nominals;
            self.semantic_pins.input_nominals = facts.input_nominals;
            if nominal_changed || self.semantic_pins.types != facts.types
                || self.semantic_pins.input_types != facts.input_types
            {
                self.semantic_pins.types = facts.types;
                self.semantic_pins.input_types = facts.input_types;
                self.reload_actions();
            }
            self.apply_empty_strings(facts.empty_strings);
        }
        true
    }

    fn apply_empty_strings(&mut self, ids: BTreeSet<NodeId>) {
        let Some(doc) = &self.document else { return };
        if ids.is_empty() || doc.read_only_reason().is_some() || self.edit_history.can_redo() {
            return;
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
        if changed {
            self.record_change("Use Empty String node", Vec::new());
        }
    }
}

#[derive(Clone, Debug)]
enum Target {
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
struct MatchSource {
    node: NodeId,
    entry_name: Option<String>,
}

#[derive(Clone, Debug)]
struct MatchPayload {
    pin: Pin,
    arm: usize,
    name: &'static str,
    constructor: String,
}

type Targets = BTreeMap<NodeId, Target>;

fn entry_nominal_locations(
    graph: &Graph,
    function: &crate::project::reverse::Function,
    source: &str,
) -> Vec<(Pin, usize)> {
    let Some((&node, start)) = graph.nodes.iter().find(|(_, n)| n.kind == Kind::Start) else {
        return Vec::new();
    };
    let mut candidates = start.entry_inputs.iter().enumerate()
        .filter(|(_, input)| pin_palette::needs_definition(&input.rust_type))
        .peekable();
    if candidates.peek().is_none() {
        return Vec::new();
    }
    let bindings: BTreeMap<_, _> = function.parameter_binding_offsets(source).collect();
    candidates.filter_map(|(index, input)| {
        let offset = *bindings.get(&input.name)?;
        Some((Pin { node, slot: index + 1 }, offset))
    }).take(64).collect()
}

fn local_parameter_locations(
    graph: &Graph,
    caller: &crate::project::reverse::Function,
    functions: &crate::project::reverse::Functions,
    source: &str,
) -> Vec<(Pin, usize)> {
    // Look at the actual declaration, not a possibly incompatible default.
    // This also works for a new local call with its String field still empty.
    let definitions: BTreeMap<_, _> = functions.items.iter().filter_map(|callee| {
        let call = callee.call_from(caller)?;
        (!call.method).then_some((call.path, (callee, call.parameters)))
    }).collect();
    let mut locations = Vec::new();
    for (&id, node) in &graph.nodes {
        let Some(call) = node.function.as_ref().filter(|f| !f.method) else { continue };
        let Some((callee, parameters)) = definitions.get(&call.path) else { continue };
        let offsets: BTreeMap<_, _> = callee.parameter_binding_offsets(source).collect();
        for (i, parameter) in call.parameters.iter().enumerate() {
            if pin_palette::needs_definition(&parameter.rust_type)
                && parameters.get(i).is_some_and(|p| p.name == parameter.name && p.rust_type == parameter.rust_type)
                && let Some(&offset) = offsets.get(&parameter.name)
            {
                locations.push((Pin { node: id, slot: node.kind.inputs().len() + i }, offset));
            }
        }
    }
    locations
}

fn resolve_nominal_locations(
    snapshot: &Snapshot,
    path: &Path,
    source: &str,
    locations: &[(Pin, usize)],
) -> Nominals {
    if locations.is_empty() {
        return Nominals::new();
    }
    let requests: Vec<_> = locations.iter().map(|&(_, offset)| {
        (offset, "textDocument/typeDefinition", json!({}))
    }).collect();
    let Ok(replies) = snapshot.request_many(path, source, &requests) else { return Nominals::new(); };
    locations.iter().zip(replies).filter_map(|(&(pin, _), reply)| {
        let known = pin_palette::definition(&reply);
        (known.string || known.vec).then_some((pin, known))
    }).collect()
}

#[derive(Clone, Copy)]
enum InputSite {
    Binding,
    Assignment,
}

type InputSites = BTreeMap<NodeId, InputSite>;

fn nominal_inputs(graph: &Graph) -> InputSites {
    graph.nodes.iter().filter_map(|(&id, node)| {
        let site = match node.kind {
            Kind::RustLet | Kind::RustLetElse if node.local_binding.is_some() => InputSite::Binding,
            Kind::VariableSet => InputSite::Assignment,
            _ => return None,
        };
        node.pin_declared_type(1, false)
            .is_some_and(pin_palette::needs_definition).then_some((id, site))
    }).take(64).collect()
}

fn nominal_input_probe(graph: &Graph, sites: &InputSites) -> Option<Graph> {
    let linked: BTreeSet<_> = graph.links.iter().map(|link| link.to).collect();
    let missing: Vec<_> = sites.keys().copied().filter(|&id| {
        !linked.contains(&Pin { node: id, slot: 1 })
            && graph.nodes[&id].default_at(1).is_none()
    }).collect();
    if missing.is_empty() {
        return None;
    }
    let mut sketch = graph.clone();
    for id in missing {
        // This placeholder is used only in a temporary rust-analyzer overlay.
        // It exposes the declaration/target's type even if Value has no wire.
        sketch.nodes.get_mut(&id)?.input_defaults.insert(1, "::core::unreachable!()".into());
    }
    Some(sketch)
}

fn input_nominal_locations(source: &str, spans: &NodeSpans, sites: &InputSites) -> Vec<(Pin, usize)> {
    use syn::{Expr, Pat, Stmt, parse::Parser, spanned::Spanned};

    spans.entries().filter_map(|(range, node)| {
        let site = sites.get(&node)?;
        let text = source.get(range.clone())?;
        let stmt = syn::Block::parse_within.parse_str(text).ok()?.pop()?;
        // The declared input belongs to the binding or left-hand side, not to
        // the RHS. A same-spelled, incompatible RHS must not lend it a color.
        let local_range = match (*site, stmt) {
            (InputSite::Binding, Stmt::Local(local)) => {
                let Pat::Type(typed) = local.pat else { return None };
                let Pat::Ident(binding) = *typed.pat else { return None };
                binding.ident.span().byte_range()
            }
            (InputSite::Assignment, Stmt::Expr(Expr::Assign(assign), _)) => match *assign.left {
                Expr::Path(path) if path.qself.is_none() => path.path.segments.last()?.ident.span().byte_range(),
                Expr::Field(field) => field.member.span().byte_range(),
                _ => return None,
            },
            _ => return None,
        };
        Some((Pin { node, slot: 1 }, range.start + local_range.start))
    }).collect()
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
    let incoming: BTreeMap<_, _> = graph.links.iter().map(|link| (link.to, link.from)).collect();
    let mut sketch = graph.clone();
    let mut receivers = Targets::new();
    for (&id, node) in &graph.nodes {
        let Some((receiver, pattern)) = super::canvas::pin_literals::standard_replace_pattern(node) else { continue };
        if node.default_at(pattern).is_some() || incoming.contains_key(&Pin { node: id, slot: pattern }) {
            continue;
        }
        let Some(&from) = incoming.get(&Pin { node: id, slot: receiver }) else { continue };
        let source = &graph.nodes[&from.node];
        if source.kind == Kind::Start || (0..source.pin_count(true)).filter(|&i| {
            source.pin(i, true).is_some_and(|(_, signal)| signal != Signal::Flow)
        }).count() != 1 {
            continue;
        }
        // Temporary text only makes this invocation parseable. Query the
        // original receiver, not the placeholder or the Pattern type.
        sketch.nodes.get_mut(&id)?.set_default(pattern, Some("\"\"".into())).ok()?;
        let target = if source.kind == Kind::RustCallExec {
            Target::Invocation(from)
        } else {
            Target::Expression(from)
        };
        receivers.insert(from.node, target);
    }
    (!receivers.is_empty()).then_some((sketch, receivers))
}

fn candidates(graph: &Graph) -> Targets {
    use syn::parse::Parser;

    let used: BTreeSet<_> = graph.links.iter().map(|link| link.from).collect();
    let mut targets: Targets = graph.nodes.iter().filter_map(|(&id, node)| {
        if node.kind == Kind::Start {
            return None;
        }
        if node.kind == Kind::BreakStruct {
            let fields: BTreeMap<_, _> = node.struct_fields.iter().enumerate().filter_map(|(slot, field)| {
                let pin = Pin { node: id, slot };
                used.contains(&pin).then_some((field.name.clone(), pin))
            }).collect();
            return (!fields.is_empty()).then_some((id, Target::Fields(fields)));
        }
        // NodeSpans identify a node, not an output. A single data output
        // remains unambiguous even when the node also has an Exec output.
        let mut values = (0..node.pin_count(true))
            .filter(|&slot| node.pin(slot, true).is_some_and(|(_, signal)| signal != Signal::Flow));
        let pin = Pin { node: id, slot: values.next()? };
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
        (node.function.is_some() || node.syntax.is_some()
            || raw.is_none_or(|ty| !is_concrete(ty)))
            .then_some((id, if node.kind == Kind::RustCallExec {
                Target::Invocation(pin)
            } else { Target::Expression(pin) }))
    }).collect();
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

struct CallArguments {
    name: String,
    method: bool,
    count: usize,
    inputs: Vec<(usize, usize)>,
}

fn contextual_arguments(graph: &Graph) -> BTreeMap<NodeId, CallArguments> {
    use syn::visit::Visit;
    // The filter only decides what to ask rust-analyzer about. A short
    // capitalized type or impl parameter is never substituted by spelling.
    struct NeedsContext<'a>(&'a [String], bool);
    impl<'ast> Visit<'ast> for NeedsContext<'_> {
        fn visit_type_path(&mut self, path: &'ast syn::TypePath) {
            if path.qself.is_some() || path.path.get_ident().is_some_and(|name| {
                let name = name.to_string();
                name == "Self" || self.0.contains(&name) || (name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase())
            }) {
                self.1 = true;
            }
            syn::visit::visit_type_path(self, path);
        }
        fn visit_type_infer(&mut self, _: &'ast syn::TypeInfer) {
            self.1 = true;
        }
    }
    graph.nodes.iter().filter_map(|(&id, node)| {
        let f = node.function.as_ref()?;
        let name = syn::parse_str::<syn::ExprPath>(&f.path).ok()?.path.segments.last()?.ident.to_string();
        let first = node.kind.inputs().len();
        use syn::parse::Parser;
        let signature = |input: syn::parse::ParseStream<'_>| {
            let _: syn::Visibility = input.parse()?;
            input.parse::<syn::Signature>()
        };
        let parameters = signature.parse_str(f.docs.signature.trim().trim_end_matches([',', ';']))
            .ok().map(|s| s.generics.type_params().map(|p| p.ident.to_string()).collect::<Vec<_>>())
            .unwrap_or_default();
        let inputs: Vec<_> = f.parameters.iter().enumerate().filter_map(|(i, p)| {
            if p.name == "self" {
                return None; // the part already carried by the receiver wire
            }
            let ty = syn::parse_str::<syn::Type>(&p.rust_type).ok()?;
            let mut needs = NeedsContext(&parameters, false);
            needs.visit_type(&ty);
            needs.1.then_some((i, first + i))
        }).collect();
        (!inputs.is_empty()).then_some((id, CallArguments {
            name, method: f.method, count: f.parameters.len(), inputs,
        }))
    }).collect()
}

fn invocation_range(source: &str, span: &Range<usize>, id: NodeId) -> Option<Range<usize>> {
    use syn::{Expr, Stmt, spanned::Spanned};
    expression_range(source, span, id).or_else(|| {
        // Exec calls can discard their return value. Hover the invocation,
        // not the semicolon, even if no wire consumes the value yet.
        let Stmt::Expr(expr @ (Expr::Call(_) | Expr::MethodCall(_)), Some(_)) =
            syn::parse_str::<Stmt>(source.get(span.clone())?).ok()? else { return None };
        let local = expr.span().byte_range();
        Some(span.start + local.start..span.start + local.end)
    })
}

fn argument_ranges(source: &str, span: &Range<usize>, id: NodeId, call: &CallArguments) -> Option<Vec<(Pin, Range<usize>)>> {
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
        Expr::Call(c) if !call.method && matches!(&*c.func,
            Expr::Path(p) if p.path.segments.last().is_some_and(|seg| seg.ident == call.name.as_str())) => c.args.iter().collect(),
        _ => return None,
    };
    if arguments.len() != call.count {
        return None;
    }
    Some(call.inputs.iter().filter_map(|&(index, slot)| {
        let local = arguments.get(index)?.span().byte_range();
        Some((Pin { node: id, slot }, range.start + local.start..range.start + local.end))
    }).collect())
}

fn resolve_argument_facts(
    snapshot: &Snapshot, path: &Path, source: &str, spans: &NodeSpans, calls: &BTreeMap<NodeId, CallArguments>,
) -> (Types, Nominals) {
    let mut by_pin = BTreeMap::<Pin, BTreeSet<(usize, usize)>>::new();
    for (span, id) in spans.entries() {
        if let Some(call) = calls.get(&id)
            && let Some(ranges) = argument_ranges(source, span, id, call)
        {
            for (pin, range) in ranges {
                by_pin.entry(pin).or_default().insert((range.start, range.end));
            }
        }
    }
    let lines = crate::project::SourceLocation::line_starts(source);
    let position = |offset: usize| -> Option<Value> {
        let line = lines.partition_point(|start| *start <= offset).checked_sub(1)?;
        Some(json!({"line":line, "character":source.get(lines[line]..offset)?.encode_utf16().count()}))
    };
    let mut requests = Vec::new();
    let mut checks = Vec::new();
    for (pin, ranges) in by_pin {
        for (a, b) in ranges {
            let (Some(start), Some(end)) = (position(a), position(b)) else { continue };
            let range = json!({"start":start, "end":end});
            requests.push((a, "textDocument/hover", json!({"position":range})));
            checks.push((pin, range, b));
        }
    }
    if requests.is_empty() {
        return (Types::new(), Nominals::new());
    }
    let Ok(replies) = request_pin_batches(snapshot, path, source, &requests) else { return (Types::new(), Nominals::new()) };
    let mut found = BTreeMap::<Pin, Option<String>>::new();
    let mut definitions = Vec::new();
    let mut identity_pins = Vec::new();
    for ((pin, range, definition_at), reply) in checks.into_iter().zip(replies) {
        let ty = (reply.get("range") == Some(&range)).then(|| hover_type(&reply)).flatten();
        if ty.as_deref().is_some_and(pin_palette::needs_definition) {
            definitions.push((definition_at, "textDocument/typeDefinition", json!({})));
            identity_pins.push(pin);
        }
        found.entry(pin).and_modify(|old| { if *old != ty { *old = None; } }).or_insert(ty);
    }
    let types: Types = found.into_iter().filter_map(|(p, ty)| Some((p, ty?))).collect();
    let mut identities = Nominals::new();
    if !definitions.is_empty()
        && let Ok(replies) = request_pin_batches(snapshot, path, source, &definitions)
    {
        for (pin, reply) in identity_pins.into_iter().zip(replies) {
            let proof = pin_palette::definition(&reply);
            identities.entry(pin).and_modify(|old| {
                old.string &= proof.string;
                old.vec &= proof.vec;
            }).or_insert(proof);
        }
        identities.retain(|pin, proof| types.contains_key(pin) && (proof.string || proof.vec));
    }
    (types, identities)
}

enum Probe {
    Expression(String),
    EntryFor { parameter: String, pattern: String },
}

fn detached_probes(graph: &Graph) -> Vec<(Pin, Probe)> {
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
                && node.function.is_some() && node.pin_count(true) == 1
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

pub(super) fn expression_range(
    source: &str,
    span: &Range<usize>,
    id: NodeId,
) -> Option<Range<usize>> {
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
            syn::Expr::Field(field) => return Some(match &field.member {
                syn::Member::Named(name) => name.to_string(),
                syn::Member::Unnamed(index) => index.index.to_string(),
            }),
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

#[cfg(test)]
fn resolve(
    snapshot: &Snapshot,
    path: &Path,
    source: &str,
    spans: &NodeSpans,
    candidates: &Targets,
) -> anyhow::Result<Types> {
    Ok(resolve_with_nominals(snapshot, path, source, spans, candidates, false)?.0)
}

fn resolve_with_nominals(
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
        let Some(target) = candidates.get(&id) else { continue };
        let range = if matches!(target, Target::Invocation(_)) {
            invocation_range(source, span, id)
        } else {
            expression_range(source, span, id)
        };
        let Some(range) = range else { continue };
        let pin = match target {
            Target::Expression(pin) | Target::Invocation(pin) => *pin,
            Target::Fields(fields) => {
                let Some(name) = projection_member(source.get(range.clone()).unwrap_or("")) else { continue };
                let Some(&pin) = fields.get(&name) else { continue };
                pin
            }
            _ => continue,
        };
        let (definition, uses) = occurrences.entry(pin).or_default();
        if source.get(span.clone()).is_some_and(|s| s.trim_start().starts_with("let ")) {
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
    let mut queries: Vec<_> = queries.into_iter()
        .map(|(pin, range, binding, restore)| Query { pin, range, binding, restore })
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
        let definition_at = if q.binding.is_some() { q.range.start } else { q.range.end };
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
        if with_nominals && proof_requests.len() < 64
            && ty.as_deref().is_some_and(pin_palette::needs_definition)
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
            let known = pin_palette::definition(&reply);
            nominals.entry(pin).and_modify(|old| {
                old.string &= known.string;
                old.vec &= known.vec;
            }).or_insert(known);
        }
    }
    if matches!(analysis_source, std::borrow::Cow::Owned(_)) {
        let _ = snapshot.request_many(path, source, &[]);
    }
    nominals.retain(|pin, known| (known.string || known.vec)
        && found.get(pin).is_some_and(|ty| ty.is_some()));
    Ok((found.into_iter().filter_map(|(p, ty)| Some((p, ty?))).collect(), nominals))
}

// Keep individual LSP requests bounded without silently ignoring the rest
// of a large graph. Each batch uses the same immutable analysis overlay.
fn request_pin_batches(
    snapshot: &Snapshot, path: &Path, source: &str, requests: &[(usize, &str, Value)],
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

pub(super) fn is_concrete(ty: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context as _, Result};
    use std::{fs, time::Duration};

    // rust-analyzer versions differ in whether the default allocator is explicit
    // in rendered types. Keep the server's real spelling in the application.
    fn comparable(ty: &str) -> String {
        ty.replace(", Global>", ">").replace(",Global>", ">")
    }

    #[test]
    fn expression_ranges_keep_the_whole_expression_and_reject_other_bindings() -> Result<()> {
        let source = " // 🦀\n let v7 = { let input = 3_i64; input * 2 }; ";
        let start = source.find(" let v7").context("binding")?;
        let span = start..source.len();
        let range = expression_range(source, &span, NodeId(7)).context("expression")?;
        assert_eq!(&source[range], "{ let input = 3_i64; input * 2 }");
        assert!(expression_range(source, &span, NodeId(8)).is_none());
        Ok(())
    }

    #[test]
    fn rust_analyzer_finds_real_types_in_a_shared_snapshot() -> Result<()> {
        let source = concat!(
            "struct Record { value: Alias }\n",
            "type Alias = u16;\n",
            "mod custom { pub struct String; impl String { pub fn new() -> u16 { 2 } } }\n",
            "fn twice<T: Copy>(x: T) -> (T, T) { (x, x) }\n",
            "fn main() {\n",
            "    let _string = String::new();\n",
            "    let _vec = Vec::<i64>::new();\n",
            "    let _math = 3_i64 + 2_i64;\n",
            "    let b = Record { value: 7 };\n",
            "    let _inner = b.value;\n",
            "    let _custom = custom::String::new();\n",
            "    let _generic = twice(true);\n",
            "    let _unit = drop(0u8);\n",
            "    let _unknown = not_declared();\n",
            "    let _incomplete = Vec::new();\n",
            "}\n"
        );
        let dir = tempfile::tempdir()?;
        crate::project::write_project(source, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let mut analyzer = super::super::analyzer::Analyzer::default();
        let snapshot = analyzer.snapshot(&path, source, 1)?;
        let mut spans = NodeSpans::default();
        let mut targets = BTreeMap::new();
        let cases: [(&str, Option<&str>); 9] = [
            ("String::new()", Some("String")),
            ("Vec::<i64>::new()", Some("Vec<i64>")),
            ("3_i64 + 2_i64", Some("i64")),
            ("b.value", Some("u16")),
            ("custom::String::new()", Some("u16")),
            ("twice(true)", Some("(bool, bool)")),
            ("drop(0u8)", Some("()")),
            ("not_declared()", None),
            ("Vec::new()", Some("Vec<_>")),
        ];
        for (index, (expr, _)) in cases.into_iter().enumerate() {
            let start = source.find(expr).with_context(|| expr.to_owned())?;
            let id = NodeId(u32::try_from(index)?);
            spans.insert(start..start + expr.len(), id);
            targets.insert(id, Target::Expression(Pin { node: id, slot: 0 }));
        }
        let types = resolve(&snapshot, &path, source, &spans, &targets)?;
        for (index, (expr, expected)) in cases.into_iter().enumerate() {
            let pin = Pin {
                node: NodeId(u32::try_from(index)?),
                slot: 0,
            };
            assert_eq!(
                types.get(&pin).map(String::as_str).map(comparable),
                expected.map(str::to_string),
                "{expr}: {types:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn palette_proves_std_string_and_vec_but_not_their_namesakes() -> Result<()> {
        let source = r#"
mod custom {
    pub struct String;
    pub struct Vec<T>(pub T);
    fn custom_signature(text: String, vector: Vec<i64>) {}
}
fn standard_signature(text: String, vector: Vec<i64>) {}
fn main() {
    let standard = String::new();
    let fake = custom::String;
    let vector = Vec::<i64>::new();
    let alternative = custom::Vec(1_i64);
    let packed = vec![String::new()];
    let array = [String::new()];
    std::hint::black_box(standard);
    std::hint::black_box(fake);
    std::hint::black_box(vector);
    std::hint::black_box(alternative);
    std::hint::black_box(packed);
    std::hint::black_box(array);
}
"#;
        let dir = tempfile::tempdir()?;
        crate::project::write_project(source, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let mut analyzer = super::super::analyzer::Analyzer::default();
        let snapshot = analyzer.snapshot(&path, source, 1)?;
        let mut spans = NodeSpans::default();
        let mut targets = Targets::new();
        let cases = [
            ("standard", Some(pin_palette::STRING)),
            ("fake", None),
            ("vector", Some(pin_palette::INT64)),
            ("alternative", None),
            ("packed", Some(pin_palette::STRING)),
            ("array", Some(pin_palette::STRING)),
        ];
        for (i, (value, _)) in cases.iter().enumerate() {
            let start = source.find(&format!("black_box({value})")).context("value")? + "black_box(".len();
            let id = NodeId(i.try_into()?);
            spans.insert(start..start + value.len(), id);
            targets.insert(id, Target::Expression(Pin { node: id, slot: 0 }));
        }
        let (types, identities) = resolve_with_nominals(&snapshot, &path, source, &spans, &targets, true)?;
        for (i, (name, expected)) in cases.into_iter().enumerate() {
            let pin = Pin { node: NodeId(i.try_into()?), slot: 0 };
            let raw = types.get(&pin).with_context(|| format!("unresolved type of {name}"))?;
            let nominal = identities.get(&pin).copied().unwrap_or_default();
            assert_eq!(pin_palette::tone(raw, nominal).map(|tone| tone.rgb), expected,
                "{name}: {raw}, {nominal:?}");
        }
        let functions = crate::project::reverse::Functions::parse(source)?;
        for (name, expected) in [("standard_signature", 2), ("custom::custom_signature", 0)] {
            let function = functions.items.iter().find(|f| f.name == name).context(name)?;
            let mut graph = Graph::empty();
            graph.set_entry_inputs(function.entry_inputs.clone());
            let locations = entry_nominal_locations(&graph, function, source);
            assert_eq!(locations.len(), 2, "{name}");
            let identities = resolve_nominal_locations(&snapshot, &path, source, &locations);
            assert_eq!(identities.len(), expected, "{name}: {identities:?}");
        }
        Ok(())
    }

    #[test]
    fn palette_resolves_typed_binding_and_assignment_even_with_value_unplugged() -> Result<()> {
        let source = r#"
mod custom {
    pub struct String;
    pub fn inner() {
        let mut frame: String = String;
        frame = String;
        std::hint::black_box(frame);
    }
}
fn main() {
    let mut frame: String = String::new();
    frame = String::from("next");
    let option: Option<i64> = None;
    std::hint::black_box((frame, option));
}
"#;
        let dir = tempfile::tempdir()?;
        crate::project::write_project(source, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let document = super::super::document::Document::open(&path)?;
        let saved = std::fs::read_to_string(&path)?;
        let mut analyzer = super::super::analyzer::Analyzer::default();
        let snapshot = analyzer.snapshot(&path, &saved, 1)?;
        for (name, count) in [("main", 2), ("custom::inner", 0)] {
            let index = document.functions.items.iter().position(|f| f.name == name).context(name)?;
            let mut graph = document.select_graph(index)?;
            assert_eq!(nominal_inputs(&graph).len(), 1, "imported declaration in {name}");
            // A Set created through the visual variable picker retains its type
            // metadata in the saved graph; a source-imported Set doesn't yet.
            let set = graph.nodes.values_mut().find(|n| n.kind == Kind::VariableSet).context("Set assignment")?;
            set.syntax.as_mut().context("Set syntax")?.rust_type = Some("String".into());
            let sites = nominal_inputs(&graph);
            assert_eq!(sites.len(), 2, "{name}");
            for unplug in [false, true] {
                let sketch = if unplug {
                    graph.links.retain(|link| link.to.slot != 1 || !sites.contains_key(&link.to.node));
                    nominal_input_probe(&graph, &sites).context("analysis-only input defaults")?
                } else {
                    graph.clone()
                };
                let (text, spans) = document.live_snapshot(index, &sketch)?;
                let locations = input_nominal_locations(&text, &spans, &sites);
                assert_eq!(locations.len(), 2, "{name}, unplugged: {unplug}\n{text}");
                let facts = resolve_nominal_locations(&snapshot, &path, &text, &locations);
                assert_eq!(facts.len(), count, "{name}, unplugged: {unplug}: {facts:?}");
                for (&node, _) in &sites {
                    let expected = graph.nodes[&node].pin_declared_type(1, false).context("value type")?;
                    let actual = facts.get(&Pin { node, slot: 1 }).copied().unwrap_or_default();
                    assert_eq!(pin_palette::tone(expected, actual).map(|tone| tone.rgb),
                               (count > 0).then_some(pin_palette::STRING));
                }
            }
        }
        assert_eq!(std::fs::read_to_string(&path)?, saved);
        Ok(())
    }

    #[test]
    fn source_import_and_manual_expression_share_semantic_pin_types() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let text = "fn main() { let value = String::new(); std::hint::black_box(value); }";
        crate::project::write_project(text, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let doc = super::super::Document::open(&path)?;
        let graph = doc.select_graph(0)?;
        let node = graph
            .nodes
            .iter()
            .find(|(_, node)| {
                node.kind == Kind::RustFunctionResult
                    && node.syntax.as_ref().is_some_and(|s| {
                        s.fragments
                            .iter()
                            .any(|fragment| fragment.contains("String::new"))
                    })
            })
            .map(|(&id, _)| id)
            .context("imported String::new()")?;
        let (source, spans) = doc.live_snapshot(0, &graph)?;
        let targets = candidates(&graph);
        assert!(targets.contains_key(&node));
        let mut analyzer = super::super::analyzer::Analyzer::default();
        let snapshot = analyzer.snapshot(&path, &source, 1)?;
        let types = resolve(&snapshot, &path, &source, &spans, &targets)?;
        let pin = Pin { node, slot: 0 };
        assert_eq!(types.get(&pin).map(String::as_str), Some("String"));
        assert_eq!(
            graph.inferred_pins_with(&types)?.label(pin, true),
            Some("String")
        );
        Ok(())
    }

    #[test]
    fn match_payloads_are_inferred_in_their_own_imported_arms() -> Result<()> {
        let text = r#"
type Result<T> = std::result::Result<u8, T>;
type Maybe<T> = std::option::Option<T>;
fn demo<T>(outer: Result<T>, inner: Result<bool>, optional: &Maybe<u32>) {
    match outer {
        Ok(value) => {
            match inner {
                Err(error) => {},
                Ok(value) => {},
            }
        },
        Err(error) => {},
    }
    match optional {
        None => {},
        Some(value) => {},
    }
    match missing() {
        Ok(value) => {},
        Err(error) => {},
    }
}
"#;
        let dir = tempfile::tempdir()?;
        crate::project::write_project(text, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let doc = super::super::Document::open(&path)?;
        let function = doc
            .functions
            .items
            .iter()
            .position(|f| f.name == "demo")
            .context("demo")?;
        let graph = doc.select_graph(function)?;
        let (source, spans) = doc.live_snapshot(function, &graph)?;
        let targets = candidates(&graph);
        let mut analyzer = super::super::analyzer::Analyzer::default();
        let snapshot = analyzer.snapshot(&path, &source, 1)?;
        let types = resolve(&snapshot, &path, &source, &spans, &targets)?;
        let mut older = NodeSpans::default();
        for (range, id) in spans.entries() {
            if !matches!(targets.get(&id), Some(Target::Match { .. })) {
                older.insert(range.clone(), id);
            }
        }
        let old_types = resolve(&snapshot, &path, &source, &older, &targets)?;
        let outputs: Vec<_> = targets
            .values()
            .filter_map(|t| {
                let Target::Match { payloads, .. } = t else {
                    return None;
                };
                Some(
                    payloads
                        .iter()
                        .map(|p| {
                            let ty = types.get(&p.pin).map(String::as_str);
                            assert_eq!(
                                ty,
                                old_types.get(&p.pin).map(String::as_str),
                                "old match spans"
                            );
                            ty
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            outputs,
            vec![
                vec![Some("u8"), Some("T")],
                vec![Some("bool"), Some("u8")],
                vec![Some("&u32")],
                vec![None, None],
            ]
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses native GPUI, rust-analyzer, and cached crossterm in a scratch project"]
    fn native_match_result_shows_crossterm_payloads_and_updates_connected_print() -> Result<()> {
        use crate::graph::{Link, NODE_TEMPLATES, Node, RustAction};
        use gpui::{AnyWindowHandle, AppContext, WindowOptions};
        let dir = tempfile::tempdir()?;
        let mut setup = crate::dependencies::CargoSetup::default();
        setup.dependencies.insert(
            "crossterm".into(),
            crate::dependencies::Dependency {
                version: "=0.29.0".into(),
                features: vec!["events".into()],
                default_features: true,
            },
        )?;
        crate::project::write_project(
            r#"
fn main() {}
fn scripted_read() -> std::io::Result<crossterm::event::Event> {
    Err(std::io::Error::other("controlled IO failure"))
}
type Result<T> = std::result::Result<crossterm::event::Event, T>;
fn custom_read() -> Result<u16> { Err(42) }
"#,
            dir.path(),
            &setup,
        )?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            move |cx, handle| {
                handle.update(cx, |e, _, cx| -> Result<()> {
                    e.install_document(super::super::Document::open(&path)?, Some(0))?;
                    let mut read = Node::new(Kind::RustExpr);
                    read.value = "crossterm::event::read()".into();
                    let read = e.graph.place(read, [50., 50.])?;
                    let template = NODE_TEMPLATES
                        .as_ref()
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                        .iter()
                        .find(|t| t.label == "Match Result")
                        .context("Match Result")?;
                    let mut node = template.node.clone();
                    node.value.clear(); // no unwired fallback in this fixture
                    let match_ = e.graph.place(node, [360., 80.])?;
                    let (scrutinee, value, error) = (
                        Pin {
                            node: match_,
                            slot: 1,
                        },
                        Pin {
                            node: match_,
                            slot: 3,
                        },
                        Pin {
                            node: match_,
                            slot: 4,
                        },
                    );
                    let source = Link {
                        from: Pin {
                            node: read,
                            slot: 0,
                        },
                        to: scrutinee,
                    };
                    e.graph.connect(Link {
                        from: Pin {
                            node: NodeId(0),
                            slot: 0,
                        },
                        to: Pin {
                            node: match_,
                            slot: 0,
                        },
                    })?;
                    e.graph.connect(source)?;
                    e.record_change("Add library Result match", Vec::new());
                    let rendered = e.live_source()?;
                    assert!(rendered.contains("Err(_)"), "No Err body yet: {rendered}");
                    let complete = |e: &mut Editor, cx: &mut Context<Editor>| -> Result<()> {
                        e.refresh_pin_analysis(cx);
                        let limit = std::time::Instant::now() + Duration::from_secs(85);
                        while e.semantic_pins.busy() {
                            e.poll_pin_analysis();
                            anyhow::ensure!(std::time::Instant::now() < limit, "Analyzer timeout");
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Ok(())
                    };
                    let display = |e: &Editor, pin, out| -> Result<String> {
                        Ok(
                            super::super::pin_display::PinViews::new(e, &e.graph_pin_types())
                                .get(pin, out)
                                .context("visible pin")?
                                .type_text()
                                .into(),
                        )
                    };
                    complete(e, cx)?;
                    assert!(display(e, scrutinee, false)?.contains("Event"));
                    assert_eq!(display(e, value, true)?, "Event");
                    let io_name = display(e, error, true)?;
                    assert!(
                        matches!(io_name.as_str(), "Error" | "std::io::Error"),
                        "{io_name}"
                    );
                    assert_eq!(
                        e.live_source()?,
                        rendered,
                        "analysis cannot rewrite generated Rust"
                    );

                    let print = e.graph.place(Node::new(Kind::Print), [680., 110.])?;
                    let print_exec = Pin {
                        node: print,
                        slot: 0,
                    };
                    let print_value = Pin {
                        node: print,
                        slot: 1,
                    };
                    let err_flow = Link {
                        from: Pin {
                            node: match_,
                            slot: 2,
                        },
                        to: print_exec,
                    };
                    let mut key_check = Node::new(Kind::RustExpr);
                    key_check.value = "input.is_key_press()".into();
                    let key_check = e.graph.place(key_check, [650., 0.])?;
                    let evaluate = e.graph.place(
                        Node::new(Kind::RustAction(RustAction::Evaluate(true))),
                        [850., 0.],
                    )?;
                    e.graph.connect(Link {
                        from: value,
                        to: Pin {
                            node: key_check,
                            slot: 0,
                        },
                    })?;
                    e.graph.connect(Link {
                        from: Pin {
                            node: key_check,
                            slot: 0,
                        },
                        to: Pin {
                            node: evaluate,
                            slot: 1,
                        },
                    })?;
                    e.graph.connect(Link {
                        from: Pin {
                            node: match_,
                            slot: 1,
                        },
                        to: Pin {
                            node: evaluate,
                            slot: 0,
                        },
                    })?;
                    e.graph.connect(err_flow)?;
                    e.graph.connect(Link {
                        from: error,
                        to: print_value,
                    })?;
                    e.graph.nodes.get_mut(&read).context("event read")?.value =
                        "scripted_read()".into();
                    e.record_change("Print error in its own arm", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(display(e, error, true)?, io_name);
                    assert_eq!(display(e, print_value, false)?, io_name);
                    let code = e.live_source()?;
                    assert!(code.contains("Err(error)"), "{code}");
                    let mut wrong_arm = e.graph.clone();
                    wrong_arm.links.retain(|l| *l != err_flow);
                    wrong_arm.connect(Link {
                        from: Pin {
                            node: match_,
                            slot: 1,
                        },
                        to: print_exec,
                    })?;
                    let bad = e
                        .document
                        .as_ref()
                        .context("document")?
                        .preview(0, &wrong_arm)
                        .err()
                        .context("error payload must not compile in Ok")?;
                    assert!(format!("{bad:#}").contains("only available inside its own arm"));

                    e.graph.nodes.get_mut(&read).context("event read")?.value =
                        "custom_read()".into();
                    e.record_change("Use a different Result alias", Vec::new());
                    assert_eq!(display(e, error, true)?, "?");
                    complete(e, cx)?;
                    assert_eq!(display(e, value, true)?, "Event");
                    assert_eq!(display(e, error, true)?, "u16");
                    assert_eq!(display(e, print_value, false)?, "u16");
                    e.graph.links.retain(|l| *l != source);
                    e.record_change("Disconnect scrutinee", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(display(e, error, true)?, "?");
                    assert_eq!(display(e, print_value, false)?, "?");
                    e.history(false);
                    complete(e, cx)?;
                    assert_eq!(display(e, error, true)?, "u16");
                    e.history(false);
                    complete(e, cx)?;
                    assert_eq!(display(e, error, true)?, io_name);

                    // Run the scratch source via Cargo without invoking the
                    // real blocking terminal read. This proves the std alias
                    // has a real std::io::Error flowing into Print.
                    fs::write(&path, code)?;
                    let output = std::process::Command::new("cargo")
                        .args(["run", "--offline", "--quiet"])
                        .current_dir(dir.path())
                        .env("CARGO_TARGET_DIR", dir.path().join("target"))
                        .output()?;
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    assert_eq!(
                        String::from_utf8(output.stdout)?.trim(),
                        "controlled IO failure"
                    );
                    Ok(())
                })??;
                let window: AnyWindowHandle = handle.into();
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                Ok(())
            },
        )
    }

    #[test]
    fn for_item_types_follow_rust_iteration_in_imported_loops() -> Result<()> {
        let text = r#"
struct Bag<A, B>(A, B);
impl<A, B> IntoIterator for Bag<A, B> {
    type Item = B;
    type IntoIter = std::iter::Once<B>;
    fn into_iter(self) -> Self::IntoIter { std::iter::once(self.1) }
}
fn demo<T>(generic: impl IntoIterator<Item = T>) {
    let mut items = vec![7_i64, 10];
    for shared in &items {}
    'named: for unique in &mut items {}
    for owned in items {}
    for arr in &[1_u8, 2] {}
    for range in 0_u16..12 {}
    for adapter in [1_i64].iter().enumerate() {}
    for custom in Bag(false, 3_u32) {}
    for generic_item in generic {}
    for unresolved in no_such_function() {}
    for same in [true] { for same in &["nested"] {} }
}
"#;
        let dir = tempfile::tempdir()?;
        crate::project::write_project(text, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let doc = super::super::Document::open(&path)?;
        let function = doc
            .functions
            .items
            .iter()
            .position(|f| f.name == "demo")
            .context("demo")?;
        let graph = doc.select_graph(function)?;
        let (source, spans) = doc.live_snapshot(function, &graph)?;
        let targets = candidates(&graph);
        let mut analyzer = super::super::analyzer::Analyzer::default();
        let snapshot = analyzer.snapshot(&path, &source, 1)?;
        let types = resolve(&snapshot, &path, &source, &spans, &targets)?;
        // Old sidecars from source import mapped the iterable but not the For itself.
        let mut old_spans = NodeSpans::default();
        for (range, id) in spans.entries() {
            if !matches!(targets.get(&id), Some(Target::ForItem { .. })) {
                old_spans.insert(range.clone(), id);
            }
        }
        let from_old_spans = resolve(&snapshot, &path, &source, &old_spans, &targets)?;
        let expected = BTreeMap::from([
            ("shared", Some("&i64")),
            ("unique", Some("&mut i64")),
            ("owned", Some("i64")),
            ("arr", Some("&u8")),
            ("range", Some("u16")),
            ("adapter", Some("(usize, &i64)")),
            ("custom", Some("u32")),
            ("generic_item", Some("T")),
            ("unresolved", None),
        ]);
        let mut same = Vec::new();
        let mut checked = 0;
        for target in targets.values() {
            let Target::ForItem { pin, binding, .. } = target else {
                continue;
            };
            let ty = types.get(pin).map(String::as_str);
            assert_eq!(ty, from_old_spans.get(pin).map(String::as_str), "{binding}");
            if binding == "same" {
                same.push(ty);
            } else {
                assert_eq!(ty, expected[binding.as_str()], "{binding}: {types:?}");
                checked += 1;
            }
        }
        assert_eq!(checked, expected.len());
        assert_eq!(same, [Some("bool"), Some("&&str")]);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses native GPUI and rust-analyzer against a scratch Cargo project"]
    fn native_for_item_tracks_live_iterable_and_remains_scoped_to_body() -> Result<()> {
        use crate::graph::{Link, Node};
        use gpui::{AnyWindowHandle, AppContext, WindowOptions};
        let dir = tempfile::tempdir()?;
        crate::project::write_project(
            "fn main() {}\nfn detached(items: &Vec<i64>) {}\n",
            dir.path(),
            &Default::default(),
        )?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            move |cx, handle| {
                handle.update(cx, |e, _, cx| -> Result<()> {
                    e.install_document(super::super::Document::open(&path)?, Some(0))?;
                    let mut raw = Node::new(Kind::RustExpr);
                    raw.value = "&vec![3_i64, 4_i64]".into();
                    let value = e.graph.place(raw, [95., 60.])?;
                    let loop_ = e
                        .graph
                        .place(Node::new(Kind::Loop(LoopKind::For, false)), [350., 90.])?;
                    let (exec, iterable, body, then, item) = (
                        Pin {
                            node: loop_,
                            slot: 0,
                        },
                        Pin {
                            node: loop_,
                            slot: 1,
                        },
                        Pin {
                            node: loop_,
                            slot: 0,
                        },
                        Pin {
                            node: loop_,
                            slot: 1,
                        },
                        Pin {
                            node: loop_,
                            slot: 2,
                        },
                    );
                    let wire = Link {
                        from: Pin {
                            node: value,
                            slot: 0,
                        },
                        to: iterable,
                    };
                    e.graph.connect(Link {
                        from: Pin {
                            node: NodeId(0),
                            slot: 0,
                        },
                        to: exec,
                    })?;
                    e.graph.connect(wire)?;
                    e.record_change("Add borrowed For", Vec::new());
                    let complete = |e: &mut Editor, cx: &mut Context<Editor>| -> Result<()> {
                        e.refresh_pin_analysis(cx);
                        let limit = std::time::Instant::now() + Duration::from_secs(65);
                        while e.semantic_pins.busy() {
                            e.poll_pin_analysis();
                            anyhow::ensure!(std::time::Instant::now() < limit, "Analyzer timeout");
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Ok(())
                    };
                    let display = |e: &Editor, p, out| -> Result<String> {
                        Ok(
                            super::super::pin_display::PinViews::new(e, &e.graph_pin_types())
                                .get(p, out)
                                .context("visible pin")?
                                .type_text()
                                .into(),
                        )
                    };
                    assert_eq!(display(e, item, true)?, "?");
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, iterable, false)?), "&Vec<i64>");
                    assert_eq!(
                        display(e, item, true)?,
                        "&i64",
                        "Item needs no outgoing wire"
                    );
                    assert_eq!(e.semantic_wire_hint(item), Some("&i64"));
                    for (flow, output) in [(exec, false), (body, true), (then, true)] {
                        assert_eq!(display(e, flow, output)?, "Flow");
                    }
                    let print = e.graph.place(Node::new(Kind::Print), [650., 90.])?;
                    let print_value = Pin {
                        node: print,
                        slot: 1,
                    };
                    e.graph.connect(Link {
                        from: body,
                        to: Pin {
                            node: print,
                            slot: 0,
                        },
                    })?;
                    let printed = Link {
                        from: item,
                        to: print_value,
                    };
                    assert!(e.graph.plan_wire(printed, None, None)?.unknown);
                    assert!(
                        !e.graph
                            .plan_wire(printed, e.semantic_wire_hint(item), None)?
                            .unknown
                    );
                    e.graph.connect(printed)?;
                    e.record_change("Print Item from Body", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(display(e, print_value, false)?, "&i64");
                    let code = e.live_source()?;
                    assert!(code.contains("for item in &vec![3_i64, 4_i64]"), "{code}");
                    let generated = path.with_file_name("generated.rs");
                    fs::write(&generated, code)?;
                    let exe = dir.path().join("scratch.exe");
                    let output = std::process::Command::new("rustc")
                        .arg("--edition=2024")
                        .arg(&generated)
                        .arg("-o")
                        .arg(&exe)
                        .output()?;
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    let run = std::process::Command::new(exe).output()?;
                    assert!(run.status.success());
                    assert_eq!(
                        String::from_utf8(run.stdout)?.lines().collect::<Vec<_>>(),
                        ["3", "4"]
                    );

                    let mut outside = e.graph.clone();
                    outside.links.retain(|link| link.from != body);
                    outside.connect(Link {
                        from: then,
                        to: Pin {
                            node: print,
                            slot: 0,
                        },
                    })?;
                    let bad = e
                        .document
                        .as_ref()
                        .context("document")?
                        .preview(0, &outside)
                        .err()
                        .context("Item must not compile outside its own Body")?;
                    assert!(
                        format!("{bad:#}").contains("For Item is only available inside its Body")
                    );

                    for (code, expected) in
                        [("vec![7_i64]", "i64"), ("&mut vec![8_i64]", "&mut i64")]
                    {
                        e.graph
                            .nodes
                            .get_mut(&value)
                            .context("Rust expression")?
                            .value = code.into();
                        e.record_change("Edit iterable", Vec::new());
                        assert_eq!(display(e, item, true)?, "?");
                        complete(e, cx)?;
                        assert_eq!(display(e, item, true)?, expected);
                        assert_eq!(display(e, print_value, false)?, expected);
                    }
                    e.graph.links.retain(|link| *link != wire);
                    e.record_change("Disconnect iterable", Vec::new());
                    assert_eq!(display(e, item, true)?, "?");
                    complete(e, cx)?;
                    assert_eq!(display(e, item, true)?, "?");
                    assert_eq!(display(e, print_value, false)?, "?");
                    e.history(false);
                    complete(e, cx)?;
                    assert_eq!(display(e, item, true)?, "&mut i64");

                    // Without Exec, an arbitrary DAG has no trustworthy
                    // local scope to analyze; do not keep the attached type.
                    e.graph.links.retain(|link| link.to != exec);
                    e.record_change("Detach arbitrary For", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(display(e, item, true)?, "?");

                    // A direct function parameter does have an exact lexical
                    // binding we can safely probe without connecting Exec.
                    let doc = super::super::Document::open(&path)?;
                    let function = doc
                        .functions
                        .items
                        .iter()
                        .position(|f| f.name == "detached")
                        .context("detached function")?;
                    e.install_document(doc, Some(function))?;
                    let loop_ = e
                        .graph
                        .place(Node::new(Kind::Loop(LoopKind::For, false)), [350., 90.])?;
                    let iterable = Pin {
                        node: loop_,
                        slot: 1,
                    };
                    let item = Pin {
                        node: loop_,
                        slot: 2,
                    };
                    e.graph.connect(Link {
                        from: Pin {
                            node: NodeId(0),
                            slot: 1,
                        },
                        to: iterable,
                    })?;
                    e.record_change("Add detached For over a parameter", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, iterable, false)?), "&Vec<i64>");
                    assert_eq!(display(e, item, true)?, "&i64");
                    assert!(
                        !e.live_source()?.contains("for item"),
                        "probe cannot change source"
                    );
                    Ok(())
                })??;
                let window: AnyWindowHandle = handle.into();
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                Ok(())
            },
        )
    }

    #[test]
    fn raw_literal_and_unit_resolve_without_analyzer_and_numeric_literals_can_stay_open()
    -> Result<()> {
        let mut node = crate::graph::Node::new(Kind::RustExpr);
        for (value, ty) in [
            ("7_i64", Some("i64")),
            ("true", Some("bool")),
            ("()", Some("()")),
            ("7", None),
            ("String::new()", None),
            ("unknown(", None),
        ] {
            node.value = value.into();
            assert_eq!(node.pin_declared_type(0, true), ty, "{value}");
        }
        Ok(())
    }

    #[test]
    fn semantic_fact_propagates_through_generic_wires_without_editing_the_graph() -> Result<()> {
        use crate::graph::{Link, Node};
        let mut graph = Graph::empty();
        let mut raw = Node::new(Kind::RustExpr);
        raw.value = "external()".into();
        let from = Pin {
            node: graph.place(raw, [0., 0.])?,
            slot: 0,
        };
        let select = graph.place(Node::new(Kind::Select), [50., 0.])?;
        let branch = Pin {
            node: select,
            slot: 1,
        };
        let output = Pin {
            node: select,
            slot: 0,
        };
        graph.connect(Link { from, to: branch })?;
        let before = serde_json::to_vec(&graph)?;
        let typed = graph.inferred_pins_with(&BTreeMap::from([(from, "String".to_owned())]))?;
        assert_eq!(typed.label(output, true), Some("String"));
        assert_eq!(typed.label(branch, false), Some("String"));
        assert_eq!(graph.inferred_pins()?.label(output, true), None);
        assert_eq!(before, serde_json::to_vec(&graph)?);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses native GPUI and rust-analyzer against a scratch Cargo project"]
    fn native_rust_expression_types_follow_edit_disconnect_and_undo() -> Result<()> {
        use crate::graph::{Link, Node, RustAction};
        use gpui::{AnyWindowHandle, AppContext, WindowOptions};
        let dir = tempfile::tempdir()?;
        crate::project::write_project("fn main() {}\n", dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            move |cx, handle| {
                handle.update(cx, |e, _, cx| -> Result<()> {
                    e.install_document(super::super::Document::open(&path)?, Some(0))?;
                    let start = e
                        .graph
                        .nodes
                        .iter()
                        .find(|(_, n)| n.kind == Kind::Start)
                        .map(|(&id, _)| id)
                        .context("Start")?;
                    let mut expression = Node::new(Kind::RustExpr);
                    expression.value = "String::new()".into();
                    let node = e.graph.place(expression, [95., 60.])?;
                    let evaluate = e.graph.place(
                        Node::new(Kind::RustAction(RustAction::Evaluate(true))),
                        [350., 90.],
                    )?;
                    let from = Pin { node, slot: 0 };
                    let target = Pin {
                        node: evaluate,
                        slot: 1,
                    };
                    let wire = Link { from, to: target };
                    e.graph.connect(Link {
                        from: Pin {
                            node: start,
                            slot: 0,
                        },
                        to: Pin {
                            node: evaluate,
                            slot: 0,
                        },
                    })?;
                    e.graph.connect(wire)?;
                    e.record_change("Add opaque expression", Vec::new());
                    let complete = |e: &mut Editor, cx: &mut Context<Editor>| -> Result<()> {
                        e.refresh_pin_analysis(cx);
                        let (generation, job) =
                            e.semantic_pins.pending.take().context("type request")?;
                        let reply = job.recv_timeout(Duration::from_secs(65))?;
                        assert_eq!(generation, e.semantic_pins.generation);
                        e.semantic_pins.types = reply.types;
                        Ok(())
                    };
                    let display = |e: &Editor, p, out| -> Result<String> {
                        Ok(
                            super::super::pin_display::PinViews::new(e, &e.graph_pin_types())
                                .get(p, out)
                                .context("visible pin")?
                                .type_text()
                                .into(),
                        )
                    };
                    complete(e, cx)?;
                    assert_eq!(display(e, from, true)?, "String");
                    assert_eq!(display(e, target, false)?, "String");
                    let code = e.live_source()?;
                    assert!(code.contains("String::new()"));
                    let generated = path.with_file_name("generated.rs");
                    fs::write(&generated, code)?;
                    let exe = dir.path().join("scratch.exe");
                    let output = std::process::Command::new("rustc")
                        .arg("--edition=2024")
                        .arg(&generated)
                        .arg("-o")
                        .arg(&exe)
                        .output()?;
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    assert!(std::process::Command::new(exe).output()?.status.success());

                    e.graph
                        .nodes
                        .get_mut(&node)
                        .context("Rust expression")?
                        .value = "Vec::<i64>::new()".into();
                    e.record_change("Edit Rust expression", Vec::new());
                    assert_eq!(display(e, from, true)?, "?");
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, from, true)?), "Vec<i64>");
                    assert_eq!(comparable(&display(e, target, false)?), "Vec<i64>");
                    e.graph.links.retain(|l| *l != wire);
                    e.record_change("Disconnect wire", Vec::new());
                    assert_eq!(display(e, from, true)?, "?");
                    assert_eq!(display(e, target, false)?, "?");
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, from, true)?), "Vec<i64>");
                    assert_eq!(display(e, target, false)?, "?");
                    e.history(false);
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, from, true)?), "Vec<i64>");
                    assert_eq!(comparable(&display(e, target, false)?), "Vec<i64>");
                    Ok(())
                })??;
                let window: AnyWindowHandle = handle.into();
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                Ok(())
            },
        )
    }
}


#[cfg(test)]
#[path = "semantic_pin_context_tests.rs"]
mod context_tests;
