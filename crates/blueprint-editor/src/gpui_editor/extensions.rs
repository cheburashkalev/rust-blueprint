use super::{
    Editor,
    input::{Change, TextInput},
    inspector::Properties,
};
use crate::{
    extension::{Description, Field},
    graph::{Kind, NodeId},
};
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
        let Some(node) = self.session.graph().nodes.get(&id).cloned() else {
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
                                editor.session.set_extension_kind(id,kind);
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
            let field = match key {
                ExtensionKey::Text => blueprint_application::properties::Field::Value,
                ExtensionKey::Number => blueprint_application::properties::Field::Status,
            };
            if let Err(error) = editor.session.set_property(id,&field,value) {
                editor.set_status(error.to_string());
                cx.notify();
                return;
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
            let count = self.session.import_module(name,&source)?;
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
            self.session.ensure_switch_allowed()?;
            anyhow::ensure!(self.leave_document(), "Discard changes first");
            self.session.open_plugin_sample(self.services, index)?;
            self.show_workspace(blueprint_application::workspace::OpenedWorkspace::Standalone, cx)
        })();
        self.report(result);
        cx.notify();
    }
}
