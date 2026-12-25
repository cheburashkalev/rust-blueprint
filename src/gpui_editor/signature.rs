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
use std::path::Path;

#[path = "signature_calls.rs"]
pub(super) mod calls;

pub(super) struct SignatureState {
    function: usize,
    source: String,
    inputs: Vec<Parameter>,
    output: Entity<TextInput>,
    docs: Vec<Entity<TextInput>>,
    tokio_main: bool,
    call_site_conflicts: Vec<String>,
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

// Edit just the mut token so explicit lifetimes and comments survive.
fn receiver_toggle(source: &str) -> Option<(bool, String)> {
    let syn::FnArg::Receiver(receiver) = syn::parse_str(source).ok()? else {
        return None;
    };
    let (token, at) = if receiver.colon_token.is_some() {
        let syn::Type::Reference(reference) = receiver.ty.as_ref() else {
            return None;
        };
        use syn::spanned::Spanned;
        (
            reference.mutability,
            reference.elem.span().byte_range().start,
        )
    } else {
        (
            receiver.mutability,
            receiver.self_token.span.byte_range().start,
        )
    };
    let mut next = source.to_owned();
    if let Some(token) = token {
        let mut range = token.span.byte_range();
        if source.get(range.end..)?.starts_with(' ') {
            range.end += 1;
        }
        next.replace_range(range, "");
    } else {
        next.insert_str(at, "mut ");
    }
    Some((token.is_some(), next))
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

/// Build the parameter mapping used to rewrite existing call sites after a
/// signature change. Returns `None` when no call-site work is needed, or
/// `Some` when calls must be rewritten or reviewed. An incompatible mapping is
/// encoded as a reason inside the returned `Change`.
pub(super) fn call_site_mapping(
    original: &FunctionSettings,
    edited: &FunctionSettings,
    order: Vec<Option<usize>>,
) -> Result<Option<calls::Change>> {
    let old_inputs = original.entry_inputs()?;
    let new_inputs = edited.entry_inputs()?;

    let receiver = matches!(
        original.inputs.first(),
        Some(input) if matches!(syn::parse_str::<syn::FnArg>(input), Ok(syn::FnArg::Receiver(_)))
    );
    let old_count = old_inputs.len();
    ensure!(
        order.len() == new_inputs.len(),
        "Parameter key mapping is stale"
    );
    if order.iter().enumerate().all(|(i, o)| *o == Some(i)) && old_count == new_inputs.len() {
        return Ok(None);
    }

    // A destructuring Rust parameter creates multiple graph pins but remains
    // one call-site argument. Do not apply a pin-level permutation to Rust call
    // syntax when those two orderings no longer correspond one-to-one.
    let mut incompatible = None;
    if order.iter().any(Option::is_none) {
        incompatible = Some(
            "New input needs a value at this call. Add the parameter to every call site first."
                .into(),
        );
    }
    if incompatible.is_none() && original.inputs.len() != old_count {
        incompatible = Some(
            "Destructuring parameters do not map one-to-one to call arguments. Update these calls manually."
                .into(),
        );
    }
    if incompatible.is_none() && edited.inputs.len() != new_inputs.len() {
        incompatible = Some(
            "Destructuring parameters do not map one-to-one to call arguments. Update these calls manually."
                .into(),
        );
    }
    if incompatible.is_none() && old_count != new_inputs.len() {
        incompatible = Some(
            "Removing an argument could discard an evaluation. Add or remove arguments manually."
                .into(),
        );
    }
    if incompatible.is_none() && receiver && order.first() != Some(&Some(0)) {
        incompatible = Some("Receiver changed".into());
    }

    Ok(Some(calls::Change {
        old_count,
        order,
        receiver,
        incompatible,
    }))
}

fn apply_call_edits(
    path: &Path,
    original: &str,
    updated: &str,
    edits: Vec<(std::ops::Range<usize>, String)>,
) -> Result<String> {
    let mut prefix = original
        .bytes()
        .zip(updated.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !original.is_char_boundary(prefix) || !updated.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let mut suffix = original[prefix..]
        .bytes()
        .rev()
        .zip(updated[prefix..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !original.is_char_boundary(original.len() - suffix)
        || !updated.is_char_boundary(updated.len() - suffix)
    {
        suffix -= 1;
    }
    let old_end = original.len() - suffix;
    let delta = updated.len() as isize - original.len() as isize;
    let mut mapped = Vec::with_capacity(edits.len());
    for (range, replacement) in edits {
        ensure!(range.end <= original.len(), "Stale call-site range");
        let range = if range.end <= prefix {
            range
        } else if range.start >= old_end {
            let start = range
                .start
                .checked_add_signed(delta)
                .context("Call-site offset overflow")?;
            let end = range
                .end
                .checked_add_signed(delta)
                .context("Call-site offset overflow")?;
            start..end
        } else {
            let prefix = &original[..range.start];
            let line =
                prefix.lines().count() + usize::from(prefix.is_empty() || prefix.ends_with('\n'));
            let column = prefix
                .rsplit('\n')
                .next()
                .unwrap_or_default()
                .chars()
                .count()
                + 1;
            anyhow::bail!(
                "{}:{line}:{column} · Recursive call overlaps the function being regenerated. Update it separately.",
                path.display()
            );
        };
        mapped.push((range, replacement));
    }
    mapped.sort_by_key(|(range, _)| range.start);
    for pair in mapped.windows(2) {
        ensure!(
            pair[0].0.end <= pair[1].0.start,
            "Overlapping call-site edits"
        );
    }
    let mut result = updated.to_owned();
    for (range, replacement) in mapped.into_iter().rev() {
        result.replace_range(range, &replacement);
    }
    syn::parse_file(&result)?;
    Ok(result)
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
        // A new return pin has no expression yet. Keep the pin in the
        // editable graph and serialize only the existing body until wired.
        let pending = graph.nodes.iter().any(|(&id, node)| {
            matches!(
                node.kind,
                crate::graph::Kind::RustAction(crate::graph::RustAction::FunctionReturn {
                    implicit_tail: false
                })
            ) && !node.input_defaults.contains_key(&1)
                && !graph
                    .links
                    .iter()
                    .any(|link| link.to.node == id && link.to.slot == 1)
                && !graph.has_tail_before_return(id)
        });
        if pending {
            let mut body = graph.clone();
            body.set_function_output(None)?;
            document.render_function(index, &body)?
        } else {
            document.render_function(index, &graph)?
        }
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
    fn toggle_receiver_mut(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let field = self
            .panel
            .signature
            .as_ref()
            .and_then(|s| s.inputs.first())
            .context("Missing self parameter")?
            .name
            .clone();
        let old = field.read(cx).value().to_owned();
        let (_, next) = receiver_toggle(&old).context("Expected a self parameter")?;
        field.update(cx, |f, cx| f.set_value(next, cx));
        if let Err(error) = self.save_signature(cx) {
            field.update(cx, |f, cx| f.set_value(old, cx));
            return Err(error);
        }
        Ok(())
    }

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
                call_site_conflicts: Vec::new(),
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
        self.declaration_bounds(&mut sheet, function.name_offset, cx);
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
            if index == 0
                && input.ty.is_none()
                && let Some((checked, _)) = receiver_toggle(input.name.read(cx).value())
            {
                inputs.row(
                    "Mutable self",
                    checkbox("receiver-mut", checked).on_click(cx.listener(|editor, _, _, cx| {
                        let result = editor.toggle_receiver_mut(cx);
                        editor.property_result(result, cx);
                    })),
                );
            }
            if let Some(ty) = &input.ty {
                let nominal = self.entry_parameter_nominal(input.name.read(cx).value());
                inputs.row("Type", self.signature_parameter_type(
                    ty.clone(), function.module_path(), nominal, cx,
                ));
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
        if !state.call_site_conflicts.is_empty() {
            let conflicts = sheet.group("Call sites need manual review");
            for conflict in &state.call_site_conflicts {
                let (location, reason) = conflict
                    .split_once(" · ")
                    .unwrap_or((conflict.as_str(), "Manual review required"));
                conflicts.columns(
                    conflict.clone(),
                    div().min_w_0().child(location.to_owned()),
                    div().min_w_0().child(reason.to_owned()),
                );
            }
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
        let edited = {
            let state = self.panel.signature.as_ref().context("Select a function")?;
            FunctionSettings {
                inputs: state.inputs.iter().map(|input| input.source(cx)).collect(),
                output: state.output.read(cx).value().to_owned(),
                documentation: state
                    .docs
                    .iter()
                    .map(|input| input.read(cx).value())
                    .collect::<Vec<_>>()
                    .join("\n"),
                tokio_main: state.tokio_main,
            }
        };
        if let Some(state) = &mut self.panel.signature {
            state.call_site_conflicts.clear();
        }
        let (prepared, all_files, updated_call_sites) = {
            let document = self.document.as_ref().context("Open a Rust file")?;
            let current = document
                .functions
                .items
                .get(self.function)
                .context("Select a Rust function")?;
            if is_entrypoint {
                let current_settings = current.settings(&document.source)?;
                ensure!(
                    current_settings.inputs == edited.inputs
                        && current_settings.output == edited.output,
                    "The active Cargo entry point signature is protected"
                );
            }
            let original = current.settings(&document.source)?;
            if original == edited {
                return Ok(());
            }

            let (mut source, graph, spans) =
                prepare(document, self.function, &self.graph, &edited)?;
            let order = document.signature_order(self.function, &self.graph, &graph)?;
            let review = if let Some(change) = call_site_mapping(&original, &edited, order)? {
                let snapshot = self.analyzer.snapshot(
                    &document.identity,
                    &document.source,
                    document.revision().value(),
                )?;
                Some(change.review(
                    &snapshot,
                    &document.identity,
                    &document.source,
                    current.name_offset,
                )?)
            } else {
                None
            };
            if let Some(review) = &review
                && !review.conflicts.is_empty()
            {
                if let Some(state) = &mut self.panel.signature {
                    state.call_site_conflicts.clone_from(&review.conflicts);
                }
                cx.notify();
                return Err(anyhow::anyhow!(
                    "Cannot update {} call site(s); see the signature inspector for locations and reasons.",
                    review.conflicts.len()
                ));
            }

            let mut external_callers = Vec::new();
            let mut updated_call_sites = 0;
            if let Some(review) = review {
                updated_call_sites = review.sites.len();
                for caller in review.callers {
                    if caller.path == document.identity {
                        source = apply_call_edits(
                            &caller.path,
                            &document.source,
                            &source,
                            caller.edits,
                        )?;
                    } else {
                        external_callers.push(caller);
                    }
                }
            }
            let prepared = document.prepare_rendered_transaction(
                self.function,
                &graph,
                (self.pan, self.zoom, self.selected),
                (source, spans),
            )?;
            let mut files = prepared.file_edits().to_vec();
            for caller in external_callers {
                let caller_document = Document::open(&caller.path)?;
                ensure!(
                    caller_document.source == caller.before,
                    "{} changed while preparing the signature update",
                    caller.path.display()
                );
                files.push(caller.to_file_edit());
                if let Some((path, before, after)) = caller_document.sidecar_edit(&caller.after)? {
                    files.push(crate::gpui_editor::history::FileEdit {
                        path,
                        before: Some(before),
                        after,
                    });
                }
            }
            let mut paths = std::collections::BTreeSet::new();
            for file in &files {
                ensure!(
                    paths.insert(file.path.clone()),
                    "The signature update contains duplicate edits for {}",
                    file.path.display()
                );
            }
            (prepared, files, updated_call_sites)
        };
        self.ensure_json_library()?;
        for file in &all_files {
            if file.before.is_none() {
                std::fs::create_dir_all(
                    file.path
                        .parent()
                        .context("Missing destination directory")?,
                )?;
            }
        }
        super::history::apply_files(&all_files, true)?;
        let (path, source, revision) = {
            let document = self.document.as_mut().context("Open a Rust file")?;
            document.finish_rendered_transaction(prepared);
            (
                document.path.clone(),
                document.source.clone(),
                document.revision().value(),
            )
        };
        let _ = self.analyzer.sync(&path, &source, revision);
        let graph = self
            .document
            .as_ref()
            .context("Open a Rust file")?
            .select_graph(self.function)?;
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
        self.record_change("Edit function signature", all_files);
        self.set_status(if updated_call_sites == 0 {
            "Function signature saved".into()
        } else {
            format!("Function signature saved · updated {updated_call_sites} call sites")
        });
        Ok(())
    }
}

#[cfg(test)]
#[path = "signature_tests.rs"]
mod tests;
#[cfg(test)]
mod inline_tests {
    use super::*;
    #[test]
    fn receiver_mut_roundtrip() {
        for (normal, mutable) in [
            ("&self", "&mut self"),
            ("&'a self", "&'a mut self"),
            ("self", "mut self"),
            ("self: &'a Self", "self: &'a mut Self"),
            ("& /* note */ self", "& /* note */ mut self"),
        ] {
            assert_eq!(receiver_toggle(normal), Some((false, mutable.into())));
            assert_eq!(receiver_toggle(mutable), Some((true, normal.into())));
        }
        assert!(receiver_toggle("value: T").is_none());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn receiver_mut_editor_save_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        let source = "struct Matrix2<T>{values:Vec<T>} impl<T> Matrix2<T>{pub fn set(&self, x: usize, y: usize, value: T) {}}";
        std::fs::write(&path, source)?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            move |cx, handle| {
                handle.update(cx, |e, _, cx| -> Result<()> {
                    for mutable in [true, false] {
                        e.install_document(Document::open(&path)?, Some(0))?;
                        e.signature(cx);
                        e.toggle_receiver_mut(cx)?;
                        let saved = std::fs::read_to_string(&path)?;
                        let compact = saved.split_whitespace().collect::<String>();
                        let receiver = if mutable { "&mutself" } else { "&self" };
                        assert!(
                            compact.contains(&format!("fnset({receiver},x:usize,y:usize,value:T)")),
                            "{saved}"
                        );
                        let graph = Document::open(&path)?.select_graph(0)?;
                        let pin = graph.nodes[&crate::graph::NodeId(0)]
                            .entry_input(1)
                            .context("receiver pin")?;
                        assert_eq!(pin.rust_type.contains("mut"), mutable);
                    }
                    Ok(())
                })??;
                Ok(())
            },
        )
    }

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
    fn associated_constructor_with_borrow_and_self_output() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("lib.rs");
        let mut source = "type Dimensions = (usize,usize); struct Matrix2<T: Default + Clone>(Vec<T>); impl<T: Default + Clone> Matrix2<T> { pub fn new(&self, dimensions: Dimensions) {} }".to_owned();
        for step in 0..3 {
            std::fs::write(&path, &source)?;
            let document = Document::open(&path)?;
            let graph = document.select_graph(0)?;
            let mut settings = document.functions.items[0].settings(&source)?;
            match step {
                0 => {
                    settings.inputs.remove(0);
                }
                1 => settings.inputs[0] = "dimensions: &Dimensions".into(),
                _ => settings.output = "Self".into(),
            }
            source = prepare(&document, 0, &graph, &settings)?.0;
        }
        assert!(
            source
                .split_whitespace()
                .collect::<String>()
                .contains("pubfnnew(dimensions:&Dimensions)->Self"),
            "{source}"
        );
        std::fs::write(&path, &source)?;
        Document::open(&path)?.select_graph(0)?;
        Ok(())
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
