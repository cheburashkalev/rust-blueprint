use super::{Editor, Functions, quick};
use anyhow::{Context as _, Result, bail, ensure};
use gpui::Context;
use quote::ToTokens;
use std::collections::HashSet;
use syn::{ImplItem, Item};

fn owner(item: &syn::ItemImpl) -> Result<String> {
    let syn::Type::Path(path) = item.self_ty.as_ref() else {
        bail!("Choose a named structure")
    };
    ensure!(
        path.qself.is_none() && path.path.segments.len() == 1 && path.path.leading_colon.is_none(),
        "Paste into the module that declares the type"
    );
    Ok(path.path.segments[0].ident.to_string())
}

fn paste(source: &str, scope: &[String], text: &str) -> Result<(String, String)> {
    let batch = syn::parse_file(text)
        .context("Copy Rust source containing a structure and its impl blocks")?;
    ensure!(
        batch.attrs.is_empty() && batch.shebang.is_none(),
        "Paste declarations without file attributes"
    );
    let file = syn::parse_file(source)?;
    let (existing, _, end) = quick::source_items(&file, source, scope)?;
    let parsed = Functions::parse(source)?;
    let mut names = HashSet::new();
    let mut structure = None;
    let mut target = None;
    for item in &batch.items {
        let id = match item {
            Item::Struct(s) => {
                ensure!(structure.is_none(), "Paste one structure at a time");
                structure = Some(s.ident.to_string());
                &s.ident
            }
            Item::Trait(t) => &t.ident,
            Item::Impl(imp) => {
                let id = owner(imp)?;
                ensure!(
                    target.as_ref().is_none_or(|t| t == &id),
                    "All impl blocks must belong to the same type"
                );
                target = Some(id);
                continue;
            }
            _ => bail!("Only a structure, traits and impl blocks can be pasted here"),
        };
        let name = id.to_string();
        ensure!(
            names.insert(name.clone()) && !quick::occupied(existing, &parsed, None, &name),
            "{name} already exists. Paste only the missing declarations."
        );
    }
    let name = target.context("Include at least one impl block")?;
    if let Some(ty) = structure {
        ensure!(ty == name, "Expected impl blocks for {ty}");
    } else {
        ensure!(
            existing
                .iter()
                .any(|i| matches!(i,Item::Struct(s) if s.ident==name)
                    || matches!(i,Item::Enum(e) if e.ident==name)),
            "Include the declaration of {name}"
        );
    }
    let mut traits = HashSet::new();
    let mut members = HashSet::new();
    for item in existing.iter().chain(&batch.items) {
        let Item::Impl(imp) = item else { continue };
        if owner(imp).as_ref().ok() != Some(&name) {
            continue;
        }
        let ty = imp.self_ty.to_token_stream().to_string();
        let tr = imp
            .trait_
            .as_ref()
            .map(|(_, path, _)| path.to_token_stream().to_string());
        if let Some(path) = &tr {
            ensure!(
                traits.insert((ty.clone(), path.clone())),
                "Duplicate impl {path} for {ty}"
            );
        }
        for m in &imp.items {
            let id = match m {
                ImplItem::Const(c) => &c.ident,
                ImplItem::Type(t) => &t.ident,
                ImplItem::Fn(f) => &f.sig.ident,
                _ => continue,
            };
            ensure!(
                members.insert((ty.clone(), tr.clone(), id.to_string())),
                "Duplicate member {id} in {name}"
            );
        }
    }
    let nl = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut updated = source.to_owned();
    updated.insert_str(end, &format!("{nl}{}{nl}", text.trim()));
    let key = scope
        .iter()
        .chain([&name])
        .cloned()
        .collect::<Vec<_>>()
        .join("::");
    let result = Functions::parse(&updated)?;
    ensure!(
        result.types.iter().any(|t| t.name == key),
        "Could not locate {key}"
    );
    Ok((updated, key))
}

impl Editor {
    pub(super) fn implementation_picker(
        &self,
        key: &str,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let doc = self.session.document.as_ref()?;
        let ty = doc.functions.types.iter().find(|t| t.name == key)?;
        if ty.structure().is_none() || !ty.generics().params.is_empty() {
            return None;
        }
        let scope = ty.scope.clone();
        let name = key.rsplit("::").next()?.to_owned();
        let options = doc
            .functions
            .traits
            .iter()
            .filter(|t| super::symbol_scope(&t.name) == scope)
            .filter_map(|t| {
                let item = syn::parse_str::<syn::ItemTrait>(&doc.source[t.range.clone()]).ok()?;
                let local = item.ident.to_string();
                if item.unsafety.is_some()
                    || !item.generics.params.is_empty()
                    || doc.functions.trait_implementations.iter().any(|imp| {
                        imp.owner == key && imp.trait_path.rsplit("::").next() == Some(&local)
                    })
                {
                    return None;
                }
                Some((local, t.name.clone()))
            })
            .collect::<Vec<_>>();
        if options.is_empty() {
            return None;
        }
        Some(self.select_option(
            "new-trait-impl",
            "+ Add impl block",
            options,
            cx,
            move |e, trait_key, _, cx| {
                let result = (|| -> Result<()> {
                    let doc = e.session.document.as_ref().context("Open a Rust file")?;
                    let path = trait_key.rsplit("::").next().context("Select a trait")?;
                    let (source, _) =
                        paste(&doc.source, &scope, &format!("impl {path} for {name} {{}}"))?;
                    e.save_outline_source(source)?;
                    e.select_trait(&trait_key, cx)?;
                    e.set_status(
                        "Impl block created. Set associated types and add required members.".into(),
                    );
                    Ok(())
                })();
                e.property_result(result, cx);
            },
        ))
    }
    pub(super) fn paste_implementation(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.commit_symbol_name(cx)?;
        let text = cx
            .read_from_clipboard()
            .and_then(|i| i.text())
            .context("Copy the Rust structure and impl blocks first")?;
        let doc = self.session.document.as_ref().context("Open a Rust file")?;
        let scope = doc
            .functions
            .items
            .get(self.session.function)
            .map_or(&[][..], |f| f.module_path());
        let (updated, key) = paste(&doc.source, scope, &text)?;
        self.save_outline_source(updated)?;
        self.sidebar.closed_sections.remove("Types");
        self.sidebar
            .symbol_filter
            .field("Search symbols", cx)
            .update(cx, |f, cx| f.set_value("", cx));
        self.select_outline_type(&key, cx)?;
        self.reveal_symbol_details(true);
        self.set_status(format!("Imported {key} and its implementations"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const EXAMPLE: &str = include_str!("../../../../../tests/fixtures/pcg32_fast.rs");

    #[test]
    fn pcg_paste_into_existing_module() -> Result<()> {
        let (tr, rest) = EXAMPLE.split_at(EXAMPLE.find("#[derive").ok_or_else(|| anyhow::anyhow!("Missing definition boundary"))?);
        let initial = format!("mod api {{ {tr} }}");
        let scope = ["api".into()];
        let (updated, key) = paste(&initial, &scope, rest)?;
        assert_eq!(key, "api::PCG32Fast");
        assert!(updated.contains(rest.trim()));
        let (def, blocks) = rest.split_at(rest.find("impl RandomNumberEngine").ok_or_else(|| anyhow::anyhow!("Missing definition boundary"))?);
        let existing = format!("mod api {{ {tr} {def} }}");
        assert!(paste(&existing, &scope, rest).is_err());
        let (updated, _) = paste(&existing, &scope, blocks)?;
        assert!(paste(&updated, &scope, blocks).is_err());
        assert!(paste(&updated, &scope, "impl PCG32Fast { fn new() {} }").is_err());
        assert!(paste(&updated, &scope, "impl Other {}").is_err());
        assert!(paste(&updated, &scope, "impl PCG32Fast {} fn unrelated() {}").is_err());
        Ok(())
    }
    #[test]
    fn pcg_all_methods_round_trip() -> Result<()> {
        let (mut source, key) = paste("", &[], EXAMPLE)?;
        assert_eq!(key, "PCG32Fast");
        assert!(paste(&source, &[], EXAMPLE).is_err());
        let methods = Functions::parse(&source)?
            .items
            .iter()
            .filter(|f| f.has_body())
            .map(|f| f.name.clone())
            .collect::<Vec<_>>();
        assert_eq!(methods.len(), 9);
        assert_eq!(Functions::parse(&source)?.impl_constants.len(), 4);
        for name in methods {
            let parsed = Functions::parse(&source)?;
            let f = parsed
                .items
                .iter()
                .find(|f| f.name == name && f.has_body())
                .context("Missing method")?;
            let graph = f.graph(&source).with_context(|| name.clone())?;
            source = f
                .replace_body(&source, &graph)
                .with_context(|| name.clone())?;
        }
        source.push_str(
            r#"
fn main(){
    assert_eq!((PCG32Fast::MIN,PCG32Fast::MAX),(0,u32::MAX));
    let mut a=PCG32Fast::new(None);
    assert_eq!(a.state(),0xcafef00dd15ea5e7);
    let mut b=PCG32Fast::new(Some(0));
    assert_eq!(b.state(),3);
    a.seed(Some(0));
    assert_eq!(a,b);
    for _ in 0..17 {a.get();}
    b.discard(17);
    assert_eq!(a,b);
    assert_eq!(a.get(),b.get());
}
"#,
        );
        let temp = tempfile::tempdir()?;
        let exe = temp
            .path()
            .join(format!("check{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(temp.path().join("test.rs"), &source)?;
        let result = std::process::Command::new("rustc")
            .current_dir(temp.path())
            .args(["--edition=2024", "-Awarnings", "test.rs", "-o"])
            .arg(&exe)
            .output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let output = std::process::Command::new(exe).output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
}
