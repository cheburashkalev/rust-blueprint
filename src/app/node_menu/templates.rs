use super::Choice;
use crate::{
    app::{node_badge, node_tree::NodeTree},
    graph::{Graph, Kind, NODE_TEMPLATES as TEMPLATES, Node, OutputType},
};
#[cfg(test)]
use anyhow::{Context, Result};
use eframe::egui;
use std::collections::BTreeSet;

#[cfg(test)]
pub(super) fn template_nodes() -> Result<impl Iterator<Item = (&'static str, &'static Node)>> {
    Ok(TEMPLATES
        .as_ref()
        .map_err(|err| anyhow::anyhow!("{err:#}"))?
        .iter()
        .map(|t| (t.label, &t.node)))
}

pub(super) fn picker(
    ui: &mut egui::Ui,
    graph: &Graph,
    plugins: &crate::plugins::Plugins,
    source: Option<&OutputType<'_>>,
    query: &str,
    pins: &mut BTreeSet<String>,
    http: Option<crate::app::http::HttpCanvas>,
) -> (bool, Option<Choice>) {
    if let Some(canvas) = http {
        let mut found = false;
        for &kind in canvas.nodes() {
            if !kind.name().to_lowercase().contains(query) && !"http api".contains(query) {
                continue;
            }
            let input = source.and_then(|source| source.input_slot(kind, None));
            if source.is_some() && input.is_none() {
                continue;
            }
            if !found {
                ui.strong(canvas.label());
            }
            found = true;
            if node_badge::button(ui, kind.name(), (kind, None)).clicked() {
                return (
                    true,
                    Some(Choice {
                        kind,
                        origin: super::NodeOrigin::New,
                        function: None,
                        enum_value: None,
                        slot: input.map(|(slot, _)| slot),
                    }),
                );
            }
        }
        let mut tree = NodeTree::default();
        for &(group, kinds) in &Kind::PALETTE {
            if group == "RUST" {
                continue;
            }
            for &kind in kinds {
                if !kind.name().to_lowercase().contains(query) {
                    continue;
                }
                let input = source.and_then(|source| source.input_slot(kind, None));
                if source.is_none() || input.is_some() {
                    tree.category(group)
                        .insert_item(kind.name(), (kind, input.map(|(i, _)| i)));
                }
            }
        }
        let matches = found || !tree.is_empty();
        let chosen = tree
            .show(ui, !query.is_empty(), pins, &mut |ui, label, (kind, _)| {
                node_badge::button(ui, label, (*kind, None)).clicked()
            })
            .map(|&(kind, slot)| Choice {
                kind,
                slot,
                origin: super::NodeOrigin::New,
                function: None,
                enum_value: None,
            });
        return (matches, chosen);
    }
    let templates = match TEMPLATES.as_ref() {
        Ok(templates) => templates.as_slice(),
        Err(error) => {
            ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
            &[]
        }
    };
    let mut tree = NodeTree::default();
    let builtins = Kind::PALETTE
        .iter()
        .flat_map(|(group, kinds)| kinds.iter().map(move |&k| (*group, k)));
    let extensions = plugins
        .node_descriptions()
        .map(|(group, n)| (group, n.kind));
    for (group, kind) in builtins.chain(extensions) {
        let label = kind.name();
        if !label.to_lowercase().contains(query) && !group.to_lowercase().contains(query) {
            continue;
        }
        let input = if let Some(source) = source {
            let Some(input) = source.input_slot(kind, None) else {
                continue;
            };
            Some(input)
        } else {
            None
        };
        tree.category(group)
            .insert_item(label, (kind, None, input, None));
    }
    let names: Vec<_> = graph
        .nodes
        .iter()
        .filter(|(_, node)| {
            node.kind
                .plugin_id()
                .is_none_or(|id| id == "http" || plugins.enabled().any(|p| p.description.id == id))
        })
        .map(|(id, node)| {
            let name = node.display_name();
            let description = if node.kind.is_signature_node() {
                format!(
                    "{name} · function {}",
                    if node.kind == Kind::Start {
                        "entry"
                    } else {
                        "output"
                    }
                )
            } else if node.syntax.as_ref().is_some_and(|s| s.fragments.is_empty())
                && !node.value.is_empty()
                || matches!(
                    node.kind,
                    Kind::Literal | Kind::Integer | Kind::Text | Kind::Boolean
                )
            {
                format!("{name} · {}", node.value)
            } else {
                name.into_owned()
            };
            (id, description, node)
        })
        .collect();
    let candidates = templates
        .iter()
        .map(|t| (t.group, t.label, &t.node, None))
        .chain(
            names
                .iter()
                .map(|(id, label, node)| ("In this graph", label.as_str(), *node, Some(**id))),
        );
    for (group, label, node, id) in candidates {
        if !label.to_lowercase().contains(query) && !group.to_lowercase().contains(query) {
            continue;
        }
        let input = if let Some(source) = source {
            let Some(input) = source.input_on(node) else {
                continue;
            };
            Some(input)
        } else {
            None
        };
        tree.category(group)
            .insert_item(label, (node.kind, Some(node), input, id));
    }
    let found = !tree.is_empty();
    let selected = tree
        .show(ui, !query.is_empty(), pins, &mut |ui,
                                                 label,
                                                 (
            kind,
            node,
            input,
            _,
        )| {
            let text =
                input.map_or_else(|| label.to_owned(), |(_, pin)| format!("{label}  [{pin}]"));
            node_badge::button(ui, &text, (*kind, node.and_then(|n| n.function.as_ref())))
                .on_hover_text(label)
                .clicked()
        })
        .map(|(kind, node, input, id)| {
            let slot = input.map(|(slot, _)| slot);
            let Some(node) = node else {
                return Choice {
                    kind: *kind,
                    function: None,
                    origin: super::NodeOrigin::New,
                    enum_value: None,
                    slot,
                };
            };
            if node.kind.is_signature_node()
                && let Some(id) = id
            {
                Choice {
                    kind: node.kind,
                    slot,
                    function: None,
                    enum_value: None,
                    origin: super::NodeOrigin::Existing(*id),
                }
            } else {
                Choice::copy_of(node, slot)
            }
        });
    (found, selected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{ArgumentEdit, Link, Pin};
    #[test]
    fn assemble_tuple_and_array_from_an_empty_canvas() -> Result<()> {
        let templates = TEMPLATES.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
        let mut graph = Graph::empty();
        let mut add = |name| -> Result<_> {
            let template = templates
                .iter()
                .find(|t| t.label == name)
                .context("Missing template")?;
            let id = graph.add(template.node.kind, [0.0, 0.0])?;
            graph.nodes.insert(id, template.node.clone());
            Ok(id)
        };
        let array = add("Array")?;
        let tuple = add("Tuple")?;
        graph.edit_arguments(tuple, ArgumentEdit::Remove(1))?;
        graph.edit_arguments(array, ArgumentEdit::Remove(0))?;
        let value = graph.add(Kind::Integer, [0.0, 0.0])?;
        let print = graph.add(Kind::Println, [0.0, 0.0])?;
        graph.edit_arguments(print, ArgumentEdit::Add)?;
        graph.edit_arguments(print, ArgumentEdit::Add)?;
        let format = graph.add(Kind::Literal, [0.0, 0.0])?;
        graph
            .nodes
            .get_mut(&format)
            .context("missing format")?
            .value = r#""{:?}""#.into();
        for (from, to, slot) in [
            (value, array, 0),
            (array, tuple, 0),
            (crate::graph::NodeId(0), print, 0),
            (format, print, 1),
            (tuple, print, 2),
        ] {
            graph.connect(Link {
                from: Pin {
                    node: from,
                    slot: 0,
                },
                to: Pin { node: to, slot },
            })?;
        }
        let code = crate::compiler::generate(&graph)?;
        assert_eq!(
            crate::project::run_program(&code, &Default::default())?
                .lines()
                .next(),
            Some("([0],)")
        );
        Ok(())
    }
}
