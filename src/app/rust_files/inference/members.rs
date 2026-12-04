use super::*;
use crate::canvas::{ValueChoices, path_member};
use serde_json::Value;

pub(super) struct PathMember {
    pub id: NodeId,
    pub offset: usize,
    prefix: String,
    name: String,
}

pub(super) fn paths(graph: &Graph, preview: &Preview<'_>) -> Vec<PathMember> {
    let mut paths = BTreeMap::new();
    for (range, id) in preview.spans.entries() {
        let Some(node) = graph.nodes.get(&id) else {
            continue;
        };
        let Some((prefix, name)) = path_member(node) else {
            continue;
        };
        if preview.code.get(range.clone()) != Some(node.value.as_str()) {
            continue;
        }
        paths.entry(id).or_insert_with(|| PathMember {
            id,
            offset: range.end - name.len(),
            prefix: prefix.into(),
            name: name.into(),
        });
    }
    paths.into_values().collect()
}

impl PathMember {
    pub fn choices(&self, reply: &Value) -> Option<ValueChoices> {
        let items = reply.as_array().or_else(|| reply["items"].as_array())?;
        let current = items
            .iter()
            .find(|item| item["label"].as_str() == Some(&self.name))?;
        let kind = current["kind"].as_u64()?;
        let owner = self.prefix.rsplit("::").next()?;
        let constant_type = |item: &Value| -> Option<String> {
            let (_, ty) = item["detail"].as_str()?.split_once(':')?;
            Some(ty.trim().to_owned())
        };
        let (category, ty) = match kind {
            20 => ("Enum", owner.to_owned()),
            21 => {
                let ty = constant_type(current)?;
                ("Const", if ty == "Self" { owner.into() } else { ty })
            }
            _ => return None,
        };
        let mut members = items
            .iter()
            .filter(|item| item["kind"].as_u64() == Some(kind))
            .filter_map(|item| {
                let name = item["label"].as_str()?;
                if kind == 20 && item["filterText"].as_str() != Some(name) {
                    return None;
                }
                if kind == 21 && constant_type(item) != constant_type(current) {
                    return None;
                }
                syn::parse_str::<syn::Ident>(name).ok()?;
                Some(name.to_owned())
            })
            .collect::<Vec<_>>();
        members.sort();
        members.dedup();
        members.contains(&self.name).then(|| ValueChoices {
            prefix: self.prefix.clone(),
            category,
            ty,
            members,
        })
    }
}
