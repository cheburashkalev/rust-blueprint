//! Apply a declaration fix only to the exact saved type that offered it.
//! Insert lifetime tokens into the original source to retain comments and attributes.
use super::*;
use crate::project::{
    custom_types::TypeDefinition,
    quick_fix::{self, FixAction, QuickFix},
};
use anyhow::ensure;
use syn::{
    GenericParam, Token,
    parse::Parser,
    punctuated::Punctuated,
    visit::{self, Visit},
};

#[derive(Default)]
struct Borrows {
    refs: Vec<(usize, Option<String>)>,
    nested_scope: bool,
}

impl<'ast> Visit<'ast> for Borrows {
    fn visit_type_reference(&mut self, t: &'ast syn::TypeReference) {
        self.refs.push((
            t.and_token.span.byte_range().end,
            t.lifetime.as_ref().map(ToString::to_string),
        ));
        visit::visit_type_reference(self, t);
    }
    fn visit_type_bare_fn(&mut self, _: &'ast syn::TypeBareFn) {
        self.nested_scope = true;
    }
    fn visit_bound_lifetimes(&mut self, _: &'ast syn::BoundLifetimes) {
        self.nested_scope = true;
    }
    fn visit_parenthesized_generic_arguments(
        &mut self,
        _: &'ast syn::ParenthesizedGenericArguments,
    ) {
        self.nested_scope = true;
    }
    fn visit_generics(&mut self, _: &'ast syn::Generics) {}
}

fn rows(settings: &TypeSettings) -> Vec<(&str, &str)> {
    match &settings.body {
        TypeBody::Structure { fields, .. } => fields
            .iter()
            .map(|f| (f.name.as_str(), f.rust_type.as_str()))
            .collect(),
        TypeBody::Enum { variants } => variants
            .iter()
            .map(|v| (v.name.as_str(), v.payload.as_str()))
            .collect(),
        TypeBody::Alias { target } => vec![("Target type", target.as_str())],
    }
}

fn choices(def: &TypeDefinition, settings: &TypeSettings) -> Vec<QuickFix> {
    let bound = def
        .generics()
        .lifetimes()
        .map(|p| p.lifetime.to_string())
        .collect::<Vec<_>>();
    let mut choices = Vec::new();
    for (_, ty) in rows(settings) {
        for mut fix in quick_fix::fixes_for_type(ty, &bound, "'a") {
            if matches!(fix.action, FixAction::UseLifetime { .. })
                && !fix.id.ends_with("-for-elided")
            {
                continue;
            }
            if fix.action == FixAction::ResolveElidedBorrows {
                fix.label = "Add fresh lifetimes".into();
            }
            if !choices.contains(&fix) {
                choices.push(fix);
            }
        }
    }
    choices
}

fn rewrite(source: &str, def: &TypeDefinition, fix: &QuickFix) -> Result<String> {
    let settings = def.settings()?;
    ensure!(
        choices(def, &settings).contains(fix),
        "Fix is outside the selected type"
    );
    let original = source
        .get(def.range.clone())
        .context("Type range changed")?;
    let item = syn::parse_str::<syn::Item>(original)?;
    let mut before = Borrows::default();
    before.visit_item(&item);
    ensure!(
        !before.nested_scope,
        "Function types have a separate lifetime scope"
    );
    let updated = quick_fix::apply_fix(&settings, fix)?;
    let params =
        Punctuated::<GenericParam, Token![,]>::parse_terminated.parse_str(&updated.parameters)?;
    let existing = def
        .generics()
        .lifetimes()
        .map(|p| p.lifetime.to_string())
        .collect::<Vec<_>>();
    let added = params
        .iter()
        .filter_map(|p| match p {
            GenericParam::Lifetime(l) if !existing.contains(&l.lifetime.to_string()) => {
                Some(l.lifetime.to_string())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut after = Borrows::default();
    for (_, raw) in rows(&updated) {
        if !raw.is_empty() {
            after.visit_type(&syn::parse_str(raw)?);
        }
    }
    ensure!(
        before.refs.len() == after.refs.len(),
        "Borrow structure changed"
    );
    let mut text = original.to_string();
    for ((at, old), (_, new)) in before.refs.iter().zip(&after.refs).rev() {
        if old == new {
            continue;
        }
        ensure!(
            old.is_none() && text.get(..*at).is_some_and(|prefix| prefix.ends_with('&')),
            "Cannot change an explicit lifetime"
        );
        text.insert_str(
            *at,
            &format!("{} ", new.as_ref().context("Missing lifetime")?),
        );
    }
    if !added.is_empty() {
        let names = added.join(", ");
        let (at, value) = if let Some(lt) = def.generics().lt_token {
            (
                def.source_offset + lt.span.byte_range().end,
                format!("{names}, "),
            )
        } else {
            (def.name_offset + settings.name.len(), format!("<{names}>"))
        };
        let at = at
            .checked_sub(def.range.start)
            .context("Invalid declaration")?;
        ensure!(text.is_char_boundary(at), "Invalid parameter position");
        text.insert_str(at, &value);
    }
    let parsed = syn::parse_str::<syn::Item>(&text)?;
    let result = TypeDefinition::from_item(&parsed, &def.scope, 0).context("Type changed")?;
    let final_settings = result.settings()?;
    ensure!(
        result.name == def.name && updated.body == final_settings.body,
        "Fix changed unrelated fields"
    );
    let names = result
        .generics()
        .lifetimes()
        .map(|l| l.lifetime.to_string())
        .collect::<Vec<_>>();
    ensure!(
        names
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == names.len(),
        "Duplicate lifetime"
    );
    result.render(&final_settings)?;
    Ok(text)
}

#[derive(Clone, PartialEq, Eq)]
struct Offer {
    path: std::path::PathBuf,
    revision: u64,
    key: String,
    original: String,
    replacement: String,
    fix: QuickFix,
}

impl Editor {
    fn lifetime_offers(&self, cx: &Context<Self>) -> Vec<Offer> {
        let Some(doc) = &self.session.document else {
            return vec![];
        };
        let Some(Draft::Type {
            key,
            settings,
            parameters,
            rows: inputs,
            ..
        }) = &self.panel.outline
        else {
            return vec![];
        };
        let mut defs = doc.functions.types.iter().filter(|t| t.name == *key);
        let Some(def) = defs.next() else {
            return vec![];
        };
        if defs.next().is_some()
            || doc.read_only_reason().is_some()
            || def.settings().ok().as_ref() != Some(settings)
            || !inputs
                .iter()
                .map(|(a, b)| (a.read(cx).value(), b.read(cx).value()))
                .eq(rows(settings))
            || !parameters.iter().map(|p| p.read(cx).value()).eq(def
                .generics()
                .params
                .iter()
                .map(super::parameters::parameter_text))
        {
            return vec![];
        }
        choices(def, settings)
            .into_iter()
            .filter_map(|fix| {
                Some(Offer {
                    path: doc.identity.clone(),
                    revision: doc.revision().value(),
                    key: key.clone(),
                    original: doc.source.get(def.range.clone())?.into(),
                    replacement: rewrite(&doc.source, def, &fix).ok()?,
                    fix,
                })
            })
            .collect()
    }

    fn apply_lifetime_offer(&mut self, offer: &Offer, cx: &mut Context<Self>) -> Result<()> {
        ensure!(
            self.lifetime_offers(cx).contains(offer),
            "Declaration changed. Select the type again."
        );
        let doc = self.session.document.as_ref().context("No file")?;
        let def = doc
            .functions
            .types
            .iter()
            .find(|d| d.name == offer.key)
            .context("Missing type")?;
        let mut source = doc.source.clone();
        source.replace_range(def.range.clone(), &offer.replacement);
        self.save_outline_source(source)?;
        self.select_outline_type(&offer.key, cx)?;
        self.session.problems.clear();
        self.refresh_node_issues();
        self.set_status("Lifetime updated. Run Check to verify callers.".into());
        Ok(())
    }

    pub(super) fn lifetime_fix_rows(&self, form: &mut Properties, cx: &mut Context<Self>) {
        for (i, offer) in self.lifetime_offers(cx).into_iter().enumerate() {
            let group = form.group("Lifetime fixes");
            group.value("Scope", format!("{} · this declaration only", offer.key));
            group.value("Change", &offer.fix.description);
            group.row(
                "Apply",
                action(("lifetime-fix", i), offer.fix.label.clone()).on_click(cx.listener(
                    move |e, _, _, cx| {
                        let result = e.apply_lifetime_offer(&offer, cx);
                        e.property_result(result, cx);
                    },
                )),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn bp085_lifetime_fixes_preserve_the_selected_declaration_scope() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        for (source, key, id) in [
            (
                "mod a { pub struct Name { pub text: String } }\nmod b { /* € */ pub struct Name<T> { pub s: &/*keep*/str, pub extra: T } }\n",
                "b::Name",
                "resolve-elided",
            ),
            (
                "enum View<'x> { First(&'x str), Second(&str) }",
                "View",
                "use-'x-for-elided",
            ),
            ("type Card = &'data str;", "Card", "create-'data"),
            ("struct Pair { x:&str, y:&str }", "Pair", "resolve-elided"),
        ] {
            let f = Functions::parse(source)?;
            let d = f.types.iter().find(|t| t.name == key).context("type")?;
            let choice = choices(d, &d.settings()?)
                .into_iter()
                .find(|fix| fix.id == id)
                .with_context(|| format!("missing {id}"))?;
            let text = rewrite(source, d, &choice)?;
            let mut updated = source.to_owned();
            updated.replace_range(d.range.clone(), &text);
            if key == "b::Name" {
                assert!(updated.starts_with("mod a { pub struct Name { pub text: String } }"));
                assert!(updated.contains("/*keep*/"));
                assert!(rewrite(source, &f.types[0], &choice).is_err());
            }
            fs::write(&path, &updated)?;
            let output = Command::new("rustc")
                .args(["--crate-type=lib", "--edition", "2024", "--out-dir"])
                .arg(dir.path())
                .arg(&path)
                .output()?;
            ensure!(
                output.status.success(),
                "{updated}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let source = "struct Callback { f: for<'a> fn(&'a str), text: &str }";
        let f = Functions::parse(source)?;
        let d = &f.types[0];
        for fix in choices(d, &d.settings()?) {
            assert!(rewrite(source, d, &fix).is_err());
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn bp085_recheck_offer_before_writing_and_undo() -> Result<()> {
        use crate::gpui_editor::{Document, input, run_window_test, shortcuts};
        use gpui::WindowOptions;
        run_window_test(
            |cx| {
                input::init(cx);
                shortcuts::bind(cx);
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            |cx, handle| {
                let dir = tempfile::tempdir()?;
                let path = dir.path().join("main.rs");
                let source =
                    "struct Label { title: &str }\nstruct Other { value: &str }\nfn main() {}\n";
                fs::write(&path, source)?;
                handle.update(cx, |e, _, cx| -> Result<()> {
                    let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                    let graph = doc.select_graph(0)?;
                    e.session.document = Some(doc);
                    e.session.function = 0;
                    e.set_graph(graph);
                    e.select_outline_type("Label", cx)?;
                    let offer = e.lifetime_offers(cx).pop().context("No fix for Label")?;
                    e.select_outline_type("Other", cx)?;
                    assert!(e.apply_lifetime_offer(&offer, cx).is_err());
                    assert_eq!(fs::read_to_string(&path)?, source);
                    e.select_outline_type("Label", cx)?;
                    fs::write(&path, format!("{source}// external\n"))?;
                    assert!(e.apply_lifetime_offer(&offer, cx).is_err());
                    assert!(fs::read_to_string(&path)?.contains("// external"));
                    fs::write(&path, source)?;
                    e.apply_lifetime_offer(&offer, cx)?;
                    let changed = fs::read_to_string(&path)?;
                    assert!(changed.contains("Label<'a>"));
                    assert!(changed.contains("Other { value: &str }"));
                    assert!(e.apply_lifetime_offer(&offer, cx).is_err());
                    e.history(false);
                    assert_eq!(fs::read_to_string(&path)?, source);
                    Ok(())
                })??;
                Ok(())
            },
        )
    }
}
