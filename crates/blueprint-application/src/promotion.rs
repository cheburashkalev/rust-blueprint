use crate::{
    graph::{Graph, Kind, Link, LocalBinding, Node, NodeId, OutputType, Pin, RustAction, Signal},
    locals,
    symbol::Symbol,
};
use anyhow::{Context as _, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};
pub struct Plan {
    pub source: Option<Pin>,
    pub targets: Vec<Pin>,
    pub initial: Option<String>,
    pub name: String,
    pub ty: String,
    pub seats: Vec<Pin>,
}

fn is_flow(node: &Node, slot: usize, output: bool) -> bool {
    node.pin(slot, output)
        .is_some_and(|(_, s)| s == Signal::Flow)
}

fn suggested_type(graph: &Graph, pin: Pin) -> Option<&str> {
    let node = graph.nodes.get(&pin.node)?;
    let output = OutputType::from_node(node, pin.slot)?;
    let label = output.label;
    if matches!(
        label,
        "" | "Result" | "Option" | "value" | "Value" | "T" | "_" | "Any"
    ) && node.function.is_none()
        && node
            .syntax
            .as_ref()
            .and_then(|s| s.rust_type.as_ref())
            .is_none()
    {
        return None;
    }
    Some(label)
}

fn scope_path(graph: &Graph, parents: &BTreeMap<NodeId, Pin>, mut id: NodeId) -> Result<Vec<Pin>> {
    let mut path = Vec::new();
    while graph.nodes[&id].kind != Kind::Start {
        let pin = *parents
            .get(&id)
            .context("Connect the consumer to the function's execution chain first")?;
        ensure!(path.len() < graph.nodes.len(), "Cyclic execution chain");
        path.push(pin);
        id = pin.node;
    }
    path.reverse();
    Ok(path)
}

// Walk upstream through expressions, stopping at executable nodes.
fn producers_of(graph: &Graph, roots: Vec<NodeId>) -> BTreeSet<NodeId> {
    let mut edges: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
    for l in &graph.links {
        if !is_flow(&graph.nodes[&l.from.node], l.from.slot, true) {
            edges.entry(l.to.node).or_default().push(l.from.node);
        }
    }
    // Reads of graph locals carry the name in syntax, without a data wire to their declaration.
    {
        let mut locals: BTreeMap<&str, Vec<NodeId>> = BTreeMap::new();
        for (&id, node) in &graph.nodes {
            if let Some(LocalBinding::Named { name, .. }) = &node.local_binding {
                locals.entry(name).or_default().push(id);
            }
        }
        for (&id, node) in &graph.nodes {
            if node.kind == Kind::RustSyntax
                && node
                    .syntax
                    .as_ref()
                    .is_some_and(|s| s.inputs.is_empty() && s.title.starts_with("Get · "))
                && let Some(bindings) = locals.get(node.value.as_str())
            {
                edges.entry(id).or_default().extend(bindings);
            }
        }
    }
    let mut visited = BTreeSet::new();
    let mut ends = BTreeSet::new();
    let mut pending = roots;
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let node = &graph.nodes[&id];
        if node.kind == Kind::Start || is_flow(node, 0, false) {
            ends.insert(id);
        } else if let Some(next) = edges.get(&id) {
            pending.extend(next);
        }
    }
    ends
}

// Prefer the requested column and slide down only past overlapping cards.
pub fn vacant(
    node_size: fn(&Node) -> [f32; 2],
    graph: &Graph,
    node: &Node,
    [x, mut y]: [f32; 2],
) -> [f32; 2] {
    let [width, height] = node_size(node);
    let mut occupied = graph
        .nodes
        .values()
        .filter_map(|n| {
            let [left, top] = n.position;
            let [w, h] = node_size(n);
            (left < x + width + 16. && left + w + 16. > x).then_some((top, top + h))
        })
        .collect::<Vec<_>>();
    occupied.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (top, end) in occupied {
        if y + height + 16. <= top {
            break;
        }
        y = y.max(end + 24.);
    }
    [x, y]
}

impl Plan {
    pub fn build(graph: &Graph, pin: Pin, output: bool) -> Result<Self> {
        let node = graph.nodes.get(&pin.node).context("Missing node")?;
        let (label, signal) = node.pin(pin.slot, output).context("Missing pin")?;
        ensure!(
            !matches!(
                signal,
                Signal::Flow | Signal::Router | Signal::Route | Signal::Listener
            ),
            "Select a Rust value pin"
        );
        ensure!(
            output || !matches!(label, "Target" | "self"),
            "A receiver must remain connected to its object"
        );
        let source = if output {
            Some(pin)
        } else {
            graph.links.iter().find(|l| l.to == pin).map(|l| l.from)
        };
        let targets = if output {
            graph
                .links
                .iter()
                .filter(|l| l.from == pin)
                .map(|l| l.to)
                .collect::<Vec<_>>()
        } else {
            vec![pin]
        };
        let ty = source
            .and_then(|p| suggested_type(graph, p))
            .or_else(|| {
                targets
                    .iter()
                    .find_map(|p| graph.nodes[&p.node].input_type(p.slot))
            })
            .filter(|s| !s.starts_with("impl ") && syn::parse_str::<syn::Type>(s).is_ok())
            .unwrap_or("")
            .to_owned();
        let initial = if source.is_none() {
            Some(
                node.default_at(pin.slot)
                    .or_else(|| locals::default_expression(&ty))
                    .context("Enter a value or connect an initializer first")?
                    .to_owned(),
            )
        } else {
            None
        };
        let base = match node.kind {
            Kind::Add | Kind::Operator(crate::graph::Operator::Add) if output => "sum".to_owned(),
            _ if output && node.function.is_some() => {
                format!("{}_result", node.name().to_lowercase())
            }
            _ => label.to_lowercase().replace(' ', "_"),
        };
        let base = if syn::parse_str::<syn::Ident>(&base).is_err()
            || matches!(base.as_str(), "i64" | "bool" | "str" | "self" | "f64")
        {
            "value".into()
        } else {
            base
        };
        let mut name = base.clone();
        let mut n = 1;
        while locals::name_taken(graph, &name, None) {
            name = format!("{base}_{n}");
            n += 1;
        }
        let mut parents = BTreeMap::new();
        for link in &graph.links {
            if is_flow(&graph.nodes[&link.from.node], link.from.slot, true) {
                ensure!(
                    parents.insert(link.to.node, link.from).is_none(),
                    "Multiple execution paths into one node"
                );
            }
        }
        let consumers = graph.evaluation_consumers(&targets)?;
        let producers = producers_of(graph, source.iter().map(|p| p.node).collect());
        let mut common: Option<Vec<Pin>> = None;
        for id in consumers {
            let path = scope_path(graph, &parents, id)?;
            if let Some(prefix) = &mut common {
                prefix.truncate(
                    prefix
                        .iter()
                        .zip(path)
                        .take_while(|(a, b)| **a == *b)
                        .count(),
                );
            } else {
                common = Some(path);
            }
        }
        let mut seats = vec![];
        if let Some(path) = common {
            // Stay inside the innermost branch. The nearest legal predecessor comes first.
            for (i, &p) in path.iter().enumerate().rev() {
                if producers
                    .iter()
                    .all(|id| path[..=i].iter().any(|s| s.node == *id))
                {
                    seats.push(p);
                }
                if graph.nodes[&p.node].pin_count(true) > 1
                    && graph.nodes[&p.node].kind != Kind::RustCallExec
                {
                    break;
                }
            }
        } else {
            for (&id, n) in &graph.nodes {
                if matches!(
                    n.kind,
                    Kind::RustAction(
                        RustAction::Return(_)
                            | RustAction::Break(_)
                            | RustAction::Continue
                            | RustAction::Evaluate(false)
                    )
                ) {
                    continue;
                }
                if !is_flow(n, 0, true) {
                    continue;
                }
                let Ok(path) = scope_path(graph, &parents, id) else {
                    continue;
                };
                if !producers
                    .iter()
                    .all(|p| *p == id || path.iter().any(|s| s.node == *p))
                {
                    continue;
                }
                for slot in 0..n.pin_count(true) {
                    if is_flow(n, slot, true) {
                        seats.push(Pin { node: id, slot });
                    }
                }
            }
        }
        seats.retain(|seat| {
            !graph.links.iter().any(|l| {
                l.from == *seat
                    && (graph.nodes[&l.to.node].kind == Kind::RustElseIf
                        || graph.has_tail_before_return(l.to.node))
            })
        });
        ensure!(
            !seats.is_empty(),
            "No common execution path after the producer and before all consumers"
        );
        Ok(Self {
            source,
            targets,
            initial,
            name,
            ty,
            seats,
        })
    }

    pub fn apply(
        &self,
        node_size: fn(&Node) -> [f32; 2],
        original: &Graph,
        seat: Pin,
        name: &str,
        ty: &str,
        mutable: bool,
    ) -> Result<(Graph, NodeId)> {
        ensure!(
            self.seats.contains(&seat),
            "Choose an available execution path"
        );
        let name = name.trim();
        let ty = ty.trim();
        syn::parse_str::<syn::Ident>(name).context("Enter a valid Rust identifier")?;
        ensure!(
            !locals::name_taken(original, name, None),
            "Variable already exists in this function"
        );
        if !ty.is_empty() {
            let parsed = syn::parse_str::<syn::Type>(ty)
                .context("Enter a Rust type or leave it blank to infer")?;
            ensure!(
                !matches!(parsed, syn::Type::ImplTrait(_)),
                "Local types cannot use impl Trait"
            );
        }
        let mut graph = original.clone();
        let binding = LocalBinding::Named {
            name: name.into(),
            rust_type: ty.into(),
            mutable,
            by_ref: false,
        };
        let mut node = Node::new(Kind::RustLet);
        node.local_binding = Some(binding.clone());
        let [x, y] = graph.nodes[&seat.node].position;
        let position = vacant(
            node_size,
            &graph,
            &node,
            [x + node_size(&graph.nodes[&seat.node])[0] + 24., y],
        );
        let id = graph.place(node, position)?;
        let exec = Pin { node: id, slot: 0 };
        if let Some(link) = original.links.iter().find(|l| l.from == seat) {
            graph.insert_into_wire_at(*link, id, (0, 0), original.route_points(*link).len() / 2)?;
        } else {
            graph.connect(Link {
                from: seat,
                to: exec,
            })?;
        }
        let from = if let Some(p) = self.source {
            p
        } else {
            let value = self.initial.as_ref().context("Missing initializer")?;
            let mut n = Node::new(if syn::parse_str::<syn::Lit>(value).is_ok() {
                Kind::Literal
            } else {
                Kind::RustExpr
            });
            n.value = value.clone();
            Pin {
                node: {
                    let pos = vacant(
                        node_size,
                        &graph,
                        &n,
                        [position[0] - node_size(&n)[0] - 24., position[1] + 64.],
                    );
                    graph.place(n, pos)?
                },
                slot: 0,
            }
        };
        graph.connect(Link {
            from,
            to: Pin { node: id, slot: 1 },
        })?;
        if !self.targets.is_empty() {
            let read = Symbol::local(&binding)
                .context("Missing local")?
                .template(false)?;
            let target = &graph.nodes[&self.targets[0].node];
            let pos = vacant(
                node_size,
                &graph,
                &read,
                [
                    target.position[0] - node_size(&read)[0] - 24.,
                    target.position[1] + 36.,
                ],
            );
            let getter = graph.place(read, pos)?;
            for &to in &self.targets {
                let link = Link {
                    from: Pin {
                        node: getter,
                        slot: 0,
                    },
                    to,
                };
                graph.connect(link)?;
                if let Some(src) = self.source {
                    graph
                        .set_route(link, original.route_points(Link { from: src, to }).to_vec())?;
                }
            }
        }
        graph.validate_saved()?;
        Ok((graph, id))
    }
}

impl crate::session::EditorSession {
    pub fn promote_local(
        &mut self,
        plan: &Plan,
        seat: Pin,
        name: &str,
        ty: &str,
        mutable: bool,
        node_size: fn(&Node) -> [f32; 2],
    ) -> Result<NodeId> {
        self.ensure_editable()?;
        let (graph, id) = plan.apply(node_size, &self.graph, seat, name, ty, mutable)?;
        self.graph = graph;
        Ok(id)
    }
}
