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
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Entity, div, prelude::*};

#[path = "signature_calls.rs"]
mod calls;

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
) -> Result<(String, Graph, crate::compiler::NodeSpans)> {
    document.ensure_writable()?;
    let function = document
        .functions
        .items
        .get(index)
        .context("Select a Rust function")?;
    let original = function.settings(&document.source)?;
    let mut graph = graph.clone();
    let inputs = edited.entry_inputs()?;
    if edited.inputs != original.inputs {
        let lost = graph.set_entry_inputs(inputs);
        ensure!(
            lost == 0,
            "Signature change would disconnect {lost} link(s). Rename one parameter at a time or disconnect affected pins first."
        );
    }
    let mut edited = edited.clone();
    if let Some(ty) = graph.http_return_type() {
        edited.output = ty.into();
    } else if edited.output != original.output {
        graph.set_function_output(edited.return_type()?)?;
    }
    let (source, spans) = if function.has_body() {
        document.render_function(index, &graph)?
    } else {
        (document.source.clone(), Default::default())
    };
    let parsed = Functions::parse(&source)?;
    let function = parsed
        .items
        .get(index)
        .context("Function missing after graph changes")?;
    let current = function.settings(&source)?;
    let source = function.replace_settings(source, (&current, &edited))?;
    Functions::parse(&source)?;
    Ok((source, graph, spans))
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
        let entrypoint = self.is_active_entrypoint(self.function);
        let runtime = entrypoint && function.can_choose_main_runtime();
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
        if entrypoint {
            group.value("Name", title);
            group.value("Cargo role", "Protected entry point");
        } else {
            self.rename_property(group, "Name", title);
        }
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
            if entrypoint {
                let name = input.name.read(cx).value().to_owned();
                let ty = input
                    .ty
                    .as_ref()
                    .map(|ty| ty.read(cx).value().to_owned())
                    .unwrap_or_default();
                inputs.row(
                    format!("Parameter {}", index + 1),
                    div()
                        .flex()
                        .gap_1()
                        .child(div().child(name))
                        .child(div().text_color(gpui::rgb(0x8c939b)).child(":"))
                        .child(div().child(ty)),
                );
                continue;
            }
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
        if !entrypoint {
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
        }
        let output = sheet.group("Outputs");
        if entrypoint {
            let output_type = state.output.read(cx).value();
            output.value(
                "Return type",
                if output_type.is_empty() {
                    "No return value"
                } else {
                    output_type
                },
            );
        } else if let Some(ty) = self.graph.http_return_type() {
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
        let is_entrypoint = self.is_active_entrypoint(self.function);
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
        if is_entrypoint {
            let current_settings = current.settings(&document.source)?;
            ensure!(
                current_settings.inputs == edited.inputs
                    && current_settings.output == edited.output,
                "The active Cargo entry point signature is protected"
            );
        }
        if current.settings(&document.source)? == edited {
            return Ok(());
        }
        let (source, graph, spans) = prepare(document, self.function, &self.graph, &edited)?;
        self.ensure_json_library()?;
        let files = {
            let document = self.document.as_mut().context("Open a Rust file")?;
            let before = document.snapshot();
            document.save_rendered(
                self.function,
                &graph,
                (self.pan, self.zoom, self.selected),
                (source, spans),
            )?;
            document.edits_since(before)?
        };
        self.graph = graph;
        self.baseline = self.graph.clone();
        if let Some(s) = &mut self.panel.signature {
            if let Some(document) = &self.document {
                s.source = document.source.clone();
            }
            for (parameter, original) in s.inputs.iter_mut().zip(edited.inputs) {
                parameter.original = original;
            }
        }
        self.refresh_project_symbols();
        self.record_change("Edit function signature", files);
        self.set_status("Function signature saved".into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn signature_history_disk_conflict_and_read_only_view() -> Result<()> {
        use gpui::{AnyWindowHandle, WindowOptions};
        use std::fs;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        let layout = dir.path().join(".rust-blueprint/lib.rs.json");
        let source =
            "fn difference(left: i64, right: i64) -> i64 { left - right }\nfn other() {}\n";
        fs::write(&path, source)?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| {
                        cx.new(|cx| {
                            let mut e = Editor::new(w, cx);
                            e.welcome = false;
                            e.settings = Default::default();
                            e
                        })
                    },
                )
            },
            move |cx, handle| {
                let window = AnyWindowHandle::from(handle);
                handle.update(cx, |e, _, cx| -> Result<()> {
                    e.install_document(Document::open(&path)?, Some(0))?;
                    let original = e.graph.clone();
                    e.graph
                        .nodes
                        .get_mut(&crate::graph::NodeId(0))
                        .context("start")?
                        .position = [77., 99.];
                    e.changed();
                    let moved = e.graph.clone();
                    e.signature(cx);
                    e.panel
                        .signature
                        .as_mut()
                        .context("signature")?
                        .inputs
                        .swap(0, 1);
                    e.save_signature(cx)?;
                    let reordered = e.graph.clone();
                    let after_source = fs::read_to_string(&path)?;
                    let after_layout = fs::read(&layout)?;
                    assert!(after_source.contains("right: i64, left: i64"));
                    assert_eq!(e.edit_history.undo_len(), 2);
                    e.install_document(Document::open(&path)?, Some(1))?;
                    assert!(!e.edit_history.can_undo());
                    e.install_document(Document::open(&path)?, Some(0))?;
                    assert_eq!(e.edit_history.undo_len(), 2);
                    e.history(false);
                    assert_eq!(e.graph, moved);
                    assert_eq!(fs::read_to_string(&path)?, source);
                    assert!(!layout.exists());
                    assert!(e.graph_needs_save());
                    e.history(false);
                    assert_eq!(e.graph, original);
                    e.install_document(Document::open(&path)?, Some(1))?;
                    assert!(!e.edit_history.can_redo());
                    e.install_document(Document::open(&path)?, Some(0))?;
                    assert_eq!(e.edit_history.redo_len(), 2);
                    e.history(true);
                    e.history(true);
                    assert_eq!(e.graph, reordered);
                    assert_eq!(fs::read(&layout)?, after_layout);
                    assert_eq!(fs::read_to_string(&path)?, after_source);
                    fs::write(&path, "fn external() {}\n")?;
                    assert!(e.save().is_err());
                    assert!(e.document.as_ref().is_some_and(Document::has_conflict));
                    cx.notify();
                    Ok(())
                })??;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                handle.update(cx, |e, w, cx| -> Result<()> {
                    e.dispatch(super::super::shell::Command::CompareDisk, w, cx);
                    assert!(e.console.contains("external()") && e.console.contains("difference"));
                    let future = r#"{"version":999,"views":null}"#;
                    fs::write(&layout, future)?;
                    e.install_document(Document::open(&path)?, Some(0))?;
                    assert!(!e.edit_history.can_undo());
                    let before = e.graph.clone();
                    e.graph.add(crate::graph::Kind::Integer, [30., 30.])?;
                    e.changed();
                    assert_eq!(e.graph, before);
                    assert!(e.save().is_err());
                    assert_eq!(fs::read_to_string(&layout)?, future);
                    assert_eq!(fs::read_to_string(&path)?, "fn external() {}\n");
                    cx.notify();
                    Ok(())
                })??;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                Ok(())
            },
        )
    }

    #[test]
    fn same_typed_parameters_keep_their_consumers_or_reject_the_edit() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("lib.rs");
        let source = "fn difference(left: i64, right: i64) -> i64 { left - right }\n";
        std::fs::write(&path, source)?;
        let document = Document::open(&path)?;
        let graph = document.select_graph(0)?;
        let mut settings = document.functions.items[0].settings(source)?;
        settings.inputs.swap(0, 1);
        let (updated, reordered, _) = prepare(&document, 0, &graph, &settings)?;
        let compact = updated.split_whitespace().collect::<String>();
        assert!(compact.contains("right:i64,left:i64"), "{updated}");
        assert!(compact.contains("left-right"), "{updated}");
        let entry = crate::graph::NodeId(0);
        for slot in [1, 2] {
            let link = graph
                .links
                .iter()
                .find(|l| l.from.node == entry && l.from.slot == slot)
                .context("Missing input wire")?;
            assert!(
                reordered
                    .links
                    .iter()
                    .any(|l| l.to == link.to && l.from.node == entry && l.from.slot == 3 - slot)
            );
        }
        for inputs in [
            vec!["x: i64".into(), "y: i64".into()],
            vec!["left: i64".into()],
            vec!["left: i64".into(), "left: i64".into()],
        ] {
            settings.inputs = inputs;
            assert!(prepare(&document, 0, &graph, &settings).is_err());
            assert_eq!(document.select_graph(0)?, graph);
            assert_eq!(std::fs::read_to_string(&path)?, source);
        }
        Ok(())
    }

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
        let (source, _, _) = prepare(&document, 0, &graph, &settings)?;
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
