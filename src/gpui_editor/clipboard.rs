use super::Editor;
use crate::graph::{Graph, Link, Node, NodeId, Pin};
use anyhow::{Context as _, Result, ensure};
use gpui::{App, ClipboardItem, Context, KeyBinding, Window};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const PREFIX: &str = "Rust Blueprint nodes v1: ";

pub(super) fn bind_keys(cx: &mut App) {
    let canvas = Some("Blueprint && !TextInput");
    cx.bind_keys([
        KeyBinding::new("ctrl-c", super::CopyNodes, canvas),
        KeyBinding::new("ctrl-v", super::PasteNodes, canvas),
    ]);
}

#[derive(Serialize, Deserialize)]
struct Fragment {
    nodes: BTreeMap<NodeId, Node>,
    links: Vec<Link>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Kind, RustAction};

    #[test]
    fn group_round_trip_between_canvases_preserves_relative_layout_and_internal_wires() -> Result<()>
    {
        let mut source = Graph::demo();
        let terminal = source.add(
            Kind::RustAction(RustAction::FunctionReturn {
                implicit_tail: false,
            }),
            [80., 80.],
        )?;
        let selection = [NodeId(0), NodeId(1), NodeId(3), NodeId(4), terminal]
            .into_iter()
            .collect();
        let data = serde_json::to_string(&Fragment::capture(&source, selection)?)?;
        let mut dest = Graph::demo();
        let original = dest.clone();
        for first in [5, 8] {
            let pasted =
                serde_json::from_str::<Fragment>(&data)?.insert(&mut dest, [100., 200.])?;
            assert_eq!(
                pasted,
                [NodeId(first), NodeId(first + 1), NodeId(first + 2)]
                    .into_iter()
                    .collect()
            );
            assert_eq!(dest.nodes[&NodeId(first)].position, [100., 288.]);
            assert_eq!(dest.nodes[&NodeId(first)].value, "19");
            assert_eq!(dest.nodes[&NodeId(first + 2)].position, [588., 200.]);
            assert_eq!(
                dest.links
                    .iter()
                    .filter(|l| pasted.contains(&l.to.node))
                    .count(),
                2
            );
            assert!(dest.links.contains(&Link {
                from: Pin {
                    node: NodeId(first + 1),
                    slot: 0
                },
                to: Pin {
                    node: NodeId(first + 2),
                    slot: 1
                }
            }));
            dest.validate_saved()?;
        }
        for (id, node) in original.nodes {
            assert_eq!(dest.nodes[&id], node);
        }
        assert!(original.links.iter().all(|l| dest.links.contains(l)));
        Ok(())
    }

    #[test]
    fn invalid_clipboard_wire_leaves_the_destination_untouched() -> Result<()> {
        let mut graph = Graph::demo();
        let original = graph.clone();
        let mut fragment = Fragment::capture(&graph, [NodeId(1), NodeId(3)].into_iter().collect())?;
        fragment.links[0].to.slot = usize::MAX;
        assert!(fragment.insert(&mut graph, [0., 0.]).is_err());
        assert_eq!(graph, original);
        assert!(Fragment::capture(&graph, [NodeId(0)].into_iter().collect()).is_err());
        Ok(())
    }
}

impl Fragment {
    fn capture(graph: &Graph, selection: BTreeSet<NodeId>) -> Result<Self> {
        let nodes: BTreeMap<_, _> = selection
            .into_iter()
            .filter_map(|id| {
                let node = graph.nodes.get(&id)?;
                (!node.kind.is_signature_node()).then(|| (id, node.clone()))
            })
            .collect();
        ensure!(
            !nodes.is_empty(),
            "Select nodes other than the function entry or return"
        );
        let links = graph
            .links
            .iter()
            .copied()
            .filter(|edge| nodes.contains_key(&edge.from.node) && nodes.contains_key(&edge.to.node))
            .collect();
        Ok(Self { nodes, links })
    }

    fn insert(self, graph: &mut Graph, at: [f32; 2]) -> Result<BTreeSet<NodeId>> {
        ensure!(!self.nodes.is_empty(), "No nodes to paste");
        let mut origin = [f32::INFINITY; 2];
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
        staged.validate_saved()?;
        staged.nodes.remove(&NodeId(0));
        graph.nodes.append(&mut staged.nodes);
        graph.links.append(&mut staged.links);
        Ok(ids.into_values().collect())
    }
}

pub(super) fn has_nodes(cx: &App) -> bool {
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .is_some_and(|text| text.starts_with(PREFIX))
}

impl Editor {
    pub(super) fn copy_nodes(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let mut selected = self.canvas_state.selection.clone();
        selected.extend(self.selected);
        let fragment = Fragment::capture(&self.graph, selected)?;
        cx.write_to_clipboard(ClipboardItem::new_string(format!(
            "{PREFIX}{}",
            serde_json::to_string(&fragment)?
        )));
        self.status = format!("Copied {} node(s)", fragment.nodes.len());
        Ok(())
    }

    pub(super) fn paste_nodes(
        &mut self,
        at: [f32; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(self.has_canvas(), "Open a function before pasting nodes");
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .context("Clipboard contains no nodes")?;
        let data = text
            .strip_prefix(PREFIX)
            .context("Clipboard contains no Rust Blueprint nodes")?;
        let fragment: Fragment =
            serde_json::from_str(data).context("Invalid node clipboard data")?;
        let selected = fragment.insert(&mut self.graph, at)?;
        self.status = format!("Pasted {} node(s)", selected.len());
        self.selected = selected.first().copied();
        self.canvas_state.selection = selected;
        self.canvas_state.context = None;
        self.panel.menu = None;
        self.changed();
        window.focus(&self.focus);
        cx.notify();
        Ok(())
    }
}
