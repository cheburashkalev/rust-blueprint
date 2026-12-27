use super::{AddSymbol, Draft, Editor, TextInput, quick, symbol_scope};
use crate::{
    NodeSpans,
    gpui_editor::{input::Commit, inspector::Group, locals::name_taken},
    graph::{LocalBinding, NodeId},
};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Window, prelude::*};
use syn::visit::Visit;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::gpui_editor) enum RenameTarget {
    Item(AddSymbol, String),
    Local(NodeId),
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::gpui_editor) struct SymbolSelection {
    pub path: std::path::PathBuf,
    pub function: usize,
    pub target: RenameTarget,
}

pub(in crate::gpui_editor) struct NameField {
    selection: SymbolSelection,
    name: String,
    input: gpui::Entity<TextInput>,
}

impl Editor {
    pub(super) fn is_protected_entrypoint_target(&self, target: &RenameTarget) -> bool {
        let RenameTarget::Item(AddSymbol::Function, key) = target else {
            return false;
        };
        self.session.document.as_ref().is_some_and(|document| {
            document
                .functions
                .items
                .iter()
                .enumerate()
                .any(|(index, function)| function.name == *key && self.session.is_active_entrypoint(self.services.documents, index))
        })
    }

    pub(super) fn ensure_not_entrypoint_rename(&self, target: &RenameTarget) -> Result<()> {
        ensure!(
            !self.is_protected_entrypoint_target(target),
            "The active binary entry point cannot be renamed"
        );
        Ok(())
    }

    pub(in crate::gpui_editor) fn symbol_selection(&self) -> Option<SymbolSelection> {
        Some(SymbolSelection {
            path: self.session.document.as_ref()?.path.clone(),
            function: self.session.function,
            target: self.selected_rename_target()?,
        })
    }

    pub(in crate::gpui_editor) fn selected_rename_target(&self) -> Option<RenameTarget> {
        let doc = self.session.document.as_ref()?;
        if let Some(node) = self.selected.and_then(|id| self.session.graph.nodes.get(&id)) {
            if let Some(owner) = self.selected_local() {
                return Some(RenameTarget::Local(owner));
            }
            if !node.kind.is_signature_node() {
                return None;
            }
        }
        let (kind, key) = match &self.panel.outline {
            Some(Draft::LocalAlias(_) | Draft::Bounds(_)) => return None,
            Some(Draft::Member(fields)) => (fields.kind.into(), &fields.key),
            Some(Draft::Trait { key, .. }) => (AddSymbol::Trait, key),
            Some(Draft::Type { key, .. } | Draft::TypeName { key, .. }) => {
                let ty = doc.functions.types.iter().find(|t| t.name == *key)?;
                (AddSymbol::Type(ty.kind()), key)
            }
            None => (
                AddSymbol::Function,
                &doc.functions.items.get(self.session.function)?.name,
            ),
        };
        Some(RenameTarget::Item(kind, key.clone()))
    }

    fn rename_name<'a>(&'a self, target: &'a RenameTarget) -> Option<&'a str> {
        match target {
            RenameTarget::Item(_, key) => key.rsplit("::").next(),
            RenameTarget::Local(id) => match self.session.graph.nodes.get(id)?.local_binding.as_ref()? {
                LocalBinding::Named { name, .. } => Some(name),
                _ => None,
            },
        }
    }

    pub(super) fn outline_clicked(
        &mut self,
        clicks: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_symbol_details(true);
        if clicks == 2 {
            self.edit_selected_symbol(window, cx);
        } else if let Some(focus) = &self.sidebar.outline_focus {
            window.focus(focus, cx);
        }
    }

    pub(super) fn edit_selected_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.selected_rename_target() else {
            return;
        };
        if let Err(error) = self.ensure_not_entrypoint_rename(&target) {
            self.report(Err(error));
            return;
        }
        let result = match target {
            RenameTarget::Local(id) => {
                self.select_local(id, true);
                let name = self.rename_name(&target).unwrap_or_default().to_owned();
                self.start_local_name(id, name, true, window, cx)
            }
            RenameTarget::Item(kind, key) => self.start_symbol_name(kind, key, true, window, cx),
        };
        self.report(result);
        cx.notify();
    }

    pub(in crate::gpui_editor) fn prepare_rename_field(&mut self, cx: &mut Context<Self>) {
        let Some(selection) = self.symbol_selection() else {
            self.panel.rename_field = None;
            return;
        };
        if self.is_protected_entrypoint_target(&selection.target) {
            self.panel.rename_field = None;
            return;
        }
        let name = self
            .rename_name(&selection.target)
            .unwrap_or_default()
            .to_owned();
        if self
            .panel
            .rename_field
            .as_ref()
            .is_some_and(|field| field.selection == selection && field.name == name)
        {
            return;
        }
        let input = cx.new(|cx| TextInput::inspector_field(name.clone(), cx));
        self.panel.rename_field = Some(NameField {
            selection: selection.clone(),
            name,
            input: input.clone(),
        });
        cx.subscribe(&input, move |editor, input, _: &Commit, cx| {
            if editor.symbol_selection().as_ref() == Some(&selection) {
                let name = input.read(cx).value().trim().to_owned();
                let result = editor.rename_outline_target(&selection.target, &name, cx);
                editor.property_result(result, cx);
            }
        })
        .detach();
    }

    pub(in crate::gpui_editor) fn rename_property(
        &self,
        group: &mut Group,
        label: &str,
        fallback: impl Into<String>,
    ) {
        if let Some(field) = &self.panel.rename_field {
            group.row(label, field.input.clone());
        } else {
            group.value(label, fallback);
        }
    }

    pub(super) fn declaration_for_rename(
        &self,
        kind: AddSymbol,
        key: &str,
        old: &str,
        name: &str,
    ) -> Result<usize> {
        ensure!(
            !(kind == AddSymbol::Function
                && self.session.document.as_ref().is_some_and(|document| {
                    document
                        .functions
                        .items
                        .iter()
                        .enumerate()
                        .any(|(index, function)| {
                            function.name == key && self.session.is_active_entrypoint(self.services.documents, index)
                        })
                })),
            "The active binary entry point cannot be renamed"
        );
        let doc = self.session.document.as_ref().context("Open a Rust file")?;
        let f = doc.functions.items.get(self.session.function);
        let (offset, scope, owner) = match kind {
            AddSymbol::Function => {
                let f = f
                    .filter(|f| f.name == key)
                    .context("Select the function again")?;
                (f.name_offset, f.module_path().to_vec(), f.owner.as_deref())
            }
            AddSymbol::Trait => {
                let t = doc.functions.traits.iter().find(|t| t.name == key).context("Trait no longer exists")?;
                (t.name_offset, symbol_scope(key), None)
            }
            AddSymbol::Type(_) => {
                let ty = doc
                    .functions
                    .types
                    .iter()
                    .find(|t| t.name == key)
                    .context("Type no longer exists")?;
                (ty.name_offset, ty.scope.clone(), None)
            }
            _ => {
                let m = doc
                    .functions
                    .members
                    .iter()
                    .find(|m| m.name == key && AddSymbol::from(m.kind) == kind)
                    .context("Symbol no longer exists")?;
                (m.name_offset, symbol_scope(key), None)
            }
        };
        let file = syn::parse_file(&doc.source)?;
        let (items, _, _) = quick::source_items(&file, &doc.source, &scope)?;
        ensure!(
            old.trim_start_matches("r#") == name.trim_start_matches("r#")
                || !quick::occupied(items, &doc.functions, owner, name),
            "This name is already in use"
        );
        Ok(offset)
    }

    pub(in crate::gpui_editor) fn rename_outline_target(
        &mut self,
        target: &RenameTarget,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.ensure_not_entrypoint_rename(target)?;
        let ident = syn::parse_str::<syn::Ident>(name).context("Enter a valid Rust identifier")?;
        ensure!(ident.to_string() == name, "Enter just the name");
        let old = self
            .rename_name(target)
            .context("Select a symbol")?
            .to_owned();
        if name == old {
            return Ok(());
        }
        ensure!(!self.file_actions.busy(), "A rename is already in progress");
        if self.session.graph_needs_save() {
            self.save()?;
        }
        let doc = self.session.document.as_ref().context("Open a Rust file")?;
        let offset = match target {
            RenameTarget::Local(id) => {
                ensure!(
                    !name_taken(&self.session.graph, name, Some(*id)),
                    "This name is already used in this function"
                );
                let spans = doc.source_spans(self.session.function, &self.session.graph)?;
                local_offset(&doc.source, &spans, *id, &old)?
            }
            RenameTarget::Item(kind, key) => self.declaration_for_rename(*kind, key, &old, name)?,
        };
        ensure!(
            doc.source.get(offset..offset + old.len()) == Some(&old),
            "Declaration has changed"
        );
        let selection = SymbolSelection {
            path: doc.path.clone(),
            function: self.session.function,
            target: target.clone(),
        };
        self.start_symbol_rename(offset, name, cx)?;
        self.file_actions.restore = Some((selection, name.to_owned()));
        Ok(())
    }

    pub(in crate::gpui_editor) fn restore_renamed_selection(
        &mut self,
        target: RenameTarget,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        match target {
            RenameTarget::Item(AddSymbol::Function, _) => self.select_outline_properties(),
            RenameTarget::Item(kind, key) => {
                let key = key.rsplit_once("::").map_or_else(|| name.to_owned(), |(scope, _)| format!("{scope}::{name}"));
                if kind == AddSymbol::Trait { self.select_trait(&key, cx)?; } else if matches!(kind, AddSymbol::Type(_)) {
                    self.select_outline_type(&key, cx)?;
                } else {
                    self.begin_member(&key, kind, cx)?;
                }
            }
            RenameTarget::Local(_) => {
                if let Some((&id, _)) = self.session.graph.nodes.iter().find(|(_, n)| matches!(&n.local_binding, Some(LocalBinding::Named { name: binding, .. }) if binding == name)) {
                    self.select_local(id, false);
                }
            }
        }
        Ok(())
    }
}

pub(in crate::gpui_editor) fn local_offset(
    source: &str,
    spans: &NodeSpans,
    id: NodeId,
    name: &str,
) -> Result<usize> {
    struct Binding<'a> {
        spans: &'a NodeSpans,
        id: NodeId,
        name: &'a str,
        base: usize,
        offset: Option<usize>,
    }
    impl<'ast> Visit<'ast> for Binding<'_> {
        fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
            let offset = pat.ident.span().byte_range().start + self.base;
            if pat.ident == self.name && self.spans.node_at(offset) == Some(self.id) {
                self.offset = Some(offset);
            }
        }
    }
    let file = syn::parse_file(source)?;
    let base = usize::from(source.starts_with('\u{feff}')) * 3
        + file.shebang.as_ref().map_or(0, String::len);
    let mut binding = Binding {
        spans,
        id,
        name,
        base,
        offset: None,
    };
    binding.visit_file(&file);
    binding
        .offset
        .context("Cannot locate this variable declaration in the saved graph")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use crate::project::reverse::Functions;

    #[test]
    fn locates_the_selected_shadowed_binding_in_utf8_source() -> Result<()> {
        let source =
            "fn demo() { /* café */ let total = 1; use_it(total); let total = 2; use_it(total); }";
        let functions = Functions::parse(source)?;
        let function = &functions.items[0];
        let (graph, mut spans) = function.graph_with_spans(source)?;
        spans.shift(function.body_range().unwrap().start);
        let offsets = graph
            .nodes
            .iter()
            .filter_map(|(id, n)| n.local_binding.as_ref().map(|_| *id))
            .map(|id| local_offset(source, &spans, id, "total"))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(
            offsets,
            source
                .match_indices("total =")
                .map(|(offset, _)| offset)
                .collect::<Vec<_>>()
        );
        Ok(())
    }
}
