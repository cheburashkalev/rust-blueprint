use super::{Graph, Link, NodeId, Pin, Signal, reaches};
use anyhow::{Context, Result, ensure};

impl Graph {
    /// Each pair contains the receiving slot and the producing slot on the
    /// inserted node. Existing inputs and occupied flow outputs are excluded.
    pub fn insertion_options(&self, wire: Link, id: NodeId) -> Vec<(usize, usize)> {
        let Some(node) = self.nodes.get(&id) else {
            return Vec::new();
        };
        if node.kind.is_signature_node()
            || wire.from.node == id
            || wire.to.node == id
            || !self.links.contains(&wire)
        {
            return Vec::new();
        }
        let mut choices = Vec::new();
        for input in 0..node.pin_count(false) {
            let left = Link {
                from: wire.from,
                to: Pin {
                    node: id,
                    slot: input,
                },
            };
            if self.links.iter().any(|old| old.to == left.to) || self.check_link(left).is_err() {
                continue;
            }
            for output in 0..node.pin_count(true) {
                let right = Link {
                    from: Pin {
                        node: id,
                        slot: output,
                    },
                    to: wire.to,
                };
                let Ok(signal) = self.check_link(right) else {
                    continue;
                };
                if self.links.iter().any(|old| {
                    old.from == right.from && (old.to == right.to || signal == Signal::Flow)
                }) {
                    continue;
                }
                if choices.is_empty() {
                    let rest: Vec<_> = self
                        .links
                        .iter()
                        .copied()
                        .filter(|old| *old != wire)
                        .collect();
                    if reaches(id, wire.from.node, &rest) || reaches(wire.to.node, id, &rest) {
                        return Vec::new();
                    }
                }
                if signal != Signal::Flow {
                    // Both halves must agree on the inserted call's type parameters.
                    let mut candidate: Vec<_> =
                        self.links.iter().copied().filter(|l| *l != wire).collect();
                    candidate.extend([left, right]);
                    if self.infer_links(&candidate, None).is_err() {
                        continue;
                    }
                }
                choices.push((input, output));
            }
        }
        choices
    }

    #[cfg(test)]
    pub fn insert_into_wire(
        &mut self,
        wire: Link,
        id: NodeId,
        slots: (usize, usize),
    ) -> Result<()> {
        self.insert_into_wire_at(wire, id, slots, 0)
    }
    pub fn insert_into_wire_at(
        &mut self,
        wire: Link,
        id: NodeId,
        slots: (usize, usize),
        segment: usize,
    ) -> Result<()> {
        ensure!(
            self.insertion_options(wire, id).contains(&slots),
            "The selected wire or ports changed"
        );
        let i = self
            .links
            .iter()
            .position(|link| *link == wire)
            .context("Missing wire")?;
        let mut points = self.route_points(wire).to_vec();
        ensure!(segment <= points.len(), "The wire route changed");
        let tail = points.split_off(segment);
        self.routes.retain(|route| route.link != wire);
        self.links[i] = Link {
            from: wire.from,
            to: Pin {
                node: id,
                slot: slots.0,
            },
        };
        self.links.insert(
            i + 1,
            Link {
                from: Pin {
                    node: id,
                    slot: slots.1,
                },
                to: wire.to,
            },
        );
        self.set_route(self.links[i], points)?;
        self.set_route(self.links[i + 1], tail)?;
        Ok(())
    }

    /// Reconnect only a single incoming/outgoing pair. A branch or a node
    /// carrying both data and execution must never select a route implicitly.
    pub fn remove_and_reconnect(&mut self, id: NodeId) {
        if self
            .nodes
            .get(&id)
            .is_none_or(|node| node.kind.is_signature_node())
        {
            return;
        }
        let incoming: Vec<_> = self
            .links
            .iter()
            .filter(|l| l.to.node == id)
            .map(|l| l.from)
            .collect();
        let outgoing: Vec<_> = self
            .links
            .iter()
            .filter(|l| l.from.node == id)
            .map(|l| l.to)
            .collect();
        let mut points = Vec::new();
        if incoming.len() == 1 && outgoing.len() == 1 {
            for input in [true, false] {
                if let Some(wire) = self.links.iter().find(|l| {
                    if input {
                        l.to.node == id
                    } else {
                        l.from.node == id
                    }
                }) {
                    points.extend_from_slice(self.route_points(*wire));
                }
            }
        }
        self.nodes.remove(&id);
        self.links.retain(|l| l.from.node != id && l.to.node != id);
        self.prune_routes();
        if let ([from], [to]) = (incoming.as_slice(), outgoing.as_slice())
            && let Ok(links) = self.connection_plan(
                Link {
                    from: *from,
                    to: *to,
                },
                None,
                None,
            )
            && links.len() == self.links.len() + 1
        {
            self.links = links;
            if !points.is_empty() {
                self.routes.push(super::WireRoute {
                    link: Link {
                        from: *from,
                        to: *to,
                    },
                    points,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Kind;

    #[test]
    fn insertion_preserves_fanout_and_rejects_stale_selection() -> Result<()> {
        let mut graph = Graph::demo();
        let wire = graph.links[1];
        let node = graph.add(Kind::Add, [150., 30.])?;
        let extra = graph.add(Kind::Print, [740., 20.])?;
        let sibling = Link {
            from: wire.from,
            to: Pin {
                node: extra,
                slot: 1,
            },
        };
        graph.connect(sibling)?;
        assert_eq!(graph.insertion_options(wire, node), [(0, 0), (1, 0)]);
        let occupying = Link {
            from: graph.links[2].from,
            to: Pin { node, slot: 0 },
        };
        graph.connect(occupying)?;
        let before = graph.clone();
        assert!(graph.insert_into_wire(wire, node, (0, 0)).is_err());
        assert_eq!(graph, before);
        graph.insert_into_wire(wire, node, (1, 0))?;
        assert!(graph.links.contains(&sibling) && graph.links.contains(&occupying));
        assert!(!graph.links.contains(&wire));
        graph.validate_saved()?;
        graph.remove_and_reconnect(node);
        assert!(!graph.links.contains(&wire));
        assert!(graph.links.contains(&sibling));
        Ok(())
    }

    #[test]
    fn single_flow_pair_can_be_inserted_and_removed_without_guessing() -> Result<()> {
        let mut graph = Graph::demo();
        let wire = graph.links[0];
        let node = graph.add(Kind::Print, [240., 20.])?;
        assert_eq!(graph.insertion_options(wire, node), [(0, 0)]);
        let points = vec![[100., 12.], [450., 15.]];
        graph.set_route(wire, points.clone())?;
        graph.insert_into_wire_at(wire, node, (0, 0), 1)?;
        assert_eq!(graph.routes.len(), 2);
        graph.validate_saved()?;
        graph.remove_and_reconnect(node);
        assert_eq!(graph.route_points(wire), points);
        assert!(graph.links.contains(&wire));
        assert_eq!(graph.links.len(), 4);
        Ok(())
    }
}
