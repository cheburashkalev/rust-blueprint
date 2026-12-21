//! Only semantic references can authorize a call rewrite. Syntax identifies
//! argument boundaries and distinguishes calls from imports and value uses.
use crate::analyzer::Snapshot;
use crate::gpui_editor::analyzer::{Query, Reply, resolve};
use crate::gpui_editor::history;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::Range,
    path::{Path, PathBuf},
};
use syn::{
    Expr,
    parse::Parser,
    spanned::Spanned,
    visit::{self, Visit},
};

pub(in crate::gpui_editor) struct Change {
    pub old_count: usize,
    pub order: Vec<Option<usize>>,
    pub receiver: bool,
    pub incompatible: Option<String>,
}

pub(in crate::gpui_editor) struct Caller {
    pub path: PathBuf,
    pub before: String,
    pub after: String,
    pub edits: Vec<(Range<usize>, String)>,
}

impl Caller {
    pub(in crate::gpui_editor) fn to_file_edit(&self) -> history::FileEdit {
        history::FileEdit {
            path: self.path.clone(),
            before: Some(self.before.clone()),
            after: self.after.clone(),
        }
    }
}
#[derive(Default)]
pub(in crate::gpui_editor) struct Review {
    pub callers: Vec<Caller>,
    pub conflicts: Vec<String>,
    pub sites: Vec<String>,
}
struct Calls<'a> {
    text: &'a str,
    change: &'a Change,
    pending: BTreeSet<usize>,
    edits: Vec<(Range<usize>, String)>,
    review: &'a mut Review,
    path: &'a Path,
}

impl Calls<'_> {
    fn visit_macro_tokens(&mut self, mac: &syn::Macro) {
        let parser = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated;
        if let Ok(expressions) = parser.parse2(mac.tokens.clone()) {
            for expression in &expressions {
                self.visit_expr(expression);
            }
        }
    }

    fn location(&self, offset: usize) -> String {
        let prefix = &self.text[..offset];
        format!(
            "{}:{}:{}",
            self.path.display(),
            prefix.lines().count() + usize::from(prefix.is_empty() || prefix.ends_with('\n')),
            prefix
                .rsplit('\n')
                .next()
                .unwrap_or_default()
                .chars()
                .count()
                + 1
        )
    }
    fn check(
        &mut self,
        ident: &syn::Ident,
        method: bool,
        args: &syn::punctuated::Punctuated<Expr, syn::Token![,]>,
    ) {
        let offset = ident.span().byte_range().start;
        if !self.pending.remove(&offset) {
            return;
        }
        let location = self.location(offset);
        self.review.sites.push(location.clone());
        match self.change.arguments(self.text, method, args) {
            Ok(edits) => self.edits.extend(edits),
            Err(e) => self.review.conflicts.push(format!("{location} · {e}")),
        }
    }
}
impl<'ast> Visit<'ast> for Calls<'_> {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(path) = &*call.func
            && let Some(last) = path.path.segments.last()
        {
            self.check(&last.ident, false, &call.args);
        }
        visit::visit_expr_call(self, call);
    }
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.check(&call.method, true, &call.args);
        visit::visit_expr_method_call(self, call);
    }
    fn visit_expr_macro(&mut self, call: &'ast syn::ExprMacro) {
        self.visit_macro_tokens(&call.mac);
    }
    fn visit_stmt_macro(&mut self, call: &'ast syn::StmtMacro) {
        self.visit_macro_tokens(&call.mac);
    }
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let range = item.span().byte_range();
        self.pending.retain(|offset| !range.contains(offset));
    }
}

impl Change {
    fn arguments(
        &self,
        text: &str,
        method: bool,
        args: &syn::punctuated::Punctuated<Expr, syn::Token![,]>,
    ) -> Result<Vec<(Range<usize>, String)>> {
        if let Some(reason) = &self.incompatible {
            bail!("{reason}")
        }
        let skip = usize::from(method);
        ensure!(!method || self.receiver, "Unexpected method receiver");
        ensure!(
            args.len() + skip == self.old_count,
            "Argument count differs from the original declaration"
        );
        ensure!(
            self.order.iter().all(Option::is_some),
            "New input needs a value at this call"
        );
        ensure!(
            self.order.len() == self.old_count,
            "Removing an argument could discard an evaluation"
        );
        ensure!(
            !self.receiver || self.order.first() == Some(&Some(0)),
            "Receiver changed"
        );
        let mut edits = Vec::new();
        let mut covered = BTreeSet::new();
        for (dst, src) in self.order.iter().skip(skip).enumerate() {
            let src = src
                .and_then(|s| s.checked_sub(skip))
                .context("Missing parameter key")?;
            ensure!(
                src < args.len() && covered.insert(src),
                "Invalid parameter mapping"
            );
            if dst == src {
                continue;
            }
            let expr = &args[src];
            // Never move calls, indexing, borrows or overloaded operators
            // across neighbouring expressions without preserving evaluation order.
            ensure!(
                matches!(expr, Expr::Lit(_) | Expr::Path(_)),
                "Reordering this expression may change evaluation order"
            );
            let range = args[dst].span().byte_range();
            let value = text
                .get(expr.span().byte_range())
                .context("Stale argument range")?;
            edits.push((range, value.to_owned()));
        }
        Ok(edits)
    }

    fn inspect(
        &self,
        path: PathBuf,
        before: String,
        pending: BTreeSet<usize>,
        review: &mut Review,
    ) -> Result<()> {
        let tree = syn::parse_file(&before)?;
        let mut calls = Calls {
            text: &before,
            change: self,
            pending,
            edits: vec![],
            review,
            path: &path,
        };
        calls.visit_file(&tree);
        for offset in &calls.pending {
            let location = calls.location(*offset);
            calls.review.conflicts.push(format!(
                "{location} · Indirect reference or macro requires manual review"
            ));
        }
        calls.edits.sort_by_key(|e| e.0.start);
        let mut after = before.clone();
        let mut bound = before.len();
        for (range, value) in calls.edits.iter().cloned().rev() {
            ensure!(range.end <= bound, "Overlapping argument edits");
            bound = range.start;
            after.replace_range(range, &value);
        }
        let edits = std::mem::take(&mut calls.edits);
        drop(calls);
        if before != after {
            syn::parse_file(&after)?;
            review.callers.push(Caller {
                path,
                before,
                after,
                edits,
            });
        }
        Ok(())
    }

    pub(in crate::gpui_editor) fn review(
        &self,
        session: &Snapshot,
        path: &Path,
        source: &str,
        offset: usize,
    ) -> Result<Review> {
        let docs = session.snapshot_docs();
        let Reply::References(locations) =
            resolve(session, path, source, offset, Query::References)?
        else {
            bail!("Expected references")
        };
        let mut targets = BTreeMap::<PathBuf, BTreeSet<usize>>::new();
        for location in locations {
            ensure!(
                location.path.starts_with(&session.root),
                "Caller outside workspace: {}",
                location.path.display()
            );
            targets
                .entry(location.path)
                .or_default()
                .insert(location.offset);
        }
        let mut review = Review::default();
        for (target, offsets) in targets {
            let text = if target == path {
                source.to_owned()
            } else {
                fs::read_to_string(&target)?
            };
            if let Some(expected) = docs.get(&target) {
                ensure!(
                    expected == &text,
                    "{} changed during analysis",
                    target.display()
                );
            }
            ensure!(
                offsets.iter().all(|o| text.is_char_boundary(*o)),
                "Stale reference"
            );
            self.inspect(target, text, offsets, &mut review)?;
        }
        Ok(review)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite_call(source: &str, change: &Change, method: bool) -> Result<String> {
        let edits = if method {
            let call = syn::parse_str::<syn::ExprMethodCall>(source)?;
            change.arguments(source, true, &call.args)?
        } else {
            let call = syn::parse_str::<syn::ExprCall>(source)?;
            change.arguments(source, false, &call.args)?
        };
        let mut rewritten = source.to_owned();
        for (range, value) in edits.into_iter().rev() {
            rewritten.replace_range(range, &value);
        }
        Ok(rewritten)
    }

    #[test]
    fn bp115_reorders_literal_and_path_arguments_but_refuses_effectful_expressions() -> Result<()> {
        let change = Change {
            old_count: 2,
            order: vec![Some(1), Some(0)],
            receiver: false,
            incompatible: None,
        };
        assert_eq!(
            rewrite_call("combine(left, 7)", &change, false)?,
            "combine(7, left)"
        );
        let error = rewrite_call("combine(make_left(), right)", &change, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("evaluation order"), "{error}");
        Ok(())
    }

    #[test]
    fn bp115_method_reorder_keeps_the_receiver_in_place() -> Result<()> {
        let change = Change {
            old_count: 3,
            order: vec![Some(0), Some(2), Some(1)],
            receiver: true,
            incompatible: None,
        };
        assert_eq!(
            rewrite_call("object.update(left, right)", &change, true)?,
            "object.update(right, left)"
        );
        Ok(())
    }
}
