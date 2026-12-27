use crate::gpui_editor::graphite as theme;
use super::{Draft, Editor, Functions, TextInput, quick, symbol_scope};
use crate::gpui_editor::{
    inspector::{Properties, action},
    picker::TypeScope,
};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Entity, div, prelude::*, rgb};
use std::ops::Range;
use syn::{ImplItem, Item, spanned::Spanned};

pub(in crate::gpui_editor) struct Fields {
    name: Entity<TextInput>,
    ty: Entity<TextInput>,
    value: Entity<TextInput>,
    original: Option<String>,
    error: Option<String>,
}

struct Location {
    found: Option<(Range<usize>, Range<usize>)>,
    insert: Option<usize>,
}

fn locate(source: &str, owner: &str, name: &str) -> Result<Location> {
    let file = syn::parse_file(source)?;
    let (items, _, _) = quick::source_items(&file, source, &symbol_scope(owner))?;
    let offset = usize::from(source.starts_with('\u{feff}')) * 3
        + file.shebang.as_ref().map_or(0, String::len);
    let local = owner.rsplit("::").next().unwrap_or(owner);
    let mut found = None;
    let mut insert = None;
    for item in items {
        let Item::Impl(block) = item else { continue };
        if block.trait_.is_some() {
            continue;
        }
        let syn::Type::Path(path) = block.self_ty.as_ref() else {
            continue;
        };
        if path.qself.is_some() || !path.path.segments.last().is_some_and(|s| s.ident == local) {
            continue;
        }
        let prefix = path
            .path
            .segments
            .iter()
            .take(path.path.segments.len() - 1)
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::");
        if !prefix.is_empty()
            && prefix != "self"
            && format!("{prefix}::{local}") != format!("crate::{owner}")
        {
            continue;
        }
        let simple = block.attrs.is_empty()
            && block.generics.params.is_empty()
            && block.generics.where_clause.is_none()
            && path.path.segments.iter().all(|s| s.arguments.is_empty());
        if simple && insert.is_none() {
            insert = Some(block.brace_token.span.close().byte_range().start + offset);
        }
        for item in &block.items {
            match item {
                ImplItem::Const(c) if c.ident == name => {
                    ensure!(found.is_none(), "Multiple definitions of {name} in {owner}");
                    let span = |r: Range<usize>| r.start + offset..r.end + offset;
                    found = Some((
                        span(c.ty.span().byte_range()),
                        span(c.expr.span().byte_range()),
                    ));
                }
                ImplItem::Fn(f) if f.sig.ident == name => {
                    anyhow::bail!("A method named {name} already exists")
                }
                _ => {}
            }
        }
    }
    Ok(Location { found, insert })
}

fn update(
    source: &str,
    owner: &str,
    name: &str,
    ty: &str,
    value: &str,
    original: Option<&str>,
) -> Result<String> {
    let name = name.trim();
    let ty = ty.trim();
    let value = value.trim();
    let ident =
        syn::parse_str::<syn::Ident>(name).context("Enter a constant name such as DEFAULT_SEED")?;
    ensure!(ident == name, "Enter only the constant name");
    let parsed = syn::parse_str::<syn::Type>(ty).context("Choose the constant type")?;
    ensure!(
        !matches!(parsed, syn::Type::Infer(_) | syn::Type::ImplTrait(_)),
        "Choose a concrete type"
    );
    syn::parse_str::<syn::Expr>(value)
        .context("Enter a Rust expression without a trailing semicolon")?;
    let decl = format!("const {name}: {ty} = {value};");
    syn::parse_str::<syn::ImplItemConst>(&decl)?;
    let location = locate(source, owner, name)?;
    let mut out = source.to_owned();
    if let Some(old) = original {
        let (t, v) = location.found.context("Constant no longer exists")?;
        ensure!(
            &source[t.start..v.end] == old,
            "Constant changed. Reopen it before saving."
        );
        out.replace_range(v, value);
        out.replace_range(t, ty);
    } else {
        ensure!(location.found.is_none(), "{owner}::{name} already exists");
        let nl = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        if let Some(end) = location.insert {
            let tail = source[..end].rsplit('\n').next().unwrap_or("");
            let indent = &tail[..tail.len() - tail.trim_start().len()];
            let lead = if tail.trim().is_empty() {
                String::new()
            } else {
                format!("{nl}{indent}")
            };
            out.insert_str(end, &format!("{lead}    {decl}{nl}{indent}"));
        } else {
            Functions::parse(source)?
                .method_targets
                .get(owner)
                .context("Select a local structure or enum")?
                .insert_item(&mut out, &decl, nl)?;
        }
    }
    ensure!(
        locate(&out, owner, name)?.found.is_some(),
        "Could not verify the constant"
    );
    Ok(out)
}

impl Draft {
    fn constant_slot(&mut self) -> Option<&mut Option<Fields>> {
        match self {
            Self::Type { constant, .. } | Self::TypeName { constant, .. } => Some(constant),
            _ => None,
        }
    }
}

impl Editor {
    fn close_constant(&mut self, cx: &mut Context<Self>) {
        if let Some(slot) = self.panel.outline.as_mut().and_then(Draft::constant_slot) {
            *slot = None;
        }
        self.panel.picker = None;
        cx.notify();
    }

    pub(super) fn begin_impl_constant(
        &mut self,
        owner: &str,
        existing: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let source = &self.session.document.as_ref().context("Open a Rust file")?.source;
        let (ty, value, original) = if let Some(name) = existing {
            let (t, v) = locate(source, owner, name)?
                .found
                .context("Constant no longer exists")?;
            let original = source[t.start..v.end].to_owned();
            (source[t].to_owned(), source[v].to_owned(), Some(original))
        } else {
            (String::new(), String::new(), None)
        };
        if !matches!(&self.panel.outline, Some(Draft::Type {key,..}|Draft::TypeName {key,..}) if key==owner)
        {
            self.select_outline_type(owner, cx)?;
        }
        let slot = self
            .panel
            .outline
            .as_mut()
            .and_then(Draft::constant_slot)
            .context("Select a structure or enum")?;
        if slot.is_some() {
            anyhow::bail!("Save or cancel the current constant first");
        }
        *slot = Some(Fields {
            name: cx.new(|cx| TextInput::new(existing.unwrap_or("").to_owned(), cx)),
            ty: cx.new(|cx| TextInput::new(ty, cx)),
            value: cx.new(|cx| TextInput::new(value, cx)),
            original,
            error: None,
        });
        self.reveal_inspector_group("Constants", cx);
        self.reveal_symbol_details(true);
        cx.notify();
        Ok(())
    }
    fn save_impl_constant(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let Some(
            Draft::Type {
                key,
                constant: Some(fields),
                ..
            }
            | Draft::TypeName {
                key,
                constant: Some(fields),
                ..
            },
        ) = &self.panel.outline
        else {
            return Ok(());
        };
        let source = &self.session.document.as_ref().context("Open a Rust file")?.source;
        let owner = key.clone();
        let name = fields.name.read(cx).value().trim().to_owned();
        let updated = update(
            source,
            &owner,
            &name,
            fields.ty.read(cx).value(),
            fields.value.read(cx).value(),
            fields.original.as_deref(),
        )?;
        if *source != updated {
            self.save_outline_source(updated)?;
        }
        self.close_constant(cx);
        self.set_status(format!("Saved {owner}::{name}"));
        Ok(())
    }
    pub(super) fn constants_section(
        &self,
        sheet: &mut Properties,
        key: &str,
        draft: Option<&Fields>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.session.document.as_ref() else {
            return;
        };
        let group = sheet.group("Constants");
        for (index, c) in doc
            .functions
            .impl_constants
            .iter()
            .enumerate()
            .filter(|(_, c)| c.owner == key && c.trait_path.is_none())
        {
            if let Some(fields) = draft
                && fields.original.is_some()
                && fields.name.read(cx).value() == c.name
            {
                self.impl_constant_form(group, key, fields, cx);
                continue;
            }
            let ty = &doc.source[c.ty.clone()];
            let value = &doc.source[c.value.clone()];
            let mut line = div().flex().gap_1().items_center().min_w_0().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_color(rgb(theme::ACCENT)).child(ty.to_owned()))
                    .child(div().child(value.to_owned())),
            );
            if draft.is_none() {
                let owner = key.to_owned();
                let name = c.name.clone();
                line = line.child(
                    action(("edit-impl-constant", index), "Edit")
                        .flex_shrink_0()
                        .on_click(cx.listener(move |e, _, _, cx| {
                            let result = e.begin_impl_constant(&owner, Some(&name), cx);
                            e.property_result(result, cx);
                        })),
                );
            }
            group.columns(format!("{} {ty} {value}", c.name), c.name.clone(), line);
        }
        if let Some(fields) = draft {
            if fields.original.is_none() {
                self.impl_constant_form(group, key, fields, cx);
            }
        } else {
            let owner = key.to_owned();
            group.control(
                "Add associated constant",
                action("add-impl-constant", "+ Constant").on_click(cx.listener(
                    move |e, _, _, cx| {
                        let result = e.begin_impl_constant(&owner, None, cx);
                        e.property_result(result, cx);
                    },
                )),
            );
        }
        for c in doc
            .functions
            .impl_constants
            .iter()
            .filter(|c| c.owner == key)
        {
            if let Some(path) = &c.trait_path {
                let ty = &doc.source[c.ty.clone()];
                let value = &doc.source[c.value.clone()];
                sheet
                    .group(&format!("Constants · {path}"))
                    .value(&c.name, format!("{ty} = {value}"));
            }
        }
    }

    fn impl_constant_form(
        &self,
        group: &mut crate::gpui_editor::inspector::Group,
        owner: &str,
        fields: &Fields,
        cx: &mut Context<Self>,
    ) {
        let creating = fields.original.is_none();
        if creating {
            group.row("Name", fields.name.clone());
        } else {
            group.value("Name", fields.name.read(cx).value().to_owned());
        }
        group.row(
            "Type",
            self.type_choices_in(
                fields.ty.clone(),
                None,
                &symbol_scope(owner),
                TypeScope::Owner(owner.to_owned()),
                cx,
            ),
        );
        group.row("Value", fields.value.clone());
        if let Some(err) = &fields.error {
            group.value("Not saved", err.clone());
        }
        let cancel = action("cancel-impl-constant", "Cancel")
            .on_click(cx.listener(|e, _, _, cx| e.close_constant(cx)));
        let save = action(
            "save-impl-constant",
            if creating { "Create" } else { "Save" },
        )
        .on_click(cx.listener(|e, _, _, cx| {
            let result = e.save_impl_constant(cx);
            if let Err(err) = &result
                && let Some(Some(fields)) = e.panel.outline.as_mut().and_then(Draft::constant_slot)
            {
                fields.error = Some(format!("{err:#}"));
            }
            e.property_result(result, cx);
        }));
        group.control(
            "Create Save",
            div().flex().gap_1().child(cancel).child(save),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structure_constants_keep_source_spelling_and_trait_owner() -> Result<()> {
        let fixture = include_str!("../../../../../tests/fixtures/pcg32_fast.rs");
        let source = format!(
            "// Пример\r\n{fixture}\r\nstruct Other; impl Other {{ const DEFAULT_SEED: u8 = 0; }}"
        );
        let parsed = Functions::parse(&source)?;
        let constants = parsed
            .impl_constants
            .iter()
            .filter(|c| c.owner == "PCG32Fast");
        let mut inherent = constants.clone().filter(|c| c.trait_path.is_none());
        let multiplier = inherent.next().ok_or_else(|| anyhow::anyhow!("Missing constant"))?;
        assert_eq!(
            (&*multiplier.name, &source[multiplier.value.clone()]),
            ("MULTIPLIER", "6364136223846793005")
        );
        let seed = inherent.next().ok_or_else(|| anyhow::anyhow!("Missing constant"))?;
        assert_eq!(seed.name, "DEFAULT_SEED");
        assert_eq!(
            &source[seed.ty.clone()],
            "<PCG32Fast as RandomNumberEngine>::StateType"
        );
        assert_eq!(&source[seed.value.clone()], "0xcafef00dd15ea5e5");
        assert!(inherent.next().is_none());
        assert_eq!(
            constants
                .filter(|c| c.trait_path.as_deref() == Some("RandomNumberEngine"))
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["MIN", "MAX"]
        );
        Ok(())
    }

    #[test]
    fn default_seed_inherent_const_round_trip() -> Result<()> {
        let fixture = include_str!("../../../../../tests/fixtures/pcg32_fast.rs");
        let ty = "<PCG32Fast as RandomNumberEngine>::StateType";
        let seed = "0xcafef00dd15ea5e5";
        let line = format!("const DEFAULT_SEED: {ty} = {seed};");
        let source = fixture.replace(&line, "");
        assert!(!source.contains(&line));
        let created = update(&source, "PCG32Fast", "DEFAULT_SEED", ty, seed, None)?;
        assert_eq!(created.matches(&line).count(), 1);
        assert_eq!(created.matches("impl PCG32Fast {").count(), 1);
        assert_eq!(
            source.split("impl PCG32Fast {").next(),
            created.split("impl PCG32Fast {").next()
        );
        assert!(update(&created, "PCG32Fast", "DEFAULT_SEED", ty, seed, None).is_err());
        assert!(update(&created, "PCG32Fast", "new", ty, seed, None).is_err());
        let (t, v) = locate(&created, "PCG32Fast", "DEFAULT_SEED")?
            .found
            .context("missing seed")?;
        let old = &created[t.start..v.end];
        let changed = update(&created, "PCG32Fast", "DEFAULT_SEED", ty, "0x42", Some(old))?;
        assert_eq!(changed, created.replace(seed, "0x42"));
        assert!(update(&changed, "PCG32Fast", "DEFAULT_SEED", ty, "0", Some(old)).is_err());
        let temp = tempfile::tempdir()?;
        let exe = temp
            .path()
            .join(format!("seed{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(
            temp.path().join("seed.rs"),
            created
                + "\nfn main(){assert_eq!(PCG32Fast::DEFAULT_SEED,0xcafef00dd15ea5e5);assert_eq!(PCG32Fast::new(None).state(),0xcafef00dd15ea5e7);}",
        )?;
        let output = std::process::Command::new("rustc")
            .current_dir(temp.path())
            .args(["--edition=2024", "seed.rs", "-o"])
            .arg(&exe)
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        ensure!(
            std::process::Command::new(exe).status()?.success(),
            "Seed mismatch"
        );
        Ok(())
    }
    #[test]
    fn create_impl_constant_in_module() -> Result<()> {
        let source = "struct A; impl A { const X:u8=2; }\r\nmod nested { struct A<T>(T); }\r\n";
        let out = update(source, "nested::A", "X", "u64", "0xAB", None)?;
        assert!(out.starts_with("struct A; impl A { const X:u8=2; }"));
        assert!(out.contains("const X: u64 = 0xAB;"));
        assert!(!out.replace("\r\n", "").contains('\n'));
        for (name, ty, value) in [
            ("", "u64", "1"),
            ("X", "_", "1"),
            ("X", "u64", "1; fn bad(){}"),
            ("X", "", "0"),
        ] {
            assert!(update(source, "nested::A", name, ty, value, None).is_err());
        }
        Ok(())
    }
}
