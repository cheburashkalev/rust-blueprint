use super::{Editor, history};
use crate::graph::{Graph, NodeId};
use anyhow::{Context as _, Result, ensure};
pub(super) use blueprint_application::visual_macros::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

impl Editor {
    pub(super) fn expand_visual_macro(
        &mut self,
        definition: Definition,
        position: [f32; 2],
        arguments: &BTreeMap<String, syn::Type>,
    ) -> Result<usize> {
        let path = library_path(self)?;
        let (library, _) = read(&path)?;
        let revision = (definition.id.clone(), definition.version);
        ensure!(
            library
                .macros
                .iter()
                .any(|item| item.id == revision.0 && item.version == revision.1),
            "This visual template revision is no longer available"
        );
        let definitions: BTreeMap<_, _> = library
            .macros
            .iter()
            .map(|item| ((item.id.clone(), item.version), item))
            .collect();
        let depth = template_depth(
            &revision,
            &definitions,
            &mut BTreeSet::new(),
            &mut BTreeMap::new(),
        )?;
        ensure!(
            depth <= MAX_TEMPLATE_EXPANSION_DEPTH,
            "Visual template nesting exceeds the limit of {MAX_TEMPLATE_EXPANSION_DEPTH}"
        );
        let expanded = expand_graph(&self.session.graph, &definition, position, arguments)?;
        let instance = expanded
            .selected
            .first()
            .copied()
            .context("Visual macro contains no graph nodes")?;
        let count = expanded.selected.len() + usize::from(expanded.constraint_check.is_some());
        self.session.graph = expanded.graph;
        self.selected = Some(instance);
        self.canvas_state.selection = expanded.selected;
        self.panel.menu = None;
        self.changed();
        self.status = expanded_status(&definition, count);
        Ok(count)
    }
}

pub(super) fn actions(editor: &Editor) -> Result<Vec<super::node_catalog::NodeAction>> {
    if editor.session.document.is_none() {
        return Ok(Vec::new());
    }
    let path = library_path(editor)?;
    let (library, _) = read(&path)?;
    Ok(latest_definitions(&library)
        .into_iter()
        .map(super::node_catalog::NodeAction::visual_macro)
        .collect())
}

fn library_path(editor: &Editor) -> Result<PathBuf> {
    let document = editor
        .session
        .document
        .as_ref()
        .context("Open a Rust function first")?;
    let root = editor
        .session
        .project
        .as_ref()
        .map(|project| project.workspace_root.clone())
        .or_else(|| document.path.parent().map(PathBuf::from))
        .context("Cannot locate the project for its visual macro library")?;
    Ok(root.join(".rust-blueprint").join("visual-macros.json"))
}

struct TemplateUseSite {
    path: PathBuf,
    function: String,
    occurrence: usize,
    root: NodeId,
    version: u32,
}

fn template_use_sites(editor: &Editor, template_id: &str) -> Result<Vec<TemplateUseSite>> {
    let active_document = editor
        .session
        .document
        .as_ref()
        .context("Open a Rust function first")?;
    let root = editor
        .session
        .project
        .as_ref()
        .map(|project| project.workspace_root.clone())
        .or_else(|| active_document.path.parent().map(PathBuf::from))
        .context("Cannot locate the project for its visual macro library")?
        .canonicalize()?;
    let active_path = active_document.path.canonicalize()?;
    let active_function = active_document
        .functions
        .items
        .get(editor.session.function)
        .context("Current function no longer exists")?;
    let active_occurrence = active_document.functions.items[..editor.session.function]
        .iter()
        .filter(|function| function.name == active_function.name)
        .count();

    let mut paths = editor.session.files.clone();
    paths.push(active_document.path.clone());
    paths.sort();
    paths.dedup();
    let mut sites = Vec::new();
    for path in paths {
        if !path.extension().is_some_and(|extension| extension == "rs") {
            continue;
        }
        let Ok(canonical) = path.canonicalize() else {
            continue;
        };
        if !canonical.starts_with(&root) {
            continue;
        }
        if canonical == active_path {
            for (name, occurrence, graph) in active_document.template_use_graphs() {
                if name == active_function.name && occurrence == active_occurrence {
                    continue;
                }
                push_template_use_sites(
                    &mut sites,
                    &canonical,
                    name,
                    occurrence,
                    graph,
                    template_id,
                );
            }
        } else if let Ok(document) = super::Document::for_search(&canonical) {
            for (name, occurrence, graph) in document.template_use_graphs() {
                push_template_use_sites(
                    &mut sites,
                    &canonical,
                    name,
                    occurrence,
                    graph,
                    template_id,
                );
            }
        }
    }
    push_template_use_sites(
        &mut sites,
        &active_path,
        &active_function.name,
        active_occurrence,
        &editor.session.graph,
        template_id,
    );
    sites.sort_by(|left, right| {
        (&left.path, &left.function, left.occurrence, left.root).cmp(&(
            &right.path,
            &right.function,
            right.occurrence,
            right.root,
        ))
    });
    sites.dedup_by(|left, right| {
        left.path == right.path
            && left.function == right.function
            && left.occurrence == right.occurrence
            && left.root == right.root
            && left.version == right.version
    });
    Ok(sites)
}

fn push_template_use_sites(
    sites: &mut Vec<TemplateUseSite>,
    path: &std::path::Path,
    function: &str,
    occurrence: usize,
    graph: &Graph,
    template_id: &str,
) {
    sites.extend(
        graph
            .visual_template_uses
            .iter()
            .filter(|usage| usage.template_id == template_id)
            .map(|usage| TemplateUseSite {
                path: path.to_owned(),
                function: function.to_owned(),
                occurrence,
                root: usage.root,
                version: usage.version,
            }),
    );
}

pub(super) fn outdated_use(editor: &Editor, node: NodeId) -> Option<(String, u32, u32)> {
    let usage = use_for_node(&editor.session.graph, node)?;
    let (library, _) = read(&library_path(editor).ok()?).ok()?;
    let latest = latest_definitions(&library)
        .into_iter()
        .find(|definition| definition.id == usage.template_id)?;
    update_available(usage, latest.version).then(|| (latest.name, usage.version, latest.version))
}

fn editable(editor: &Editor) -> Result<()> {
    if let Some(reason) = editor
        .session
        .document
        .as_ref()
        .and_then(super::Document::read_only_reason)
    {
        anyhow::bail!("Read only. {reason}");
    }
    Ok(())
}

impl Editor {
    pub(super) fn update_visual_template_use(&mut self, node: NodeId) -> Result<()> {
        editable(self)?;
        let usage = use_for_node(&self.session.graph, node)
            .context("Selected node is not part of a visual template expansion")?
            .clone();
        let (library, _) = read(&library_path(self)?)?;
        let definition = latest_definitions(&library)
            .into_iter()
            .find(|definition| definition.id == usage.template_id)
            .context("Visual template no longer exists in the project library")?;
        ensure!(
            definition.version > usage.version,
            "Visual template is already at its latest version"
        );
        let argument_source = usage
            .type_arguments
            .iter()
            .filter(|(name, _)| {
                definition
                    .type_parameters
                    .iter()
                    .any(|parameter| parameter.name == name.as_str())
            })
            .map(|(name, ty)| format!("{name} = {ty}"))
            .collect::<Vec<_>>()
            .join(", ");
        let arguments = parse_type_arguments(&definition.type_parameters, &argument_source)?;
        let expanded = update_graph_instance(&self.session.graph, &usage, &definition, &arguments)?;
        let count = expanded.selected.len() + usize::from(expanded.constraint_check.is_some());
        self.session.graph = expanded.graph;
        self.selected = expanded.selected.first().copied();
        self.canvas_state.selection = expanded.selected;
        self.panel.menu = None;
        self.changed();
        self.status = format!(
            "Updated ‘{}’ from v{} to v{} using {} node(s).",
            definition.name, usage.version, definition.version, count
        );
        Ok(())
    }

    pub(super) fn keep_visual_template_use(&mut self, node: NodeId) -> Result<()> {
        editable(self)?;
        let usage = use_for_node(&self.session.graph, node)
            .context("Selected node is not part of a visual template expansion")?
            .clone();
        let (library, _) = read(&library_path(self)?)?;
        let latest = latest_definitions(&library)
            .into_iter()
            .find(|definition| definition.id == usage.template_id)
            .context("Visual template no longer exists in the project library")?;
        keep_template_revision(&mut self.session.graph, &usage, latest.version)?;
        self.changed();
        self.status = format!(
            "Kept ‘{}’ v{}; it will stay pinned while v{} is available.",
            latest.name, usage.version, latest.version
        );
        Ok(())
    }

    pub(super) fn make_visual_template_local(&mut self, node: NodeId) -> Result<()> {
        editable(self)?;
        let usage = use_for_node(&self.session.graph, node)
            .context("Selected node is not part of a visual template expansion")?
            .clone();
        make_template_local(&mut self.session.graph, &usage)?;
        self.changed();
        self.status = format!(
            "‘{}’ v{} is now a local copy. Its nodes remain editable.",
            usage.template_name, usage.version
        );
        Ok(())
    }
}

pub(super) fn expanded_status(definition: &Definition, count: usize) -> String {
    let mut status = format!(
        "Expanded visual macro ‘{}’ v{} into {count} node(s).",
        definition.name, definition.version
    );
    let inputs = port_names(&definition.input_ports, &definition.inputs);
    let outputs = port_names(&definition.output_ports, &definition.outputs);
    if !inputs.is_empty() {
        status.push_str(&format!(" Reconnect inputs: {}.", inputs.join(", ")));
    }
    if !outputs.is_empty() {
        status.push_str(&format!(" Reconnect outputs: {}.", outputs.join(", ")));
    }
    status
}

fn port_names(ports: &[MacroPort], legacy: &[String]) -> Vec<String> {
    if ports.is_empty() {
        legacy.to_vec()
    } else {
        ports.iter().map(|port| port.name.clone()).collect()
    }
}

pub(super) fn signature(definition: &Definition) -> String {
    let describe_ports = |ports: &[MacroPort], legacy: &[String]| {
        if ports.is_empty() {
            return port_names(ports, legacy).join(", ");
        }
        ports
            .iter()
            .map(|port| {
                let name = if port.kind == PortKind::Execution {
                    format!("{} · exec", port.name)
                } else {
                    port.type_constraint
                        .as_ref()
                        .map_or_else(|| port.name.clone(), |ty| format!("{}: {ty}", port.name))
                };
                name
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let generics = definition
        .type_parameters
        .iter()
        .map(|parameter| {
            if parameter.bounds.is_empty() {
                parameter.name.clone()
            } else {
                format!("{}: {}", parameter.name, parameter.bounds.join(" + "))
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{} v{} · inputs ({}) → outputs ({}){}",
        definition.name,
        definition.version,
        describe_ports(&definition.input_ports, &definition.inputs),
        describe_ports(&definition.output_ports, &definition.outputs),
        if generics.is_empty() {
            String::new()
        } else {
            format!(" · types <{generics}>")
        }
    )
}

impl Editor {
    pub(super) fn save_visual_macro(&mut self, name: &str, type_parameters: &str) -> Result<()> {
        ensure!(
            self.session.document.is_some(),
            "Open a Rust function first"
        );
        if let Some(reason) = self
            .session
            .document
            .as_ref()
            .and_then(super::Document::read_only_reason)
        {
            anyhow::bail!("Read only. {reason}");
        }
        let name = name.trim();
        ensure!(!name.is_empty(), "Enter a visual macro name");
        ensure!(
            name.chars().count() <= 120 && !name.chars().any(char::is_control),
            "Visual macro names must be at most 120 characters and contain no control characters"
        );
        let mut fragment = self.capture_selection()?;
        ensure!(
            !fragment.nodes.is_empty(),
            "Select at least one node to create a visual macro"
        );
        let selected: BTreeSet<_> = fragment.nodes.keys().copied().collect();
        let (input_ports, output_ports) = boundary_ports(&self.session.graph, &selected)?;
        let inputs = input_ports.iter().map(|port| port.name.clone()).collect();
        let outputs = output_ports.iter().map(|port| port.name.clone()).collect();
        let type_parameters = parse_type_parameters(type_parameters)?;
        let root = self
            .session
            .project
            .as_ref()
            .map(|project| project.workspace_root.clone())
            .or_else(|| {
                self.session
                    .document
                    .as_ref()
                    .and_then(|document| document.path.parent())
                    .map(PathBuf::from)
            })
            .context("Cannot locate the project for its visual macro library")?;
        let path = root.join(".rust-blueprint").join("visual-macros.json");
        let (mut library, before) = read(&path)?;
        let normalized = name.to_lowercase();
        let previous = library
            .macros
            .iter()
            .filter(|item| item.name.to_lowercase() == normalized)
            .max_by_key(|item| item.version);
        let (id, version) = if let Some(previous) = previous {
            (
                previous.id.clone(),
                previous
                    .version
                    .checked_add(1)
                    .context("Visual template version limit reached")?,
            )
        } else {
            (template_id(name), 1)
        };
        fragment
            .visual_template_uses
            .retain(|usage| usage.template_id != id);
        let dependencies = fragment_dependencies(&fragment)
            .into_iter()
            .filter(|dependency| dependency.template_id != id)
            .collect();
        let definition = Definition {
            id: id.clone(),
            version,
            name: name.to_owned(),
            fragment,
            inputs,
            outputs,
            input_ports,
            output_ports,
            type_parameters,
            dependencies,
        };
        library.macros.push(definition.clone());
        validate_library(&library)?;
        let older_uses = if version > 1 {
            template_use_sites(self, &id)?
                .into_iter()
                .filter(|site| site.version < version)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut after = serde_json::to_string_pretty(&library)?;
        after.push('\n');
        let edit = history::FileEdit {
            path,
            before,
            after,
        };
        history::apply_files(self.services.documents, std::slice::from_ref(&edit), true)?;
        self.session.edit_history.record(history::EditTransaction {
            explorer: None,
            graph_before: None,
            graph_after: None,
            files: vec![edit],
            label: if version == 1 {
                "Create visual macro".into()
            } else {
                "Create visual macro revision".into()
            },
        });
        self.status = if version > 1 {
            let details = older_uses
                .iter()
                .take(3)
                .map(|site| {
                    format!(
                        "{}::{}#{} at node {} (v{})",
                        site.path.display(),
                        site.function,
                        site.occurrence + 1,
                        site.root.0,
                        site.version
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let more = older_uses.len().saturating_sub(3);
            format!(
                "Saved ‘{name}’ v{version}. {} use site(s) remain pinned to older versions{}.",
                older_uses.len(),
                if details.is_empty() {
                    String::new()
                } else if more > 0 {
                    format!(": {details}; {more} more")
                } else {
                    format!(": {details}")
                }
            )
        } else if definition.input_ports.is_empty() && definition.output_ports.is_empty() {
            format!("Saved visual macro ‘{name}’ v{version} to the project library.")
        } else {
            format!(
                "Saved visual macro ‘{name}’ v{version}. Its boundary ports will need reconnecting after expansion."
            )
        };
        Ok(())
    }
}
