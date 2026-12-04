use std::collections::VecDeque;

use super::{Canvas, Graph};

#[derive(Default)]
pub(super) struct History {
    states: VecDeque<Graph>,
    current: usize,
}

impl Canvas {
    pub fn observe_graph(&mut self, graph: &Graph) {
        if self.dragged.is_some() {
            return;
        }
        let history = &mut self.history;
        if let Some(previous) = history.states.get(history.current) {
            if previous == graph {
                return;
            }
            // Signatures and Cargo settings also live outside the canvas. A graph-only
            // undo must never roll back half of one of those edits.
            if previous.cargo != graph.cargo
                || previous.modules != graph.modules
                || previous.http_port != graph.http_port
                || signature_changed(previous, graph)
            {
                history.states.clear();
            }
        }
        history.states.truncate(history.current + 1);
        if history.states.len() == 33 {
            history.states.pop_front();
        }
        history.states.push_back(graph.clone());
        history.current = history.states.len() - 1;
    }

    pub fn can_step_history(&self, redo: bool) -> bool {
        self.dragged.is_none()
            && if redo {
                self.history.current + 1 < self.history.states.len()
            } else {
                self.history.current > 0
            }
    }

    pub fn step_history(&mut self, graph: &mut Graph, redo: bool) -> bool {
        self.observe_graph(graph);
        if !self.can_step_history(redo) {
            return false;
        }
        if redo {
            self.history.current += 1;
        } else {
            self.history.current -= 1;
        }
        graph.clone_from(&self.history.states[self.history.current]);
        self.additional.retain(|id| graph.nodes.contains_key(id));
        self.selected = self
            .selected
            .filter(|id| graph.nodes.contains_key(id))
            .or_else(|| self.additional.pop_first());
        self.linking = None;
        self.menu_request = None;
        self.value_popup = None;
        true
    }
}

fn signature_changed(a: &Graph, b: &Graph) -> bool {
    let signature = |graph: &Graph| {
        graph
            .nodes
            .values()
            .filter(|n| n.kind.is_signature_node())
            .count()
    };
    signature(a) != signature(b)
        || a.nodes
            .iter()
            .filter(|(_, n)| n.kind.is_signature_node())
            .any(|(id, n)| {
                b.nodes.get(id).is_none_or(|other| {
                    n.kind != other.kind
                        || n.entry_inputs != other.entry_inputs
                        || n.return_type != other.return_type
                })
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Kind, NodeId};

    #[test]
    fn deletion_restores_wires_and_drag_is_a_single_edit() -> anyhow::Result<()> {
        let original = Graph::demo();
        let mut graph = original.clone();
        let mut canvas = Canvas::default();
        canvas.observe_graph(&graph);
        let id = graph
            .nodes
            .iter()
            .find(|(_, n)| n.kind == Kind::Add)
            .map(|(id, _)| *id)
            .ok_or_else(|| anyhow::anyhow!("missing Add"))?;
        graph.nodes.remove(&id);
        graph
            .links
            .retain(|edge| edge.from.node != id && edge.to.node != id);
        let deleted = graph.clone();
        canvas.observe_graph(&graph);
        assert!(canvas.step_history(&mut graph, false));
        assert_eq!(graph, original);
        assert!(canvas.step_history(&mut graph, true));
        assert_eq!(graph, deleted);
        assert!(canvas.step_history(&mut graph, false));
        canvas.dragged = Some(id);
        for x in [20.0, 100.0, 240.0] {
            graph
                .nodes
                .get_mut(&id)
                .ok_or_else(|| anyhow::anyhow!("missing restored node"))?
                .position[0] = x;
            canvas.observe_graph(&graph);
        }
        canvas.dragged = None;
        canvas.observe_graph(&graph);
        assert!(!canvas.can_step_history(true));
        assert!(canvas.step_history(&mut graph, false));
        assert_eq!(graph, original);
        assert!(!canvas.step_history(&mut graph, false));
        graph
            .nodes
            .get_mut(&NodeId(0))
            .ok_or_else(|| anyhow::anyhow!("missing entry"))?
            .return_type = "i64".into();
        canvas.observe_graph(&graph);
        assert!(!canvas.can_step_history(true));
        Ok(())
    }
}
