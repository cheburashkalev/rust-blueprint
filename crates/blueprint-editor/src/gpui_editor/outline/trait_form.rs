use super::{Draft, Editor, Field, Slot, add, edit, slots};
use crate::gpui_editor::{
    input::TextInput,
    inspector::{Properties, action, property},
    picker::{InputMode, TypeScope},
};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Entity, div, prelude::*};
use std::collections::HashSet;
use syn::{FnArg, TraitItem, spanned::Spanned};

type Input = Entity<TextInput>;
pub(in crate::gpui_editor) struct Form {
    rows: Vec<Row>,
    pending: Option<Field>,
    saved: Vec<(Field, String)>,
    error: Option<String>,
    bindings: Vec<super::associated::Binding>,
    deleting: Option<(String, usize)>,
}
struct Row {
    kind: Field,
    original: String,
    initial: Vec<String>,
    inputs: Vec<Input>,
}

// Only simplify declarations that can be reconstructed without losing syntax.
fn split(kind: Field, value: &str) -> Option<Vec<String>> {
    if value.contains("//") || value.contains("/*") {
        return None;
    }
    let item = syn::parse_str::<TraitItem>(&format!("{value};")).ok()?;
    let parts = match (kind, item) {
        (Field::Type, TraitItem::Type(t)) => vec![t.ident.to_string()],
        (Field::Const, TraitItem::Const(c)) => {
            vec![c.ident.to_string(), value[c.ty.span().byte_range()].into()]
        }
        (Field::Method, TraitItem::Fn(m)) => {
            let result = match m.sig.output {
                syn::ReturnType::Default => String::new(),
                syn::ReturnType::Type(_, ty) => value[ty.span().byte_range()].into(),
            };
            let mut parts = vec![m.sig.ident.to_string(), String::new(), result];
            for arg in m.sig.inputs {
                match arg {
                    FnArg::Receiver(r) => {
                        let receiver = value[r.span().byte_range()].trim();
                        if !["self", "&self", "&mut self"].contains(&receiver) {
                            return None;
                        }
                        parts[1] = receiver.into();
                    }
                    FnArg::Typed(p) => {
                        let syn::Pat::Ident(id) = *p.pat else {
                            return None;
                        };
                        parts.push(id.ident.to_string());
                        parts.push(value[p.ty.span().byte_range()].into());
                    }
                }
            }
            parts
        }
        _ => return None,
    };
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    if compact(&assemble(kind, &parts).ok()?) != compact(value) {
        return None;
    }
    Some(parts)
}
fn ident(text: &str) -> Result<String> {
    let name = text.trim();
    ensure!(!name.is_empty(), "Enter a name");
    let parsed = syn::parse_str::<syn::Ident>(name)
        .context("Enter a name, without Rust keywords or punctuation")?;
    ensure!(parsed == name, "Enter just the name");
    Ok(name.to_owned())
}
fn ty(value: &str) -> Result<&str> {
    let parsed = syn::parse_str::<syn::Type>(value).context("Select a type")?;
    ensure!(
        !matches!(parsed, syn::Type::Infer(_)),
        "Select a concrete type"
    );
    Ok(value.trim())
}
fn assemble(kind: Field, parts: &[String]) -> Result<String> {
    let name = ident(&parts[0])?;
    match kind {
        Field::Type => Ok(format!("type {name}")),
        Field::Const => Ok(format!("const {name}: {}", ty(&parts[1])?)),
        Field::Method => {
            let mut params = Vec::new();
            if !parts[1].is_empty() {
                params.push(parts[1].clone());
            }
            let mut seen = HashSet::new();
            for pair in parts[3..].as_chunks::<2>().0 {
                let param = ident(&pair[0]).context("Invalid parameter name")?;
                ensure!(
                    seen.insert(param.trim_start_matches("r#").to_owned()),
                    "Duplicate parameter {param}"
                );
                params.push(format!("{param}: {}", ty(&pair[1])?));
            }
            let mut sig = format!("fn {name}({})", params.join(", "));
            if !parts[2].is_empty() {
                sig.push_str(&format!(" -> {}", ty(&parts[2])?));
            }
            Ok(sig)
        }
        _ => anyhow::bail!("Expected a trait member"),
    }
}
// Keep the original slot indices so edits and docs stay attached to their declaration.
fn member_order(start: usize, end: usize, kind: impl Fn(usize) -> Field) -> Vec<usize> {
    let mut indices = (start..end).step_by(2).collect::<Vec<_>>();
    indices.sort_by_key(|&i| match kind(i) {
        Field::Type => 0,
        Field::Const => 1,
        Field::Method => 2,
        _ => 3,
    });
    indices
}

fn member_heading(kind: Field, saved: &str) -> (&'static str, String) {
    let name = split(kind, saved).map(|parts| parts[0].clone());
    match kind {
        Field::Type => (
            "Associated types",
            name.map(|n| format!("Self::{n}"))
                .unwrap_or_else(|| saved.to_owned()),
        ),
        Field::Const => (
            "Constants",
            name.map(|n| format!("const {n}"))
                .unwrap_or_else(|| saved.to_owned()),
        ),
        Field::Method => (
            "Methods",
            name.map(|n| format!("fn {n}"))
                .unwrap_or_else(|| saved.to_owned()),
        ),
        _ => unreachable!(),
    }
}

impl Row {
    fn new(slot: Slot, cx: &mut Context<Editor>) -> Self {
        let initial = split(slot.kind, &slot.value).unwrap_or_default();
        let inputs = if initial.is_empty() {
            std::slice::from_ref(&slot.value)
        } else {
            &initial
        }
        .iter()
        .map(|s| property(s.clone(), Editor::apply_outline, cx))
        .collect();
        Self {
            kind: slot.kind,
            original: slot.value,
            initial,
            inputs,
        }
    }
    fn read(&self, cx: &Context<Editor>) -> Result<(Field, String)> {
        let values = self
            .inputs
            .iter()
            .map(|i| i.read(cx).value().to_owned())
            .collect::<Vec<_>>();
        let text = if self.initial.is_empty() {
            values[0].clone()
        } else if values == self.initial {
            self.original.clone()
        } else {
            assemble(self.kind, &values)?
        };
        Ok((self.kind, text))
    }
}
impl Form {
    pub(in crate::gpui_editor::outline) fn new(
        source: &str,
        key: &str,
        cx: &mut Context<Editor>,
    ) -> Result<Self> {
        let parsed = slots(source, key)?;
        let saved = parsed
            .iter()
            .map(|slot| (slot.kind, slot.value.clone()))
            .collect();
        let rows = parsed.into_iter().map(|s| Row::new(s, cx)).collect();
        Ok(Self {
            rows,
            bindings: super::associated::bindings(source, key)?,
            deleting: None,
            pending: None,
            saved,
            error: None,
        })
    }
    fn build(&self, source: &str, key: &str, cx: &Context<Editor>) -> Result<String> {
        ensure!(
            slots(source, key)?
                .into_iter()
                .map(|s| (s.kind, s.value))
                .eq(self.saved.iter().cloned()),
            "Trait changed. Reopen it before editing."
        );
        let values = self
            .rows
            .iter()
            .map(|r| r.read(cx))
            .collect::<Result<Vec<_>>>()?;
        let base = if let Some(kind) = self.pending {
            add(source, key, kind)?
        } else {
            source.to_owned()
        };
        edit(&base, key, &values)
    }
}
impl Editor {
    pub(in crate::gpui_editor::outline) fn commit_trait_form(
        &mut self,
        create: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(Draft::Trait { key, fields }) = &self.panel.outline else {
            return Ok(());
        };
        let key = key.clone();
        let pending = fields.pending.is_some();
        let source = &self.session.document.as_ref().context("Open a Rust file")?.source;
        if pending
            && !create
            && fields.rows[fields.rows.len() - 2].inputs[0]
                .read(cx)
                .value()
                .trim()
                .is_empty()
        {
            return Ok(());
        }
        let result = fields.build(source, &key, cx);
        let changed = result.as_ref().is_ok_and(|s| s != source);
        let result = result.and_then(|updated| {
            if changed && (!pending || create) {
                let saved = slots(&updated, &key)?
                    .into_iter()
                    .map(|s| (s.kind, s.value))
                    .collect();
                let bindings = super::associated::bindings(&updated, &key)?;
                self.save_outline_source(updated)?;
                if let Some(Draft::Trait { fields, .. }) = &mut self.panel.outline {
                    fields.bindings = bindings;
                    fields.deleting = None;
                    fields.saved = saved;
                }
            }
            Ok(())
        });
        if let Some(Draft::Trait { fields, .. }) = &mut self.panel.outline {
            if result.is_err() {
                fields.deleting = None;
            }
            fields.error = result.as_ref().err().map(|e| format!("{e:#}"));
        }
        result?;
        if create && pending {
            self.select_trait(&key, cx)?;
            if let Some(Draft::Trait { fields, .. }) = &self.panel.outline {
                let (kind, saved) = &fields.saved[fields.saved.len() - 2];
                let (category, title) = member_heading(*kind, saved);
                self.reveal_inspector_member(category, &title);
            }
        }
        Ok(())
    }
    fn delete_associated(
        &mut self,
        key: &str,
        name: &str,
        confirm: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.commit_trait_form(false, cx)?;
        let source = &self.session.document.as_ref().context("Open a Rust file")?.source;
        let (updated, count) = super::associated::remove(source, key, name)?;
        let Some(Draft::Trait { key: owner, fields }) = &mut self.panel.outline else {
            return Ok(());
        };
        ensure!(owner == key && fields.pending.is_none(), "Reopen the trait");
        let request = (name.to_owned(), count);
        if !confirm || fields.deleting.as_ref() != Some(&request) {
            fields.deleting = Some(request);
            return Ok(());
        }
        self.save_outline_source(updated)?;
        self.select_trait(key, cx)
    }
    fn start_member(&mut self, kind: Field, cx: &mut Context<Self>) -> Result<()> {
        self.commit_trait_form(false, cx)?;
        let Some(Draft::Trait { key, fields }) = &mut self.panel.outline else {
            return Ok(());
        };
        ensure!(fields.pending.is_none(), "Finish the current member first");
        let source = &self.session.document.as_ref().context("Open a Rust file")?.source;
        let updated = add(source, key, kind)?;
        let extra = slots(&updated, key)?
            .into_iter()
            .skip(fields.rows.len())
            .map(|s| Row::new(s, cx))
            .collect::<Vec<_>>();
        ensure!(extra.len() == 2, "Could not prepare a new member");
        extra[0].inputs[0].update(cx, |i, cx| i.set_value("", cx));
        fields.rows.extend(extra);
        fields.deleting = None;
        fields.pending = Some(kind);
        Ok(())
    }
    fn trait_choice(
        &self,
        input: &Input,
        options: &[(&'static str, &'static str)],
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let value = input.read(cx).value().to_owned();
        let display = options
            .iter()
            .find(|(_, v)| *v == value)
            .map_or(value.as_str(), |(label, _)| *label);
        let target = input.clone();
        self.select_option(
            ("trait-choice", input.entity_id()),
            display,
            options.iter().map(|(l, v)| (l.to_string(), *v)).collect(),
            cx,
            move |e, v, _, cx| {
                target.update(cx, |i, cx| i.set_value(v, cx));
                let result = e.apply_outline(cx);
                e.property_result(result, cx);
            },
        )
    }
    fn change_trait_arg(
        &mut self,
        row: usize,
        remove: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(Draft::Trait { fields, .. }) = &mut self.panel.outline else {
            return Ok(());
        };
        let inputs = &mut fields.rows[row].inputs;
        if let Some(pos) = remove {
            inputs.drain(pos..pos + 2);
        } else {
            let mut index = 1;
            let name = loop {
                let candidate = format!("arg_{index}");
                if
                    inputs
                        .iter()
                        .skip(3)
                        .step_by(2)
                        .all(|i| i.read(cx).value() != candidate) {
                    break candidate;
                }
                index += 1;
            };
            inputs.push(property(name, Self::apply_outline, cx));
            inputs.push(property("usize", Self::apply_outline, cx));
        }
        self.apply_outline(cx)
    }
    pub(in crate::gpui_editor::outline) fn trait_form(
        &self,
        form: &mut Properties,
        key: &str,
        fields: &Form,
        cx: &mut Context<Self>,
    ) {
        let group = form.group("Trait");
        group.value("Name", key.to_owned());
        let scope = super::super::symbol_scope(key);
        let pick = |input: &Input, empty, cx: &mut Context<Self>| {
            self.type_choices_in(
                input.clone(),
                empty,
                &scope,
                TypeScope::Owner(key.to_owned()),
                cx,
            )
        };
        if fields.pending.is_none() {
            group.row(
                "Visibility",
                self.trait_choice(
                    &fields.rows[0].inputs[0],
                    &[
                        ("Private", ""),
                        ("Crate · pub(crate)", "pub(crate)"),
                        ("Public · pub", "pub"),
                        ("Parent · pub(super)", "pub(super)"),
                    ][..if scope.is_empty() { 3 } else { 4 }],
                    cx,
                ),
            );
            let bounds = &fields.rows[1].inputs[0];
            let current = bounds.read(cx).value().to_owned();
            let choices = [
                "PartialEq",
                "Eq",
                "Clone",
                "Copy",
                "Default",
                "Send",
                "Sync",
                "Sized",
                "std::fmt::Debug",
                "std::fmt::Display",
                "Ord",
                "PartialOrd",
                "std::hash::Hash",
            ];
            let owner = key.rsplit("::").next().unwrap_or(key);
            let mut options = choices.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            if let Some(doc) = &self.session.document {
                options.extend(
                    doc.functions
                        .traits
                        .iter()
                        .filter(|t| t.name != key && super::super::symbol_scope(&t.name) == scope)
                        .map(|t| t.name.rsplit("::").next().unwrap_or(&t.name).to_owned()),
                );
            }
            options.retain(|s| s != owner);
            let wrapped = format!("trait Check: {current} {{}}");
            let mut list = syn::parse_str::<syn::ItemTrait>(&wrapped)
                .ok()
                .filter(|_| !current.is_empty())
                .map(|item| {
                    item.supertraits
                        .iter()
                        .map(|b| wrapped[b.span().byte_range()].to_owned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if list.is_empty() && !current.is_empty() {
                list.push(current);
            }
            for index in 0..=list.len() {
                let label = list
                    .get(index)
                    .map(String::as_str)
                    .unwrap_or("+ Add supertrait");
                let used = list.clone();
                let target = bounds.clone();
                let picker = self.picker(
                    ("trait-bound", index),
                    label,
                    options
                        .iter()
                        .filter(|s| !used.contains(s))
                        .cloned()
                        .collect(),
                    InputMode::Bound,
                    cx,
                    move |e, v, _, cx| {
                        let mut next = used.clone();
                        if index == next.len() {
                            next.push(v.into())
                        } else {
                            next[index] = v.into()
                        }
                        target.update(cx, |i, cx| i.set_value(next.join(" + "), cx));
                        let result = e.apply_outline(cx);
                        e.property_result(result, cx);
                    },
                );
                let mut line = div()
                    .flex()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(picker));
                if index < list.len() {
                    let mut next = list.clone();
                    next.remove(index);
                    let target = bounds.clone();
                    line = line.child(action(("remove-super", index), "×").on_click(cx.listener(
                        move |e, _, _, cx| {
                            target.update(cx, |i, cx| i.set_value(next.join(" + "), cx));
                            let result = e.apply_outline(cx);
                            e.property_result(result, cx);
                        },
                    )));
                }
                group.row("Supertraits", line);
            }
            let mut toolbar = div().flex().flex_wrap().gap_1().w_full();
            for (id, label, kind) in [
                ("trait-add-type", "+ Associated type", Field::Type),
                ("trait-add-const", "+ Constant", Field::Const),
                ("trait-add-method", "+ Method", Field::Method),
            ] {
                toolbar = toolbar.child(action(id, label).flex_shrink_0().on_click(cx.listener(
                    move |e, _, _, cx| {
                        let result = e.start_member(kind, cx);
                        e.property_result(result, cx);
                    },
                )));
            }
            group.control("Add associated type constant method", toolbar);
        }
        if let Some(error) = &fields.error {
            group.value("Not saved", error.clone());
        }
        if fields.pending.is_none() && fields.error.is_some() {
            let key = key.to_owned();
            group.control(
                "Reset",
                action("reset-trait", "Discard invalid edits").on_click(cx.listener(
                    move |e, _, _, cx| {
                        let result = e.select_trait(&key, cx);
                        e.property_result(result, cx);
                    },
                )),
            );
        }
        let start = if fields.pending.is_some() {
            fields.rows.len() - 2
        } else {
            2
        };
        let indices = member_order(start, fields.rows.len(), |index| fields.rows[index].kind);
        for index in indices {
            let row = &fields.rows[index];
            let section = if fields.pending.is_some() {
                form.group(&format!("New {}", row.kind.label()))
            } else {
                let (category, title) = member_heading(row.kind, &fields.saved[index].1);
                form.group(&title).in_category(category)
            };
            let inputs = &row.inputs;
            if row.initial.is_empty() {
                section.row("Rust declaration", inputs[0].clone());
            } else {
                if row.kind == Field::Type {
                    let input = inputs[0].clone();
                    let current = input.read(cx).value().to_owned();
                    let choices = [
                        "ResultType",
                        "StateType",
                        "Item",
                        "Output",
                        "Error",
                        "Input",
                        "Key",
                        "Value",
                        "Target",
                        "Id",
                    ]
                    .into_iter()
                    .filter(|name| {
                        !fields
                            .rows
                            .iter()
                            .any(|r| r.kind == Field::Type && r.inputs[0].read(cx).value() == *name)
                    })
                    .map(str::to_owned)
                    .collect();
                    section.row(
                        "Type name",
                        self.picker(
                            ("assoc-name", index),
                            if current.is_empty() {
                                "Choose or name…"
                            } else {
                                &current
                            },
                            choices,
                            InputMode::AssociatedName,
                            cx,
                            move |e, v, _, cx| {
                                input.update(cx, |f, cx| f.set_value(v.to_owned(), cx));
                                let result = e.apply_outline(cx);
                                e.property_result(result, cx);
                            },
                        ),
                    );
                    if fields.pending.is_some() {
                        section.value("Concrete type", "Set in impl");
                    }
                } else {
                    section.row("Name", inputs[0].clone());
                }
                match row.kind {
                    Field::Const => section.row("Type", pick(&inputs[1], None, cx)),
                    Field::Method => {
                        section.row(
                            "Receiver",
                            self.trait_choice(
                                &inputs[1],
                                &[
                                    ("Read · &self", "&self"),
                                    ("Modify · &mut self", "&mut self"),
                                    ("Consume · self", "self"),
                                    ("None · associated", ""),
                                ],
                                cx,
                            ),
                        );
                        for pos in (3..inputs.len()).step_by(2) {
                            let remove = action(("remove-trait-arg", inputs[pos].entity_id()), "×")
                                .on_click(cx.listener(move |e, _, _, cx| {
                                    let result = e.change_trait_arg(index, Some(pos), cx);
                                    e.property_result(result, cx);
                                }));
                            section.row(
                                format!("Parameter {}", (pos - 1) / 2),
                                div()
                                    .flex()
                                    .gap_1()
                                    .child(div().flex_1().min_w_0().child(inputs[pos].clone()))
                                    .child(remove),
                            );
                            section.row("Type", pick(&inputs[pos + 1], None, cx));
                        }
                        section.control(
                            "Add parameter",
                            action(("add-trait-arg", index), "+ Parameter").on_click(cx.listener(
                                move |e, _, _, cx| {
                                    let result = e.change_trait_arg(index, None, cx);
                                    e.property_result(result, cx);
                                },
                            )),
                        );
                        section.row("Returns", pick(&inputs[2], Some("No return value"), cx));
                    }
                    _ => {}
                }
            }
            section.row("Documentation", fields.rows[index + 1].inputs[0].clone());
            if fields.pending.is_none() && row.kind == Field::Type {
                let saved = &fields.saved[index].1;
                if let Ok(syn::TraitItem::Type(t)) = syn::parse_str(&format!("{saved};")) {
                    let name = t.ident.to_string();
                    let selected = fields.deleting.as_ref().filter(|(n, _)| n == &name);
                    let label = match selected {
                        None => "Delete type…".to_string(),
                        Some((_, 0)) => format!("Delete {name}"),
                        Some((_, count)) => format!("Delete {name} + {count} impl binding(s)"),
                    };
                    let confirm = selected.is_some();
                    let mut line = div().flex().gap_1();
                    if confirm {
                        line =
                            line.child(action(("cancel-delete-assoc", index), "Cancel").on_click(
                                cx.listener(|e, _, _, cx| {
                                    if let Some(Draft::Trait { fields, .. }) = &mut e.panel.outline
                                    {
                                        fields.deleting = None;
                                    }
                                    cx.notify();
                                }),
                            ));
                    }
                    let key = key.to_owned();
                    section.control(
                        "Delete associated type",
                        line.child(action(("delete-assoc", index), label).on_click(cx.listener(
                            move |e, _, _, cx| {
                                let result = e.delete_associated(&key, &name, confirm, cx);
                                if let Err(err) = &result
                                    && let Some(Draft::Trait { fields, .. }) = &mut e.panel.outline
                                {
                                    fields.error = Some(err.to_string());
                                    fields.deleting = None;
                                }
                                e.property_result(result, cx);
                            },
                        ))),
                    );
                }
            }
            if fields.pending.is_some() {
                let key = key.to_owned();
                let cancel = action("cancel-trait-member", "Cancel").on_click(cx.listener(
                    move |e, _, _, cx| {
                        let result = e.select_trait(&key, cx);
                        e.property_result(result, cx);
                    },
                ));
                let create =
                    action("create-trait-member", "Create").on_click(cx.listener(|e, _, _, cx| {
                        let result = e.commit_trait_form(true, cx);
                        e.property_result(result, cx);
                    }));
                section.control("Create", div().flex().gap_1().child(cancel).child(create));
            }
        }
        if fields.pending.is_none() {
            for (i, binding) in fields.bindings.iter().enumerate() {
                let target = binding.clone();
                let owner = key.to_owned();
                let picker = self.rust_type_picker(
                    ("impl-ty", i),
                    &binding.value,
                    None,
                    &binding.module,
                    TypeScope::Module,
                    cx,
                    move |e, v, _, cx| {
                        let result = (|| -> Result<()> {
                            e.commit_trait_form(false, cx)?;
                            let source = &e.session.document.as_ref().context("Open a Rust file")?.source;
                            let updated =
                                super::associated::set_binding(source, &owner, &target, v)?;
                            e.save_outline_source(updated)?;
                            e.select_trait(&owner, cx)
                        })();
                        e.property_result(result, cx);
                    },
                );
                form.group(&binding.label)
                    .in_category("Implementations")
                    .row(binding.name.clone(), picker);
            }
        }
    }
}

#[test]
fn simple_trait_controls_round_trip_without_raw_rust() -> Result<()> {
    for (kind, value) in [
        (Field::Type, "type ResultType"),
        (Field::Const, "const MIN: Self::ResultType"),
        (
            Field::Method,
            "fn seed(&mut self, seed: Option<Self::StateType>)",
        ),
        (Field::Method, "fn state(&self) -> Self::StateType"),
        (Field::Method, "fn get(&mut self) -> Self::ResultType"),
        (Field::Method, "fn discard(&mut self, z: usize)"),
        (Field::Method, "fn new() -> Self"),
    ] {
        let parts = split(kind, value).context(value)?;
        assert_eq!(assemble(kind, &parts)?, value);
    }
    for advanced in [
        "fn f<T>(&self, x: T)",
        "async fn f(&self)",
        "fn f(&self, /* keep */ x: u8)",
        "fn f(&'static self)",
    ] {
        assert!(split(Field::Method, advanced).is_none());
    }
    for bad in ["", "fn", "two words", "a;", "type A"] {
        assert!(assemble(Field::Type, &[bad.into()]).is_err());
    }
    let args = ["seed", "&self", "", "x", "usize", "x", "u32"].map(str::to_owned);
    assert!(assemble(Field::Method, &args).is_err());
    Ok(())
}

#[test]
fn display_groups_members_without_reordering_source_or_docs() {
    let kinds = [
        Field::Method,
        Field::Type,
        Field::Type,
        Field::Method,
        Field::Const,
    ];
    let order = |start| member_order(start, 12, |i| kinds[(i - 2) / 2]);
    assert_eq!(order(2), [4, 6, 10, 2, 8]);
    assert_eq!(order(10), [10]);
    assert!(order(12).is_empty());
}

#[test]
fn editing_sorted_rows_targets_original_declarations() -> Result<()> {
    let source = "trait Test { fn seed(&self); type State; const MIN: u32; fn next(&self); }";
    let mut values = slots(source, "Test")?
        .into_iter()
        .map(|s| (s.kind, s.value))
        .collect::<Vec<_>>();
    let indices = member_order(2, values.len(), |i| values[i].0);
    let state = indices[0];
    assert_eq!(
        member_heading(values[state].0, &values[state].1),
        ("Associated types", "Self::State".into())
    );
    values[state + 1].1 = "Generator state".into();
    values[indices[2]].1 = "fn seed(&mut self)".into();
    let updated = edit(source, "Test", &values)?;
    assert_eq!(
        updated,
        "trait Test { fn seed(&mut self); /// Generator state\ntype State; const MIN: u32; fn next(&self); }"
    );
    Ok(())
}
