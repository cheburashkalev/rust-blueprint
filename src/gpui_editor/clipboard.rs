use super::Editor;
use crate::graph::{Graph, Link, Node, NodeId, Pin, VisualTemplateUse};
use anyhow::{Context as _, Result, ensure};
use gpui::{App, ClipboardItem, Context, Window};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const PREFIX: &str = "Rust Blueprint nodes v1: ";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Fragment {
    pub(super) nodes: BTreeMap<NodeId, Node>,
    links: Vec<Link>,
    #[serde(default)]
    routes: Vec<crate::graph::WireRoute>,
    #[serde(default)]
    frames: Vec<crate::graph::CommentFrame>,
    #[serde(default)]
    folds: Vec<crate::graph::Fold>,
    #[serde(default)]
    notes: BTreeMap<NodeId, String>,
    #[serde(default)]
    pub(super) visual_template_uses: Vec<VisualTemplateUse>,
}

impl Fragment {
    pub(super) fn capture(graph: &Graph, selection: BTreeSet<NodeId>) -> Result<Self> {
        Self::capture_group(graph, selection, vec![])
    }
    fn capture_group(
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

    pub(super) fn insert(self, graph: &mut Graph, at: [f32; 2]) -> Result<BTreeSet<NodeId>> {
        self.insert_mapped(graph, at).map(|(selected, _)| selected)
    }

    pub(super) fn insert_mapped(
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

pub(super) fn has_nodes(cx: &App) -> bool {
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .is_some_and(|text| text.starts_with(PREFIX))
}

impl Editor {
    pub(super) fn capture_selection(&self) -> Result<Fragment> {
        if let Some(index) = self.selected_frame() {
            let (nodes, mut frames) = super::canvas::enclosed(&self.graph, index);
            frames.sort_by_key(|i| *i != index);
            return Fragment::capture_group(
                &self.graph,
                nodes,
                frames
                    .into_iter()
                    .map(|i| self.graph.frames[i].clone())
                    .collect(),
            );
        }
        let mut ids = self.canvas_state.selection.clone();
        ids.extend(self.selected);
        Fragment::capture(&self.graph, ids)
    }
    fn insert_selection(&mut self, fragment: Fragment, at: [f32; 2]) -> Result<usize> {
        let first = self.graph.frames.len();
        let selected = fragment.insert(&mut self.graph, at)?;
        let count = selected.len();
        self.clear_comments();
        if first < self.graph.frames.len() {
            self.select_frame(first);
        } else {
            self.selected = selected.first().copied();
            self.canvas_state.selection = selected;
        }
        Ok(count)
    }

    pub(super) fn duplicate_nodes(&mut self) -> Result<()> {
        ensure!(
            self.has_canvas(),
            "Open a function before duplicating nodes"
        );
        if let Some(reason) = self
            .document
            .as_ref()
            .and_then(super::Document::read_only_reason)
        {
            anyhow::bail!("Read only. {reason}");
        }
        let fragment = self.capture_selection()?;
        let mut at = [f32::INFINITY; 2];
        for frame in &fragment.frames {
            for axis in 0..2 {
                at[axis] = at[axis].min(frame.position[axis] + 32.);
            }
        }
        for node in fragment.nodes.values() {
            for axis in 0..2 {
                at[axis] = at[axis].min(node.position[axis] + 32.);
            }
        }
        self.insert_selection(fragment, at)?;
        self.record_change("Duplicate nodes", Vec::new());
        Ok(())
    }

    pub(super) fn copy_nodes(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let fragment = self.capture_selection()?;
        cx.write_to_clipboard(ClipboardItem::new_string(format!(
            "{PREFIX}{}",
            serde_json::to_string(&fragment)?
        )));
        self.status = format!(
            "Copied {} node(s), {} frame(s)",
            fragment.nodes.len(),
            fragment.frames.len()
        );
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
        let frames = fragment.frames.len();
        let count = self.insert_selection(fragment, at)?;
        self.status = format!("Pasted {count} node(s), {frames} frame(s)");
        self.canvas_state.context = None;
        self.panel.menu = None;
        self.changed();
        window.focus(&self.focus, cx);
        cx.notify();
        Ok(())
    }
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
        source.set_route(source.links[1], vec![[210., 300.]])?;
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
            assert_eq!(
                dest.route_points(Link {
                    from: Pin {
                        node: NodeId(first),
                        slot: 0
                    },
                    to: Pin {
                        node: NodeId(first + 1),
                        slot: 0
                    }
                }),
                &[[266., 398.]]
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
    fn nested_comments_transfer_between_saved_functions() -> Result<()> {
        use crate::gpui_editor::Document;
        use crate::graph::CommentFrame;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        let source = "fn first() { /* keep this */ println!(\"{}\", 1 + 2); }\nfn second() {}\n";
        std::fs::write(&path, source)?;
        let mut doc = Document::open(&path)?;
        let mut graph = doc.select_graph(0)?;
        let wire = *graph
            .links
            .iter()
            .find(|l| {
                !graph.nodes[&l.from.node].kind.is_signature_node()
                    && !graph.nodes[&l.to.node].kind.is_signature_node()
            })
            .context("Missing internal wire")?;
        graph.set_route(wire, vec![[200., 100.]])?;
        graph.notes.insert(wire.from.node, "User note".into());
        for i in [1, 2] {
            let pad = i as f32 * 100.;
            graph.frames.push(CommentFrame {
                key: i,
                title: format!("Frame {i}"),
                note: "Layout".into(),
                position: [-pad, -pad],
                size: [8000. + pad * 2., 4000. + pad * 2.],
                color: 0x345678,
                move_contents: true,
            });
        }
        doc.save_graph(0, &graph)?;
        assert_eq!(std::fs::read_to_string(&path)?, source);
        let (ids, indices) = crate::gpui_editor::canvas::enclosed(&graph, 1);
        assert_eq!(indices.len(), 2);
        let data = serde_json::to_string(&Fragment::capture_group(
            &graph,
            ids,
            indices
                .into_iter()
                .map(|i| graph.frames[i].clone())
                .collect(),
        )?)?;
        let mut target = doc.select_graph(1)?;
        let pasted = serde_json::from_str::<Fragment>(&data)?.insert(&mut target, [40., 80.])?;
        assert_eq!(target.frames.len(), 2);
        assert_eq!(target.routes[0].points, [[440., 380.]]);
        assert_eq!(target.notes.len(), 1);
        assert!(target.notes.keys().all(|id| pasted.contains(id)));
        target.frames[0].title = "Independent copy".into();
        doc.save_graph(1, &target)?;
        let reopened = Document::open(&path)?;
        assert_eq!(reopened.select_graph(0)?, graph);
        assert_eq!(reopened.select_graph(1)?, target);
        assert!(
            std::fs::read_to_string(&path)?
                .starts_with(source.lines().next().context("Missing source")?)
        );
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
