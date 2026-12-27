use std::collections::{BTreeMap, BTreeSet};

use super::{Graph, Kind, LoopKind, Node, NodeId, Pin, RustAction, Signal};
use syn::{Expr, Stmt, ext::IdentExt as _};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BreakTargetKind {
    Loop(LoopKind),
    LabeledBlock,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreakTarget {
    pub id: NodeId,
    pub label: Option<String>,
    pub kind: BreakTargetKind,
    /// A shadowed label cannot address this target using its current spelling.
    pub addressable: bool,
    labelable: bool,
}

impl BreakTarget {
    pub fn supports_value(&self) -> bool {
        matches!(
            self.kind,
            BreakTargetKind::Loop(LoopKind::Infinite) | BreakTargetKind::LabeledBlock
        )
    }

    /// Editing a legacy raw header as if it were a typed loop would lose Rust.
    pub fn can_label(&self) -> bool {
        self.labelable
    }

    pub fn caption(&self) -> String {
        let name = match self.kind {
            BreakTargetKind::Loop(LoopKind::Infinite) => "Loop",
            BreakTargetKind::Loop(LoopKind::While) => "While",
            BreakTargetKind::Loop(LoopKind::For) => "For",
            BreakTargetKind::LabeledBlock => "Block",
        };
        match &self.label {
            Some(label) => format!("{name} {label}"),
            None => name.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BreakTargets {
    /// Enclosing compiler scopes, innermost first.
    pub targets: Vec<BreakTarget>,
    pub resolved: Option<BreakTarget>,
    pub nearest_unlabeled: Option<NodeId>,
    pub diagnostic: Option<String>,
    pub reachable: bool,
}

impl BreakTargets {
    fn unavailable(id: NodeId, reason: &str) -> Self {
        Self {
            targets: Vec::new(),
            resolved: None,
            nearest_unlabeled: None,
            reachable: false,
            diagnostic: Some(format!("Break node #{}: {reason}", id.0)),
        }
    }
}

fn canonical_label(label: &str) -> String {
    syn::parse_str::<syn::Lifetime>(label)
        .map(|lifetime| lifetime.ident.unraw().to_string())
        .unwrap_or_else(|_| label.to_owned())
}

fn definition(id: NodeId, node: &Node) -> Option<BreakTarget> {
    let label: Option<String>;
    let kind = match node.kind {
        Kind::Loop(kind, _) => {
            let spelling = node.loop_label.trim();
            label = (!spelling.is_empty()).then(|| spelling.to_owned());
            BreakTargetKind::Loop(kind)
        }
        Kind::RustLoop => {
            let expr = syn::parse_str::<Expr>(&format!("{}\n{{}}", node.value)).ok()?;
            let (kind, target_label) = match expr {
                Expr::Loop(expr) => (BreakTargetKind::Loop(LoopKind::Infinite), expr.label),
                Expr::While(expr) => (BreakTargetKind::Loop(LoopKind::While), expr.label),
                Expr::ForLoop(expr) => (BreakTargetKind::Loop(LoopKind::For), expr.label),
                Expr::Block(expr) if expr.label.is_some() => {
                    (BreakTargetKind::LabeledBlock, expr.label)
                }
                _ => return None,
            };
            label = target_label.map(|label| label.name.to_string());
            kind
        }
        _ => return None,
    };
    Some(BreakTarget {
        id,
        label,
        kind,
        addressable: true,
        labelable: matches!(node.kind, Kind::Loop(..)),
    })
}

fn is_scope_barrier(node: &Node) -> bool {
    if node.kind != Kind::RustLoop {
        return false;
    }
    let header = format!("{}\n{{}}", node.value);
    // Legacy kind emits its raw header. Closure, async and const bodies
    // never inherit the enclosing Rust function's breakable stack.
    matches!(
        syn::parse_str::<Expr>(&header),
        Ok(Expr::Closure(_) | Expr::Async(_) | Expr::Const(_))
    ) || syn::parse_str::<syn::ItemFn>(&header).is_ok()
}

fn break_parts(node: &Node) -> Option<(Option<String>, bool)> {
    // Import stores the verbatim prefix, including trivia. Parse it as Rust,
    // not as whitespace-separated text, and also accept a legacy final ';'.
    let block = syn::parse_str::<syn::Block>(&format!("{{\n{}\n}}", node.value)).ok()?;
    let [Stmt::Expr(Expr::Break(jump), _)] = block.stmts.as_slice() else {
        return None;
    };
    Some((
        jump.label.as_ref().map(|label| label.to_string()),
        jump.expr.is_some(),
    ))
}

impl Graph {
    /// Resolve a Break using its actual compiler scope stack, ordered from
    /// outermost to innermost. The compiler supplies this from Flow::emit.
    pub fn break_targets_in_scopes(&self, id: NodeId, scopes: &[NodeId]) -> Option<BreakTargets> {
        let node = self.nodes.get(&id)?;
        if !matches!(node.kind, Kind::RustAction(RustAction::Break(_))) {
            return None;
        }
        let mut targets = Vec::new();
        for &scope in scopes.iter().rev() {
            let Some(node) = self.nodes.get(&scope) else {
                continue;
            };
            if is_scope_barrier(node) {
                break;
            }
            if let Some(target) = definition(scope, node) {
                targets.push(target);
            }
        }
        let nearest_unlabeled = targets.first().and_then(|target| {
            matches!(target.kind, BreakTargetKind::Loop(_)).then_some(target.id)
        });
        let mut seen = BTreeSet::new();
        for target in &mut targets {
            target.addressable = if let Some(label) = &target.label {
                seen.insert(canonical_label(label))
            } else {
                target.labelable || nearest_unlabeled == Some(target.id)
            };
        }
        let reason = |why: String| Some(format!("Break node #{}: {why}", id.0));
        let Some((label, inline_value)) = break_parts(node) else {
            return Some(BreakTargets {
                targets,
                resolved: None,
                nearest_unlabeled,
                reachable: true,
                diagnostic: reason("invalid Rust break target".into()),
            });
        };
        let resolved = if let Some(label) = &label {
            let wanted = canonical_label(label);
            targets.iter().find(|target| {
                target
                    .label
                    .as_deref()
                    .is_some_and(|actual| canonical_label(actual) == wanted)
            })
        } else {
            targets
                .iter()
                .find(|target| Some(target.id) == nearest_unlabeled)
        }
        .cloned();
        let diagnostic = match &resolved {
            None => reason(if let Some(label) = label {
                format!("no enclosing loop or block labeled {label}")
            } else if matches!(
                targets.first().map(|t| t.kind),
                Some(BreakTargetKind::LabeledBlock)
            ) {
                "an explicit label is required inside a labeled block".into()
            } else {
                "no enclosing loop; connect Break to a loop body".into()
            }),
            Some(target)
                if !target.supports_value()
                    && (inline_value
                        || node.default_at(1).is_some()
                        || self
                            .links
                            .iter()
                            .any(|edge| edge.to == (Pin { node: id, slot: 1 }))) =>
            {
                reason(format!(
                    "{} cannot receive a break value; disconnect or clear Value",
                    target.caption()
                ))
            }
            _ => None,
        };
        Some(BreakTargets {
            targets,
            resolved,
            nearest_unlabeled,
            diagnostic,
            reachable: true,
        })
    }

    /// Project the compiler's lexical execution bodies without using layout,
    /// value wires, or guessing from the closest node. The normal validated
    /// graph has at most one incoming Exec edge per node.
    pub fn break_target_index(&self) -> BTreeMap<NodeId, BreakTargets> {
        let mut result: BTreeMap<_, _> = self
            .nodes
            .iter()
            .filter_map(|(&id, node)| {
                matches!(node.kind, Kind::RustAction(RustAction::Break(_))).then(|| {
                    (
                        id,
                        BreakTargets::unavailable(id, "not reachable from a function entry"),
                    )
                })
            })
            .collect();
        if result.is_empty() {
            return result;
        }
        let mut edges = BTreeMap::<NodeId, BTreeMap<usize, NodeId>>::new();
        for edge in &self.links {
            let Some(node) = self.nodes.get(&edge.from.node) else {
                continue;
            };
            if matches!(node.pin(edge.from.slot, true), Some((_, Signal::Flow)))
                && self.nodes.get(&edge.to.node).is_some_and(|node| {
                    matches!(node.pin(edge.to.slot, false), Some((_, Signal::Flow)))
                })
            {
                edges
                    .entry(edge.from.node)
                    .or_default()
                    .insert(edge.from.slot, edge.to.node);
            }
        }
        use super::HttpAction;
        enum Visit {
            Node(NodeId),
            Enter(NodeId),
            Leave,
        }
        let mut pending: Vec<_> = self
            .nodes
            .iter()
            .filter_map(|(&id, node)| {
                let entry = node.kind == Kind::Start
                    || matches!(node.kind, Kind::HttpRoute(_))
                        && self
                            .links
                            .iter()
                            .any(|edge| edge.from == (Pin { node: id, slot: 2 }));
                entry
                    .then(|| edges.get(&id)?.get(&0).copied().map(Visit::Node))
                    .flatten()
            })
            .collect();
        let mut scopes = Vec::new();
        let mut visited = BTreeSet::new();
        let mut ambiguous = BTreeSet::new();
        while let Some(visit) = pending.pop() {
            let id = match visit {
                Visit::Node(id) => id,
                Visit::Enter(id) => {
                    scopes.push(id);
                    continue;
                }
                Visit::Leave => {
                    scopes.pop();
                    continue;
                }
            };
            if !visited.insert(id) {
                let mut nodes = vec![id];
                while let Some(shared) = nodes.pop() {
                    if ambiguous.insert(shared)
                        && let Some(children) = edges.get(&shared)
                    {
                        nodes.extend(children.values().copied());
                    }
                }
                continue;
            }
            if let Some(targets) = self.break_targets_in_scopes(id, &scopes) {
                result.insert(id, targets);
            }
            let node = &self.nodes[&id];
            let Some(children) = edges.get(&id) else {
                continue;
            };
            for (&slot, &next) in children.iter().rev() {
                let flows = match node.kind {
                    Kind::RustAction(RustAction::FunctionReturn { .. })
                    | Kind::HttpResponse(_)
                    | Kind::HttpAction(HttpAction::Serve | HttpAction::Respond(_)) => false,
                    Kind::Loop(..) | Kind::RustLoop | Kind::RustLetElse | Kind::RustElseIf => {
                        slot <= 1
                    }
                    Kind::Branch | Kind::RustIf => slot <= 2,
                    Kind::RustMatch(_) => slot <= node.match_arms.len(),
                    Kind::Sequence(_) => true,
                    _ => slot == 0,
                };
                if !flows {
                    continue;
                }
                if slot == 0 && matches!(node.kind, Kind::Loop(..) | Kind::RustLoop) {
                    pending.extend([Visit::Leave, Visit::Node(next), Visit::Enter(id)]);
                } else {
                    pending.push(Visit::Node(next));
                }
            }
        }
        for id in ambiguous {
            if let Some(targets) = result.get_mut(&id) {
                *targets = BreakTargets::unavailable(
                    id,
                    "ambiguous execution scope; check the Exec wires",
                );
                targets.reachable = true;
            }
        }
        result
    }

    pub fn break_targets(&self, id: NodeId) -> Option<BreakTargets> {
        if !matches!(
            self.nodes.get(&id)?.kind,
            Kind::RustAction(RustAction::Break(_))
        ) {
            return None;
        }
        self.break_target_index().remove(&id)
    }
}
