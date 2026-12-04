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
        let slot_map: Vec<_> = previous
            .iter()
            .enumerate()
            .map(|(index, old)| {
                current
                    .iter()
                    .position(|new| new.name == old.name)
                    .or_else(|| {
                        (previous.len() == current.len()
                            && !previous
                                .iter()
                                .any(|input| input.name == current[index].name))
                        .then_some(index)
                    })
                    .map(|slot| slot + 1)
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
        before - self.links.len()
    }
}
