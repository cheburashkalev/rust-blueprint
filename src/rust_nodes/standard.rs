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
    let root = PathBuf::from(sysroot.trim()).join("share/doc/rust/html/std");
    ensure!(
        root.is_dir(),
        "Install the standard library docs with rustup component add rust-docs"
    );
    load_from(&root, "std", "https://doc.rust-lang.org/std")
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
