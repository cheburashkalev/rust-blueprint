//! Source coordinates for local-variable navigation. Rustc alone confirms moves.
use super::{
    Editor,
    inspector::{Properties, action},
    source::SourceView,
};
use crate::{
    graph::{Graph, Kind, LocalBinding, NodeId},
    project::SourceLocation,
};
use gpui::{Context, prelude::*};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    spanned::Spanned,
    visit::{self, Visit},
};

#[derive(Default)]
pub(super) struct Index {
    locals: BTreeMap<NodeId, Usage>,
    owners: BTreeMap<NodeId, BTreeSet<NodeId>>,
}
struct Usage {
    declaration: usize,
    end: usize,
    shadowed: Option<usize>,
    uses: BTreeMap<usize, NodeId>,
    nodes: BTreeSet<NodeId>,
}

#[derive(Default)]
struct Scope {
    end: usize,
    names: BTreeMap<String, Option<NodeId>>,
}
struct Walker<'a> {
    graph: &'a Graph,
    view: &'a SourceView,
    base: usize,
    scopes: Vec<Scope>,
    index: Index,
}
fn key(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

impl Index {
    fn build(view: &SourceView, graph: &Graph) -> Self {
        let Ok(file) = syn::parse_file(&view.text) else {
            return Self::default();
        };
        let mut walker = Walker {
            view,
            graph,
            base: usize::from(view.text.starts_with('\u{feff}')) * 3
                + file.shebang.as_ref().map_or(0, String::len),
            scopes: vec![],
            index: Self::default(),
        };
        walker.visit_file(&file);
        walker.index
    }
    pub(super) fn owner(&self, node: NodeId) -> Option<NodeId> {
        if self.locals.contains_key(&node) {
            return Some(node);
        }
        let owners = self.owners.get(&node)?;
        (owners.len() == 1)
            .then(|| owners.first().copied())
            .flatten()
    }
}

impl Walker<'_> {
    fn scope(&mut self, end: usize, body: impl FnOnce(&mut Self)) {
        self.scopes.push(Scope {
            end: end + self.base,
            ..Default::default()
        });
        body(self);
        self.scopes.pop();
    }
    fn bind(&mut self, pattern: &syn::Pat, local: bool) {
        struct Names(Vec<syn::Ident>);
        impl<'ast> Visit<'ast> for Names {
            fn visit_pat_ident(&mut self, p: &'ast syn::PatIdent) {
                self.0.push(p.ident.clone());
                visit::visit_pat_ident(self, p);
            }
        }
        let mut names = Names(vec![]);
        names.visit_pat(pattern);
        let Some(scope) = self.scopes.last_mut() else {
            return;
        };
        for ident in names.0 {
            let start = ident.span().byte_range().start + self.base;
            let name = key(&ident.to_string()).to_owned();
            let id=self.view.spans.node_at(start).filter(|id| {
                local && self.graph.nodes.get(id).is_some_and(|n| {
                    matches!(&n.local_binding,Some(LocalBinding::Named{name:found,..}) if key(found)==name)
                })
            });
            if let Some(Some(previous)) = scope.names.insert(name, id)
                && let Some(usage) = self.index.locals.get_mut(&previous)
            {
                usage.shadowed = Some(start);
            }
            if let Some(id) = id {
                self.index.locals.insert(
                    id,
                    Usage {
                        declaration: start,
                        end: scope.end,
                        shadowed: None,
                        uses: BTreeMap::new(),
                        nodes: BTreeSet::new(),
                    },
                );
            }
        }
    }
    fn reference(&mut self, ident: &syn::Ident) {
        let name = ident.to_string();
        let Some(&Some(owner)) = self
            .scopes
            .iter()
            .rev()
            .find_map(|s| s.names.get(key(&name)))
        else {
            return;
        };
        let offset = ident.span().byte_range().start + self.base;
        if let Some(node) = self.view.spans.node_at(offset)
            && let Some(usage) = self.index.locals.get_mut(&owner)
        {
            usage.uses.insert(offset, node);
            usage.nodes.insert(node);
            self.index.owners.entry(node).or_default().insert(owner);
        }
    }
}
impl<'ast> Visit<'ast> for Walker<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        // Nested items cannot capture locals from an enclosing function.
        let saved = std::mem::take(&mut self.scopes);
        visit::visit_item(self, item);
        self.scopes = saved;
    }
    fn visit_block(&mut self, b: &'ast syn::Block) {
        self.scope(b.brace_token.span.close().byte_range().start, |w| {
            visit::visit_block(w, b)
        });
    }
    fn visit_local(&mut self, l: &'ast syn::Local) {
        // In 'let x = transform(x)', the initializer still sees the earlier x.
        visit::visit_local(self, l);
        self.bind(&l.pat, true);
    }
    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        if path.qself.is_none()
            && let Some(ident) = path.path.get_ident()
        {
            self.reference(ident);
        }
    }
    fn visit_expr_closure(&mut self, c: &'ast syn::ExprClosure) {
        self.scope(c.body.span().byte_range().end, |w| {
            for p in &c.inputs {
                w.bind(p, false);
            }
            w.visit_expr(&c.body);
        });
    }
    fn visit_arm(&mut self, a: &'ast syn::Arm) {
        self.scope(a.span().byte_range().end, |w| {
            w.bind(&a.pat, false);
            visit::visit_arm(w, a);
        });
    }
    fn visit_expr_for_loop(&mut self, f: &'ast syn::ExprForLoop) {
        self.visit_expr(&f.expr);
        self.scope(f.body.span().byte_range().end, |w| {
            w.bind(&f.pat, false);
            w.visit_block(&f.body);
        });
    }
    fn visit_expr_let(&mut self, e: &'ast syn::ExprLet) {
        self.visit_expr(&e.expr);
        self.bind(&e.pat, false);
    }
    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        self.scope(e.then_branch.span().byte_range().end, |w| {
            w.visit_expr(&e.cond);
            w.visit_block(&e.then_branch);
        });
        if let Some((_, expr)) = &e.else_branch {
            self.visit_expr(expr);
        }
    }
    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        self.scope(e.body.span().byte_range().end, |w| {
            w.visit_expr(&e.cond);
            w.visit_block(&e.body);
        });
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        // Restrict this to macros with an expression list. Arbitrary token trees
        // may introduce declarations and follow an entirely different grammar.
        if m.path.segments.last().is_some_and(|s| {
            matches!(
                s.ident.to_string().as_str(),
                "print"
                    | "println"
                    | "eprint"
                    | "eprintln"
                    | "format"
                    | "dbg"
                    | "assert"
                    | "assert_eq"
                    | "assert_ne"
                    | "vec"
            )
        }) && let Ok(args) = m.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        ) {
            for arg in &args {
                self.visit_expr(arg);
            }
        }
    }
}

impl SourceView {
    fn line(&self, offset: usize) -> usize {
        self.lines.partition_point(|&start| start <= offset)
    }
}
impl Editor {
    pub(super) fn prepare_local_usage(&mut self) {
        if self.selected.is_some_and(|id| {
            self.session.graph.nodes.get(&id).is_some_and(|n| {
                n.local_binding.is_some()
                    || matches!(
                        n.kind,
                        Kind::RustSyntax | Kind::VariableSet | Kind::RustAssign(..)
                    )
            })
        }) && self.session.graph.nodes.values().any(|n| n.local_binding.is_some())
        {
            self.prepare_source_view();
            self.local_index();
        }
    }
    pub(super) fn local_index(&self) -> Option<&Index> {
        let view = self.source_view.as_ref()?;
        Some(view.usage.get_or_init(|| Index::build(view, &self.session.graph)))
    }
    pub(super) fn selected_local(&self) -> Option<NodeId> {
        let selected = self.selected?;
        let node = self.session.graph.nodes.get(&selected)?;
        if matches!(node.local_binding, Some(LocalBinding::Named { .. })) {
            return Some(selected);
        }
        if !matches!(node.kind, Kind::VariableSet | Kind::RustAssign(..))
            && !(node.kind == Kind::RustSyntax
                && node
                    .syntax
                    .as_ref()
                    .is_some_and(|s| s.title.starts_with("Get · ") && s.inputs.is_empty()))
        {
            return None;
        }
        self.local_index()?.owner(selected)
    }
    pub(super) fn related_nodes(&self) -> Option<&BTreeSet<NodeId>> {
        let owner = self.selected_local()?;
        Some(&self.local_index()?.locals.get(&owner)?.nodes)
    }
    pub(super) fn usage_rows(&self, sheet: &mut Properties, owner: NodeId, cx: &mut Context<Self>) {
        let group = sheet.group("Local usage");
        let Some((view, usage)) = self
            .source_view
            .as_ref()
            .zip(self.local_index().and_then(|i| i.locals.get(&owner)))
        else {
            group.value("Scope", "No source mapping");
            return;
        };
        let site = |label: &'static str, offset: usize, node: NodeId, cx: &mut Context<Self>| {
            action(
                (label, offset),
                format!("L{} · #{}", view.line(offset), node.0),
            )
            .on_click(cx.listener(move |e, _, w, cx| {
                if !e.session.graph.nodes.contains_key(&node) {
                    return;
                }
                e.select_local(node, false);
                e.frame_selection();
                w.focus(&e.focus, cx);
                cx.notify();
            }))
        };
        group.row(
            "Declaration",
            site("Declaration", usage.declaration, owner, cx),
        );
        group.value(
            "Lexical scope",
            format!(
                "L{}–L{}",
                view.line(usage.declaration),
                view.line(usage.end)
            ),
        );
        if let Some(offset) = usage.shadowed {
            group.value("Name hidden", format!("L{}", view.line(offset)));
        }
        if let Some((&offset, &node)) = usage.uses.last_key_value() {
            group.row("Last mapped use", site("Last use", offset, node, cx));
        } else {
            group.value("Mapped uses", "None");
        }
        let Some(doc) = &self.session.document else { return };
        if view.text != doc.source || self.session.problems.is_empty() {
            return;
        }
        let locate = |loc: &SourceLocation| -> Option<(usize, NodeId)> {
            if !loc.matches_file(&doc.path, &doc.identity) {
                return None;
            }
            let at = loc.offset(&view.text, &view.lines)?;
            let &node = usage.uses.get(&at)?;
            Some((at, node))
        };
        let mut sites = BTreeSet::new();
        for problem in self.session
            .problems
            .iter()
            .filter(|p| p.code.as_deref() == Some("E0382"))
        {
            if let Some((at, node)) = problem.location.as_ref().and_then(locate) {
                for (offset, moved) in problem.moved_at.iter().filter_map(locate) {
                    if sites.insert((true, offset)) {
                        group.row("Moved here", site("Move", offset, moved, cx));
                    }
                }
                if sites.insert((false, at)) {
                    group.row("After move", site("After move", at, node, cx));
                }
            }
        }
    }
}
#[cfg(test)]
pub(super) use tests::moved_problem;
#[cfg(test)]
#[path = "local_usage_tests.rs"]
mod tests;
