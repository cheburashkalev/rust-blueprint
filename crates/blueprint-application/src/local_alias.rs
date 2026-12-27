use crate::graph::{Graph, Kind, Link, NodeId, Pin, RustAction, RustSyntax};
use anyhow::{Context as _, Result, ensure};
use std::collections::BTreeSet;
use syn::spanned::Spanned;
// Only follow the outer execution chain: a type declared inside a loop
// or a match arm is not visible throughout the function.
pub fn aliases(graph: &Graph) -> Vec<(NodeId, String, String)> {
    let mut result = Vec::new();
    let Some((&start, _)) = graph.nodes.iter().find(|(_, n)| n.kind == Kind::Start) else {
        return result;
    };
    let mut seen = BTreeSet::new();
    let mut pin = Pin {
        node: start,
        slot: 0,
    };
    while seen.insert(pin.node) {
        let Some(link) = graph.links.iter().find(|l| l.from == pin) else {
            break;
        };
        let id = link.to.node;
        let Some(n) = graph.nodes.get(&id) else { break };
        if n.kind == Kind::RustAction(RustAction::Item)
            && let Ok(item) = syn::parse_str::<syn::ItemType>(&n.value)
            && item.generics.params.is_empty()
        {
            result.push((
                id,
                item.ident.to_string(),
                n.value[item.ty.span().byte_range()].to_owned(),
            ));
        }
        let Some(slot) = (0..n.pin_count(true))
            .find(|&i| matches!(n.pin(i, true), Some(("Then", crate::graph::Signal::Flow))))
        else {
            break;
        };
        pin = Pin { node: id, slot };
    }
    result
}
pub fn suggestion(output: &str) -> Option<(String, String)> {
    let syn::Type::Path(path) = syn::parse_str::<syn::Type>(output).ok()? else {
        return None;
    };
    let q = path.qself.as_ref()?;
    let owner = &output[q.ty.span().byte_range()];
    if owner == "Self" {
        return None;
    }
    Some((
        path.path.segments.last()?.ident.to_string(),
        output.to_owned(),
    ))
}
pub fn install(
    graph: &mut Graph,
    name: &str,
    target: &str,
    original: Option<&(NodeId, String)>,
) -> Result<NodeId> {
    let name = name.trim();
    let target = target.trim();
    let id = syn::parse_str::<syn::Ident>(name).context("Enter a type name such as StateType")?;
    ensure!(id == name, "Enter only the alias name");
    let ty = syn::parse_str::<syn::Type>(target).context("Select a target type")?;
    ensure!(
        !matches!(ty, syn::Type::Infer(_) | syn::Type::ImplTrait(_)),
        "Choose a concrete type"
    );
    let mut words = target.split(|c: char| !c.is_alphanumeric() && c != '_');
    ensure!(
        !words.any(|s| s == "Self"),
        "A local type cannot capture Self. Select the named structure instead."
    );
    ensure!(
        !matches!(&ty,syn::Type::Path(p) if p.path.is_ident(&id)),
        "A local type cannot refer to itself"
    );
    ensure!(
        !aliases(graph)
            .iter()
            .any(|(node, n, _)| Some(*node) != original.map(|o| o.0)
                && n.trim_start_matches("r#") == name.trim_start_matches("r#")),
        "Local type {name} already exists"
    );
    if let Some((node, old)) = original {
        let n = graph.nodes.get_mut(node).context("Local type removed")?;
        ensure!(
            n.value == *old && n.kind == Kind::RustAction(RustAction::Item),
            "Local type changed. Reopen it."
        );
        let item = syn::parse_str::<syn::ItemType>(old)?;
        let mut value = old.clone();
        value.replace_range(item.ty.span().byte_range(), target);
        syn::parse_str::<syn::ItemType>(&value)?;
        n.value = value;
        return Ok(*node);
    }
    let value = format!("type {name} = {target};");
    syn::parse_str::<syn::ItemType>(&value)?;
    let (&start, entry) = graph
        .nodes
        .iter()
        .find(|(_, n)| n.kind == Kind::Start)
        .context("Missing Start node")?;
    let [x, y] = entry.position;
    let pin = Pin {
        node: start,
        slot: 0,
    };
    let next = graph.links.iter().find(|l| l.from == pin).map(|l| l.to);
    let mut position = [x + 270., y];
    if next.is_some()
        && graph.nodes.iter().any(|(&id, n)| {
            id != start
                && (n.position[0] - position[0]).abs() < 250.
                && (n.position[1] - y).abs() < 125.
        })
    {
        position = [x, y];
        graph
            .nodes
            .get_mut(&start)
            .context("Missing entry")?
            .position[0] -= 270.;
    }
    let node = graph.add(Kind::RustAction(RustAction::Item), position)?;
    graph.nodes.get_mut(&node).context("Missing alias")?.value = value;
    let exec = Pin { node, slot: 0 };
    graph.connect(Link {
        from: pin,
        to: exec,
    })?;
    if let Some(to) = next {
        graph.connect(Link { from: exec, to })?;
    }
    Ok(node)
}

pub fn cast_type(s: &RustSyntax) -> Option<&str> {
    if s.title != "Cast" || s.fragments.len() != 2 {
        return None;
    }
    let suffix = &s.fragments[1];
    let (_, ty) = suffix.split_once(" as ")?;
    syn::parse_str::<syn::Type>(ty).ok()?;
    Some(ty)
}
pub fn set_cast(s: &mut RustSyntax, ty: &str) -> Result<()> {
    syn::parse_str::<syn::Type>(ty)?;
    let len = cast_type(s).context("Select a Cast node")?.len();
    let suffix = &mut s.fragments[1];
    suffix.truncate(suffix.len() - len);
    suffix.push_str(ty);
    s.rust_type = Some(ty.to_owned());
    Ok(())
}

impl crate::session::EditorSession {
    pub fn install_local_alias(
        &mut self,
        name: &str,
        target: &str,
        original: Option<&(NodeId, String)>,
    ) -> Result<NodeId> {
        self.ensure_editable()?;
        let mut graph = self.graph.clone();
        let id = install(&mut graph, name, target, original)?;
        self.graph = graph;
        Ok(id)
    }
}
