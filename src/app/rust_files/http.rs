use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use super::document::FunctionView;
use super::{Editor, RustFile, RustFiles};
use crate::canvas::{Canvas, CanvasView};
use crate::{
    graph::{Graph, HttpAction, Kind, NodeId},
    project::rust_modules::ModuleTree,
};
use anyhow::{Context, Result, ensure};

type HttpView = (String, Graph, CanvasView);

fn is_domain(graph: &Graph) -> bool {
    graph
        .nodes
        .values()
        .any(|node| matches!(node.kind, Kind::HttpAction(_)))
}

impl RustFile {
    pub(super) fn http_snapshots(&self) -> Vec<HttpView> {
        self.views
            .iter()
            .filter(|(_, view)| is_domain(&view.graph))
            .map(|(&i, view)| {
                (
                    self.functions.items[i].name.clone(),
                    view.graph.clone(),
                    view.canvas.saved_view(),
                )
            })
            .collect()
    }

    pub(super) fn restore_http_snapshots(&mut self, snapshots: Vec<HttpView>) {
        for (name, mut graph, camera) in snapshots {
            let Some(index) = self
                .functions
                .items
                .iter()
                .position(|f| f.name == name && f.owner.is_none())
            else {
                continue;
            };
            let function = &self.functions.items[index];
            let Some(body) = function
                .body_range()
                .and_then(|range| self.source.get(range))
            else {
                continue;
            };
            graph.set_entry_inputs(function.entry_inputs.clone());
            // A semantic Rust rename can change the path passed to a routing function.
            // Accept that edit only if the resulting graph regenerates the entire saved body.
            if graph
                .nodes
                .values()
                .any(|n| matches!(n.kind, Kind::HttpAction(HttpAction::AddRoute(_))))
                && let Ok(block) = syn::parse_str::<syn::Block>(&format!("{{{body}}}"))
            {
                for stmt in block.stmts {
                    let syn::Stmt::Local(local) = stmt else {
                        continue;
                    };
                    let syn::Pat::Ident(binding) = local.pat else {
                        continue;
                    };
                    let Some(id) = binding
                        .ident
                        .to_string()
                        .strip_prefix('v')
                        .and_then(|s| s.parse().ok())
                    else {
                        continue;
                    };
                    let Some(node) = graph.nodes.get_mut(&NodeId(id)) else {
                        continue;
                    };
                    if !matches!(node.kind, Kind::HttpAction(HttpAction::AddRoute(_))) {
                        continue;
                    }
                    let Some(init) = local.init else { continue };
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
            }
            let Ok(mut compiled) = crate::compiler::generate_body_mapped(&graph) else {
                continue;
            };
            if body != format!("\n{}", compiled.code) {
                continue;
            }
            compiled.nodes.shift(1);
            self.node_spans.insert(index, compiled.nodes);
            self.views.insert(
                index,
                FunctionView {
                    baseline: graph.clone(),
                    canvas: Canvas::from_saved(camera, &graph),
                    graph,
                },
            );
        }
    }
}

impl Editor {
    pub(super) fn http_view_snapshots(&self, index: usize) -> Vec<HttpView> {
        let file = &self.rust_files.files[index];
        let mut snapshots = file.http_snapshots();
        if self.rust_files.active == Some(index)
            && is_domain(&self.graph)
            && let Some(f) = file.selected
        {
            snapshots.push((
                file.functions.items[f].name.clone(),
                self.graph.clone(),
                self.canvas.saved_view(),
            ));
        }
        snapshots
    }
}

#[derive(Clone)]
pub(in crate::app) struct GraphProblem {
    pub path: PathBuf,
    pub function: String,
    pub node: NodeId,
    pub message: String,
}

impl RustFiles {
    pub(in crate::app) fn http_handlers(&self) -> Vec<String> {
        self.local_calls()
            .chain(self.module_calls())
            .filter(|f| {
                !f.method
                    && f.returns.starts_with("impl std::future::Future")
                    && f.path.rsplit("::").next() != Some("main")
            })
            .map(|f| {
                f.path
                    .trim_start_matches("self::")
                    .trim_start_matches("crate::")
                    .to_owned()
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

impl Editor {
    fn visit_http_graphs(
        &self,
        mut visit: impl FnMut(&Path, &str, &str, &Graph, &[String]),
    ) -> Result<()> {
        let cargo = self
            .cargo_project
            .as_ref()
            .context("Open the HTTP project first")?;
        let target = cargo
            .module_roots()
            .next()
            .context("Select an executable target")?;
        let tree = ModuleTree::read(target, cargo.root());
        let mut files = Vec::new();
        let mut handlers = Vec::new();
        for (path, module) in tree.files() {
            let index = self
                .rust_files
                .files
                .iter()
                .position(|file| file.identity == path);
            let disk = if index.is_none() {
                Some(RustFile::open(path.to_owned(), path.to_owned())?)
            } else {
                None
            };
            let file = index
                .map(|i| &self.rust_files.files[i])
                .or(disk.as_ref())
                .context("Missing HTTP source")?;
            for function in &file.functions.items {
                if function.owner.is_none()
                    && function.name != "main"
                    && function
                        .local_call()
                        .is_some_and(|f| f.returns.starts_with("impl std::future::Future"))
                {
                    handlers.push(
                        module
                            .iter()
                            .map(String::as_str)
                            .chain(std::iter::once(function.name.as_str()))
                            .collect::<Vec<_>>()
                            .join("::"),
                    );
                }
            }
            files.push((path, module, index, disk));
        }
        for (path, module, index, disk) in files {
            let file = index
                .map(|i| &self.rust_files.files[i])
                .or(disk.as_ref())
                .context("Missing HTTP source")?;
            for (func, function) in file.functions.items.iter().enumerate() {
                let graph = if index.is_some()
                    && index == self.rust_files.active
                    && file.selected == Some(func)
                {
                    Some(&self.graph)
                } else {
                    file.views.get(&func).map(|view| &view.graph)
                };
                if let Some(graph) = graph {
                    let full = module
                        .iter()
                        .map(String::as_str)
                        .chain(std::iter::once(function.name.as_str()))
                        .collect::<Vec<_>>()
                        .join("::");
                    visit(path, &function.name, &full, graph, &handlers);
                }
            }
        }
        Ok(())
    }

    pub(in crate::app) fn http_preflight(&mut self) -> bool {
        self.rust_files.http_problems.clear();
        if !self.is_http_project() {
            return true;
        }
        let mut problems = Vec::new();
        let result = self.visit_http_graphs(|path, function, _, graph, handlers| {
            for (node, message) in graph.http_issues(handlers) {
                problems.push(GraphProblem {
                    path: path.into(),
                    function: function.into(),
                    node,
                    message,
                });
            }
        });
        if let Err(error) = result {
            self.report(Err(error));
            return false;
        }
        if problems.is_empty() {
            return true;
        }
        self.status = format!("HTTP API · {} graph errors", problems.len());
        self.rust_files.http_problems = problems;
        self.problems = Some(Default::default());
        self.compiled_problems = None;
        self.problem_source = None;
        self.workspace.open(super::Pane::Problems);
        false
    }

    pub(in crate::app) fn jump_http_problem(&mut self, issue: &GraphProblem) -> Result<()> {
        let file = self.load_rust_file(issue.path.clone())?;
        let index = self.rust_files.files[file]
            .functions
            .items
            .iter()
            .position(|f| f.name == issue.function)
            .context("The function has changed")?;
        self.focus_rust_function(file, Some(index))?;
        ensure!(
            self.graph.nodes.contains_key(&issue.node),
            "The node has changed. Check again."
        );
        self.canvas.focus_node(issue.node);
        self.refresh_module_calls();
        self.workspace.open(super::Pane::Graph);
        Ok(())
    }

    pub(super) fn check_http_deletion(&self, index: usize) -> Result<()> {
        if !self.is_http_project() {
            return Ok(());
        }
        let active = self.rust_files.active.context("No active file")?;
        let file = &self.rust_files.files[active];
        let function = &file
            .functions
            .items
            .get(index)
            .context("Missing function")?
            .name;
        let mut name = None;
        let mut routes = Vec::new();
        self.visit_http_graphs(|path, item, qualified, graph, _| {
            if path == file.identity && item == function {
                name = Some(qualified.to_owned());
            }
            for n in graph.nodes.values() {
                if let Kind::HttpAction(HttpAction::AddRoute(method)) = n.kind {
                    routes.push((
                        n.http_handler.trim_start_matches("crate::").to_owned(),
                        format!("{} {}", method.label(), n.value),
                    ));
                }
            }
        })?;
        let used: Vec<_> = routes
            .into_iter()
            .filter(|(handler, _)| Some(handler) == name.as_ref())
            .map(|(_, route)| route)
            .collect();
        ensure!(
            used.is_empty(),
            "Handler {} is used by {}. Reassign or remove these routes before deleting it.",
            function,
            used.join(", ")
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::symbols::{CreateKind, SymbolEdit, SymbolForm};
    use super::*;
    use crate::{
        graph::HttpMethod,
        project::{self, ProjectKind},
    };

    #[test]
    fn author_and_reopen_handler_then_jump_to_route_errors() -> Result<()> {
        let root = tempfile::tempdir()?;
        let manifest = project::create_cargo_project(root.path(), "routing", ProjectKind::HttpApi)?;
        let ctx = eframe::egui::Context::default();
        let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        editor.load_cargo_manifest(&manifest)?;
        assert!(editor.http_preflight(), "{}", editor.status);
        let route_kind = Kind::HttpAction(HttpAction::AddRoute(HttpMethod::Get));
        let route = editor
            .graph
            .nodes
            .iter()
            .find(|(_, n)| n.kind == route_kind)
            .context("Missing GET route")?
            .0
            .to_owned();
        assert!(
            editor
                .rust_files
                .http_handlers()
                .contains(&"health::health".into())
        );
        editor.open_call_definition(route, &ctx)?;
        assert_eq!(editor.rust_files.function_name(), Some("health"));
        let error = editor
            .edit_symbol(SymbolEdit::DeleteFunction(0))
            .err()
            .context("Deleting a registered handler should fail")?;
        assert!(error.to_string().contains("GET /health"));
        editor.open_rust_path(manifest.with_file_name("src").join("main.rs"));
        let mut handler = SymbolForm::new(CreateKind::HttpHandler);
        handler.name = "echo".into();
        editor.edit_symbol(SymbolEdit::Create(&handler))?;
        assert_eq!(editor.rust_files.function_name(), Some("echo"));
        assert!(
            editor
                .graph
                .nodes
                .values()
                .any(|n| n.kind == Kind::HttpAction(HttpAction::ReadJson))
        );
        editor.save_rust(true)?;
        let file = editor.rust_files.active.context("Missing file")?;
        editor.focus_rust_function(file, Some(0))?;
        assert_eq!(editor.graph.nodes[&route].http_handler, "health::health");
        editor
            .graph
            .nodes
            .get_mut(&route)
            .context("Route")?
            .http_handler = "echo".into();
        assert!(editor.http_preflight(), "{}", editor.status);
        editor.save_rust(true)?;
        let mut restored = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        restored.load_cargo_manifest(&manifest)?;
        assert_eq!(restored.graph.nodes[&route].http_handler, "echo");
        let duplicate = restored.graph.add(route_kind, [750.0, 230.0])?;
        restored
            .graph
            .nodes
            .get_mut(&duplicate)
            .context("Duplicate route")?
            .http_handler = "missing".into();
        assert!(!restored.http_preflight());
        let issues = &restored.rust_files.http_problems;
        assert!(
            issues
                .iter()
                .any(|p| p.node == route && p.message.contains("Duplicate route"))
        );
        let target = issues
            .iter()
            .find(|p| p.node == duplicate && p.message.contains("Missing handler"))
            .context("Missing diagnostic")?
            .clone();
        restored.open_call_definition(route, &ctx)?;
        restored.jump_http_problem(&target)?;
        assert_eq!(restored.canvas.selected, Some(duplicate));
        assert_eq!(restored.rust_files.function_name(), Some("main"));
        Ok(())
    }
}
