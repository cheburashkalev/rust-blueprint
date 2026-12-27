//! Ask rust-analyzer for the transformation. Verify the changed scope and
//! signatures before presenting any edits to the user.
use crate::{
    Document, files,
    graph::{Graph, NodeId},
};
use crate::{analyzer::Snapshot, graph::Signal, project::reverse::Functions};
use anyhow::{Context as _, Result};
use anyhow::{bail, ensure};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::{collections::BTreeSet, ops::Range};
use syn::{spanned::Spanned, visit::Visit};

pub struct Input {
    pub path: PathBuf,
    pub source: String,
    pub function: usize,
    pub range: Range<usize>,
    pub name: String,
}
pub struct Plan {
    pub input: Input,
    pub updated: String,
    pub replacement: String,
    pub definition: String,
    pub risks: Vec<String>,
    pub call_at: usize,
}

fn is_flow(g: &Graph, id: NodeId) -> bool {
    g.nodes.get(&id).is_some_and(|n| {
        [false, true].into_iter().any(|out| {
            (0..n.pin_count(out)).any(|i| n.pin(i, out).is_some_and(|(_, s)| s == Signal::Flow))
        })
    })
}

pub fn selection(
    doc: &Document,
    index: usize,
    g: &Graph,
    ids: &BTreeSet<NodeId>,
    name: &str,
) -> Result<Input> {
    doc.check_snapshot()?;
    ensure!(
        !ids.is_empty(),
        "Select an expression or consecutive statements"
    );
    syn::parse_str::<syn::Ident>(name).context("Enter a Rust function name")?;
    ensure!(!name.starts_with("r#"), "Choose a plain Rust identifier");
    let f = doc.functions.items.get(index).context("Open a function")?;
    ensure!(
        f.owner.is_none() || f.inherent(),
        "Trait implementations require an explicit destination"
    );
    let source = doc.preview(index, g)?;
    ensure!(
        identifiers(&source, name).is_empty(),
        "Name already used in this file"
    );
    let spans = doc.source_spans(index, g)?;
    let mut range = source.len()..0;
    for &id in ids {
        let node = g.nodes.get(&id).context("Selection changed")?;
        ensure!(
            !node.kind.is_signature_node(),
            "Leave the function entry and return outside the selection"
        );
        let mut entries = spans.entries().filter(|(_, n)| *n == id).map(|(r, _)| r);
        let first = entries
            .next()
            .context("No Rust range for a selected node")?;
        let widest = entries.fold(first, |a, b| if a.len() > b.len() { a } else { b });
        ensure!(
            spans
                .entries()
                .filter(|(_, n)| *n == id)
                .all(|(r, _)| widest.start <= r.start && r.end <= widest.end),
            "A selected node occurs at multiple source positions"
        );
        range.start = range.start.min(widest.start);
        range.end = range.end.max(widest.end);
    }
    if !ids.iter().any(|id| is_flow(g, *id)) {
        ensure!(
            spans
                .entries()
                .any(|(r, id)| ids.contains(&id) && *r == range),
            "Select one whole expression, including its result node"
        );
    }
    let mut incoming = 0;
    let mut outgoing = 0;
    for link in &g.links {
        if g.nodes[&link.from.node]
            .pin(link.from.slot, true)
            .is_some_and(|(_, s)| s == Signal::Flow)
        {
            match (ids.contains(&link.from.node), ids.contains(&link.to.node)) {
                (false, true) => incoming += 1,
                (true, false) => outgoing += 1,
                _ => {}
            }
        }
    }
    ensure!(
        incoming <= 1 && outgoing <= 1,
        "Extract a single execution path with at most one entry and one exit"
    );
    let code = source.get(range.clone()).context("Invalid source range")?;
    for (r, id) in spans.entries() {
        if !ids.contains(&id)
            && is_flow(g, id)
            && id != NodeId(0)
            && range.start <= r.start
            && r.end <= range.end
            && *r != range
        {
            ensure!(
                ids.iter()
                    .any(|n| spans.entries().any(|(outer, owner)| owner == *n
                        && outer.start <= r.start
                        && r.end <= outer.end)),
                "Selection skips an execution node"
            );
        }
    }
    guard(code)?;
    Ok(Input {
        path: doc.identity.clone(),
        source,
        function: index,
        range,
        name: name.into(),
    })
}

fn identifiers(text: &str, name: &str) -> Vec<Range<usize>> {
    let mut pos = 0;
    rustc_lexer::tokenize(text)
        .filter_map(|t| {
            let start = pos;
            pos += t.len;
            (matches!(
                t.kind,
                rustc_lexer::TokenKind::Ident | rustc_lexer::TokenKind::RawIdent
            ) && text[start..pos].trim_start_matches("r#") == name)
                .then_some(start..pos)
        })
        .collect()
}

pub fn guard(code: &str) -> Result<()> {
    let mut cursor = 0;
    for token in rustc_lexer::tokenize(code) {
        let start = cursor;
        cursor += token.len;
        let text = &code[start..cursor];
        if matches!(
            text,
            "break" | "continue" | "return" | "?" | "await" | "yield"
        ) {
            bail!("Cannot extract across `{text}` control flow")
        }
    }
    syn::parse_str::<syn::Block>(&format!("{{{code}}}"))
        .context("Select a complete Rust expression or contiguous statements")?;
    Ok(())
}

fn position(text: &str, offset: usize) -> Value {
    let prefix = &text[..offset];
    let line = prefix.bytes().filter(|b| *b == b'\n').count();
    let character = prefix
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .encode_utf16()
        .count();
    json!({"line":line,"character":character})
}

pub fn request(snapshot: &Snapshot, input: Input) -> Result<Plan> {
    let range = json!({"start":position(&input.source,input.range.start),"end":position(&input.source,input.range.end)});
    let actions = snapshot.request(
        &input.path,
        &input.source,
        input.range.start,
        "textDocument/codeAction",
        json!({"range":range,"context":{"diagnostics":[],"only":["refactor.extract"]}}),
    )?;
    let action = actions.as_array()
        .and_then(|items|items.iter().find(|item|item["title"]=="Extract into function"))
        .context("rust-analyzer could not extract this selection. Try a complete expression or consecutive statements.")?;
    let changes = action["edit"]["documentChanges"]
        .as_array()
        .context("Missing function edit")?;
    let [change] = changes.as_slice() else {
        bail!("Extraction must affect one Rust file")
    };
    let uri = change["textDocument"]["uri"]
        .as_str()
        .context("No source URI")?;
    let path = reqwest::Url::parse(uri)?
        .to_file_path()
        .map_err(|_| anyhow::anyhow!("Invalid source path"))?
        .canonicalize()?;
    ensure!(path == input.path, "Unexpected destination file");
    let candidate = files::apply_text_edits(&input.source, change["edits"].clone())?;
    verify(input, candidate)
}

pub fn verify(input: Input, candidate: String) -> Result<Plan> {
    let before = Functions::parse(&input.source)?;
    let after = Functions::parse(&candidate)?;
    ensure!(
        after.items.len() == before.items.len() + 1,
        "Expected one new function"
    );
    let caller = before.items.get(input.function).context("No caller")?;
    let new_caller = &after.items[input.function];
    ensure!(
        caller.name == new_caller.name,
        "Caller was changed unexpectedly"
    );
    let added = after
        .items
        .iter()
        .find(|f| !before.items.iter().any(|b| b.name == f.name))
        .context("Generated name conflicts with an existing function")?;
    let placeholder = added
        .name
        .rsplit("::")
        .next()
        .context("No generated function name")?;
    ensure!(
        added.item_range.start >= new_caller.item_range.end
            && input.source[..caller.item_range.start] == candidate[..new_caller.item_range.start],
        "Unexpected edits before the caller"
    );
    let tail = &input.source[caller.item_range.end..];
    let unchanged = &candidate[added.item_range.end..];
    let gap = &candidate[new_caller.item_range.end..added.item_range.start];
    ensure!(
        tail.strip_suffix(unchanged).is_some_and(|before| gap
            .strip_prefix(before)
            .is_some_and(|extra| extra.trim().is_empty())),
        "Unexpected edits outside the caller and helper"
    );
    let call_start = input.range.start;
    let prefix = input
        .source
        .get(caller.item_range.start..call_start)
        .context("Invalid selection start")?;
    let suffix = input
        .source
        .get(input.range.end..caller.item_range.end)
        .context("Invalid selection end")?;
    let new_item = &candidate[new_caller.item_range.clone()];
    let raw = new_item
        .strip_prefix(prefix)
        .and_then(|tail| tail.strip_suffix(suffix))
        .context("Analyzer changed code outside the selection")?;
    // The analyzer can choose the existing binding's name for the new
    // function. Rename only the call and declaration, never that binding.
    let mut calls = identifiers(raw, placeholder)
        .into_iter()
        .filter(|r| raw[r.end..].trim_start().starts_with('('));
    let token = calls.next().context("Missing helper call")?;
    ensure!(calls.next().is_none(), "Ambiguous helper call");
    let mut replacement = raw.to_owned();
    replacement.replace_range(token.clone(), &input.name);
    let mut definition = candidate[added.item_range.clone()].to_owned();
    let start = added.name_offset - added.item_range.start;
    ensure!(
        definition.get(start..start + placeholder.len()) == Some(placeholder),
        "Invalid helper declaration"
    );
    definition.replace_range(start..start + placeholder.len(), &input.name);
    let mut updated = candidate.clone();
    updated.replace_range(added.item_range.clone(), &definition);
    updated.replace_range(call_start..call_start + raw.len(), &replacement);
    let parsed = Functions::parse(&updated)?;
    let extracted = parsed
        .items
        .iter()
        .find(|f| f.name.rsplit("::").next() == Some(input.name.as_str()))
        .context("Missing extracted function")?;
    ensure!(
        caller.same_module(extracted),
        "The helper must stay in the caller's module"
    );
    let item = syn::parse_str::<syn::ImplItemFn>(&definition)?;
    ensure!(
        matches!(item.vis, syn::Visibility::Inherited),
        "Expected a private function"
    );
    struct Inferred(bool);
    impl<'ast> Visit<'ast> for Inferred {
        fn visit_type_infer(&mut self, _: &'ast syn::TypeInfer) {
            self.0 = true;
        }
    }
    let mut inferred = Inferred(false);
    inferred.visit_signature(&item.sig);
    ensure!(!inferred.0, "Cannot infer a concrete signature");
    let mut risks = vec!["Private helper · visible within the current module".into()];
    if let Some(receiver) = item.sig.receiver() {
        ensure!(
            receiver.reference.is_some(),
            "Moving self would change ownership"
        );
        risks.push(
            if receiver.mutability.is_some() {
                "Exclusive borrow of self"
            } else {
                "Shared borrow of self"
            }
            .into(),
        );
    }
    for arg in &item.sig.inputs {
        if let syn::FnArg::Typed(arg) = arg {
            let label = &definition[arg.pat.span().byte_range()];
            let mode = match &*arg.ty {
                syn::Type::Reference(reference) if reference.mutability.is_some() => {
                    "exclusive borrow"
                }
                syn::Type::Reference(_) => "shared borrow",
                syn::Type::Path(path)
                    if path.path.get_ident().is_some_and(|ident| {
                        matches!(
                            ident.to_string().as_str(),
                            "bool"
                                | "char"
                                | "u8"
                                | "u16"
                                | "u32"
                                | "u64"
                                | "u128"
                                | "usize"
                                | "i8"
                                | "i16"
                                | "i32"
                                | "i64"
                                | "i128"
                                | "isize"
                                | "f32"
                                | "f64"
                        )
                    }) =>
                {
                    "copied by value"
                }
                _ => "by value · non-Copy values move",
            };
            risks.push(format!("{label} · {mode}"));
        }
    }
    if let syn::ReturnType::Type(_, ty) = &item.sig.output {
        struct Borrow(bool);
        impl<'ast> Visit<'ast> for Borrow {
            fn visit_type_reference(&mut self, _: &'ast syn::TypeReference) {
                self.0 = true
            }
        }
        let mut borrow = Borrow(false);
        borrow.visit_type(ty);
        ensure!(
            !borrow.0,
            "Returning references from the selection is not supported"
        );
        if let syn::Type::Tuple(t) = &**ty {
            risks.push(format!("{} results returned as a tuple", t.elems.len()));
        }
    }
    ensure!(
        !definition.contains("{unknown}") && !definition.contains("{error}"),
        "Cannot infer a concrete signature"
    );
    extracted.graph_with_spans(&updated)?;
    parsed.items[input.function].graph_with_spans(&updated)?;
    let call_at = call_start
        + identifiers(&replacement, &input.name)
            .first()
            .context("Missing call")?
            .start;
    Ok(Plan {
        input,
        updated,
        replacement,
        definition,
        risks,
        call_at,
    })
}
