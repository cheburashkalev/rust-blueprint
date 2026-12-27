use super::*;
use crate::gpui_editor::{input::TextInput, locals};
use crate::graph::{Graph, LocalBinding, OutputType, RustAction};
use anyhow::{Context as _, Result, ensure};
use gpui::{Entity, Window};
use std::collections::{BTreeMap, BTreeSet};

struct Plan {
    source: Option<Pin>,
    targets: Vec<Pin>,
    initial: Option<String>,
    name: String,
    ty: String,
    seats: Vec<Pin>,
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
pub(super) fn vacant(graph: &Graph, node: &Node, [x, mut y]: [f32; 2]) -> [f32; 2] {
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
    fn build(graph: &Graph, pin: Pin, output: bool) -> Result<Self> {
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

    fn apply(
        &self,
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

pub(super) struct Preview {
    plan: Plan,
    original: Graph,
    name: Entity<TextInput>,
    ty: Entity<TextInput>,
    mutable: bool,
    error: Option<String>,
}

impl Editor {
    pub(super) fn preview_promotion(
        &mut self,
        pin: Pin,
        output: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            self.session.has_canvas()
                && self.session
                    .document
                    .as_ref()
                    .is_none_or(|d| d.read_only_reason().is_none()),
            "Select an editable Rust function"
        );
        let plan = Plan::build(&self.session.graph, pin, output)?;
        let name = cx.new(|cx| TextInput::property(plan.name.clone(), cx));
        let ty = cx
            .new(|cx| TextInput::property(plan.ty.clone(), cx).with_placeholder("Infer from Rust"));
        let menu = self
            .canvas_state
            .wire_menu
            .as_mut()
            .context("Pin menu closed")?;
        name.update(cx, |field, cx| field.focus_and_select_all(w, cx));
        menu.preview = Some(Preview {
            plan,
            original: self.session.graph.clone(),
            name,
            ty,
            mutable: false,
            error: None,
        });
        Ok(())
    }

    fn commit_promotion(
        &mut self,
        seat: Pin,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let preview = self
            .canvas_state
            .wire_menu
            .as_ref()
            .and_then(|m| m.preview.as_ref())
            .context("Preview closed")?;
        ensure!(
            preview.original == self.session.graph,
            "Graph changed. Reopen the pin menu"
        );
        ensure!(
            self.session.document
                .as_ref()
                .is_none_or(|d| d.read_only_reason().is_none()),
            "Document is read only"
        );
        let (graph, id) = preview.plan.apply(
            &self.session.graph,
            seat,
            preview.name.read(cx).value(),
            preview.ty.read(cx).value(),
            preview.mutable,
        )?;
        self.clear_wire();
        self.canvas_state.error = None;
        self.session.graph = graph;
        self.record_change("Promote to Local Variable", Vec::new());
        let mut bounds = self.bounds;
        let was_open = (
            self.settings.left,
            self.settings.right,
            self.settings.bottom,
        );
        self.select_local(id, false);
        if self.settings.left && !was_open.0 {
            bounds[0] -= self.settings.left_width + 4.;
        }
        if self.settings.right && !was_open.1 {
            bounds[0] -= self.settings.right_width + 4.;
        }
        if self.settings.bottom && !was_open.2 {
            bounds[1] -= self.settings.bottom_height + 4.;
        }
        self.sidebar.closed_sections.remove("Local variables");
        self.sidebar
            .symbol_filter
            .field("Search symbols", cx)
            .update(cx, |field, cx| field.set_value("", cx));
        self.sidebar.outline_scroll.scroll_to_bottom();
        // Keep the initializer and getter in view with the selected declaration.
        let mut nearby: BTreeSet<_> = self.session.graph.nodes.range(id..).map(|(&id, _)| id).collect();
        for link in &self.session.graph.links {
            if link.from.node >= id || link.to.node >= id {
                nearby.extend([link.from.node, link.to.node]);
            }
        }
        let context = nearby.iter().filter_map(|n| self.session.graph.nodes.get(n));
        if let Some(camera) = crate::gpui_editor::layout::fit_nodes(context, bounds) {
            (self.pan, self.zoom) = camera;
        }
        w.focus(&self.focus, cx);
        Ok(())
    }

    pub(super) fn promotion_menu(
        &self,
        preview: &Preview,
        at: [f32; 2],
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let width = self.bounds[0].min(390.);
        let height = self.bounds[1].min(410.);
        let mut content =
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .bg(rgb(0x262c34))
                .text_size(px(13.))
                .child("Promote to Local Variable")
                .child(div().text_color(rgb(style::MUTED)).child(
                    match preview.plan.targets.len() {
                        0 => "The value will initialize a new local".to_owned(),
                        1 => "One input will read this variable".to_owned(),
                        count => format!("{count} inputs will read this variable"),
                    },
                ))
                .child("Name")
                .child(preview.name.clone())
                .child("Type")
                .child(preview.ty.clone())
                .child(
                    div()
                        .id("promote-mut")
                        .cursor_pointer()
                        .child(if preview.mutable {
                            "☑ Mutable"
                        } else {
                            "☐ Mutable"
                        })
                        .on_click(cx.listener(|e, _, _, cx| {
                            if let Some(p) = e
                                .canvas_state
                                .wire_menu
                                .as_mut()
                                .and_then(|m| m.preview.as_mut())
                            {
                                p.mutable = !p.mutable;
                            }
                            cx.notify();
                        })),
                )
                .when_some(preview.error.clone(), |d, error| {
                    d.child(div().text_color(rgb(style::ISSUE)).child(error))
                })
                .child("Choose where to declare · Esc to cancel");
        for (i, &seat) in preview.plan.seats.iter().enumerate() {
            let node = &preview.original.nodes[&seat.node];
            let label = node.pin(seat.slot, true).map_or("?", |p| p.0);
            let next = preview
                .original
                .links
                .iter()
                .find(|l| l.from == seat)
                .map(|l| {
                    format!(
                        " → {} #{}",
                        preview.original.nodes[&l.to.node].display_name(),
                        l.to.node.0
                    )
                })
                .unwrap_or_default();
            let title = format!(
                "{} #{} · {}{}",
                node.display_name(),
                seat.node.0,
                label,
                next
            );
            content = content.child(
                div()
                    .id(("promote-at", i))
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .rounded_sm()
                    .bg(rgb(0x304862))
                    .hover(|d| d.bg(rgb(0x416586)))
                    .cursor_pointer()
                    .child(title)
                    .on_click(cx.listener(move |e, _, w, cx| {
                        if let Err(err) = e.commit_promotion(seat, w, cx)
                            && let Some(preview) = e
                                .canvas_state
                                .wire_menu
                                .as_mut()
                                .and_then(|m| m.preview.as_mut())
                        {
                            preview.error = Some(err.to_string());
                        }
                        cx.notify();
                    })),
            );
        }
        div()
            .absolute()
            .occlude()
            .shadow_lg()
            .w(px(width))
            .max_h(px(height))
            .left(px(at[0].clamp(0., (self.bounds[0] - width).max(0.))))
            .top(px(at[1].clamp(0., (self.bounds[1] - height).max(0.))))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                super::super::scroll::ScrollArea::new("promotion", content.max_h(px(height)))
                    .axis(gpui::Axis::Vertical),
            )
    }
}
#[cfg(test)]
#[path = "promote_tests.rs"]
mod tests;
