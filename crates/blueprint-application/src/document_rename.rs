use super::*;
use crate::graph::{HttpAction, Kind};

impl Document {
    #[cfg(any(test, feature = "test-support"))]
    pub fn sidecar_edit(
        &self,
        updated: &str,
    ) -> Result<Option<(PathBuf, String, String)>> {
        self.check_snapshot()?;
        self.plan_sidecar_edit(updated)
    }

    pub fn sidecar_edit_with(&self, store: &dyn crate::ports::DocumentStore, updated: &str) -> Result<Option<(PathBuf, String, String)>> {
        self.check_snapshot_with(store)?;
        self.plan_sidecar_edit(updated)
    }

    fn plan_sidecar_edit(&self, updated: &str) -> Result<Option<(PathBuf, String, String)>> {
        let Some(before) = &self.sidecar_bytes else {
            return Ok(None);
        };
        let functions = Functions::parse(updated)?;
        ensure!(
            functions.items.len() == self.functions.items.len(),
            "Rename changed the function inventory"
        );
        let mut views = Vec::new();
        for view in &self.sidecar.views {
            let Some((index, original)) = self
                .functions
                .items
                .iter()
                .enumerate()
                .filter(|(_, f)| f.name == view.name)
                .nth(view.occurrence)
            else {
                views.push(view.clone());
                continue;
            };
            if self.source.get(original.item_range.clone()) != Some(view.source.as_str()) {
                views.push(view.clone());
                continue;
            }
            let function = &functions.items[index];
            let original_view = view;
            let mut view = original_view.clone();
            let old_body = original
                .body_range()
                .and_then(|range| self.source.get(range));
            let new_body = function.body_range().and_then(|range| updated.get(range));
            if old_body != new_body {
                let Some(body) = new_body else {
                    continue;
                };
                let previous = old_body.context("Missing previous function body")?;
                update_routes(&mut view.graph, body)?;
                update_identifiers(&mut view.graph, &view.spans, previous, body);
                if let Ok(compiled) = crate::compiler::generate_body_mapped(&view.graph)
                    && body == format!("\n{}", compiled.code)
                {
                    view.spans = compiled.nodes;
                    view.spans.shift(1);
                } else {
                    let (mut graph, spans) = function.graph_with_spans(updated)?;
                    let (mut prior, _) = original.graph_with_spans(&self.source)?;
                    for (id, card) in &mut prior.nodes {
                        if let Some(saved) = original_view.graph.nodes.get(id) {
                            card.position = saved.position;
                        }
                    }
                    prior.routes.clone_from(&original_view.graph.routes);
                    prior.folds.clone_from(&original_view.graph.folds);
                    prior.frames.clone_from(&original_view.graph.frames);
                    prior.bookmarks.clone_from(&original_view.graph.bookmarks);
                    prior.notes.clone_from(&original_view.graph.notes);
                    if prior != original_view.graph
                        || prior.links != graph.links
                        || !prior.nodes.keys().eq(graph.nodes.keys())
                    {
                        anyhow::bail!(
                            "Cannot preserve the saved graph of {} during rename",
                            original.name
                        );
                    }
                    for (id, card) in &mut graph.nodes {
                        card.position = prior.nodes[id].position;
                    }
                    graph.routes = prior.routes;
                    graph.folds = prior.folds;
                    graph.frames = prior.frames;
                    graph.bookmarks = prior.bookmarks;
                    graph.notes = prior.notes;
                    view.graph = graph;
                    view.spans = spans;
                }
            }
            if original.entry_inputs != function.entry_inputs {
                ensure!(
                    view.graph.set_entry_inputs(function.entry_inputs.clone()) == 0,
                    "Cannot match connected parameters of {} after rename",
                    original.name
                );
            }
            if original.settings(&self.source)?.output != function.settings(updated)?.output {
                view.graph
                    .set_function_output(function.settings(updated)?.return_type()?)?;
            }
            view.name = function.name.clone();
            view.occurrence = functions
                .items
                .iter()
                .take(index)
                .filter(|f| f.name == function.name)
                .count();
            view.source = updated[function.item_range.clone()].to_owned();
            view.ports = view.ports.capture(&view.graph, true)?;
            views.push(view);
        }
        let saved = SavedFile {
            version: ports::FORMAT,
            last_function: self.sidecar.last_function,
            views,
        };
        Ok(Some((
            sidecar_path(&self.identity),
            String::from_utf8(before.clone())?,
            serde_json::to_string(&saved)?,
        )))
    }
}

fn update_routes(graph: &mut Graph, body: &str) -> Result<()> {
    let block = syn::parse_str::<syn::Block>(&format!("{{{body}}}"))?;
    for statement in block.stmts {
        let syn::Stmt::Local(local) = statement else {
            continue;
        };
        let syn::Pat::Ident(binding) = local.pat else {
            continue;
        };
        let Some(id) = binding
            .ident
            .to_string()
            .strip_prefix('v')
            .and_then(|id| id.parse().ok())
        else {
            continue;
        };
        let Some(node) = graph.nodes.get_mut(&NodeId(id)) else {
            continue;
        };
        if !matches!(node.kind, Kind::HttpAction(HttpAction::AddRoute(_))) {
            continue;
        }
        let Some(init) = local.init else {
            continue;
        };
        let syn::Expr::MethodCall(route) = *init.expr else {
            continue;
        };
        if route.method != "route" {
            continue;
        }
        if let Some(syn::Expr::Call(method)) = route.args.get(1)
            && let Some(syn::Expr::Path(handler)) = method.args.first()
        {
            node.http_handler = quote::ToTokens::to_token_stream(&handler.path)
                .to_string()
                .replace(' ', "");
        }
    }
    Ok(())
}

pub fn tokens(text: &str) -> impl Iterator<Item = (usize, rustc_lexer::TokenKind, &str)> {
    let mut pos = 0;
    rustc_lexer::tokenize(text).map(move |token| {
        let start = pos;
        pos += token.len;
        (start, token.kind, &text[start..pos])
    })
}

// Use the source map so shadowed bindings and unrelated cards keep their names.
// Only accept the patched graph above when compiling it reproduces the analyzer's edit.
fn update_identifiers(graph: &mut Graph, spans: &NodeSpans, before: &str, after: &str) {
    let mut changes = std::collections::BTreeSet::new();
    let mut updated = tokens(after);
    for (offset, kind, old) in tokens(before) {
        let Some((_, next_kind, new)) = updated.next() else {
            return;
        };
        if old == new {
            continue;
        }
        let identifier = |kind| {
            matches!(
                kind,
                rustc_lexer::TokenKind::Ident | rustc_lexer::TokenKind::RawIdent
            )
        };
        if !identifier(kind) || !identifier(next_kind) {
            return;
        }
        if let Some(id) = spans.node_at(offset) {
            changes.insert((id, old, new));
        }
    }
    if updated.next().is_some() {
        return;
    }
    for (id, old, new) in changes {
        let Some(node) = graph.nodes.get_mut(&id) else {
            continue;
        };
        let patch = |text: &mut String| {
            if text.contains(old) {
                *text = tokens(text)
                    .map(|(_, _, token)| if token == old { new } else { token })
                    .collect();
            }
        };
        if node.syntax.is_some()
            || matches!(
                node.kind,
                Kind::RustExpr
                    | Kind::RustBlock
                    | Kind::RustStatement
                    | Kind::RustAssign(..)
                    | Kind::RustLet
                    | Kind::VariableSet
            )
        {
            patch(&mut node.value);
        }
        if let Some(crate::graph::LocalBinding::Named {
            name, rust_type, ..
        }) = &mut node.local_binding
        {
            patch(name);
            patch(rust_type);
        }
        if let Some(syntax) = &mut node.syntax {
            patch(&mut syntax.title);
            for part in &mut syntax.fragments {
                patch(part);
            }
            if let Some(ty) = &mut syntax.rust_type {
                patch(ty);
            }
        }
        if let Some(call) = &mut node.function {
            patch(&mut call.path);
        }
    }
}
