use crate::graph::{Graph, Link, Node, NodeId, Pin, VisualTemplateUse};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const PREFIX: &str = "Rust Blueprint nodes v1: ";

#[derive(Clone, Serialize, Deserialize)]
pub struct Fragment {
    pub nodes: BTreeMap<NodeId, Node>,
    pub links: Vec<Link>,
    #[serde(default)]
    routes: Vec<crate::graph::WireRoute>,
    #[serde(default)]
    pub frames: Vec<crate::graph::CommentFrame>,
    #[serde(default)]
    folds: Vec<crate::graph::Fold>,
    #[serde(default)]
    notes: BTreeMap<NodeId, String>,
    #[serde(default)]
    pub visual_template_uses: Vec<VisualTemplateUse>,
}

impl Fragment {
    pub fn capture(graph: &Graph, selection: BTreeSet<NodeId>) -> Result<Self> {
        Self::capture_group(graph, selection, vec![])
    }
    pub fn capture_group(
        graph: &Graph,
        selection: BTreeSet<NodeId>,
        frames: Vec<crate::graph::CommentFrame>,
    ) -> Result<Self> {
        let nodes: BTreeMap<_, _> = selection
            .into_iter()
            .filter_map(|id| {
                let node = graph.nodes.get(&id)?;
                (!node.kind.is_signature_node()).then(|| (id, node.clone()))
            })
            .collect();
        let selected_nodes: BTreeSet<_> = nodes.keys().copied().collect();
        ensure!(
            !nodes.is_empty() || !frames.is_empty(),
            "Select nodes other than the function entry or return"
        );
        let links = graph
            .links
            .iter()
            .copied()
            .filter(|edge| nodes.contains_key(&edge.from.node) && nodes.contains_key(&edge.to.node))
            .collect();
        let routes = graph
            .routes
            .iter()
            .filter(|route| {
                nodes.contains_key(&route.link.from.node) && nodes.contains_key(&route.link.to.node)
            })
            .cloned()
            .collect();
        let notes = graph
            .notes
            .iter()
            .filter(|(id, _)| nodes.contains_key(id))
            .map(|(id, n)| (*id, n.clone()))
            .collect();
        let folds = graph
            .folds
            .iter()
            .filter(|fold| fold.members.iter().all(|id| nodes.contains_key(id)))
            .cloned()
            .collect();
        let visual_template_uses = graph
            .visual_template_uses
            .iter()
            .filter(|usage| {
                selected_nodes.contains(&usage.root) && usage.nodes.is_subset(&selected_nodes)
            })
            .map(|usage| {
                let mut usage = usage.clone();
                usage.constraint_check = None;
                usage
            })
            .collect();
        Ok(Self {
            folds,
            notes,
            frames,
            nodes,
            links,
            routes,
            visual_template_uses,
        })
    }

    pub fn insert(self, graph: &mut Graph, at: [f32; 2]) -> Result<BTreeSet<NodeId>> {
        self.insert_mapped(graph, at).map(|(selected, _)| selected)
    }

    pub fn insert_mapped(
        self,
        graph: &mut Graph,
        at: [f32; 2],
    ) -> Result<(BTreeSet<NodeId>, BTreeMap<NodeId, NodeId>)> {
        ensure!(
            !self.nodes.is_empty() || !self.frames.is_empty(),
            "No nodes or frames to paste"
        );
        let mut origin = [f32::INFINITY; 2];
        for frame in &self.frames {
            ensure!(frame.valid(), "Invalid frame");
            for i in 0..2 {
                origin[i] = origin[i].min(frame.position[i]);
            }
        }
        for node in self.nodes.values() {
            ensure!(
                !node.kind.is_signature_node(),
                "Function entry and return belong to their canvas"
            );
            ensure!(
                node.position.iter().all(|p| p.is_finite()),
                "Invalid node position"
            );
            for i in 0..2 {
                origin[i] = origin[i].min(node.position[i]);
            }
        }
        // Stage the whole fragment so a stale pin or exhausted ID range cannot leave a partial paste.
        let mut staged = Graph::empty();
        let mut ids = BTreeMap::new();
        let mut last = graph.nodes.keys().next_back().map_or(0, |id| id.0);
        for (old, mut node) in self.nodes {
            last = last.checked_add(1).context("Node ID limit reached")?;
            let id = NodeId(last);
            for i in 0..2 {
                node.position[i] = at[i] + (node.position[i] - origin[i]);
            }
            ensure!(
                node.position.iter().all(|p| p.is_finite()),
                "Invalid paste position"
            );
            ids.insert(old, id);
            staged.nodes.insert(id, node);
        }
        let remap = |pin: Pin| -> Result<Pin> {
            Ok(Pin {
                node: *ids
                    .get(&pin.node)
                    .context("Wire refers to a node outside the selection")?,
                slot: pin.slot,
            })
        };
        for link in self.links {
            staged.links.push(Link {
                from: remap(link.from)?,
                to: remap(link.to)?,
            });
        }
        for mut route in self.routes {
            route.link.from = remap(route.link.from)?;
            route.link.to = remap(route.link.to)?;
            for point in &mut route.points {
                for axis in 0..2 {
                    point[axis] = at[axis] + (point[axis] - origin[axis]);
                }
            }
            staged.routes.push(route);
        }
        let mut keys = graph.available_frame_keys();
        for mut frame in self.frames {
            frame.key = keys.next().context("Frame ID limit reached")?;
            for axis in 0..2 {
                frame.position[axis] = at[axis] + (frame.position[axis] - origin[axis]);
            }
            staged.frames.push(frame);
        }
        for (id, note) in self.notes {
            staged
                .notes
                .insert(*ids.get(&id).context("Note outside selection")?, note);
        }
        let mut keys = (1u64..).filter(|key| graph.folds.iter().all(|f| f.key != *key));
        for mut fold in self.folds {
            fold.key = keys.next().context("No group identifier")?;
            fold.members = fold
                .members
                .iter()
                .map(|id| {
                    ids.get(id)
                        .copied()
                        .context("Group contains a missing node")
                })
                .collect::<Result<_>>()?;
            staged.folds.push(fold);
        }
        for mut usage in self.visual_template_uses {
            usage.root = *ids
                .get(&usage.root)
                .context("Visual template root outside selection")?;
            usage.nodes = usage
                .nodes
                .iter()
                .map(|id| {
                    ids.get(id)
                        .copied()
                        .context("Template node outside selection")
                })
                .collect::<Result<_>>()?;
            for instance_node in usage.source_nodes.values_mut() {
                *instance_node = *ids
                    .get(instance_node)
                    .context("Template source map refers outside the selection")?;
            }
            for port in usage.input_ports.iter_mut().chain(&mut usage.output_ports) {
                port.pin.node = *ids
                    .get(&port.pin.node)
                    .context("Template port outside selection")?;
            }
            usage.constraint_check = usage
                .constraint_check
                .map(|id| {
                    ids.get(&id)
                        .copied()
                        .context("Template check outside selection")
                })
                .transpose()?;
            staged.visual_template_uses.push(usage);
        }
        staged.validate_saved()?;
        staged.nodes.remove(&NodeId(0));
        graph.nodes.append(&mut staged.nodes);
        graph.links.append(&mut staged.links);
        graph.routes.append(&mut staged.routes);
        graph.frames.append(&mut staged.frames);
        graph.folds.append(&mut staged.folds);
        graph.notes.append(&mut staged.notes);
        graph
            .visual_template_uses
            .append(&mut staged.visual_template_uses);
        let selected = ids.values().copied().collect();
        Ok((selected, ids))
    }
}
