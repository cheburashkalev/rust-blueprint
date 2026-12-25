//! Proof that a visual constructor targets liballoc's String, not a namesake.
use crate::analyzer::Snapshot;
use crate::compiler::NodeSpans;
use crate::graph::{Graph, Kind, Node, NodeId};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub(super) fn candidates(graph: &Graph) -> BTreeSet<NodeId> {
    let has_input: BTreeSet<_> = graph.links.iter().map(|l| l.to.node).collect();
    graph
        .nodes
        .iter()
        .filter_map(|(&id, node)| {
            if !matches!(node.kind, Kind::RustExpr | Kind::RustFunctionResult) {
                return None;
            }
            let source = node.string_new_source()?;
            (node.empty_string_card_source().is_none()
                && !has_input.contains(&id)
                && Node::string_new_ident(&syn::parse_str(source).ok()?).is_some())
            .then_some(id)
        })
        .take(32)
        .collect()
}

pub(super) fn resolve(
    snapshot: &Snapshot,
    path: &Path,
    source: &str,
    spans: &NodeSpans,
    targets: &BTreeSet<NodeId>,
) -> BTreeSet<NodeId> {
    let mut resolved = BTreeSet::new();
    let mut pending = Vec::new();
    let mut by_node = BTreeMap::<NodeId, Vec<usize>>::new();
    let mut incomplete = BTreeSet::new();
    for (span, id) in spans.entries().filter(|(_, id)| targets.contains(id)) {
        let Some(range) = super::semantic_pins::expression_range(source, span, id) else {
            continue;
        };
        let Ok(expr) = syn::parse_str::<syn::Expr>(&source[range.clone()]) else {
            continue;
        };
        // Some consumers materialize a raw zero-input RustExpr as a block.
        // Accept only a single bare expression, never a block with bindings.
        let expr = match &expr {
            syn::Expr::Block(b) if b.attrs.is_empty() && b.label.is_none() => {
                let [syn::Stmt::Expr(expr, None)] = b.block.stmts.as_slice() else {
                    continue;
                };
                expr
            }
            _ => &expr,
        };
        if Node::is_absolute_std_string_new(expr) {
            resolved.insert(id);
            continue;
        }
        let Some(method) = Node::string_new_ident(expr) else {
            continue;
        };
        let n = range.start + method.span().byte_range().start;
        let offsets = by_node.entry(id).or_default();
        if !offsets.contains(&n) {
            if pending.len() >= 64 {
                incomplete.insert(id);
            } else {
                offsets.push(n);
                pending.push((n, "textDocument/definition", json!({})));
            }
        }
    }
    if pending.is_empty() {
        return resolved;
    }
    let Ok(results) = snapshot.request_many(path, source, &pending) else {
        return resolved;
    };
    let standard: BTreeMap<_, _> = pending
        .into_iter()
        .zip(results)
        .map(|((offset, _, _), response)| (offset, is_std_string(&response)))
        .collect();
    for (id, offsets) in by_node {
        // Inlined nodes can have more than one use. Do not normalize if any
        // occurrence resolves to a different lexical String or stays unknown.
        if !incomplete.contains(&id)
            && !offsets.is_empty()
            && offsets.iter().all(|n| standard.get(n) == Some(&true))
        {
            resolved.insert(id);
        }
    }
    resolved
}

fn is_std_string(response: &Value) -> bool {
    let target = match response {
        Value::Array(items) if items.len() == 1 => &items[0],
        Value::Object(_) => response,
        _ => return false,
    };
    rust_library_path(target).is_some_and(|p| p == Path::new("alloc/src/string.rs"))
}

pub(super) fn rust_library_path(target: &Value) -> Option<PathBuf> {
    let target = target
        .get("targetUri")
        .or_else(|| target.get("uri"))
        .and_then(Value::as_str)
        .and_then(|uri| reqwest::Url::parse(uri).ok())
        .and_then(|uri| uri.to_file_path().ok())
        .and_then(|p| p.canonicalize().ok())?;
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|home| PathBuf::from(home).join(".rustup"))
        });
    let root = rustup?.join("toolchains").canonicalize().ok()?;
    let mut parts = target.strip_prefix(root).ok()?.components();
    parts.next()?;
    Some(parts.as_path().strip_prefix("lib/rustlib/src/rust/library").ok()?.to_owned())
}

#[cfg(test)]
#[path = "empty_string_tests.rs"]
mod tests;
