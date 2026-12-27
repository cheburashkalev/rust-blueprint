use super::Editor;
use crate::graph::NodeId;
use anyhow::Result;
pub(super) use blueprint_application::visual_macros::*;
use std::collections::BTreeMap;

impl Editor {
    pub(super) fn expand_visual_macro(
        &mut self,
        definition: Definition,
        position: [f32; 2],
        arguments: &BTreeMap<String, syn::Type>,
    ) -> Result<usize> {
        let selection =
            self.session
                .expand_macro(self.services.documents, &definition, position, arguments)?;
        let count = selection.count;
        self.show_macro_selection(selection);
        self.status = expanded_status(&definition, count);
        Ok(count)
    }
}

pub(super) fn actions(editor: &Editor) -> Result<Vec<super::node_catalog::NodeAction>> {
    if editor.session.document.is_none() {
        return Ok(Vec::new());
    }
    let path = library_path(&editor.session)?;
    let (library, _) = read(editor.services.documents, &path)?;
    Ok(latest_definitions(&library)
        .into_iter()
        .map(super::node_catalog::NodeAction::visual_macro)
        .collect())
}

pub(super) fn outdated_use(editor: &Editor, node: NodeId) -> Option<(String, u32, u32)> {
    let usage = use_for_node(&editor.session.graph, node)?;
    let (library, _) = read(
        editor.services.documents,
        &library_path(&editor.session).ok()?,
    )
    .ok()?;
    let latest = latest_definitions(&library)
        .into_iter()
        .find(|definition| definition.id == usage.template_id)?;
    update_available(usage, latest.version).then(|| (latest.name, usage.version, latest.version))
}

impl Editor {
    fn show_macro_selection(&mut self, selection: MacroSelection) {
        self.selected = selection.selected.first().copied();
        self.canvas_state.selection = selection.selected;
        self.panel.menu = None;
        self.changed();
    }

    pub(super) fn update_visual_template_use(&mut self, node: NodeId) -> Result<()> {
        let (definition, from, selection) =
            self.session.update_macro(self.services.documents, node)?;
        let count = selection.count;
        self.show_macro_selection(selection);
        self.status = format!(
            "Updated '{}' from v{from} to v{} using {count} node(s).",
            definition.name, definition.version
        );
        Ok(())
    }

    pub(super) fn keep_visual_template_use(&mut self, node: NodeId) -> Result<()> {
        let (latest, version) = self.session.keep_macro(self.services.documents, node)?;
        self.changed();
        self.status = format!(
            "Kept '{}' v{version}; it will stay pinned while v{} is available.",
            latest.name, latest.version
        );
        Ok(())
    }

    pub(super) fn make_visual_template_local(&mut self, node: NodeId) -> Result<()> {
        let usage = self.session.detach_macro(node)?;
        self.changed();
        self.status = format!(
            "'{}' v{} is now a local copy. Its nodes remain editable.",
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
        let name = name.trim();
        let fragment = self.capture_selection()?;
        let SavedMacro {
            definition,
            older_uses,
        } = self
            .session
            .save_macro(self.services.documents, name, type_parameters, fragment)?;
        let version = definition.version;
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
