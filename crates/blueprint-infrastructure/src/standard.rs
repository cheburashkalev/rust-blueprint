use anyhow::{Context, Result, ensure};
use blueprint_application::rustdoc::IndexBuilder;
use blueprint_domain::rust_nodes::{Documentation, standard::StandardLibrary};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
pub fn load() -> Result<StandardLibrary> {
    let mut rustc = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    rustc.args(["--print", "sysroot"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        rustc.creation_flags(0x0800_0000);
    }
    let output = rustc.output().context("Could not locate rustc")?;
    ensure!(
        output.status.success(),
        "rustc could not locate its sysroot"
    );
    let sysroot = String::from_utf8(output.stdout)?;
    let sysroot = PathBuf::from(sysroot.trim());
    let root = sysroot.join("share/doc/rust/html/std");
    if root.is_dir() {
        return load_from(&root, "std", "https://doc.rust-lang.org/std");
    }
    source_traits(&sysroot.join("lib/rustlib/src/rust/library/core/src"))
}

// Minimal toolchains can include rust-src without rust-docs. Keep the same
// index format so the picker and graph use identical signatures.
fn source_traits(root: &Path) -> Result<StandardLibrary> {
    use quote::ToTokens;
    ensure!(
        root.is_dir(),
        "Install rust-docs or rust-src to index Rust traits"
    );
    let mut types = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            if !text.contains("trait ") {
                continue;
            }
            // rust-src includes compiler-only const-trait syntax. Read just
            // trait declarations so unrelated nightly impls cannot hide them.
            let normalized = text
                .replace("pub const trait ", "pub trait ")
                .replace("pub const unsafe trait ", "pub unsafe trait ")
                .replace("[const] ", "");
            let Ok(tokens) = normalized.parse::<proc_macro2::TokenStream>() else {
                continue;
            };
            let Some(module) = path
                .strip_prefix(root)?
                .iter()
                .next()
                .and_then(|s| s.to_str())
            else {
                continue;
            };
            let module = module.trim_end_matches(".rs");
            let mut declaration = proc_macro2::TokenStream::new();
            let mut in_trait = false;
            for token in tokens {
                use proc_macro2::{Delimiter, TokenTree};
                if matches!(&token,TokenTree::Ident(i) if i=="trait") {
                    in_trait = true;
                }
                let block = matches!(&token,TokenTree::Group(g) if g.delimiter()==Delimiter::Brace);
                let terminator = matches!(&token,TokenTree::Punct(p) if p.as_char()==';');
                let token = if in_trait
                    && block
                    && let TokenTree::Group(body) = &token
                {
                    // Only the signatures are needed. Some provided methods use
                    // unstable expressions that are not accepted by syn.
                    let mut items = proc_macro2::TokenStream::new();
                    let mut signature = proc_macro2::TokenStream::new();
                    for t in body.stream() {
                        let body =
                            matches!(&t,TokenTree::Group(g) if g.delimiter()==Delimiter::Brace);
                        let end = matches!(&t,TokenTree::Punct(p) if p.as_char()==';');
                        if body {
                            signature.extend([TokenTree::Punct(proc_macro2::Punct::new(
                                ';',
                                proc_macro2::Spacing::Alone,
                            ))]);
                        } else {
                            signature.extend([t]);
                        }
                        if body || end {
                            let item = std::mem::take(&mut signature);
                            if matches!(
                                syn::parse2::<syn::TraitItem>(item.clone()),
                                Ok(syn::TraitItem::Fn(_) | syn::TraitItem::Type(_))
                            ) {
                                items.extend(item);
                            }
                        }
                    }
                    TokenTree::Group(proc_macro2::Group::new(Delimiter::Brace, items))
                } else {
                    token
                };
                declaration.extend([token]);
                if !block && !terminator {
                    continue;
                }
                let item = std::mem::take(&mut declaration);
                if !std::mem::take(&mut in_trait) {
                    continue;
                }
                let Ok(mut t) = syn::parse2::<syn::ItemTrait>(item) else {
                    continue;
                };
                if !matches!(t.vis, syn::Visibility::Public(_))
                    || t.attrs.iter().any(|a| a.path().is_ident("unstable"))
                {
                    continue;
                }
                t.attrs.clear();
                t.items.retain_mut(|item| {
                    if let syn::TraitItem::Type(t) = item {
                        t.attrs.clear();
                        return true;
                    }
                    if let syn::TraitItem::Fn(f) = item {
                        if f.attrs.iter().any(|a| a.path().is_ident("unstable")) {
                            return false;
                        }
                        f.attrs.clear();
                        f.default = None;
                        f.semi_token = Some(Default::default());
                        return true;
                    }
                    false
                });
                types.insert(
                    format!("std::{module}::{}", t.ident),
                    Documentation {
                        signature: t.to_token_stream().to_string(),
                        url: Some(format!(
                            "https://doc.rust-lang.org/std/{module}/trait.{}.html",
                            t.ident
                        )),
                        ..Default::default()
                    },
                );
            }
        }
    }
    Ok(StandardLibrary {
        functions: Vec::new(),
        types,
    })
}

pub(crate) fn workspace_docs(
    target: &Path,
    crate_name: &str,
    alias: &str,
    docs_base: &str,
) -> Result<StandardLibrary> {
    load_from(&docs_directory(target, crate_name)?, alias, docs_base)
}

fn docs_directory(target: &Path, crate_name: &str) -> Result<std::path::PathBuf> {
    let primary = target.join("doc").join(crate_name);
    if primary.join("index.html").is_file() {
        return Ok(primary);
    }
    for entry in std::fs::read_dir(target)? {
        let candidate = entry?.path().join("doc").join(crate_name);
        if candidate.join("index.html").is_file() {
            return Ok(candidate);
        }
    }
    anyhow::bail!("Rustdoc did not generate an index for {crate_name}")
}

fn load_from(root: &Path, crate_name: &str, docs_base: &str) -> Result<StandardLibrary> {
    let mut index = IndexBuilder::new(crate_name, docs_base);
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else {
                index.push(path.strip_prefix(root)?, || Ok(fs::read_to_string(&path)?))?;
            }
        }
    }
    Ok(index.finish())
}
