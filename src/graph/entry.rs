use serde::{Deserialize, Serialize};

use super::{Graph, Kind, Node};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct EntryInput {
    pub name: String,
    pub rust_type: String,
}

impl Node {
    pub fn entry_input(&self, slot: usize) -> Option<&EntryInput> {
        if self.kind != Kind::Start {
            return None;
        }
        self.entry_inputs.get(slot.checked_sub(1)?)
    }
}

impl Graph {
    pub fn set_entry_inputs(&mut self, inputs: Vec<EntryInput>) -> usize {
        let Some((&id, start)) = self
            .nodes
            .iter_mut()
            .find(|(_, node)| node.kind == Kind::Start)
        else {
            return 0;
        };
        if start.entry_inputs == inputs {
            return 0;
        }
        let previous = std::mem::replace(&mut start.entry_inputs, inputs);
        let current = start.entry_inputs.as_slice();
        // Legacy graphs have no persistent parameter IDs. Only infer a rename
        // when a single name changed in place. Never infer two rewrites by slot.
        let single_rename = previous.len() == current.len()
            && previous
                .iter()
                .zip(current)
                .filter(|(a, b)| a.name != b.name)
                .count()
                == 1;
        let slot_map: Vec<_> = previous
            .iter()
            .enumerate()
            .map(|(index, old)| {
                if previous.iter().filter(|p| p.name == old.name).count() != 1 {
                    return None;
                }
                let slot = current
                    .iter()
                    .position(|p| p.name == old.name)
                    .or_else(|| single_rename.then_some(index))?;
                let name = &current[slot].name;
                (current.iter().filter(|p| &p.name == name).count() == 1).then_some(slot + 1)
            })
            .collect();
        let links = std::mem::take(&mut self.links);
        let before = links.len();
        self.links = links
            .into_iter()
            .filter_map(|mut link| {
                if link.from.node == id && link.from.slot > 0 {
                    link.from.slot = slot_map.get(link.from.slot - 1).copied().flatten()?;
                    self.check_link(link).ok()?;
                }
                Some(link)
            })
            .collect();
        for route in &mut self.routes {
            let pin = &mut route.link.from;
            if pin.node == id && pin.slot > 0 {
                pin.slot = slot_map
                    .get(pin.slot - 1)
                    .copied()
                    .flatten()
                    .unwrap_or(usize::MAX);
            }
        }
        self.prune_routes();
        before - self.links.len()
    }
}
