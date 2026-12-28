//! Source coordinates for local-variable navigation. Rustc alone confirms moves.
use super::{
    Editor,
    inspector::{Properties, action},
    source::SourceView,
};
use crate::graph::{Kind, LocalBinding, NodeId};
use gpui::{Context, prelude::*};
use std::collections::BTreeSet;
pub(super) use blueprint_application::analysis::local_usage::Index;

impl SourceView {
    fn line(&self, offset: usize) -> usize {
        self.lines.partition_point(|&start| start <= offset)
    }
}
impl Editor {
    pub(super) fn prepare_local_usage(&mut self) {
        if self.selected.is_some_and(|id| {
            self.session.graph().nodes.get(&id).is_some_and(|n| {
                n.local_binding.is_some()
                    || matches!(
                        n.kind,
                        Kind::RustSyntax | Kind::VariableSet | Kind::RustAssign(..)
                    )
            })
        }) && self.session.graph().nodes.values().any(|n| n.local_binding.is_some())
        {
            self.prepare_source_view();
            self.local_index();
        }
    }
    pub(super) fn local_index(&self) -> Option<&Index> {
        let view = self.source_view.as_ref()?;
        Some(view.usage.get_or_init(|| Index::build(&view.text, &view.spans, self.session.graph())))
    }
    pub(super) fn selected_local(&self) -> Option<NodeId> {
        let selected = self.selected?;
        let node = self.session.graph().nodes.get(&selected)?;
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
                if !e.session.graph().nodes.contains_key(&node) {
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
        if let Some(selected) = self.selected.filter(|id| *id != owner)
            && let Some(node) = self.session.graph().nodes.get(&selected)
        {
            group.value("Selected node", format!("{}  #{}",node.display_name(),selected.0));
        }
        if !usage.uses.is_empty() {
            group.row("References", action(("local-references",owner.0 as usize), format!("{} mapped",usage.uses.len()))
                .on_click(cx.listener(move |e,_,_,cx| {
                    let result=e.find_context_references(&super::outline::ContextTarget::Local(owner),cx);
                    e.report(result);
                    cx.notify();
                })));
        }
        if let Some(offset) = usage.shadowed {
            group.value("Name hidden", format!("L{}", view.line(offset)));
        }
        if let Some((&offset, &node)) = usage.uses.last_key_value() {
            group.row("Last mapped use", site("Last use", offset, node, cx));
        } else {
            group.value("Mapped uses", "None");
        }
        let Some(doc) = &self.session.document else { return };
        for (moved, offset, node) in usage.moved_sites(
            doc, &view.text, &view.lines, &self.session.problems,
        ) {
            let (row, label) = if moved { ("Moved here", "Move") } else { ("After move", "After move") };
            group.row(row, site(label, offset, node, cx));
        }
    }
}
#[cfg(test)]
pub(super) use tests::moved_problem;
#[cfg(test)]
#[path = "local_usage_tests.rs"]
mod tests;
