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

impl crate::session::EditorSession {
    pub fn commit_signature(
        &mut self,
        services: crate::ports::Services,
        prepared: crate::document::PreparedRender,
        files: &[crate::history::FileEdit],
    ) -> Result<()> {
        self.document
            .as_ref()
            .context("Open a Rust file")?
            .check_snapshot()?;
        self.ensure_json_library(services.command_output)?;
        let doc = self.document.as_mut().context("Open a Rust file")?;
        crate::history::apply_files(services.documents, files, true)?;
        doc.finish_rendered_transaction(prepared);
        let _ = self
            .analyzer
            .sync(&doc.path, &doc.source, doc.revision().value());
        self.graph = doc.select_graph(self.function)?;
        self.baseline = self.graph.clone();
        Ok(())
    }
}
