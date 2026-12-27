//! Graph editing operations. A gesture can combine several operations before its checkpoint.
use crate::{
    clipboard::Fragment,
    graph::{ConnectionPlan, Link, Node, NodeId, Pin},
    session::EditorSession,
};
use anyhow::Result;
use std::collections::BTreeSet;

impl EditorSession {
    pub fn paste(&mut self, fragment: Fragment, at: [f32; 2]) -> Result<BTreeSet<NodeId>> {
        fragment.insert(&mut self.graph, at)
    }

    pub fn place_node(
        &mut self,
        node: Node,
        at: [f32; 2],
        from: Option<(Pin, usize)>,
        to: Option<(Pin, usize)>,
        hint: Option<&str>,
    ) -> Result<NodeId> {
        let id = self.graph.place(node, at)?;
        let link = from
            .map(|(from, slot)| Link {
                from,
                to: Pin { node: id, slot },
            })
            .or_else(|| {
                to.map(|(to, slot)| Link {
                    from: Pin { node: id, slot },
                    to,
                })
            });
        if let Some(link) = link
            && let Err(error) = self.graph.connect_with_hint(link, hint)
        {
            self.graph.nodes.remove(&id);
            return Err(error);
        }
        Ok(id)
    }

    pub fn remove_nodes(&mut self, selection: &mut BTreeSet<NodeId>) {
        selection.retain(|id| {
            self.graph
                .nodes
                .get(id)
                .is_some_and(|node| !node.kind.is_signature_node())
        });
        if selection.len() == 1
            && let Some(id) = selection.first()
        {
            self.graph.remove_and_reconnect(*id);
        } else {
            self.graph.nodes.retain(|id, _| !selection.contains(id));
            self.graph.links.retain(|link| {
                !selection.contains(&link.from.node) && !selection.contains(&link.to.node)
            });
        }
    }

    pub fn disconnect(&mut self, link: Link) {
        self.graph.links.retain(|old| *old != link);
    }

    pub fn plan_wire(
        &self,
        link: Link,
        moving: Option<Link>,
        hint: Option<&str>,
    ) -> Result<ConnectionPlan> {
        let plan = self.graph.plan_wire(link, None, moving)?;
        // A proposed connection can change Rust's expected type. Use a
        // snapshot hint to confirm, never to reject an otherwise legal rewire.
        Ok(hint
            .and_then(|ty| self.graph.plan_wire(link, Some(ty), moving).ok())
            .unwrap_or(plan))
    }

    pub fn apply_wire(&mut self, plan: ConnectionPlan, original: Option<Link>) {
        let links = plan.links;
        if let (Some(old), Some(&new)) = (original, links.last())
            && let Some(route) = self.graph.routes.iter_mut().find(|r| r.link == old)
        {
            route.link = new;
        }
        self.graph.links = links;
    }
}
