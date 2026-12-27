use anyhow::{Context, Result};
use blueprint_domain::rust_nodes::{Documentation, RustFunction, standard::StandardLibrary};
use std::{collections::BTreeMap, path::Path};

/// Builds a library from rustdoc items supplied by a platform adapter.
pub struct IndexBuilder<'a> {
    crate_name: &'a str,
    docs_base: &'a str,
    functions: Vec<RustFunction>,
    types: BTreeMap<String, Documentation>,
}

impl<'a> IndexBuilder<'a> {
    pub fn new(crate_name: &'a str, docs_base: &'a str) -> Self {
        Self {
            crate_name,
            docs_base,
            functions: Vec::new(),
            types: BTreeMap::new(),
        }
    }

    /// The adapter reads only recognized rustdoc item files.
    pub fn push(
        &mut self,
        relative: &Path,
        read_html: impl FnOnce() -> Result<String>,
    ) -> Result<()> {
        let Some((kind, name)) = item_name(relative) else {
            return Ok(());
        };
        let html = read_html()?;
        let module = relative.parent().context("Missing rustdoc module")?;
        let qualified = if kind == "primitive" {
            name.to_owned()
        } else {
            [self.crate_name]
                .into_iter()
                .chain(module.iter().filter_map(|part| part.to_str()))
                .chain([name])
                .collect::<Vec<_>>()
                .join("::")
        };
        let url = format!(
            "{}/{}",
            self.docs_base,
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
                self.functions.push(node);
            }
        } else {
            if let Some((_, body)) = html.split_once("<main") {
                let signature = body
                    .split_once("<pre class=\"rust item-decl\"><code>")
                    .and_then(|(_, rest)| rest.split_once("</code></pre>"))
                    .map_or_else(|| qualified.clone(), |(code, _)| plain_text(code));
                self.types.insert(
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
                self.functions.extend(methods(&qualified, &html, &url));
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> StandardLibrary {
        self.functions.sort_by(|a, b| a.path.cmp(&b.path));
        self.functions.dedup_by(|a, b| a.path == b.path);
        StandardLibrary {
            functions: self.functions,
            types: self.types,
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_library_from_relative_items_without_filesystem_io() -> Result<()> {
        let mut index = IndexBuilder::new("alias", "https://example.invalid/docs");
        index.push(Path::new("index.html"), || anyhow::bail!("not a Rust item"))?;
        let item = Path::new("nested").join("fn.answer.html");
        for _ in 0..2 {
            index.push(&item, || {
                Ok(String::from(
                    r#"<pre class="rust item-decl"><code>pub fn answer() -> i64</code></pre>"#,
                ))
            })?;
        }
        let library = index.finish();
        assert_eq!(library.functions.len(), 1);
        let function = &library.functions[0];
        assert_eq!(function.path, "alias::nested::answer");
        assert_eq!(
            function.docs.url.as_deref(),
            Some("https://example.invalid/docs/nested/fn.answer.html"),
        );
        Ok(())
    }
}
