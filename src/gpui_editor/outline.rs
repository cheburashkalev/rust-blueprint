use super::{
    Editor,
    canvas::{Symbol, symbol_row},
    details::{button, label},
    input::TextInput,
    sidebar::item,
};
use crate::{
    graph::LocalBinding,
    project::{
        custom_types::{EnumVariant, FieldVisibility, TypeBody, TypeField, TypeKind, TypeSettings},
        reverse::{Functions, MemberKind},
    },
};
use anyhow::{Context as _, Result};
use gpui::{
    Bounds, Context, Entity, IntoElement, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use super::inspector::{Properties, action, property};
mod context;
mod member;
mod lifetime_fixes;
mod parameters;
mod quick;
mod rename;
#[cfg(test)] pub(super) use rename::local_offset;
pub(super) use context::ContextTarget;
use member::MemberFields;
pub(super) use quick::InlineName;
pub(super) use rename::{NameField, RenameTarget, SymbolSelection};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AddSymbol {
    Function,
    Local,
    Type(TypeKind),
    Macro,
    Constant,
    Static,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OutlineMenu {
    Add,
    Types,
    Values,
    View,
}
const SECTIONS: [&str; 5] = [
    "Functions",
    "Macros",
    "Types",
    "Constants & statics",
    "Local variables",
];

pub(super) enum Draft {
    TypeName {
        key: String,
        kind: TypeKind,
        parameters: Vec<Entity<TextInput>>,
    },
    Type {
        key: String,
        settings: TypeSettings,
        parameters: Vec<Entity<TextInput>>,
        rows: Vec<(Entity<TextInput>, Entity<TextInput>)>,
    },
    Member(MemberFields),
}

fn menu_item(id: (&'static str, usize), label: &'static str) -> gpui::Stateful<gpui::Div> {
    button(id, label)
        .bg(rgb(0x242527))
        .min_h(px(24.))
        .py_0()
        .flex()
        .items_center()
}

fn symbol_scope(key: &str) -> Vec<String> {
    key.rsplit_once("::")
        .map(|(module, _)| module.split("::").map(str::to_owned).collect())
        .unwrap_or_default()
}

impl Editor {
    pub(super) fn outline(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self
            .sidebar
            .outline_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let mut body = div()
            .key_context("OutlineSymbols")
            .track_focus(&focus)
            .on_action(
                cx.listener(|e, _: &super::RenameOutline, w, cx| e.edit_selected_symbol(w, cx)),
            )
            .flex()
            .flex_col()
            .min_w_0();
        let Some(document) = &self.document else {
            return body
                .p_2()
                .child(label("Open a Rust file to browse its symbols."));
        };
        let path = document.path.clone();
        let caller = document.functions.items.get(self.function);
        let field = self.sidebar.symbol_filter.field("Search symbols", cx);
        let query = field.read(cx).value().trim().to_lowercase();
        let matches = |name: &str| query.is_empty() || name.to_lowercase().contains(&query);
        let has_body = caller.is_some_and(|f| f.has_body());
        let toolbar = div()
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .py_1()
            .bg(rgb(0x212224))
            .child(
                self.outline_trigger(
                    OutlineMenu::Add,
                    has_body,
                    div()
                        .id("outline-add")
                        .flex()
                        .gap_1()
                        .items_center()
                        .px_2()
                        .h(px(23.))
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(0x4b4d50))
                        .bg(rgb(0x333537))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0x414448)))
                        .child(div().text_color(rgb(0x9acf77)).child("+"))
                        .child("Add"),
                    cx,
                ),
            )
            .child(div().flex_1().min_w_0().child(field))
            .child(
                self.outline_trigger(
                    OutlineMenu::View,
                    has_body,
                    div()
                        .id("outline-options")
                        .w(px(20.))
                        .h(px(23.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .rounded_sm()
                        .hover(|s| s.bg(rgb(0x414448)))
                        .child("⋯"),
                    cx,
                ),
            );
        body = body.bg(rgb(0x191a1c)).child(toolbar);
        let mut function_rows = Vec::new();
        let mut local_rows = Vec::new();
        let selected_local=self.selected_local();
        let mut type_rows = Vec::new();
        let mut values = Vec::new();
        let mut macros = Vec::new();
        let mut functions: Vec<_> = document.functions.items.iter().enumerate().collect();
        functions.sort_by_key(|(_, function)| (function.owner.clone(), function.name.clone()));
        let mut owner = None;
        let mut n_functions = 0;
        for (index, function) in functions {
            if !matches(&function.name) {
                continue;
            }
            n_functions += 1;
            if owner != function.owner {
                owner = function.owner.clone();
                if let Some(name) = &owner {
                    function_rows.push(
                        div()
                            .pl_3()
                            .py_1()
                            .text_size(px(11.))
                            .text_color(rgb(0xc5b3df))
                            .child(format!("impl {name}"))
                            .into_any_element(),
                    );
                }
            }
            let path = path.clone();
            let display = if owner.is_some() {
                function.name.rsplit("::").next().unwrap_or(&function.name)
            } else {
                &function.name
            };
            if index == self.function
                && let Some(row) = self.inline_symbol_row(AddSymbol::Function, &function.name, cx)
            {
                function_rows.push(row.into_any_element());
                continue;
            }
            let row = item(
                ("outline-function", index),
                "ƒ",
                display.to_owned(),
                usize::from(owner.is_some()),
                index == self.function
                    && self.panel.outline.is_none()
                    && self.selected.is_none_or(|id| {
                        self.graph
                            .nodes
                            .get(&id)
                            .is_some_and(|n| n.kind.is_signature_node())
                    }),
                0x84c7ec,
            )
            .on_click(cx.listener(
                move |editor, event: &gpui::ClickEvent, window, cx| {
                    let result = if editor.function == index
                        && editor.document.as_ref().is_some_and(|d| d.path == path)
                    {
                        editor.select_outline_properties();
                        editor.panel.outline = None;
                        Ok(())
                    } else {
                        editor.open_source(&path, Some(index))
                    };
                    if result.is_ok() && editor.function == index {
                        editor.selected = None;
                        editor.outline_clicked(event.click_count(), window, cx);
                    }
                    editor.report(result);
                    cx.notify();
                },
            ));
            let row = match caller.and_then(|caller| function.call_from(caller)) {
                Some(call) => symbol_row(row, Symbol::Call(call)),
                None => row,
            };
            function_rows.push(
                self.context_row(row, super::outline::ContextTarget::Function(index), cx)
                    .into_any_element(),
            );
        }
        for (&id, node) in &self.graph.nodes {
            let Some(LocalBinding::Named {
                name,
                rust_type,
                mutable,
                ..
            }) = &node.local_binding
            else {
                continue;
            };
            let edit = self.panel.local_name.as_ref().filter(|edit| edit.id == id);
            if edit.is_none() && !matches(name) && !matches(rust_type) {
                continue;
            }
            let row = if let Some(edit) = edit {
                self.local_name_row(edit, cx).into_any_element()
            } else {
                let caption = format!("{}{name}", if *mutable { "mut " } else { "" });
                let row = item(
                    ("outline-local", id.0),
                    "●",
                    caption,
                    0,
                    selected_local == Some(id),
                    0x82c9a0,
                )
                .on_click(cx.listener(
                    move |editor, event: &gpui::ClickEvent, w, cx| {
                        editor.select_local(id, true);
                        editor.outline_clicked(event.click_count(), w, cx);
                        cx.notify();
                    },
                ));
                let row = match node.local_binding.as_ref().and_then(Symbol::local) {
                    Some(symbol) => symbol_row(row, symbol),
                    None => row,
                };
                self.context_row(row, super::outline::ContextTarget::Local(id), cx)
                    .into_any_element()
            };
            let picker = self.rust_type_picker(
                ("outline-local-type", id.0),
                rust_type,
                Some("Infer from value"),
                caller.map_or(&[][..], |f| f.module_path()),
                super::picker::TypeScope::Function,
                cx,
                move |editor, value, _, cx| {
                    let result = editor.outline_local_type(id, value, cx);
                    editor.report(result);
                },
            );
            local_rows.push(
                div()
                    .flex()
                    .items_center()
                    .bg(rgb(if selected_local == Some(id) {
                        0x294b62
                    } else {
                        0x1b2026
                    }))
                    .child(div().flex_1().min_w_0().child(row))
                    .child(div().w(px(94.)).pr_1().child(picker))
                    .into_any_element(),
            );
        }
        for (index, definition) in document.functions.types.iter().enumerate() {
            let key = definition.name.clone();
            if !matches(&key) && !matches(definition.kind().label()) {
                continue;
            }
            if let Some(row) = self.inline_symbol_row(AddSymbol::Type(definition.kind()), &key, cx)
            {
                type_rows.push(row.into_any_element());
                continue;
            }
            let context_key = key.clone();
            let row = item(
                ("outline-type", index),
                "T",
                format!("{} · {}", definition.display_name(), definition.kind().label()),
                0,
                matches!(&self.panel.outline, Some(Draft::Type { key: selected, .. } | Draft::TypeName { key: selected, .. }) if *selected == key),
                0xbda6e4,
            )
            .on_click(cx.listener(move |editor, event: &gpui::ClickEvent, w, cx| {
                let result = editor.select_outline_type(&key, cx);
                if result.is_ok() {
                    editor.outline_clicked(event.click_count(), w, cx);
                }
                editor.report(result);
                cx.notify();
            }));
            let constructor = (definition.kind() == TypeKind::Structure
                && caller.is_some_and(|f| f.module_path() == definition.scope))
            .then(|| definition.constructors().into_iter().next())
            .flatten();
            let row = match constructor {
                Some(syntax) => symbol_row(row, Symbol::Constructor(syntax)),
                None => row,
            };
            let row = self.context_row(
                row,
                super::outline::ContextTarget::Type {
                    key: context_key,
                    kind: definition.kind(),
                },
                cx,
            );
            let mut type_line = div()
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().child(row));
            if document
                .functions
                .method_targets
                .contains_key(&definition.name)
            {
                let owner = definition.name.clone();
                type_line =
                    type_line.child(button(("outline-add-method", index), "+ Method").on_click(
                        cx.listener(move |editor, _, w, cx| {
                            let result =
                                editor.quick_symbol(AddSymbol::Function, Some(&owner), w, cx);
                            editor.report(result);
                            cx.notify();
                        }),
                    ));
            }
            type_rows.push(type_line.into_any_element());
        }
        for (index, member) in document.functions.members.iter().enumerate() {
            if !matches(&member.name) {
                continue;
            }
            let action = AddSymbol::from(member.kind);
            let (mark, color) = action.mark();
            if let Some(row) = self.inline_symbol_row(action, &member.name, cx) {
                if member.kind == MemberKind::Macro {
                    macros.push(row.into_any_element());
                } else {
                    values.push(row.into_any_element());
                }
                continue;
            }
            let key = member.name.clone();
            let row = item(
                ("outline-member", index),
                mark,
                member.name.clone(),
                0,
                matches!(&self.panel.outline, Some(Draft::Member(fields)) if fields.key == key),
                color,
            )
            .on_click(cx.listener(move |editor, event: &gpui::ClickEvent, w, cx| {
                let result = editor.begin_member(&key, action, cx);
                if result.is_ok() {
                    editor.outline_clicked(event.click_count(), w, cx);
                }
                editor.report(result);
                cx.notify();
            }));
            let symbol = caller.and_then(|caller| Symbol::member(member, caller, &document.source));
            let row = match symbol {
                Some(symbol) => symbol_row(row, symbol),
                None => row,
            };
            let row = self.context_row(
                row,
                super::outline::ContextTarget::Member {
                    key: member.name.clone(),
                    kind: action,
                },
                cx,
            );
            if member.kind == MemberKind::Macro {
                macros.push(row.into_any_element())
            } else {
                values.push(row.into_any_element())
            }
        }
        let mut field_rows = Vec::new();
        if has_body {
            for (index, symbol) in self.draggable_fields().into_iter().enumerate() {
                let Symbol::Field {
                    name,
                    write,
                    receiver_type,
                    ..
                } = &symbol
                else {
                    continue;
                };
                if !matches(name) && !matches(receiver_type) {
                    continue;
                }
                let row = item(
                    ("outline-field", index),
                    "◆",
                    name.clone(),
                    0,
                    false,
                    if write.is_some() { 0x78ceaa } else { 0x9fb9da },
                );
                field_rows.push(symbol_row(row, symbol).into_any_element());
            }
        }
        let mut found = false;
        for (title, count, rows, add) in [
            (
                "Functions",
                n_functions,
                function_rows,
                Some(AddSymbol::Function),
            ),
            ("Macros", macros.len(), macros, Some(AddSymbol::Macro)),
            ("Types", type_rows.len(), type_rows, None),
            ("Constants & statics", values.len(), values, None),
            ("Fields", field_rows.len(), field_rows, None),
            (
                "Local variables",
                local_rows.len(),
                local_rows,
                has_body.then_some(AddSymbol::Local),
            ),
        ] {
            let searching = !query.is_empty();
            if (searching || self.sidebar.hide_empty) && count == 0 {
                continue;
            }
            found |= count > 0;
            let open = searching || !self.sidebar.closed_sections.contains(title);
            let mut disclosure = div()
                .id(title)
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .w(px(10.))
                        .text_color(rgb(0xaeb0b3))
                        .child(if count == 0 {
                            ""
                        } else if open {
                            "▾"
                        } else {
                            "▸"
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title.to_uppercase()),
                );
            if count > 0 {
                disclosure = disclosure.child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(0xa6a9ae))
                        .child(format!("({count})")),
                );
                if !searching {
                    disclosure =
                        disclosure
                            .cursor_pointer()
                            .on_click(cx.listener(move |e, _, _, cx| {
                                if !e.sidebar.closed_sections.remove(title) {
                                    e.sidebar.closed_sections.insert(title);
                                }
                                cx.notify();
                            }));
                }
            }
            let mut header = div()
                .flex()
                .items_center()
                .h(px(25.))
                .px_1()
                .bg(rgb(0x303133))
                .border_t_1()
                .border_color(rgb(0x171819))
                .child(disclosure);
            if add.is_some() || matches!(title, "Types" | "Constants & statics") {
                let trigger = div()
                    .id(gpui::SharedString::from(format!("outline-add-{title}")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(22.))
                    .h_full()
                    .cursor_pointer()
                    .text_color(rgb(0xd6d8db))
                    .hover(|s| s.text_color(rgb(0xb8e69c)))
                    .child(
                        div()
                            .border_1()
                            .border_color(rgb(0x84888d))
                            .rounded_full()
                            .w(px(15.))
                            .h(px(15.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                canvas(
                                    |_, _, _| (),
                                    |bounds, _, window, _| {
                                        let color = window.text_style().color;
                                        for (w, h) in [(7., 1.), (1., 7.)] {
                                            let origin =
                                                bounds.center() - point(px(w / 2.), px(h / 2.));
                                            window.paint_quad(fill(
                                                Bounds::new(origin, size(px(w), px(h))),
                                                color,
                                            ));
                                        }
                                    },
                                )
                                .size(px(7.)),
                            ),
                    );
                header = if let Some(action) = add {
                    header.child(
                        trigger
                            .on_click(cx.listener(move |e, _, w, cx| e.add_symbol(action, w, cx))),
                    )
                } else {
                    header.child(self.outline_trigger(
                        if title == "Types" {
                            OutlineMenu::Types
                        } else {
                            OutlineMenu::Values
                        },
                        has_body,
                        trigger,
                        cx,
                    ))
                };
            }
            body = body.child(header);
            if open {
                body = body.children(rows);
            }
        }
        if !query.is_empty() && !found {
            body = body.child(div().p_2().child("No matching symbols"));
        }
        body
    }

    fn outline_trigger(
        &self,
        kind: OutlineMenu,
        has_body: bool,
        trigger: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let trigger = trigger
            .focusable()
            .tab_index(0)
            .on_click(cx.listener(move |e, _, _, cx| {
                e.sidebar.outline_menu = (e.sidebar.outline_menu != Some(kind)).then_some(kind);
                cx.notify();
            }));
        let wrapper = div().relative().h(px(23.)).flex_shrink_0().child(trigger);
        if self.sidebar.outline_menu != Some(kind) {
            return wrapper;
        }
        let entries = match kind {
            OutlineMenu::View => self.view_choices(cx),
            OutlineMenu::Add | OutlineMenu::Types | OutlineMenu::Values => {
                self.add_choices(kind, has_body, cx)
            }
        };
        let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
        let trigger_bounds = bounds.clone();
        let popup = entries
            .id("outline-popover")
            .occlude()
            .w(px(184.))
            .p_1()
            .bg(rgb(0x242527))
            .rounded_md()
            .border_1()
            .border_color(rgb(0x4e5054))
            .shadow_md()
            .on_mouse_down_out(cx.listener(move |e, event: &gpui::MouseDownEvent, _, cx| {
                if !trigger_bounds.get().contains(&event.position) {
                    e.sidebar.outline_menu = None;
                    cx.notify();
                }
            }));
        let align_left = kind == OutlineMenu::Add;
        wrapper
            .on_children_prepainted(move |children, _, _| {
                if let Some(trigger) = children.first() {
                    bounds.set(*trigger);
                }
            })
            .on_action(cx.listener(|e, _: &super::ClosePopup, _, cx| {
                e.sidebar.outline_menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .absolute()
                    .top(px(25.))
                    .when(align_left, |d| d.left_0())
                    .when(!align_left, |d| d.right_0())
                    .child(
                        gpui::deferred(
                            gpui::anchored()
                                .anchor(if align_left {
                                    gpui::Anchor::TopLeft
                                } else {
                                    gpui::Anchor::TopRight
                                })
                                .child(popup),
                        )
                        .with_priority(1),
                    ),
            )
    }

    fn view_choices(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut menu = div().flex().flex_col();
        for (key, caption) in [
            "Expand all sections",
            "Collapse all sections",
            if self.sidebar.hide_empty {
                "Show empty sections"
            } else {
                "Hide empty sections"
            },
        ]
        .into_iter()
        .enumerate()
        {
            menu = menu.child(menu_item(("outline-view-option", key), caption).on_click(
                cx.listener(move |e, _, _, cx| {
                    match key {
                        0 => e.sidebar.closed_sections.clear(),
                        1 => e.sidebar.closed_sections.extend(SECTIONS),
                        _ => e.sidebar.hide_empty = !e.sidebar.hide_empty,
                    }
                    e.sidebar.outline_menu = None;
                    cx.notify();
                }),
            ));
        }
        menu
    }

    fn add_choices(&self, kind: OutlineMenu, has_body: bool, cx: &mut Context<Self>) -> gpui::Div {
        let mut menu = div().flex().flex_col();
        for (i, (title, action)) in [
            ("Function", AddSymbol::Function),
            ("Macro", AddSymbol::Macro),
            ("Structure", AddSymbol::Type(TypeKind::Structure)),
            ("Enum", AddSymbol::Type(TypeKind::Enum)),
            ("Type alias", AddSymbol::Type(TypeKind::Alias)),
            ("Local variable", AddSymbol::Local),
            ("Constant", AddSymbol::Constant),
            ("Static variable", AddSymbol::Static),
        ]
        .into_iter()
        .enumerate()
        {
            if kind == OutlineMenu::Values
                && !matches!(action, AddSymbol::Constant | AddSymbol::Static)
                || kind == OutlineMenu::Types && !matches!(action, AddSymbol::Type(_))
                || !has_body && matches!(action, AddSymbol::Local)
            {
                continue;
            }
            menu = menu.child(
                menu_item(("add-symbol", i), title)
                    .on_click(cx.listener(move |e, _, w, cx| e.add_symbol(action, w, cx))),
            );
        }
        menu
    }

    fn add_symbol(&mut self, action: AddSymbol, w: &mut gpui::Window, cx: &mut Context<Self>) {
        self.sidebar.outline_menu = None;
        let result = if action == AddSymbol::Local {
            self.create_local(w, cx)
        } else {
            self.quick_symbol(action, None, w, cx)
        };
        self.report(result);
        cx.notify();
    }
    fn begin_type(
        &mut self,
        key: String,
        settings: TypeSettings,
        parameters: Vec<Entity<TextInput>>,
        cx: &mut Context<Self>,
    ) {
        let values: Vec<(String, String)> = match &settings.body {
            TypeBody::Structure { fields, .. } => fields
                .iter()
                .map(|field| (field.name.clone(), field.rust_type.clone()))
                .collect(),
            TypeBody::Enum { variants } => variants
                .iter()
                .map(|variant| (variant.name.clone(), variant.payload.clone()))
                .collect(),
            TypeBody::Alias { target } => vec![("Target type".into(), target.clone())],
        };
        let rows = values
            .into_iter()
            .map(|(name, ty)| {
                (
                    property(name, Self::apply_outline, cx),
                    property(ty, Self::apply_outline, cx),
                )
            })
            .collect();
        self.select_outline_properties();
        self.panel.outline = Some(Draft::Type {
            key,
            parameters,
            settings,
            rows,
        });
    }

    pub(super) fn select_outline_type(&mut self, key: &str, cx: &mut Context<Self>) -> Result<()> {
        let ty = self
            .document
            .as_ref()
            .and_then(|doc| doc.functions.types.iter().find(|ty| ty.name == key))
            .context("Type no longer exists")?;
        let parameters = self.parameter_inputs(ty, cx);
        match ty.settings() {
            Ok(settings) => self.begin_type(key.to_owned(), settings, parameters, cx),
            Err(_) => {
                let kind = ty.kind();
                self.select_outline_properties();
                self.panel.outline = Some(Draft::TypeName {
                    key: key.to_owned(),
                    kind,
                    parameters,
                });
            }
        }
        Ok(())
    }

    pub(super) fn outline_form(&mut self, cx: &mut Context<Self>) -> Properties {
        let mut form = Properties::default();
        let Some(draft) = &self.panel.outline else {
            return Properties::message("Select a symbol.");
        };
        match draft {
            Draft::Type {
                key,
                settings,
                parameters,
                rows,
            } => {
                let (title, collection) = match settings.body {
                    TypeBody::Enum { .. } => ("Enum", "Variants"),
                    TypeBody::Structure { .. } => ("Structure", "Fields"),
                    TypeBody::Alias { .. } => ("Type Alias", "Alias"),
                };
                let header = form.group(title);
                self.rename_property(header, "Name", key.clone());
                if let TypeBody::Structure { derive_default, .. } = &settings.body {
                    header.row(
                        "Derive Default",
                        super::inspector::checkbox("derive-default", *derive_default).on_click(
                            cx.listener(|editor, _, _, cx| {
                                if let Some(Draft::Type { settings, .. }) =
                                    &mut editor.panel.outline
                                    && let TypeBody::Structure { derive_default, .. } =
                                        &mut settings.body
                                {
                                    *derive_default = !*derive_default;
                                    let result = editor.apply_outline(cx);
                                    editor.property_result(result, cx);
                                }
                            }),
                        ),
                    );
                }
                self.parameter_group(&mut form, key, parameters, cx);
                self.lifetime_fix_rows(&mut form,cx);
                let group = form.group(collection);
                let scope = symbol_scope(key);
                for (index, (name, ty)) in rows.iter().enumerate() {
                    if matches!(settings.body, TypeBody::Alias { .. }) {
                        group.row(
                            "Target type",
                            self.type_choices_in(
                                ty.clone(),
                                None,
                                &scope,
                                super::picker::TypeScope::Owner(key.clone()),
                                cx,
                            ),
                        );
                        continue;
                    }
                    let remove = action(("remove-type-field", index), "×").on_click(cx.listener(
                        move |editor, _, _, cx| {
                            if let Some(Draft::Type { settings, rows, .. }) =
                                &mut editor.panel.outline
                            {
                                rows.remove(index);
                                match &mut settings.body {
                                    TypeBody::Structure { fields, .. } => {
                                        fields.remove(index);
                                    }
                                    TypeBody::Enum { variants } => {
                                        variants.remove(index);
                                    }
                                    TypeBody::Alias { .. } => {}
                                }
                            }
                            let result = editor.apply_outline(cx);
                            editor.property_result(result, cx);
                        },
                    ));
                    let controls = div().flex().gap_1().items_center();
                    if let TypeBody::Structure { .. } = &settings.body {
                        let terms = format!(
                            "Field {} type {} {}",
                            index + 1,
                            name.read(cx).value(),
                            ty.read(cx).value()
                        );
                        let TypeBody::Structure { fields, .. } = &settings.body else {
                            unreachable!("matched Structure above")
                        };
                        let visibility = fields[index].visibility;
                        let visibility = self.select_option(
                            ("field-visibility", index),
                            visibility.label(),
                            FieldVisibility::ALL
                                .into_iter()
                                .map(|v| (v.label().to_owned(), v))
                                .collect(),
                            cx,
                            move |editor, visibility, _, cx| {
                                if let Some(Draft::Type { settings, .. }) =
                                    &mut editor.panel.outline
                                    && let TypeBody::Structure { fields, .. } = &mut settings.body
                                    && let Some(field) = fields.get_mut(index)
                                {
                                    field.visibility = visibility;
                                }
                                let result = editor.apply_outline(cx);
                                editor.property_result(result, cx);
                            },
                        );
                        group.columns(
                            terms,
                            name.clone(),
                            controls
                                .child(div().flex_1().min_w_0().child(self.type_choices_in(
                                    ty.clone(),
                                    None,
                                    &scope,
                                    super::picker::TypeScope::Owner(key.clone()),
                                    cx,
                                )))
                                .child(div().w(px(70.)).child(visibility))
                                .child(remove.flex_shrink_0()),
                        );
                    } else {
                        group.columns(
                            format!(
                                "Variant {} payload {} {}",
                                index + 1,
                                name.read(cx).value(),
                                ty.read(cx).value()
                            ),
                            name.clone(),
                            controls
                                .child(div().flex_1().min_w_0().child(self.type_choices_in(
                                    ty.clone(),
                                    Some("No payload"),
                                    &scope,
                                    super::picker::TypeScope::Owner(key.clone()),
                                    cx,
                                )))
                                .child(remove),
                        );
                    }
                }
                if !matches!(settings.body, TypeBody::Alias { .. }) {
                    group.control(
                        if collection == "Fields" {
                            "Add field"
                        } else {
                            "Add variant"
                        },
                        action(
                            "add-type-field",
                            if matches!(settings.body, TypeBody::Enum { .. }) {
                                "+ Add variant"
                            } else {
                                "+ Add field"
                            },
                        )
                        .on_click(cx.listener(|editor, _, _, cx| {
                            if let Some(Draft::Type { settings, rows, .. }) =
                                &mut editor.panel.outline
                            {
                                let next_name = |prefix: &str| {
                                    (1..)
                                        .map(|n| format!("{prefix}{n}"))
                                        .find(|name| {
                                            rows.iter()
                                                .all(|(field, _)| field.read(cx).value() != name)
                                        })
                                        .unwrap()
                                };
                                let name = match &mut settings.body {
                                    TypeBody::Structure { fields, .. } => {
                                        let name = next_name("field_");
                                        fields.push(TypeField::new(name.clone(), "i64".into()));
                                        name
                                    }
                                    TypeBody::Enum { variants } => {
                                        let name = next_name("Variant");
                                        variants.push(EnumVariant::new(name.clone()));
                                        name
                                    }
                                    TypeBody::Alias { .. } => return,
                                };
                                rows.push((
                                    property(name, Self::apply_outline, cx),
                                    property(
                                        if matches!(settings.body, TypeBody::Enum { .. }) {
                                            ""
                                        } else {
                                            "i64"
                                        },
                                        Self::apply_outline,
                                        cx,
                                    ),
                                ));
                            }
                            let result = editor.apply_outline(cx);
                            editor.property_result(result, cx);
                        })),
                    );
                }
            }
            Draft::TypeName {
                key,
                kind,
                parameters,
            } => {
                self.rename_property(form.group(kind.label()), "Name", key.clone());
                self.parameter_group(&mut form, key, parameters, cx);
            }
            Draft::Member(fields) => {
                self.member_form(&mut form, fields, cx);
            }
        }
        form
    }

    fn apply_outline(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let draft = self.panel.outline.as_ref().context("Select a symbol")?;
        match draft {
            Draft::TypeName { .. } => return Ok(()),
            Draft::Type {
                key,
                settings,
                rows,
                ..
            } => {
                let mut settings = settings.clone();
                match &mut settings.body {
                    TypeBody::Structure { fields, .. } => {
                        for (field, (name, ty)) in fields.iter_mut().zip(rows) {
                            field.name = name.read(cx).value().to_owned();
                            field.rust_type = ty.read(cx).value().to_owned();
                        }
                    }
                    TypeBody::Enum { variants } => {
                        for (variant, (name, ty)) in variants.iter_mut().zip(rows) {
                            variant.payload = ty.read(cx).value().to_owned();
                            variant.name = name.read(cx).value().to_owned();
                        }
                    }
                    TypeBody::Alias { target } => {
                        *target = rows
                            .first()
                            .context("Missing alias target")?
                            .1
                            .read(cx)
                            .value()
                            .to_owned()
                    }
                }
                let mut source = self
                    .document
                    .as_ref()
                    .context("Open a Rust file")?
                    .source
                    .clone();
                let parsed = Functions::parse(&source)?;
                let key = key.clone();
                let definition = parsed
                    .types
                    .iter()
                    .find(|definition| definition.name == key)
                    .context("Type no longer exists")?;
                source.replace_range(definition.range.clone(), &definition.render(&settings)?);
                self.save_outline_source(source)?;
                let saved = self
                    .document
                    .as_ref()
                    .and_then(|doc| doc.functions.types.iter().find(|t| t.name == key))
                    .context("Missing saved type")?
                    .settings()?;
                if let Some(Draft::Type { settings, .. }) = &mut self.panel.outline {
                    *settings = saved;
                }
            }
            Draft::Member(fields) => {
                let source = fields.apply(
                    self.document
                        .as_ref()
                        .context("Open a Rust file")?
                        .source
                        .clone(),
                    cx,
                )?;
                self.save_outline_source(source)?;
            }
        }
        self.set_status("Symbol updated".into());
        Ok(())
    }
    fn save_outline_source(&mut self, source: String) -> Result<()> {
        self.write_outline_source(source, super::Document::save_source)
    }

    fn write_outline_source(
        &mut self,
        source: String,
        save: fn(&mut super::Document, &str) -> Result<()>,
    ) -> Result<()> {
        let document = self.document.as_mut().context("Open a Rust file")?;
        let current = document.functions.items.get(self.function).map(|f| {
            let occurrence = document.functions.items[..self.function]
                .iter()
                .filter(|other| other.name == f.name)
                .count();
            (f.name.clone(), occurrence)
        });
        let before = document.snapshot();
        save(document, &source)?;
        let files = document.edits_since(before)?;
        if let Some((name, occurrence)) = current
            && let Some((index, _)) = document
                .functions
                .items
                .iter()
                .enumerate()
                .filter(|(_, f)| f.name == name)
                .nth(occurrence)
        {
            self.function = index;
        }
        self.source_view = None;
        let _ = self.analyzer.sync(
            &document.path,
            &document.source,
            document.revision().value(),
        );
        self.refresh_calls();
        self.record_change("Edit declaration", files);
        Ok(())
    }
}

/// Refresh existing Make nodes from the constructors parsed from the open
/// Rust file, preserving their graph identity and connections.
pub(super) fn sync_constructor_nodes(
    graph: &mut crate::graph::Graph,
    constructors: &[(crate::graph::RustSyntax, bool)],
) -> Result<bool> {
    let mut changed = false;
    for node in graph.nodes.values_mut() {
        if node.struct_type.is_empty() || node.kind != crate::graph::Kind::RustSyntax {
            continue;
        }
        let Some(current) = node.syntax.as_ref() else {
            continue;
        };
        let Some(updated) = constructors.iter().find_map(|(candidate, _)| {
            (candidate.title == current.title && candidate.rust_type == current.rust_type)
                .then_some(candidate)
        }) else {
            continue;
        };
        if current != updated {
            node.syntax = Some(updated.clone());
            changed = true;
        }
    }
    Ok(changed)
}
