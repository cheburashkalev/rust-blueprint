use super::Editor;
#[cfg(test)]
use crate::graph::{Graph, Link, NodeId, Pin};
use anyhow::{Context as _, Result, ensure};
pub(super) use blueprint_application::clipboard::Fragment;
use blueprint_application::clipboard::PREFIX;
use gpui::{App, ClipboardItem, Context, Window};

pub(super) fn has_nodes(cx: &App) -> bool {
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .is_some_and(|text| text.starts_with(PREFIX))
}

impl Editor {
    pub(super) fn capture_selection(&self) -> Result<Fragment> {
        if let Some(index) = self.selected_frame() {
            let (nodes, mut frames) = super::canvas::enclosed(self.session.graph(), index);
            frames.sort_by_key(|i| *i != index);
            return Fragment::capture_group(
                self.session.graph(),
                nodes,
                frames
                    .into_iter()
                    .map(|i| self.session.graph().frames[i].clone())
                    .collect(),
            );
        }
        let mut ids = self.canvas_state.selection.clone();
        ids.extend(self.selected);
        Fragment::capture(self.session.graph(), ids)
    }
    fn insert_selection(&mut self, fragment: Fragment, at: [f32; 2]) -> Result<usize> {
        let first = self.session.graph().frames.len();
        let selected = self.session.paste(fragment, at)?;
        let count = selected.len();
        self.clear_comments();
        if first < self.session.graph().frames.len() {
            self.select_frame(first);
        } else {
            self.selected = selected.first().copied();
            self.canvas_state.selection = selected;
        }
        Ok(count)
    }

    pub(super) fn duplicate_nodes(&mut self) -> Result<()> {
        ensure!(
            self.session.has_canvas(),
            "Open a function before duplicating nodes"
        );
        if let Some(reason) = self
            .session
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
        ensure!(
            self.session.has_canvas(),
            "Open a function before pasting nodes"
        );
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
        let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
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
        doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &graph)?;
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
        doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 1, &target)?;
        let reopened = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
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
