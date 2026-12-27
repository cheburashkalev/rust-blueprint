//! Lexical source mapping for declarations and references represented by graph nodes.
use crate::{
    NodeSpans,
    document::Document,
    graph::{Graph, LocalBinding, NodeId},
    project::{Problem, SourceLocation},
};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    spanned::Spanned,
    visit::{self, Visit},
};

#[derive(Default)]
pub struct Index {
    pub locals: BTreeMap<NodeId, Usage>,
    owners: BTreeMap<NodeId, BTreeSet<NodeId>>,
}
pub struct Usage {
    pub declaration: usize,
    pub end: usize,
    pub shadowed: Option<usize>,
    pub uses: BTreeMap<usize, NodeId>,
    pub nodes: BTreeSet<NodeId>,
}

#[derive(Default)]
struct Scope {
    end: usize,
    names: BTreeMap<String, Option<NodeId>>,
}
struct Walker<'a> {
    graph: &'a Graph,
    spans: &'a NodeSpans,
    base: usize,
    scopes: Vec<Scope>,
    index: Index,
}
fn key(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

impl Index {
    pub fn build(text: &str, spans: &NodeSpans, graph: &Graph) -> Self {
        let Ok(file) = syn::parse_file(text) else {
            return Self::default();
        };
        let mut walker = Walker {
            spans,
            graph,
            base: usize::from(text.starts_with('\u{feff}')) * 3
                + file.shebang.as_ref().map_or(0, String::len),
            scopes: vec![],
            index: Self::default(),
        };
        walker.visit_file(&file);
        walker.index
    }
    pub fn owner(&self, node: NodeId) -> Option<NodeId> {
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
            let id=self.spans.node_at(start).filter(|id| {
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
        if let Some(node) = self.spans.node_at(offset)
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

impl Usage {
    /// Only the checked rustc text may confirm a move and subsequent use.
    /// Lexical references alone do not imply ownership diagnostics.
    pub fn moved_sites(
        &self,
        doc: &Document,
        text: &str,
        lines: &[usize],
        problems: &[Problem],
    ) -> Vec<(bool, usize, NodeId)> {
        if text != doc.source {
            return Vec::new();
        }
        let locate = |loc: &SourceLocation| -> Option<(usize, NodeId)> {
            if !loc.matches_file(&doc.path, &doc.identity) {
                return None;
            }
            let at = loc.offset(text, lines)?;
            let &node = self.uses.get(&at)?;
            Some((at, node))
        };
        let mut sites = BTreeSet::new();
        let mut result = Vec::new();
        for problem in problems
            .iter()
            .filter(|p| p.code.as_deref() == Some("E0382"))
        {
            if let Some((at, node)) = problem.location.as_ref().and_then(locate) {
                for (offset, moved) in problem.moved_at.iter().filter_map(locate) {
                    if sites.insert((true, offset)) {
                        result.push((true, offset, moved));
                    }
                }
                if sites.insert((false, at)) {
                    result.push((false, at, node));
                }
            }
        }
        result
    }
}

#[cfg(test)]
#[test]
fn lexical_references_respect_shadow_boundaries_without_gpui_or_disk() -> anyhow::Result<()> {
    use crate::graph::Kind;
    let source =
        "fn demo() { let total = 1; consume(total); let total = total + 2; consume(total); }";
    let ranges: Vec<_> = source
        .match_indices("total")
        .map(|(at, text)| at..at + text.len())
        .collect();
    let mut graph = Graph::empty();
    let mut spans = NodeSpans::default();
    let mut nodes = Vec::new();
    for (index, range) in ranges.into_iter().enumerate() {
        let binding = index == 0 || index == 2;
        let id = graph.add(
            if binding {
                Kind::RustLet
            } else {
                Kind::RustSyntax
            },
            [0., 0.],
        )?;
        if binding {
            let node = graph
                .nodes
                .get_mut(&id)
                .ok_or_else(|| anyhow::anyhow!("missing node"))?;
            node.local_binding = Some(LocalBinding::Named {
                name: "total".into(),
                rust_type: "i32".into(),
                mutable: false,
                by_ref: false,
            });
        }
        spans.insert(range, id);
        nodes.push(id);
    }
    assert_eq!(nodes.len(), 5);
    let index = Index::build(source, &spans, &graph);
    assert_eq!(index.owner(nodes[1]), Some(nodes[0]));
    assert_eq!(
        index.owner(nodes[3]),
        Some(nodes[0]),
        "initializer still sees original binding"
    );
    assert_eq!(index.owner(nodes[4]), Some(nodes[2]));
    Ok(())
}
