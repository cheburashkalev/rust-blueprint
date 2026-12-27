use super::{Graph, Kind, Link, Node, NodeId, Pin, RustAction, Signal};
use anyhow::Result;

impl Kind {
    pub fn is_signature_node(self) -> bool {
        matches!(
            self,
            Self::Start | Self::RustAction(RustAction::FunctionReturn { .. })
        )
    }
}

impl Graph {
    pub fn has_tail_before_return(&self, mut id: NodeId) -> bool {
        if !self.nodes.get(&id).is_some_and(|node| {
            matches!(
                node.kind,
                Kind::RustAction(RustAction::FunctionReturn {
                    implicit_tail: true
                })
            )
        }) {
            return false;
        }
        for _ in 0..self.nodes.len() {
            let Some(edge) = self
                .links
                .iter()
                .find(|edge| edge.to == (Pin { node: id, slot: 0 }))
            else {
                break;
            };
            id = edge.from.node;
            let Some(node) = self.nodes.get(&id) else {
                break;
            };
            if node.kind != Kind::RustAction(RustAction::Comment) {
                return is_tail_expression(node);
            }
        }
        false
    }

    pub fn set_function_output(&mut self, output: Option<&str>) -> Result<()> {
        let output = output
            .map(str::trim)
            .filter(|ty| !matches!(*ty, "" | "()" | "!"));
        let mut end = None;
        let mut changed = Vec::new();
        for (&id, node) in &mut self.nodes {
            if let Kind::RustAction(RustAction::FunctionReturn { implicit_tail }) = node.kind {
                end = Some((id, implicit_tail));
            } else if !matches!(node.kind, Kind::RustAction(RustAction::Return(_))) {
                continue;
            }
            if !node.return_type.is_empty() && output.is_some_and(|ty| ty != node.return_type) {
                changed.push(id);
            }
            if node.return_type != output.unwrap_or_default() {
                node.input_defaults.remove(&1);
            }
            node.return_type = output.unwrap_or_default().into();
        }
        if let Some((id, implicit_tail)) = end {
            if output.is_none() {
                if self
                    .links
                    .iter()
                    .any(|edge| edge.to == (Pin { node: id, slot: 1 }))
                {
                    if let Some(node) = self.nodes.get_mut(&id) {
                        node.kind = Kind::RustAction(RustAction::Evaluate(true));
                        if implicit_tail {
                            node.value = ";".into();
                        }
                    }
                } else if implicit_tail {
                    if let Some(node) = self.nodes.get_mut(&id) {
                        node.kind = Kind::RustAction(RustAction::Empty);
                        node.value = ";".into();
                    }
                } else {
                    self.links
                        .retain(|edge| edge.to.node != id && edge.from.node != id);
                    self.nodes.remove(&id);
                }
            }
        } else if let Some(ty) = output {
            self.attach_function_return(ty)?;
        }
        if !changed.is_empty() {
            let links = std::mem::take(&mut self.links);
            self.links = links
                .into_iter()
                .filter(|link| {
                    link.to.slot != 1
                        || !changed.contains(&link.to.node)
                        || self.check_link(*link).is_ok()
                })
                .collect();
        }
        self.prune_routes();
        Ok(())
    }

    fn attach_function_return(&mut self, ty: &str) -> Result<()> {
        let Some((&start, _)) = self.nodes.iter().find(|(_, n)| n.kind == Kind::Start) else {
            return Ok(());
        };
        let mut id = start;
        let mut implicit_tail = false;
        let mut explicit = false;
        let from = loop {
            let node = &self.nodes[&id];
            match node.kind {
                Kind::HttpAction(super::HttpAction::Serve | super::HttpAction::Respond(_)) => {
                    return Ok(());
                }
                Kind::RustAction(RustAction::Comment) => {}
                Kind::RustAction(RustAction::Return(_)) => {
                    explicit = true;
                }
                _ => {
                    explicit = false;
                    implicit_tail = is_tail_expression(node);
                }
            }
            let continuation = if let Kind::Sequence(count) = node.kind {
                // An automatic return belongs after the last connected step.
                self.links
                    .iter()
                    .filter(|l| l.from.node == id)
                    .map(|l| l.from.slot)
                    .max()
                    .or_else(|| usize::from(count).checked_sub(1))
            } else {
                node.kind
                    .outputs()
                    .iter()
                    .position(|pin| *pin == ("Then", Signal::Flow))
            };
            let Some(slot) = continuation else {
                break None;
            };
            let pin = Pin { node: id, slot };
            if let Some(edge) = self.links.iter().find(|edge| edge.from == pin) {
                id = edge.to.node;
            } else {
                break Some(pin);
            }
        };

        let node = self
            .nodes
            .get_mut(&id)
            .ok_or_else(|| anyhow::anyhow!("Missing final node"))?;
        if (node.kind == Kind::RustAction(RustAction::Evaluate(false)) && node.value.is_empty())
            || (matches!(node.kind, Kind::RustAction(RustAction::Return(_)))
                && node.value == "return")
        {
            node.value.clear();
            node.kind = Kind::RustAction(RustAction::FunctionReturn {
                implicit_tail: false,
            });
            node.return_type = ty.into();
        } else if !explicit {
            let [x, y] = node.position;
            let end = self.add(
                Kind::RustAction(RustAction::FunctionReturn { implicit_tail }),
                [x + 240.0, y],
            )?;
            if let Some(node) = self.nodes.get_mut(&end) {
                node.return_type = ty.into();
            }
            if let Some(from) = from {
                self.connect(Link {
                    from,
                    to: Pin { node: end, slot: 0 },
                })?;
            }
        }
        Ok(())
    }
}

fn is_tail_expression(node: &Node) -> bool {
    match node.kind {
        Kind::RustInvoke | Kind::Println => node
            .syntax
            .as_ref()
            .and_then(|s| s.fragments.last())
            .is_some_and(|tail| !tail.trim_end().ends_with(';')),
        Kind::Branch
        | Kind::RustIf
        | Kind::RustLoop
        | Kind::Loop(_, false)
        | Kind::RustMatch(false)
        | Kind::RustAction(RustAction::Evaluate(false)) => true,
        _ => false,
    }
}
