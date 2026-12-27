use super::{
    Editor,
    input::{Change, TextInput},
    inspector::Properties,
};
use crate::{
    extension::{Description, Field},
    graph::{Kind, NodeId},
};
use anyhow::Context as _;
use gpui::{Entity, prelude::*};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtensionKey {
    Text,
    Number,
}

impl Editor {
    /// Plugin properties for the selected node, rendered from the extension
    /// description. The builtin HTTP API is edited natively in the panel.
    pub(super) fn extension_for(&self, kind: Kind) -> Option<Description> {
        self.session.plugins.enabled().find_map(|plugin| {
            if plugin.description.group == "HTTP API" {
                return None;
            }
            plugin
                .description
                .nodes
                .iter()
                .find(|node| {
                    node.kind == kind
                        || node.fields.iter().any(|field| match field {
                            Field::Choice { options, .. } => {
                                options.iter().any(|(_, option)| *option == kind)
                            }
                            _ => false,
                        })
                })
                .map(|node| Description {
                    nodes: vec![node.clone()],
                    ..plugin.description.clone()
                })
        })
    }

    /// Plugin / builtin HTTP properties for the selected node, rendered from
    /// the extension description rather than hard-coded kinds.
    pub(super) fn extension_fields(
        &mut self,
        id: NodeId,
        sheet: &mut Properties,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.session.graph.nodes.get(&id).cloned() else {
            return;
        };
        let Some(description) = self.extension_for(node.kind) else {
            return;
        };
        let Some(node_description) = description.nodes.into_iter().next() else {
            return;
        };
        let group = sheet.group(&description.group);
        for (index, field) in node_description.fields.into_iter().enumerate() {
            match field {
                Field::Choice {
                    label: name,
                    options,
                } => {
                    let current = options
                        .iter()
                        .find(|(_, kind)| *kind == node.kind)
                        .map(|(label, _)| label.clone())
                        .unwrap_or_default();
                    group.row(
                        name,
                        self.select_option(
                            ("extension-choice", index),
                            &current,
                            options,
                            cx,
                            move |editor, kind, _, cx| {
                                if let Some(node) = editor.session.graph.nodes.get_mut(&id) {
                                    node.kind = kind;
                                }
                                editor.panel.fields.clear();
                                editor.panel.extension_fields.clear();
                                editor.changed();
                                cx.notify();
                            },
                        ),
                    );
                }
                Field::Text { label: name, .. } => group.row(
                    name,
                    self.extension_text(ExtensionKey::Text, &node.value, cx),
                ),
                Field::Number {
                    label: name,
                    min,
                    max,
                    initial,
                } => {
                    group.row(
                        name,
                        self.extension_text(
                            ExtensionKey::Number,
                            &node.http_status.unwrap_or(initial).to_string(),
                            cx,
                        ),
                    );
                    group.value("Allowed range", format!("{min}–{max}"));
                }
                Field::Help(text) => group.value("Description", text),
                Field::JsonFields => {}
            }
        }
    }

    fn extension_text(
        &mut self,
        key: ExtensionKey,
        initial: &str,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        if let Some((_, input, _)) = self
            .panel
            .extension_fields
            .iter()
            .find(|(stored, _, _)| *stored == key)
        {
            return input.clone();
        }
        let input = cx.new(|cx| TextInput::property(initial.to_owned(), cx));
        let subscription = cx.subscribe(&input, move |editor, input, _: &Change, cx| {
            let value = input.read(cx).value().to_owned();
            let Some(id) = editor.selected else { return };
            match key {
                ExtensionKey::Text => {
                    if let Some(node) = editor.session.graph.nodes.get_mut(&id) {
                        node.value = value;
                    }
                }
                ExtensionKey::Number => match value.parse::<u16>() {
                    Ok(status @ 100..=599) => {
                        if let Some(node) = editor.session.graph.nodes.get_mut(&id) {
                            node.http_status = Some(status);
                        }
                    }
                    _ => {
                        editor.set_status("HTTP status must be between 100 and 599".into());
                        cx.notify();
                        return;
                    }
                },
            }
            editor.changed();
            cx.notify();
        });
        self.panel
            .extension_fields
            .push((key, input.clone(), subscription));
        input
    }

    pub(super) fn import_rust(&mut self, cx: &mut Context<Self>) {
        let result = (|| {
            let path = rfd::FileDialog::new()
                .set_title("Import Rust file")
                .add_filter("Rust source", &["rs"])
                .pick_file()
                .ok_or_else(|| anyhow::anyhow!("Import cancelled"))?;
            let name = path.file_name().map_or_else(
                || "Rust module".into(),
                |s| s.to_string_lossy().into_owned(),
            );
            let source = String::from_utf8(self.services.documents.read(&path)?)?;
            let module = crate::rust_nodes::import(name, &source, self.session.graph.modules.len())?;
            let count = module.functions.len();
            self.session.graph.modules.push(module);
            self.refresh_calls();
            self.changed();
            self.set_status(format!(
                "Imported {count} functions from {}",
                path.display()
            ));
            Ok(())
        })();
        self.report(result);
        cx.notify();
    }

    pub(super) fn reload_standard_catalog(&mut self, cx: &mut Context<Self>) {
        if self.standard_loader.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let load = self.services.standard_library;
        std::thread::spawn(move || {
            let _ = tx.send(load());
        });
        self.standard_loader = Some(rx);
        self.set_status("Indexing Rust standard library…".into());
        self.watch_jobs(cx);
        cx.notify();
    }

    pub(super) fn load_plugin_sample(&mut self, index: usize, cx: &mut Context<Self>) {
        let result = (|| {
            anyhow::ensure!(self.leave_document(), "Discard changes first");
            let graph = self.session
                .plugins
                .items
                .get(index)
                .context("Missing plugin")?
                .sample()?;
            self.session.project = None;
            self.session.target = None;
            self.libs = Default::default();
            self.session.calls.clear();
            self.session.handlers.clear();
            self.session.document = None;
            self.session.standalone = None;
            self.set_graph(graph);
            Ok(())
        })();
        self.report(result);
        cx.notify();
    }
}
