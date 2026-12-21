//! Durable parameter references for saved functions. Runtime graphs still use
//! compact slot indices. A slot is a cache, never the identity of a parameter.
use super::*;
use crate::graph::{Kind, Pin};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const FORMAT: u32 = 2;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct FunctionKey(u64);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct ParameterKey(u64);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Input,
    Output,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Role {
    EntryParameter,
    CallArgument,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct Parameter {
    node: NodeId,
    direction: Direction,
    role: Role,
    name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Port {
    key: ParameterKey,
    #[serde(flatten)]
    parameter: Parameter,
    slot: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Binding {
    wire: usize,
    port: ParameterKey,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct Ports {
    last_key: u64,
    parameters: Vec<Port>,
    bindings: Vec<Binding>,
}

fn parameters(graph: &Graph) -> Result<BTreeMap<Parameter, usize>> {
    let mut result = BTreeMap::new();
    for (&id, node) in &graph.nodes {
        let mut add = |direction, role, name: &str, slot| -> Result<()> {
            let parameter = Parameter {
                node: id,
                direction,
                role,
                name: name.to_owned(),
            };
            ensure!(
                result.insert(parameter, slot).is_none(),
                "Ambiguous parameter {name} on node {}. Original wires preserved in JSON.",
                id.0
            );
            Ok(())
        };
        if node.kind == Kind::Start {
            for (i, input) in node.entry_inputs.iter().enumerate() {
                add(Direction::Output, Role::EntryParameter, &input.name, i + 1)?;
            }
        }
        if let Some(function) = &node.function {
            for (i, argument) in function.parameters.iter().enumerate() {
                add(
                    Direction::Input,
                    Role::CallArgument,
                    &argument.name,
                    node.kind.inputs().len() + i,
                )?;
            }
        }
    }
    Ok(result)
}

impl Ports {
    // An explicit single rename in Details is the only time a different
    // name can inherit a key. Never infer a rename during file import.
    pub(super) fn capture(&self, graph: &Graph, allow_rename: bool) -> Result<Self> {
        let current = parameters(graph)?;
        let old: BTreeMap<_, _> = self.parameters.iter().map(|p| (&p.parameter, p)).collect();
        let removed: Vec<_> = self
            .parameters
            .iter()
            .filter(|p| {
                p.parameter.role == Role::EntryParameter && !current.contains_key(&p.parameter)
            })
            .collect();
        let added = current
            .keys()
            .filter(|p| p.role == Role::EntryParameter && !old.contains_key(p))
            .count();
        let mut result = Self {
            last_key: self.last_key,
            ..Default::default()
        };
        let mut keys = BTreeMap::new();
        for (parameter, slot) in current {
            let key = if let Some(port) = old.get(&parameter) {
                port.key
            } else if allow_rename
                && parameter.role == Role::EntryParameter
                && added == 1
                && let [port] = removed.as_slice()
                && port.parameter.node == parameter.node
                && port.slot == slot
            {
                port.key
            } else {
                result.last_key = result
                    .last_key
                    .checked_add(1)
                    .context("Parameter key overflow")?;
                ParameterKey(result.last_key)
            };
            keys.insert(
                (
                    parameter.direction,
                    Pin {
                        node: parameter.node,
                        slot,
                    },
                ),
                key,
            );
            result.parameters.push(Port {
                key,
                parameter,
                slot,
            });
        }
        for (wire, link) in graph.links.iter().enumerate() {
            for endpoint in [(Direction::Output, link.from), (Direction::Input, link.to)] {
                if let Some(&port) = keys.get(&endpoint) {
                    result.bindings.push(Binding { wire, port });
                }
            }
        }
        Ok(result)
    }

    fn restore(&mut self, graph: &mut Graph) -> Result<()> {
        let current = parameters(graph)?;
        let mut by_key = BTreeMap::new();
        let mut known = BTreeSet::new();
        let mut slots = BTreeSet::new();
        for port in &self.parameters {
            ensure!(
                slots.insert((port.parameter.node, port.parameter.direction, port.slot)),
                "Duplicate parameter slot on node {}",
                port.parameter.node.0
            );
            ensure!(
                port.key.0 > 0
                    && port.key.0 <= self.last_key
                    && by_key.insert(port.key, port).is_none()
                    && known.insert(&port.parameter),
                "Duplicate or invalid parameter key"
            );
            ensure!(
                current.contains_key(&port.parameter),
                "Missing parameter {} on node {}. Original wires preserved in JSON.",
                port.parameter.name,
                port.parameter.node.0
            );
        }
        ensure!(known.len() == current.len(), "Incomplete parameter table");
        let mut restored = BTreeSet::new();
        let old_links = graph.links.clone();
        for binding in &self.bindings {
            let port = by_key
                .get(&binding.port)
                .context("Missing parameter key for wire")?;
            let link = graph
                .links
                .get_mut(binding.wire)
                .context("Missing wire for parameter")?;
            let endpoint = match port.parameter.direction {
                Direction::Output => &mut link.from,
                Direction::Input => &mut link.to,
            };
            ensure!(
                restored.insert((binding.wire, port.parameter.direction))
                    && endpoint.node == port.parameter.node
                    && endpoint.slot == port.slot,
                "Conflicting reference on wire {}. Original wires preserved in JSON.",
                binding.wire
            );
            endpoint.slot = current[&port.parameter];
        }
        for route in &mut graph.routes {
            let index = old_links
                .iter()
                .position(|l| *l == route.link)
                .context("Missing routed wire")?;
            route.link = graph.links[index];
        }
        let refreshed = self.capture(graph, false)?;
        ensure!(
            refreshed.bindings.len() == self.bindings.len(),
            "Missing wire reference"
        );
        *self = refreshed;
        Ok(())
    }
}

impl SavedFile {
    pub(super) fn reconcile_source(&mut self, source: &str, functions: &Functions) -> Result<()> {
        use quote::ToTokens;
        for view in &mut self.views {
            let Some(function) = functions
                .items
                .iter()
                .filter(|f| f.name == view.name)
                .nth(view.occurrence)
            else {
                continue;
            };
            let current = &source[function.item_range.clone()];
            if current == view.source {
                if let Some(start) = view.graph.nodes.values().find(|n| n.kind == Kind::Start)
                    && start.entry_inputs != function.entry_inputs
                    && view.graph.links.iter().any(|l| {
                        l.from.slot > 0
                            && view
                                .graph
                                .nodes
                                .get(&l.from.node)
                                .is_some_and(|n| n.kind == Kind::Start)
                    })
                {
                    let names = |inputs: &[crate::graph::EntryInput]| {
                        inputs
                            .iter()
                            .map(|input| input.name.clone())
                            .collect::<BTreeSet<_>>()
                    };
                    ensure!(
                        names(&start.entry_inputs) == names(&function.entry_inputs)
                            && view.graph.set_entry_inputs(function.entry_inputs.clone()) == 0,
                        "Parameter mismatch in {}. Original graph preserved in JSON.",
                        view.name
                    );
                    view.ports = view.ports.capture(&view.graph, false)?;
                }
                continue;
            }
            // A substantive edit belongs to the Rust importer. Only reuse the
            // old graph when the syntax is unchanged except for parameter order.
            let (Ok(mut old), Ok(new)) = (
                syn::parse_str::<syn::ItemFn>(&view.source),
                syn::parse_str::<syn::ItemFn>(current),
            ) else {
                continue;
            };
            let parameters = |item: &syn::ItemFn| {
                let mut inputs: Vec<_> = item
                    .sig
                    .inputs
                    .iter()
                    .map(|arg| arg.to_token_stream().to_string())
                    .collect();
                inputs.sort();
                inputs
            };
            if parameters(&old) != parameters(&new) {
                continue;
            }
            old.sig.inputs = new.sig.inputs.clone();
            if old.to_token_stream().to_string() != new.to_token_stream().to_string() {
                continue;
            }
            let interior = |item: &syn::ItemFn| {
                let brace = item.block.brace_token;
                brace.span.open().byte_range().end..brace.span.close().byte_range().start
            };
            let before = &view.source[interior(&old)];
            let after = &current[interior(&new)];
            let Some(spans) = reflow_spans(before, after, &view.spans) else {
                continue;
            };
            ensure!(
                view.graph.set_entry_inputs(function.entry_inputs.clone()) == 0,
                "Cannot match connected parameters in {}. Original graph preserved in JSON.",
                view.name
            );
            view.ports = view.ports.capture(&view.graph, false)?;
            view.source = current.to_owned();
            view.spans = spans;
        }
        Ok(())
    }

    pub(super) fn next_function(&mut self) -> Result<FunctionKey> {
        self.last_function = self
            .last_function
            .checked_add(1)
            .context("Function key overflow")?;
        Ok(FunctionKey(self.last_function))
    }

    pub(super) fn resolve_ports(&mut self) -> Result<()> {
        ensure!(
            (1..=FORMAT).contains(&self.version),
            "Unsupported graph version"
        );
        let mut keys = BTreeSet::new();
        let mut names = BTreeSet::new();
        for (i, view) in self.views.iter_mut().enumerate() {
            ensure!(
                names.insert((&view.name, view.occurrence)),
                "Ambiguous saved function {}",
                view.name
            );
            if self.version == 1 {
                // Resolve slots using the saved signature, before looking at any
                // newer source. The original file stays unchanged until Save.
                view.function_key = FunctionKey(u64::try_from(i)? + 1);
                view.ports = Ports::default().capture(&view.graph, false)?;
            } else {
                ensure!(
                    view.function_key.0 > 0
                        && view.function_key.0 <= self.last_function
                        && keys.insert(view.function_key),
                    "Invalid saved function key"
                );
                view.ports.restore(&mut view.graph)?;
            }
            view.graph
                .validate_saved()
                .with_context(|| format!("Invalid wires in {}", view.name))?;
        }
        if self.version == 1 {
            self.last_function = u64::try_from(self.views.len())?;
        }
        self.version = FORMAT;
        Ok(())
    }
}

// Map ranges through whitespace-only edits without confusing identifiers
// inside strings or comments. Fall back to fresh import for any token change.
fn reflow_spans(before: &str, after: &str, spans: &NodeSpans) -> Option<NodeSpans> {
    if before == after {
        return Some(spans.clone());
    }
    fn significant(s: &str) -> impl Iterator<Item = (usize, &str)> {
        super::rename::tokens(s)
            .filter(|(_, kind, _)| *kind != rustc_lexer::TokenKind::Whitespace)
            .map(|(start, _, text)| (start, text))
    }
    let mut new = significant(after);
    let mut offsets = Vec::new();
    for (start, text) in significant(before) {
        let (next, token) = new.next()?;
        if text != token {
            return None;
        }
        offsets.push((start, start + text.len(), next));
    }
    if new.next().is_some() {
        return None;
    }
    let mut mapped = NodeSpans::default();
    for (range, id) in spans.entries() {
        let first = offsets.partition_point(|&(_, end, _)| end <= range.start);
        let last = offsets.partition_point(|&(start, _, _)| start < range.end);
        if first >= last {
            continue;
        }
        let (start, _, left) = offsets[first];
        let (last_start, last_end, right) = offsets[last - 1];
        let new_start = left + range.start.saturating_sub(start);
        let new_end = right + range.end.min(last_end).checked_sub(last_start)?;
        mapped.insert(new_start..new_end, id);
    }
    Some(mapped)
}

#[cfg(test)]
#[path = "port_tests.rs"]
mod tests;

// Resolve both sides through the same saved key space, including unsaved graphs.
// The caller must distinguish a new parameter (None) from an existing slot.
impl Document {
    pub(in crate::gpui_editor) fn signature_order(
        &self,
        index: usize,
        before: &Graph,
        after: &Graph,
    ) -> Result<Vec<Option<usize>>> {
        let occurrence = self.occurrence(index)?;
        let function = &self.functions.items[index];
        let prior = self
            .sidecar
            .views
            .iter()
            .find(|v| {
                v.name == function.name
                    && v.occurrence == occurrence
                    && self.source.get(function.item_range.clone()) == Some(v.source.as_str())
            })
            .map(|v| v.ports.clone())
            .unwrap_or_default();
        let old = prior.capture(before, false)?;
        let new = old.capture(after, true)?;
        let slots: BTreeMap<_, _> = old
            .parameters
            .iter()
            .filter(|p| p.parameter.role == Role::EntryParameter)
            .map(|p| (p.key, p.slot - 1))
            .collect();
        let mut inputs: Vec<_> = new
            .parameters
            .iter()
            .filter(|p| p.parameter.role == Role::EntryParameter)
            .collect();
        inputs.sort_by_key(|p| p.slot);
        Ok(inputs
            .into_iter()
            .map(|p| slots.get(&p.key).copied())
            .collect())
    }
}
