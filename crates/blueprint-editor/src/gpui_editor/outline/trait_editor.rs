#[path = "associated.rs"]
mod associated;
#[path = "trait_form.rs"]
mod controls;
use super::{Draft, Editor, Functions, quick};
use anyhow::{Context as _, Result, ensure};
pub(super) use controls::Form;
use gpui::Context;
use std::{collections::HashSet, ops::Range};
use syn::{ItemTrait, TraitItem, spanned::Spanned};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::gpui_editor) enum Field {
    Visibility,
    Bounds,
    Type,
    Method,
    Const,
    Doc,
}
impl Field {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Visibility => "Visibility",
            Self::Bounds => "Supertraits",
            Self::Type => "Associated type",
            Self::Method => "Method",
            Self::Const => "Constant",
            Self::Doc => "Documentation",
        }
    }
}
struct Slot {
    kind: Field,
    range: Range<usize>,
    value: String,
}
fn declaration(source: &str, key: &str) -> Result<(Range<usize>, ItemTrait)> {
    let parsed = Functions::parse(source)?;
    let mut found = parsed.traits.iter().filter(|t| t.name == key);
    let range = found
        .next()
        .context("Trait no longer exists")?
        .range
        .clone();
    ensure!(found.next().is_none(), "Ambiguous trait declaration");
    let item = syn::parse_str(&source[range.clone()])?;
    Ok((range, item))
}
fn slots(source: &str, key: &str) -> Result<Vec<Slot>> {
    let (range, item) = declaration(source, key)?;
    let text = &source[range.clone()];
    let mut out = Vec::new();
    let mut push = |kind, r: Range<usize>, value| {
        out.push(Slot {
            kind,
            range: r.start + range.start..r.end + range.start,
            value,
        })
    };
    let vis = match item.vis {
        syn::Visibility::Inherited => {
            let pos = item
                .unsafety
                .map_or(item.trait_token.span.byte_range().start, |t| {
                    t.span.byte_range().start
                });
            pos..pos
        }
        _ => item.vis.span().byte_range(),
    };
    push(Field::Visibility, vis.clone(), text[vis].into());
    let pos = item
        .generics
        .gt_token
        .map_or(item.ident.span().byte_range().end, |t| {
            t.span.byte_range().end
        });
    if let Some(colon) = item.colon_token {
        let bounds = item.supertraits.span().byte_range();
        push(
            Field::Bounds,
            colon.span.byte_range().start..bounds.end,
            text[bounds].into(),
        );
    } else {
        push(Field::Bounds, pos..pos, String::new());
    }
    for member in item.items {
        let (kind, start, end, attrs) = match &member {
            TraitItem::Fn(m) if m.default.is_none() => (
                Field::Method,
                m.sig.span().byte_range().start,
                m.semi_token
                    .context("Missing method semicolon")?
                    .span
                    .byte_range()
                    .start,
                &m.attrs,
            ),
            TraitItem::Type(t) => (
                Field::Type,
                t.type_token.span.byte_range().start,
                t.semi_token.span.byte_range().start,
                &t.attrs,
            ),
            TraitItem::Const(c) => (
                Field::Const,
                c.const_token.span.byte_range().start,
                c.semi_token.span.byte_range().start,
                &c.attrs,
            ),
            _ => continue,
        };
        push(kind, start..end, text[start..end].into());
        let doc = attrs.iter().rev().find_map(|a| {
            let mut r = a.span().byte_range();
            // A line-doc span can include the CR of a Windows line ending.
            if text[r.clone()].ends_with('\r') {
                r.end -= 1;
            }
            text[r.clone()]
                .strip_prefix("///")
                .map(|s| (r, s.trim_start().to_owned()))
        });
        let (r, value) = doc.unwrap_or_else(|| (start..start, String::new()));
        push(Field::Doc, r, value);
    }
    Ok(out)
}
fn protect_associated_types(before: &ItemTrait, after: &ItemTrait) -> Result<()> {
    use syn::visit::Visit;
    struct References(HashSet<String>);
    impl<'a> Visit<'a> for References {
        fn visit_path(&mut self, path: &'a syn::Path) {
            if path.segments.len() >= 2 && path.segments[0].ident == "Self" {
                self.0.insert(path.segments[1].ident.to_string());
            }
            syn::visit::visit_path(self, path);
        }
    }
    let declared = |item: &ItemTrait| {
        item.items
            .iter()
            .filter_map(|m| match m {
                TraitItem::Type(t) => Some(t.ident.to_string()),
                _ => None,
            })
            .collect::<HashSet<_>>()
    };
    let mut refs = References(HashSet::new());
    refs.visit_item_trait(after);
    for removed in declared(before).difference(&declared(after)) {
        ensure!(
            !refs.0.contains(removed),
            "Self::{removed} is still in use. Update its references before renaming it."
        );
    }
    Ok(())
}
fn validate(item: &ItemTrait) -> Result<HashSet<String>> {
    use quote::ToTokens;
    let mut bounds = HashSet::new();
    for bound in &item.supertraits {
        if let syn::TypeParamBound::Trait(t) = bound {
            let path = &t.path;
            ensure!(
                !(path.segments.len() == 1
                    && (path.segments[0].ident == item.ident || path.segments[0].ident == "Self")),
                "A trait cannot inherit from itself"
            );
        }
        ensure!(
            bounds.insert(bound.to_token_stream().to_string()),
            "Duplicate supertrait"
        );
    }
    let mut names = HashSet::new();
    for member in &item.items {
        let id = match member {
            TraitItem::Fn(m) => &m.sig.ident,
            TraitItem::Const(c) => &c.ident,
            TraitItem::Type(t) => &t.ident,
            _ => continue,
        };
        ensure!(
            names.insert(id.to_string().trim_start_matches("r#").to_owned()),
            "Duplicate trait item {id}"
        );
    }
    Ok(names)
}
fn nl(source: &str) -> &str {
    if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}
pub(super) fn edit(source: &str, key: &str, values: &[(Field, String)]) -> Result<String> {
    let fields = slots(source, key)?;
    ensure!(
        fields.len() == values.len(),
        "Reopen the trait after changing its members"
    );
    let mut updated = source.to_owned();
    // Insert documentation after replacing the signature at the same offset.
    let mut changes = Vec::new();
    for (slot, (kind, value)) in fields.into_iter().zip(values) {
        ensure!(slot.kind == *kind, "Trait member changed");
        if slot.value == *value {
            continue;
        }
        let v = value.trim();
        let replacement = match kind {
            Field::Visibility => {
                syn::parse_str::<syn::Visibility>(v)
                    .context("Use pub, pub(crate) or an empty field")?;
                if slot.range.is_empty() && !v.is_empty() {
                    format!("{v} ")
                } else {
                    v.into()
                }
            }
            Field::Bounds => {
                if v.is_empty() {
                    String::new()
                } else {
                    let _: ItemTrait = syn::parse_str(&format!("trait Check: {v} {{}}"))
                        .context("Enter bounds such as PartialEq + Clone")?;
                    format!(": {v}")
                }
            }
            Field::Doc => {
                ensure!(!v.contains(['\r', '\n']), "Enter one documentation line");
                if v.is_empty() {
                    String::new()
                } else if slot.range.is_empty() {
                    let line = source[..slot.range.start].rsplit('\n').next().unwrap_or("");
                    let indent = &line[..line.len() - line.trim_start().len()];
                    format!("/// {v}{}{indent}", nl(source))
                } else {
                    format!("/// {v}")
                }
            }
            _ => {
                let v = v.trim_end_matches(';').trim();
                let member = syn::parse_str::<TraitItem>(&format!("{v};"))?;
                ensure!(
                    matches!(
                        (kind, member),
                        (Field::Method, TraitItem::Fn(_))
                            | (Field::Type, TraitItem::Type(_))
                            | (Field::Const, TraitItem::Const(_))
                    ),
                    "Expected {}",
                    kind.label()
                );
                v.into()
            }
        };
        changes.push((slot.range, replacement));
    }
    changes.sort_by_key(|(range, _)| (range.start, range.end));
    for (range, s) in changes.into_iter().rev() {
        updated.replace_range(range, &s);
    }
    let after = declaration(&updated, key)?.1;
    validate(&after)?;
    let before = declaration(source, key)?.1;
    protect_associated_types(&before, &after)?;
    for member in &before.items {
        if let TraitItem::Type(t) = member
            && !after
                .items
                .iter()
                .any(|m| matches!(m,TraitItem::Type(other) if other.ident==t.ident))
        {
            let (_, count) = associated::remove(source, key, &t.ident.to_string())?;
            ensure!(
                count == 0,
                "{} is bound in an impl. Rename it together with its implementation.",
                t.ident
            );
        }
    }
    Ok(updated)
}
fn add(source: &str, key: &str, kind: Field) -> Result<String> {
    let (range, item) = declaration(source, key)?;
    let names = validate(&item)?;
    let prefix = match kind {
        Field::Type => "Type",
        Field::Const => "CONST_",
        _ => "method_",
    };
    let mut index = 1;
    let name = loop {
        let candidate = format!("{prefix}{index}");
        if !names.contains(&candidate) { break candidate; }
        index += 1;
    };
    let member = match kind {
        Field::Type => format!("type {name};"),
        Field::Const => format!("const {name}: usize;"),
        _ => format!("fn {name}(&self);"),
    };
    let mut updated = source.to_owned();
    let end = range.end - 1;
    let newline = nl(source);
    let lead = if source[..end].ends_with('\n') {
        ""
    } else {
        newline
    };
    updated.insert_str(end, &format!("{lead}    {member}{newline}"));
    syn::parse_file(&updated)?;
    Ok(updated)
}
fn paste(source: &str, scope: &[String], text: &str) -> Result<(String, String)> {
    let text = text.trim();
    let item = syn::parse_str::<ItemTrait>(text).context("Copy one Rust trait declaration")?;
    validate(&item)?;
    let file = syn::parse_file(source)?;
    let (items, _, end) = quick::source_items(&file, source, scope)?;
    let name = item.ident.to_string();
    ensure!(
        !quick::occupied(items, &Functions::parse(source)?, None, &name),
        "Name {name} already exists"
    );
    let mut updated = source.to_owned();
    let newline = nl(source);
    let text = text.lines().collect::<Vec<_>>().join(newline);
    updated.insert_str(end, &format!("{newline}{text}{newline}"));
    let key = scope
        .iter()
        .chain([&name])
        .cloned()
        .collect::<Vec<_>>()
        .join("::");
    slots(&updated, &key)?;
    Ok((updated, key))
}
impl Editor {
    pub(super) fn select_trait(&mut self, key: &str, cx: &mut Context<Self>) -> Result<()> {
        let source = &self.session.document.as_ref().context("Open a Rust file")?.source;
        let fields = controls::Form::new(source, key, cx)?;
        self.select_outline_properties();
        self.panel.outline = Some(Draft::Trait {
            key: key.into(),
            fields,
        });
        Ok(())
    }
    pub(super) fn paste_trait(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.commit_symbol_name(cx)?;
        let text = cx
            .read_from_clipboard()
            .and_then(|i| i.text())
            .context("Copy a Rust trait first")?;
        let doc = self.session.document.as_ref().context("Open a Rust file")?;
        let scope = doc
            .functions
            .items
            .get(self.session.function)
            .map_or(&[][..], |f| f.module_path());
        let (source, key) = paste(&doc.source, scope, &text)?;
        self.save_outline_source(source)?;
        self.sidebar.closed_sections.remove("Types");
        self.sidebar
            .symbol_filter
            .field("Search symbols", cx)
            .update(cx, |f, cx| f.set_value("", cx));
        self.select_trait(&key, cx)?;
        self.reveal_symbol_details(true);
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn edit_required(
    source: &str,
    key: &str,
    signatures: Option<&[String]>,
) -> Result<String> {
    let Some(signatures) = signatures else {
        return add(source, key, Field::Method);
    };
    let mut signatures = signatures.iter();
    let mut values = Vec::new();
    for slot in slots(source, key)? {
        let value = if slot.kind == Field::Method {
            signatures.next().context("Missing signature")?.clone()
        } else {
            slot.value
        };
        values.push((slot.kind, value));
    }
    edit(source, key, &values)
}

#[test]
fn random_number_engine_via_clipboard_and_details() -> Result<()> {
    use quote::ToTokens;
    let example = r#"pub trait RandomNumberEngine: PartialEq {
    /// Type of the generated values.
    type ResultType;
    /// Type of the generator state.
    type StateType;
    /// Sets the current state of the engine.
    fn seed(&mut self, seed: Option<Self::StateType>);
    /// Gets the generator state.
    fn state(&self) -> Self::StateType;
    /// Advances the engine's state and returns the generated value.
    fn get(&mut self) -> Self::ResultType;
    /// Advances the engine's state by \a z steps.
    fn discard(&mut self, z: usize);
    /// Gets the smallest possible value in the output range.
    const MIN: Self::ResultType;
    /// Gets the largest possible value in the output range.
    const MAX: Self::ResultType;
}"#;
    let (pasted, key) = paste("", &[], example)?;
    assert!(pasted.contains(example));
    assert!(paste(&pasted, &[], example).is_err());
    assert!(paste("", &[], "trait A {} fn unrelated() {}").is_err());
    let expected = slots(&pasted, &key)?;
    assert_eq!(expected.len(), 18);
    assert_eq!(expected[3].value, "Type of the generated values.");
    let mut source = "pub(crate) trait RandomNumberEngine {}".to_string();
    for f in &expected {
        if matches!(f.kind, Field::Type | Field::Method | Field::Const) {
            source = add(&source, &key, f.kind)?;
        }
    }
    let values = expected
        .into_iter()
        .map(|f| (f.kind, f.value))
        .collect::<Vec<_>>();
    source = edit(&source, &key, &values)?;
    assert_eq!(
        syn::parse_str::<ItemTrait>(&source)?
            .to_token_stream()
            .to_string(),
        syn::parse_str::<ItemTrait>(example)?
            .to_token_stream()
            .to_string()
    );
    assert_eq!(edit(&source, &key, &values)?, source);
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("engine.rs");
    std::fs::write(&path, &source)?;
    let output = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .arg(path)
        .current_dir(temp.path())
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn edit_trait_preserves_module_attributes_and_defaults() -> Result<()> {
    let source = "mod api {\r\n    #[allow(dead_code)]\r\n    trait A<T> where T: Copy {\r\n        /// Old\r\n        type Out;\r\n        fn ready(&self) -> bool { true }\r\n    }\r\n}";
    let key = "api::A";
    let mut fields = slots(source, key)?
        .into_iter()
        .map(|f| (f.kind, f.value))
        .collect::<Vec<_>>();
    fields[0].1 = "pub".into();
    fields[1].1 = "PartialEq + Clone".into();
    fields[3].1 = "New".into();
    let updated = edit(source, key, &fields)?;
    assert_eq!(
        updated,
        source
            .replace("trait A<T>", "pub trait A<T>: PartialEq + Clone")
            .replace("Old", "New")
    );
    fields[2].1 = "type ready".into();
    assert!(edit(source, key, &fields).is_err());
    Ok(())
}

#[test]
fn guard_invalid_trait_edits() -> Result<()> {
    let source =
        "trait Engine: PartialEq { type State; fn seed(&self, value: Option<Self::State>); }";
    let key = "Engine";
    let fields = slots(source, key)?
        .into_iter()
        .map(|s| (s.kind, s.value))
        .collect::<Vec<_>>();
    for (i, bad) in [
        (1, "Engine"),
        (1, "Self"),
        (1, "Clone + Clone"),
        (2, "type Other"),
        (4, "fn State(&mut self)"),
    ] {
        let mut invalid = fields.clone();
        invalid[i].1 = bad.into();
        assert!(edit(source, key, &invalid).is_err(), "{bad}");
    }
    let mut valid = fields;
    valid[1].1 = "Clone + PartialEq".into();
    assert!(edit(source, key, &valid)?.contains("trait Engine: Clone + PartialEq"));
    Ok(())
}
