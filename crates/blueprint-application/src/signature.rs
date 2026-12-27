use crate::{
    document::Document,
    graph::Graph,
    project::reverse::{FunctionSettings, Functions},
};
use anyhow::{Context as _, Result, ensure};
use std::path::Path;
pub mod calls;

/// Build the parameter mapping used to rewrite existing call sites after a
/// signature change. Returns `None` when no call-site work is needed, or
/// `Some` when calls must be rewritten or reviewed. An incompatible mapping is
/// encoded as a reason inside the returned `Change`.
pub fn call_site_mapping(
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

pub fn apply_call_edits(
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

pub fn prepare(
    document: &Document,
    index: usize,
    graph: &Graph,
    edited: &FunctionSettings,
) -> Result<(String, Graph, crate::NodeSpans)> {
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

pub enum SignatureEdit {
    Unchanged,
    Conflicts(Vec<String>),
    Saved { files: Vec<crate::history::FileEdit>, updated_call_sites: usize },
}

impl crate::session::EditorSession {
    pub fn edit_signature(
        &mut self,
        services: crate::ports::Services,
        edited: &FunctionSettings,
        camera: ([f32; 2], f32, Option<crate::graph::NodeId>),
    ) -> Result<SignatureEdit> {
        let is_entrypoint = self.is_active_entrypoint(services.documents, self.function);
        let (prepared, all_files, updated_call_sites, graph) = {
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
            if original == *edited {
                return Ok(SignatureEdit::Unchanged);
            }

            let (mut source, graph, spans) = prepare(
                document,
                self.function,
                &self.graph,
                edited,
            )?;
            let order =
                document.signature_order(self.function, &self.graph, &graph)?;
            let review = if let Some(change) = call_site_mapping(&original, edited, order)? {
                let snapshot = self.analyzer.snapshot(
                    &document.identity,
                    &document.source,
                    document.revision().value(),
                )?;
                Some(change.review(
                    services.documents,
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
                return Ok(SignatureEdit::Conflicts(review.conflicts.clone()));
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
            let prepared = document.prepare_rendered_transaction_with(
                services.documents,
                self.function,
                &graph,
                camera,
                (source, spans),
            )?;
            let mut files = prepared.file_edits().to_vec();
            for caller in external_callers {
                let caller_document = Document::open_with(services.documents, &caller.path)?;
                ensure!(
                    caller_document.source == caller.before,
                    "{} changed while preparing the signature update",
                    caller.path.display()
                );
                files.push(caller.to_file_edit());
                if let Some((path, before, after)) = caller_document.sidecar_edit_with(services.documents, &caller.after)? {
                    files.push(crate::history::FileEdit {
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
            (prepared, files, updated_call_sites, graph)
        };
        self.commit_signature(services, prepared, &all_files, graph)?;
        Ok(SignatureEdit::Saved { files: all_files, updated_call_sites })
    }

    fn commit_signature(
        &mut self,
        services: crate::ports::Services,
        prepared: crate::document::PreparedRender,
        files: &[crate::history::FileEdit],
        graph: Graph,
    ) -> Result<()> {
        self.document
            .as_ref()
            .context("Open a Rust file")?
            .check_snapshot_with(services.documents)?;
        self.ensure_json_library(services)?;
        let doc = self.document.as_mut().context("Open a Rust file")?;
        crate::history::apply_files(services.documents, files, true)?;
        doc.finish_rendered_transaction(prepared);
        let _ = self
            .analyzer
            .sync(&doc.path, &doc.source, doc.revision().value());
        self.graph = graph;
        self.baseline = self.graph.clone();
        Ok(())
    }
}
