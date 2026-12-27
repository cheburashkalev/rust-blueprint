use crate::gpui_editor::graphite as theme;
use super::{
    AddSymbol, Draft, Editor, Functions, MemberKind, TextInput, TypeKind, TypeSettings, label,
};
use crate::gpui_editor::{ClosePopup, ConfirmForm, Save, document::Document, input::Change};
use crate::project::custom_types;
use anyhow::{Context as _, Result, ensure};
use gpui::{
    Context, Div, Entity, Focusable, ScrollAnchor, Subscription, Window, div, prelude::*, rgb,
};

use syn::spanned::Spanned;

pub(in crate::gpui_editor) struct InlineName {
    kind: AddSymbol,
    key: String,
    existing: bool,
    input: Entity<TextInput>,
    error: Option<String>,
    anchor: ScrollAnchor,
    _blur: Subscription,
    _typing: Subscription,
}

impl From<MemberKind> for AddSymbol {
    fn from(kind: MemberKind) -> Self {
        match kind {
            MemberKind::Constant => Self::Constant,
            MemberKind::Static => Self::Static,
            MemberKind::Macro => Self::Macro,
        }
    }
}

impl AddSymbol {
    fn default_name(self) -> &'static str {
        match self {
            Self::Function => "new_function",
            Self::Macro => "new_macro",
            Self::Constant => "NEW_CONSTANT",
            Self::Static => "NEW_STATIC",
            Self::Type(TypeKind::Structure) => "NewStruct",
            Self::Type(TypeKind::Enum) => "NewEnum",
            Self::Trait => "NewTrait",
            Self::Type(TypeKind::Alias) => "NewType",
            Self::Local => "new_var",
        }
    }

    pub(super) fn mark(self) -> (&'static str, u32) {
        match self {
            Self::Function => ("ƒ", 0x84c7ec),
            Self::Macro => ("!", 0xd6bb82),
            Self::Constant => ("C", 0xd6bb82),
            Self::Static => ("S", 0xd6bb82),
            Self::Trait | Self::Type(_) => ("T", 0xbda6e4),
            Self::Local => ("●", 0x82c9a0),
        }
    }

    fn section(self) -> &'static str {
        match self {
            Self::Function => "Functions",
            Self::Macro => "Macros",
            Self::Constant | Self::Static => "Constants & statics",
            Self::Trait | Self::Type(_) => "Types",
            Self::Local => "Local variables",
        }
    }
}

pub(super) fn occupied(
    items: &[syn::Item],
    parsed: &Functions,
    owner: Option<&str>,
    name: &str,
) -> bool {
    let same = |other: &str| other.trim_start_matches("r#") == name.trim_start_matches("r#");
    if let Some(owner) = owner {
        return parsed.items.iter().any(|f| {
            f.owner.as_deref() == Some(owner) && same(f.name.rsplit("::").next().unwrap_or(&f.name))
        });
    }
    items.iter().any(|item| match item {
        syn::Item::Use(item) => import_binds(&item.tree, None, &same),
        syn::Item::ExternCrate(item) => same(
            &item
                .rename
                .as_ref()
                .map_or(&item.ident, |(_, alias)| alias)
                .to_string(),
        ),
        _ => custom_types::item_name(item).is_some_and(|ident| same(&ident.to_string())),
    })
}

fn import_binds(
    tree: &syn::UseTree,
    parent: Option<&syn::Ident>,
    matches: &impl Fn(&str) -> bool,
) -> bool {
    match tree {
        syn::UseTree::Path(path) => import_binds(&path.tree, Some(&path.ident), matches),
        syn::UseTree::Name(name) if name.ident == "self" => {
            parent.is_some_and(|p| matches(&p.to_string()))
        }
        syn::UseTree::Name(name) => matches(&name.ident.to_string()),
        syn::UseTree::Rename(rename) => matches(&rename.rename.to_string()),
        syn::UseTree::Group(group) => group
            .items
            .iter()
            .any(|item| import_binds(item, parent, matches)),
        syn::UseTree::Glob(_) => false,
    }
}

pub(super) fn source_items<'a>(
    file: &'a syn::File,
    source: &str,
    scope: &[String],
) -> Result<(&'a [syn::Item], usize, usize)> {
    let offset = usize::from(source.starts_with('\u{feff}')) * 3
        + file.shebang.as_ref().map_or(0, String::len);
    let (items, end) = custom_types::module_items(file, scope, source.len(), offset)?;
    let start = items
        .first()
        .map_or(end, |item| item.span().byte_range().start + offset);
    Ok((items, start, end))
}

fn create(
    source: &str,
    scope: &[String],
    owner: Option<&str>,
    kind: AddSymbol,
) -> Result<(String, String)> {
    let parsed = Functions::parse(source)?;
    let file = syn::parse_file(source)?;
    let (items, start, end) = source_items(&file, source, scope)?;
    let base = if owner.is_some() {
        "new_method"
    } else {
        kind.default_name()
    };
    let mut name = base.to_owned();
    for n in 1.. {
        if !occupied(items, &parsed, owner, &name) {
            break;
        }
        name = format!("{base}_{n}");
    }
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut updated = source.to_owned();
    let key = if let Some(owner) = owner {
        parsed
            .method_targets
            .get(owner)
            .context("Type cannot have associated functions")?
            .insert(
                &mut updated,
                &format!("pub(crate) fn {name}(&self)"),
                newline,
            )?;
        Functions::parse(&updated)?
            .items
            .into_iter()
            .find(|f| {
                f.owner.as_deref() == Some(owner) && f.name.rsplit("::").next() == Some(&name)
            })
            .context("Could not locate the new method")?
            .name
    } else {
        let declaration = match kind {
            AddSymbol::Function => format!("pub(crate) fn {name}() {{}}"),
            AddSymbol::Macro => format!("macro_rules! {name} {{ () => {{ () }}; }}"),
            AddSymbol::Constant => format!("pub(crate) const {name}: bool = false;"),
            AddSymbol::Static => format!("pub(crate) static {name}: bool = false;"),
            AddSymbol::Trait => format!("pub(crate) trait {name} {{}}"),
            AddSymbol::Type(kind) => {
                let mut settings = TypeSettings::new(kind);
                settings.name.clone_from(&name);
                custom_types::new_declaration(&settings)?.replace('\n', newline)
            }
            AddSymbol::Local => anyhow::bail!("Select a function for the local variable"),
        };
        let position = if kind == AddSymbol::Macro { start } else { end };
        updated.insert_str(position, &format!("{newline}{declaration}{newline}"));
        scope
            .iter()
            .map(String::as_str)
            .chain([name.as_str()])
            .collect::<Vec<_>>()
            .join("::")
    };
    Ok((updated, key))
}

impl Editor {
    pub(in crate::gpui_editor) fn quick_symbol(
        &mut self,
        kind: AddSymbol,
        owner: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.commit_symbol_name(cx)?;
        if kind == AddSymbol::Function && self.session.document.is_some() && self.session.graph_needs_save() {
            self.save()?;
        }
        let doc = self.session
            .document
            .as_ref()
            .context("Open a project file first")?;
        let scope = doc
            .functions
            .items
            .get(self.session.function)
            .map_or_else(Vec::new, |f| f.module_path().to_vec());
        let (updated, key) = create(&doc.source, &scope, owner, kind)?;
        self.save_outline_source(updated)?;
        self.form = None;
        self.sidebar.outline_menu = None;
        let doc = self.session.document.as_ref().context("Missing project file")?;
        match kind {
            AddSymbol::Function => {
                let index = doc
                    .functions
                    .items
                    .iter()
                    .position(|f| f.name == key)
                    .context("Missing new function")?;
                self.install_document(Document::open_with(self.services.documents, &doc.path)?, Some(index))?;
                self.selected = None;
            }
            AddSymbol::Trait => self.select_trait(&key, cx)?,
            AddSymbol::Type(_) => {
                self.select_outline_type(&key, cx)?;
            }
            _ => self.begin_member(&key, kind, cx)?,
        }
        self.sidebar.closed_sections.remove(kind.section());
        self.sidebar
            .symbol_filter
            .field("Search symbols", cx)
            .update(cx, |f, cx| f.set_value("", cx));
        self.reveal_pane(crate::gpui_editor::dock::Pane::Blueprint);
        self.reveal_symbol_details(true);
        self.start_symbol_name(kind, key, false, window, cx)
    }

    pub(super) fn start_symbol_name(
        &mut self,
        kind: AddSymbol,
        key: String,
        existing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if existing {
            self.ensure_not_entrypoint_rename(&super::RenameTarget::Item(kind, key.clone()))?;
        }
        let input =
            cx.new(|cx| TextInput::new(key.rsplit("::").next().unwrap_or(&key).to_owned(), cx));
        let handle = input.read(cx).focus_handle(cx);
        let entity = input.entity_id();
        let blur = cx.on_blur(&handle, window, move |e, _, cx| {
            if e.panel
                .symbol_name
                .as_ref()
                .is_some_and(|edit| edit.input.entity_id() == entity)
            {
                if let Err(err) = e.commit_symbol_name(cx) {
                    e.set_status(err.to_string());
                    e.panel.symbol_name = None;
                }
                cx.notify();
            }
        });
        let typing = cx.subscribe(&input, |e, _, _: &Change, cx| {
            if let Some(edit) = &mut e.panel.symbol_name {
                edit.error = None;
            }
            cx.notify();
        });
        let anchor = ScrollAnchor::for_handle(self.sidebar.outline_scroll.clone());
        anchor.scroll_to(window, cx);
        self.panel.symbol_name = Some(InlineName {
            kind,
            key,
            existing,
            input: input.clone(),
            error: None,
            anchor,
            _blur: blur,
            _typing: typing,
        });
        input.update(cx, |f, cx| f.focus_and_select_all(window, cx));
        cx.notify();
        Ok(())
    }

    pub(super) fn select_outline_properties(&mut self) {
        self.selected = None;
        self.canvas_state.selection.clear();
        self.panel.picker = None;
    }

    pub(super) fn commit_symbol_name(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let Some(edit) = &self.panel.symbol_name else {
            return Ok(());
        };
        let name = edit.input.read(cx).value().trim();
        let ident = syn::parse_str::<syn::Ident>(name).context("Enter a valid Rust identifier")?;
        ensure!(ident == name, "Enter just the name");
        let old = edit.key.rsplit("::").next().unwrap_or(&edit.key);
        if old != name && edit.existing {
            let target = super::RenameTarget::Item(edit.kind, edit.key.clone());
            let name = name.to_owned();
            self.rename_outline_target(&target, &name, cx)?;
        } else if old != name {
            let source = self.session
                .document
                .as_ref()
                .context("Open a Rust file")?
                .source
                .clone();
            let start = self.declaration_for_rename(edit.kind, &edit.key, old, name)?;
            ensure!(
                source.get(start..start + old.len()) == Some(old),
                "Symbol changed before rename"
            );
            let key = format!("{}{name}", &edit.key[..edit.key.len() - old.len()]);
            let original = edit.key.clone();
            let mut updated = source;
            updated.replace_range(start..start + old.len(), name);
            self.save_outline_source(updated)?;
            match &mut self.panel.outline {
                Some(Draft::Type {
                    key: selected,
                    settings,
                    ..
                }) if *selected == original => {
                    selected.clone_from(&key);
                    settings.name = key.rsplit("::").next().unwrap_or(&key).to_owned();
                }
                Some(Draft::Trait { key: selected, .. }) if *selected == original => {
                    selected.clone_from(&key)
                }
                Some(Draft::Member(fields)) if fields.key == original => fields.key = key.clone(),
                _ => {}
            }
            if let Some(doc) = &self.session.document
                && doc
                    .functions
                    .items
                    .get(self.session.function)
                    .is_some_and(|f| f.name == key)
            {
                self.session.last_functions.insert(doc.path.clone(), key);
            }
        }
        self.panel.symbol_name = None;
        Ok(())
    }

    pub(super) fn inline_symbol_row(
        &self,
        kind: AddSymbol,
        key: &str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let edit = self
            .panel
            .symbol_name
            .as_ref()
            .filter(|e| e.kind == kind && e.key == key)?;
        let (mark, color) = kind.mark();
        let row = div()
            .id("symbol-name-row")
            .anchor_scroll(Some(edit.anchor.clone()))
            .flex()
            .items_center()
            .gap_1()
            .child(div().text_color(rgb(color)).child(mark))
            .child(div().min_w_0().flex_1().child(edit.input.clone()));
        Some(
            div()
                .key_context("ProjectForm")
                .flex()
                .flex_col()
                .px_1()
                .bg(rgb(theme::ACCENT_BG))
                .child(row)
                .children(edit.error.clone().map(label))
                .on_action(cx.listener(|e, _: &ConfirmForm, w, cx| e.finish_symbol_name(w, cx)))
                .on_action(cx.listener(|e, _: &Save, w, cx| e.finish_symbol_name(w, cx)))
                .on_action(cx.listener(|e, _: &ClosePopup, w, cx| {
                    e.panel.symbol_name = None;
                    e.reveal_symbol_details(false);
                    w.focus(&e.focus, cx);
                    cx.stop_propagation();
                    cx.notify();
                })),
        )
    }

    fn finish_symbol_name(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        match self.commit_symbol_name(cx) {
            Ok(()) => {
                self.reveal_symbol_details(false);
                w.focus(&self.focus, cx);
            }
            Err(error) => {
                if let Some(edit) = &mut self.panel.symbol_name {
                    edit.error = Some(error.to_string());
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    #[test]
    fn creates_a_usable_macro_in_the_selected_module() -> Result<()> {
        let before = "#![allow(dead_code)]\nmod api {\n#![allow(unused)]\nuse crate::original as new_macro;\nfn handle() {}\n}\nfn original() {}";
        let (source, key) = create(before, &["api".into()], None, AddSymbol::Macro)?;
        assert_eq!(key, "api::new_macro_1");
        let parsed = Functions::parse(&source)?;
        let handler = parsed
            .items
            .iter()
            .find(|f| f.name == "api::handle")
            .unwrap();
        let member = parsed.members.iter().find(|m| m.name == key).unwrap();
        assert!(member.macro_invocation(handler, &source).is_ok());
        assert!(source.starts_with("#![allow(dead_code)]\nmod api {\n#![allow(unused)]"));
        Ok(())
    }

    #[test]
    fn creates_unique_methods_under_the_selected_type() -> Result<()> {
        let source = "mod api { pub struct Record<T>(T); } fn main() {}";
        let (source, _) = create(source, &[], Some("api::Record"), AddSymbol::Function)?;
        let (source, key) = create(&source, &[], Some("api::Record"), AddSymbol::Function)?;
        let parsed = Functions::parse(&source)?;
        let method = parsed.items.iter().find(|f| f.name == key).unwrap();
        assert_eq!(method.owner.as_deref(), Some("api::Record"));
        assert!(key.ends_with("::new_method_1"));
        assert_eq!(method.entry_inputs[0].name, "self");
        Ok(())
    }
}

#[test]
fn create_trait_in_module_and_edit_required_method() -> Result<()> {
    use super::trait_editor::edit_required;
    let source = "mod api { struct NewTrait; } fn main() {}";
    let (source, key) = create(source, &["api".into()], None, AddSymbol::Trait)?;
    assert_eq!(key, "api::NewTrait_1");
    let source = edit_required(&source, &key, None)?;
    let source = edit_required(&source, &key, Some(&["fn clear(&mut self);".into()]))?;
    assert!(source.contains("fn clear(&mut self);"));
    assert!(edit_required(&source, &key, Some(&["fn invalid(".into()])).is_err());
    let source = "trait Api<T> { type Output; fn ready(&self) -> bool { true } fn run(&self); }";
    let updated = edit_required(source, "Api", Some(&["fn run(&mut self)".into()]))?;
    assert_eq!(updated, source.replace("run(&self)", "run(&mut self)"));
    Ok(())
}
