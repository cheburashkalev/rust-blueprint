use super::{
    Editor,
    document::Document,
    input::TextInput,
    inspector::{Properties, action, checkbox, property},
};
use crate::{
    graph::Graph,
    project::reverse::{FunctionSettings, Functions},
};
use anyhow::{Context as _, Result};
use gpui::{Context, Entity, div, prelude::*};

pub(super) struct SignatureState {
    function: usize,
    source: String,
    inputs: Vec<Parameter>,
    output: Entity<TextInput>,
    docs: Vec<Entity<TextInput>>,
    tokio_main: bool,
}

struct Parameter {
    original: String,
    name: Entity<TextInput>,
    ty: Option<Entity<TextInput>>,
}

fn parameter_parts(source: &str) -> Option<(&str, &str)> {
    let syn::FnArg::Typed(arg) = syn::parse_str(source).ok()? else {
        return None;
    };
    let colon = arg.colon_token.span.byte_range();
    Some((
        source.get(..colon.start)?.trim(),
        source.get(colon.end..)?.trim(),
    ))
}

fn original_parameter_names(inputs: &[Parameter], cx: &gpui::App) -> Vec<String> {
    inputs
        .iter()
        .filter_map(
            |p| match syn::parse_str::<syn::FnArg>(&p.source(cx)).ok()? {
                syn::FnArg::Typed(arg) => match *arg.pat {
                    syn::Pat::Ident(pat) => Some(pat.ident.to_string()),
                    _ => None,
                },
                _ => None,
            },
        )
        .collect()
}

impl Parameter {
    fn new(source: &str, cx: &mut Context<Editor>) -> Self {
        let parts = parameter_parts(source);
        Self {
            original: source.to_owned(),
            name: property(
                parts.map_or(source, |(name, _)| name).to_owned(),
                Editor::save_signature,
                cx,
            ),
            ty: parts.map(|(_, ty)| property(ty.to_owned(), Editor::save_signature, cx)),
        }
    }

    fn source(&self, cx: &gpui::App) -> String {
        let name = self.name.read(cx).value().trim();
        let Some(ty) = &self.ty else {
            return name.to_owned();
        };
        let ty = ty.read(cx).value().trim();
        if parameter_parts(&self.original) == Some((name, ty)) {
            return self.original.clone();
        }
        if matches!(
            syn::parse_str::<syn::FnArg>(name),
            Ok(syn::FnArg::Receiver(_))
        ) {
            return name.to_owned();
        }
        format!("{name}: {ty}")
    }
}

fn prepare(
    document: &Document,
    index: usize,
    graph: &Graph,
    edited: &FunctionSettings,
) -> Result<(String, Graph)> {
    let function = document
        .functions
        .items
        .get(index)
        .context("Select a Rust function")?;
    let original = function.settings(&document.source)?;
    let mut graph = graph.clone();
    let inputs = edited.entry_inputs()?;
    if edited.inputs != original.inputs {
        graph.set_entry_inputs(inputs);
    }
    let mut edited = edited.clone();
    if let Some(ty) = graph.http_return_type() {
        edited.output = ty.into();
    } else if edited.output != original.output {
        graph.set_function_output(edited.return_type()?)?;
    }
    let source = if function.has_body() {
        document.preview(index, &graph)?
    } else {
        document.source.clone()
    };
    let parsed = Functions::parse(&source)?;
    let function = parsed
        .items
        .get(index)
        .context("Function missing after graph changes")?;
    let current = function.settings(&source)?;
    let source = function.replace_settings(source, (&current, &edited))?;
    Functions::parse(&source)?;
    Ok((source, graph))
}

impl Editor {
    pub(super) fn signature(&mut self, cx: &mut Context<Self>) -> Properties {
        let Some(document) = &self.document else {
            return Properties::message("Select a function.");
        };
        let Some(function) = document.functions.items.get(self.function) else {
            return Properties::message("Select a function.");
        };
        let original = match function.settings(&document.source) {
            Ok(settings) => settings,
            Err(error) => return Properties::message(error.to_string()),
        };
        let title = function.name.clone();
        let runtime = function.can_choose_main_runtime();
        if self
            .panel
            .signature
            .as_ref()
            .is_none_or(|state| state.function != self.function || state.source != document.source)
        {
            self.panel.signature = Some(SignatureState {
                function: self.function,
                source: document.source.clone(),
                inputs: original
                    .inputs
                    .iter()
                    .map(|value| Parameter::new(value, cx))
                    .collect(),
                output: property(original.output, Self::save_signature, cx),
                docs: original
                    .documentation
                    .lines()
                    .map(|value| property(value.to_owned(), Self::save_signature, cx))
                    .collect(),
                tokio_main: original.tokio_main,
            });
        }
        let Some(state) = &self.panel.signature else {
            return Properties::message("Select a function.");
        };
        let mut sheet = Properties::default();
        let group = sheet.group("Function");
        self.rename_property(group, "Name", title);
        if runtime {
            group.row(
                "Tokio async main",
                checkbox("runtime", state.tokio_main).on_click(cx.listener(|editor, _, _, cx| {
                    if let Some(s) = &mut editor.panel.signature {
                        s.tokio_main = !s.tokio_main;
                    }
                    let result = editor.save_signature(cx);
                    editor.property_result(result, cx);
                })),
            );
        }
        let inputs = sheet.group("Inputs");
        for (index, input) in state.inputs.iter().enumerate() {
            let remove = action(("remove-input", index), "×").on_click(cx.listener(
                move |editor, _, _, cx| {
                    if let Some(state) = &mut editor.panel.signature {
                        state.inputs.remove(index);
                    }
                    let result = editor.save_signature(cx);
                    editor.property_result(result, cx);
                },
            ));
            inputs.row(
                format!("Parameter {}", index + 1),
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(input.name.clone()))
                    .child(remove),
            );
            if let Some(ty) = &input.ty {
                inputs.row("Type", self.type_choices(ty.clone(), None, cx));
            }
        }
        inputs.control(
            "Add input",
            action("add-input", "+ Input").on_click(cx.listener(|editor, _, _, cx| {
                if let Some(s) = &mut editor.panel.signature {
                    let mut name = "value".to_owned();
                    let mut suffix = 2;
                    let used = original_parameter_names(&s.inputs, cx);
                    while used.contains(&name) {
                        name = format!("value_{suffix}");
                        suffix += 1;
                    }
                    s.inputs.push(Parameter::new(&format!("{name}: i64"), cx));
                }
                let result = editor.save_signature(cx);
                editor.property_result(result, cx);
            })),
        );
        let output = sheet.group("Outputs");
        if let Some(ty) = self.graph.http_return_type() {
            output.value("Return type", ty);
            output.value("Defined by", "Return HTTP response");
        } else {
            output.row(
                "Return type",
                self.type_choices(state.output.clone(), Some("No return value"), cx),
            );
        }
        let docs = sheet.group("Documentation");
        for (index, field) in state.docs.iter().enumerate() {
            docs.row(
                format!("Line {}", index + 1),
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(field.clone()))
                    .child(action(("remove-doc", index), "×").on_click(cx.listener(
                        move |e, _, _, cx| {
                            if let Some(s) = &mut e.panel.signature {
                                s.docs.remove(index);
                            }
                            let result = e.save_signature(cx);
                            e.property_result(result, cx);
                        },
                    ))),
            );
        }
        docs.control(
            "Add documentation line",
            action("add-doc", "+ Line").on_click(cx.listener(|e, _, _, cx| {
                if let Some(s) = &mut e.panel.signature {
                    s.docs.push(property("", Self::save_signature, cx));
                }
                cx.notify();
            })),
        );
        sheet
    }

    fn save_signature(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let state = self.panel.signature.as_ref().context("Select a function")?;
        let edited = FunctionSettings {
            inputs: state.inputs.iter().map(|input| input.source(cx)).collect(),
            output: state.output.read(cx).value().to_owned(),
            documentation: state
                .docs
                .iter()
                .map(|input| input.read(cx).value())
                .collect::<Vec<_>>()
                .join("\n"),
            tokio_main: state.tokio_main,
        };
        let document = self.document.as_mut().context("Open a Rust file")?;
        let current = document
            .functions
            .items
            .get(self.function)
            .context("Select a function")?;
        if current.settings(&document.source)? == edited {
            return Ok(());
        }
        let (source, graph) = prepare(document, self.function, &self.graph, &edited)?;
        self.ensure_json_library()?;
        let document = self.document.as_mut().context("Open a Rust file")?;
        document.save_source(&source)?;
        self.graph = graph;
        // Keep the in-memory graph if layout persistence fails after source was saved.
        document.save_view(
            self.function,
            &self.graph,
            (self.pan, self.zoom, self.selected),
        )?;
        self.baseline = self.graph.clone();
        self.previous = self.graph.clone();
        self.undo.clear();
        self.redo.clear();
        if let Some(s) = &mut self.panel.signature {
            s.source = document.source.clone();
            for (parameter, original) in s.inputs.iter_mut().zip(edited.inputs) {
                parameter.original = original;
            }
        }
        self.refresh_project_symbols();
        self.changed();
        self.set_status("Function signature saved".into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signature_edit_preserves_dirty_body_and_updates_parameter_references() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("lib.rs");
        std::fs::write(
            &path,
            "fn value(old: i64) -> i64 { old + 1 }\nfn untouched() {}\n",
        )?;
        let document = Document::open(&path)?;
        let mut graph = document.select_graph(0)?;
        let literal = graph
            .nodes
            .values_mut()
            .find(|node| node.value == "1")
            .context("Missing literal")?;
        literal.value = "2".into();
        let mut settings = document.functions.items[0].settings(&document.source)?;
        settings.inputs = vec!["renamed: i64".into()];
        settings.documentation = "Returns the adjusted value.".into();
        let (source, _) = prepare(&document, 0, &graph, &settings)?;
        let executable_source = directory.path().join("verify.rs");
        let executable = directory.path().join(if cfg!(windows) {
            "verify.exe"
        } else {
            "verify"
        });
        std::fs::write(
            &executable_source,
            format!("{source}\nfn main() {{ assert_eq!(value(40), 42); }}"),
        )?;
        let compile = std::process::Command::new("rustc")
            .arg(&executable_source)
            .arg("-o")
            .arg(&executable)
            .output()?;
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        assert!(std::process::Command::new(&executable).status()?.success());
        assert!(source.ends_with("fn untouched() {}\n"));
        assert_eq!(
            Functions::parse(&source)?.items[0]
                .settings(&source)?
                .documentation,
            settings.documentation
        );
        Ok(())
    }
}
