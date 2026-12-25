use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};

use super::{Documentation, RustFunction};

pub struct StandardLibrary {
    pub functions: Vec<RustFunction>,
    pub types: BTreeMap<String, Documentation>,
}

impl StandardLibrary {
    pub fn function_docs(&self, path: &str) -> Option<&Documentation> {
        let index = self
            .functions
            .binary_search_by(|function| function.path.as_str().cmp(path))
            .ok()?;
        self.functions.get(index).map(|function| &function.docs)
    }

    pub fn type_docs(&self, path: &str) -> Option<&Documentation> {
        let canonical = match path {
            "Option" | "option::Option" => "std::option::Option",
            "Result" | "result::Result" => "std::result::Result",
            "String" | "string::String" => "std::string::String",
            "Vec" | "vec::Vec" => "std::vec::Vec",
            "Box" | "boxed::Box" => "std::boxed::Box",
            path => path,
        };
        if let Some(docs) = self.types.get(canonical) {
            return Some(docs);
        }
        let suffix = format!("::{canonical}");
        let mut matches = self
            .types
            .iter()
            .filter(|(name, _)| name.ends_with(&suffix));
        let (_, docs) = matches.next()?;
        matches.next().is_none().then_some(docs)
    }
}

/// The core slice membership node remains available on minimal rustup toolchains.
pub fn slice_contains() -> RustFunction {
    RustFunction {
        path: "std::primitive::slice::contains".into(),
        parameters: vec![
            super::Parameter { name: "self".into(), rust_type: "&self".into(), value: String::new() },
            super::Parameter { name: "x".into(), rust_type: "&T".into(), value: String::new() },
        ],
        returns: "bool".into(),
        method: true,
        docs: Documentation {
            signature: "pub fn contains(&self, x: &T) -> bool where T: PartialEq".into(),
            summary: "Returns whether the slice contains an element equal to the given value.".into(),
            url: Some("https://doc.rust-lang.org/std/primitive.slice.html#method.contains".into()),
        },
    }
}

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

pub fn load_from(root: &Path, crate_name: &str, docs_base: &str) -> Result<StandardLibrary> {
    let mut functions = Vec::new();
    let mut types = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else if let Some((kind, name)) = item_name(&path) {
                let html = fs::read_to_string(&path)?;
                let module = path
                    .parent()
                    .context("Missing rustdoc module")?
                    .strip_prefix(root)?;
                let qualified = if kind == "primitive" {
                    name.to_owned()
                } else {
                    [crate_name]
                        .into_iter()
                        .chain(module.iter().filter_map(|part| part.to_str()))
                        .chain([name])
                        .collect::<Vec<_>>()
                        .join("::")
                };
                let relative = path.strip_prefix(root)?;
                let url = format!(
                    "{docs_base}/{}",
                    relative.to_string_lossy().replace('\\', "/")
                );
                if kind == "fn" {
                    if let Some((body, meta)) = html
                        .split_once("<pre class=\"rust item-decl\"><code>")
                        .and_then(|(_, rest)| rest.split_once("</code></pre>"))
                        && !meta
                            .split("<details")
                            .next()
                            .unwrap_or_default()
                            .contains("class=\"stab unstable\"")
                        && let Some(mut node) = parse(qualified, body)
                    {
                        node.docs.summary = summary(meta);
                        node.docs.url = Some(url);
                        functions.push(node);
                    }
                } else {
                    if let Some((_, body)) = html.split_once("<main") {
                        let signature = body
                            .split_once("<pre class=\"rust item-decl\"><code>")
                            .and_then(|(_, rest)| rest.split_once("</code></pre>"))
                            .map_or_else(|| qualified.clone(), |(code, _)| plain_text(code));
                        types.insert(
                            qualified.clone(),
                            Documentation {
                                signature,
                                summary: summary(body),
                                url: Some(url.clone()),
                            },
                        );
                    }
                    if matches!(kind, "struct" | "enum")
                        || (kind == "primitive"
                            && !matches!(
                                name,
                                "array"
                                    | "slice"
                                    | "tuple"
                                    | "unit"
                                    | "pointer"
                                    | "fn"
                                    | "reference"
                                    | "never"
                            ))
                    {
                        functions.extend(methods(&qualified, &html, &url));
                    }
                }
            }
        }
    }
    functions.sort_by(|a, b| a.path.cmp(&b.path));
    functions.dedup_by(|a, b| a.path == b.path);
    Ok(StandardLibrary { functions, types })
}

fn item_name(path: &Path) -> Option<(&str, &str)> {
    let (kind, name) = path
        .file_name()?
        .to_str()?
        .strip_suffix(".html")?
        .split_once('.')?;
    matches!(
        kind,
        "fn" | "struct" | "enum" | "primitive" | "type" | "trait" | "union"
    )
    .then_some((kind, name))
}

fn methods<'a>(owner: &'a str, html: &'a str, url: &'a str) -> impl Iterator<Item = RustFunction> {
    let inherent = html
        .split_once("id=\"implementations-list\"")
        .map_or("", |(_, section)| section);
    let inherent = inherent
        .split_once("id=\"trait-implementations\"")
        .map_or(inherent, |(methods, _)| methods);
    let inherent = inherent
        .split_once("id=\"deref-methods-")
        .map_or(inherent, |(methods, _)| methods);
    inherent
        .split("<section id=\"method.")
        .skip(1)
        .filter_map(move |section| {
            let (header, meta) = section.split_once("</section>")?;
            if meta
                .split("<details")
                .next()?
                .contains("class=\"stab unstable\"")
            {
                return None;
            }
            let (_, code) = header.split_once("<h4 class=\"code-header\">")?;
            let (code, _) = code.split_once("</h4>")?;
            let anchor = header.split('"').next()?;
            let name = anchor.split('-').next()?;
            let mut node = parse(format!("{owner}::{name}"), code)?;
            node.docs.summary = summary(meta);
            node.docs.url = Some(format!("{url}#method.{anchor}"));
            Some(node)
        })
}

fn parse(path: String, html: &str) -> Option<RustFunction> {
    let declaration = plain_text(html);
    let item = syn::parse_str::<syn::ItemFn>(&format!("{declaration} {{}}")).ok()?;
    let mut function = RustFunction::from_signature(path, &item.sig)?;
    function.docs.signature = declaration.trim().to_owned();
    Some(function)
}

fn plain_text(code: &str) -> String {
    let mut text = String::new();
    let mut tag = false;
    for ch in code.chars() {
        match ch {
            '<' => tag = true,
            '>' if tag => {
                tag = false;
                text.push(' ');
            }
            ch if !tag => text.push(ch),
            _ => {}
        }
    }
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn summary(html: &str) -> String {
    let Some((_, docs)) = html.split_once("<div class=\"docblock\">") else {
        return String::new();
    };
    let paragraph = docs
        .split_once("<p>")
        .and_then(|(before, rest)| (!before.contains("</div>")).then_some(rest))
        .and_then(|rest| rest.split_once("</p>"))
        .map_or("", |(paragraph, _)| paragraph);
    plain_text(paragraph)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
