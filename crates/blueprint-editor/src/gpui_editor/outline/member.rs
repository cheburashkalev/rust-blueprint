use super::{AddSymbol, Draft, Editor, Functions, MemberKind, TextInput};
use crate::gpui_editor::inspector::{Properties, action, property};
use anyhow::{Context as _, Result};
use gpui::{Context, Entity, div, prelude::*};
use std::ops::Range;
use syn::spanned::Spanned;

pub(in crate::gpui_editor) struct MemberFields {
    pub(super) key: String,
    pub(super) kind: MemberKind,
    ty: Option<Entity<TextInput>>,
    lines: Vec<Entity<TextInput>>,
}

struct MemberRanges {
    ty: Option<Range<usize>>,
    value: Range<usize>,
}

impl MemberRanges {
    fn parse(item: &str) -> Result<Self> {
        let (ty, value) = match syn::parse_str::<syn::Item>(item)? {
            syn::Item::Const(c) => (Some(c.ty.span().byte_range()), c.expr.span().byte_range()),
            syn::Item::Static(s) => (Some(s.ty.span().byte_range()), s.expr.span().byte_range()),
            syn::Item::Macro(m) => {
                let delimiters = m.mac.delimiter.span();
                (
                    None,
                    delimiters.open().byte_range().end..delimiters.close().byte_range().start,
                )
            }
            _ => anyhow::bail!("Choose a constant, static or macro"),
        };
        Ok(Self { ty, value })
    }
}

impl MemberFields {
    pub(super) fn apply(&self, mut source: String, cx: &Context<Editor>) -> Result<String> {
        let parsed = Functions::parse(&source)?;
        let member = parsed
            .members
            .iter()
            .find(|m| m.name == self.key && m.kind == self.kind)
            .context("Member no longer exists")?;
        let mut text = source[member.range.clone()].to_owned();
        let ranges = MemberRanges::parse(&text)?;
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let body = self
            .lines
            .iter()
            .map(|f| f.read(cx).value())
            .collect::<Vec<_>>()
            .join(newline);
        if self.kind != MemberKind::Macro {
            syn::parse_str::<syn::Expr>(&body).context("Enter a valid Rust initializer")?;
        } else {
            validate_macro_rules(&body)?;
        }
        text.replace_range(ranges.value, &body);
        if let (Some(input), Some(range)) = (&self.ty, ranges.ty) {
            let ty = input.read(cx).value();
            syn::parse_str::<syn::Type>(ty).context("Choose a valid Rust type")?;
            text.replace_range(range, ty);
        }
        source.replace_range(member.range.clone(), &text);
        Ok(source)
    }
}

fn validate_macro_rules(body: &str) -> Result<()> {
    use syn::parse::{ParseStream, Parser};
    (|input: ParseStream| {
        while !input.is_empty() {
            input.parse::<proc_macro2::Group>()?;
            input.parse::<syn::Token![=>]>()?;
            input.parse::<proc_macro2::Group>()?;
            if !input.is_empty() {
                input.parse::<syn::Token![;]>()?;
            }
        }
        Ok(())
    })
    .parse_str(body)
    .context("Expected macro rules of the form (pattern) => { expansion };")
}

impl Editor {
    pub(super) fn begin_member(
        &mut self,
        key: &str,
        kind: AddSymbol,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let doc = self.session.document.as_ref().context("Open a Rust file")?;
        let member = doc
            .functions
            .members
            .iter()
            .find(|m| m.name == key && AddSymbol::from(m.kind) == kind)
            .context("Member no longer exists")?;
        let text = &doc.source[member.range.clone()];
        let ranges = MemberRanges::parse(text)?;
        let fields = MemberFields {
            key: key.to_owned(),
            kind: member.kind,
            ty: ranges
                .ty
                .map(|r| property(text[r].to_owned(), Self::apply_outline, cx)),
            lines: text[ranges.value]
                .replace("\r\n", "\n")
                .split('\n')
                .map(|line| property(line.to_owned(), Self::apply_outline, cx))
                .collect(),
        };
        self.select_outline_properties();
        self.panel.outline = Some(Draft::Member(fields));
        Ok(())
    }

    pub(super) fn member_form(
        &self,
        sheet: &mut Properties,
        fields: &MemberFields,
        cx: &mut Context<Self>,
    ) {
        let title = match fields.kind {
            MemberKind::Constant => "Constant",
            MemberKind::Static => "Static variable",
            MemberKind::Macro => "Macro",
        };
        let group = sheet.group(title);
        self.rename_property(group, "Name", fields.key.clone());
        let body = if let Some(ty) = &fields.ty {
            group.row(
                "Type",
                self.type_choices_in(
                    ty.clone(),
                    None,
                    &super::symbol_scope(&fields.key),
                    crate::gpui_editor::picker::TypeScope::Module,
                    cx,
                ),
            );
            sheet.group("Default Value")
        } else {
            sheet.group("Macro Rules")
        };
        for (index, line) in fields.lines.iter().enumerate() {
            let mut row = div()
                .flex()
                .gap_1()
                .child(div().min_w_0().flex_1().child(line.clone()));
            if fields.lines.len() > 1 {
                row = row.child(
                    action(("remove-member-line", index), "×").on_click(cx.listener(
                        move |e, _, _, cx| {
                            if let Some(Draft::Member(fields)) = &mut e.panel.outline {
                                fields.lines.remove(index);
                            }
                            let result = e.apply_outline(cx);
                            e.property_result(result, cx);
                        },
                    )),
                );
            }
            body.row(
                if fields.kind != MemberKind::Macro && fields.lines.len() == 1 {
                    "Initial value".into()
                } else {
                    format!("Line {}", index + 1)
                },
                row,
            );
        }
        body.control(
            "Add line",
            action("member-add-line", "+ Add line").on_click(cx.listener(|e, _, w, cx| {
                if let Some(Draft::Member(fields)) = &mut e.panel.outline {
                    let field = property("", Self::apply_outline, cx);
                    field.update(cx, |f, cx| f.focus_and_select_all(w, cx));
                    fields.lines.push(field);
                }
                cx.notify();
            })),
        );
    }
}
