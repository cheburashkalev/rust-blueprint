use std::{cmp::Reverse, ops::Range};

use anyhow::{Context, Result};
use syn::{Attribute, Expr, Lit, Meta, ReturnType, Signature, spanned::Spanned};

use super::Function;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionSettings {
    pub tokio_main: bool,
    pub inputs: Vec<String>,
    pub output: String,
    pub documentation: String,
}

impl FunctionSettings {
    pub fn return_type(&self) -> Result<Option<&str>> {
        let ty = self.output.trim();
        if ty.is_empty() {
            return Ok(None);
        }
        syn::parse_str::<syn::Type>(ty).context("Invalid return type")?;
        Ok(Some(ty))
    }
}

pub(super) struct SignatureSource {
    insertion: usize,
    fn_start: usize,
    async_keyword: Option<Range<usize>>,
    tokio_attribute: Option<Range<usize>>,
    inputs: Range<usize>,
    parameters: Vec<Range<usize>>,
    variadic: Option<Range<usize>>,
    output: Range<usize>,
    result_type: Option<Range<usize>>,
    docs: Vec<(Range<usize>, String)>,
}

impl SignatureSource {
    pub(super) fn new(
        sig: &Signature,
        attrs: &[Attribute],
        insertion: usize,
        offset: usize,
    ) -> Self {
        let absolute = |range: Range<usize>| range.start + offset..range.end + offset;
        let close = sig.paren_token.span.close().byte_range().end;
        let (output, result_type) = match &sig.output {
            ReturnType::Default => (absolute(close..close), None),
            ReturnType::Type(_, ty) => (
                absolute(sig.output.span().byte_range()),
                Some(absolute(ty.span().byte_range())),
            ),
        };
        let docs = attrs
            .iter()
            .filter_map(|attr| {
                let Meta::NameValue(value) = &attr.meta else {
                    return None;
                };
                let Expr::Lit(expr) = &value.value else {
                    return None;
                };
                let Lit::Str(text) = &expr.lit else {
                    return None;
                };
                value
                    .path
                    .is_ident("doc")
                    .then(|| (absolute(attr.span().byte_range()), text.value()))
            })
            .collect();
        Self {
            insertion,
            fn_start: sig.fn_token.span.byte_range().start + offset,
            async_keyword: sig.asyncness.map(|token| absolute(token.span.byte_range())),
            tokio_attribute: attrs
                .iter()
                .find(|attr| {
                    attr.path()
                        .segments
                        .iter()
                        .map(|s| &s.ident)
                        .eq(["tokio", "main"])
                })
                .map(|attr| absolute(attr.span().byte_range())),
            inputs: absolute(
                sig.paren_token.span.open().byte_range().end
                    ..sig.paren_token.span.close().byte_range().start,
            ),
            parameters: sig
                .inputs
                .iter()
                .map(|arg| absolute(arg.span().byte_range()))
                .collect(),
            variadic: sig
                .variadic
                .as_ref()
                .map(|input| absolute(input.span().byte_range())),
            output,
            result_type,
            docs,
        }
    }
}

impl Function {
    pub fn can_choose_main_runtime(&self) -> bool {
        self.name == "main"
            && self.free
            && (self.signature.async_keyword.is_none() || self.signature.tokio_attribute.is_some())
    }

    pub fn settings(&self, source: &str) -> Result<FunctionSettings> {
        let signature = &self.signature;
        let read = |range: &Range<usize>| {
            source
                .get(range.clone())
                .map(str::to_owned)
                .context("Invalid function signature range")
        };
        Ok(FunctionSettings {
            tokio_main: signature.tokio_attribute.is_some(),
            inputs: signature
                .parameters
                .iter()
                .map(read)
                .collect::<Result<_>>()?,
            output: signature
                .result_type
                .as_ref()
                .map(read)
                .transpose()?
                .unwrap_or_default(),
            documentation: signature
                .docs
                .iter()
                .map(|(_, doc)| doc.strip_prefix(' ').unwrap_or(doc))
                .collect::<Vec<_>>()
                .join("\n"),
        })
    }

    pub fn replace_settings(
        &self,
        mut source: String,
        (original, edited): (&FunctionSettings, &FunctionSettings),
    ) -> Result<String> {
        let signature = &self.signature;
        let mut edits = Vec::new();
        if edited.tokio_main != original.tokio_main {
            anyhow::ensure!(
                self.can_choose_main_runtime(),
                "Runtime selection requires a main entry point"
            );
            if edited.tokio_main {
                edits.push((signature.fn_start..signature.fn_start, "async ".into()));
                let newline = if source.contains("\r\n") {
                    "\r\n"
                } else {
                    "\n"
                };
                edits.push((
                    signature.insertion..signature.insertion,
                    format!("#[tokio::main]{newline}"),
                ));
            } else {
                for range in [&signature.async_keyword, &signature.tokio_attribute]
                    .into_iter()
                    .flatten()
                {
                    let mut range = range.clone();
                    let tail = source
                        .get(range.end..)
                        .context("Invalid main signature range")?;
                    range.end += if tail.starts_with("\r\n") {
                        2
                    } else {
                        usize::from(tail.starts_with([' ', '\n']))
                    };
                    edits.push((range, String::new()));
                }
            }
        }
        if edited.inputs != original.inputs {
            edited.entry_inputs()?;
            let mut params = edited
                .inputs
                .iter()
                .map(|input| input.trim())
                .collect::<Vec<_>>();
            if let Some(range) = &signature.variadic {
                params.push(
                    source
                        .get(range.clone())
                        .context("Invalid variadic parameter range")?,
                );
            }
            let inputs = params.join(", ");
            syn::parse_str::<Signature>(&format!("fn inputs({inputs})"))
                .context("Invalid function inputs. Use a Rust parameter such as value: i64")?;
            edits.push((signature.inputs.clone(), inputs));
        }
        if edited.output != original.output {
            let output = if let Some(ty) = edited.return_type()? {
                let leading = if signature.output.is_empty() { " " } else { "" };
                let trailing = source
                    .get(signature.output.end..)
                    .filter(|tail| !tail.starts_with(';') && !tail.starts_with(char::is_whitespace))
                    .map_or("", |_| " ");
                format!("{leading}-> {ty}{trailing}")
            } else {
                String::new()
            };
            edits.push((signature.output.clone(), output));
        }
        if edited.documentation != original.documentation {
            let preserve_newline = |range: &Range<usize>| {
                let mut range = range.clone();
                let tail = range.end.saturating_sub(1)..range.end.saturating_add(1);
                if source.as_bytes().get(tail) == Some(b"\r\n") {
                    range.end -= 1;
                }
                range
            };
            let insertion = signature
                .docs
                .first()
                .map_or(signature.insertion, |(range, _)| range.start);
            let prefix = source
                .get(..insertion)
                .context("Invalid documentation range")?;
            let indent = prefix.rsplit('\n').next().unwrap_or_default();
            let indent = &indent[..indent.len() - indent.trim_start_matches([' ', '\t']).len()];
            let newline = if source.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let mut docs = edited
                .documentation
                .lines()
                .map(|line| {
                    if line.is_empty() {
                        "///".into()
                    } else {
                        format!("/// {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join(&format!("{newline}{indent}"));
            let mut range = insertion..insertion;
            if let Some((first, _)) = signature.docs.first() {
                range = preserve_newline(first);
                edits.extend(
                    signature
                        .docs
                        .iter()
                        .skip(1)
                        .map(|(range, _)| (preserve_newline(range), String::new())),
                );
            }
            if !docs.is_empty()
                && (range.is_empty()
                    || !source
                        .get(range.end..)
                        .is_some_and(|tail| tail.starts_with(['\n', '\r'])))
            {
                docs.push_str(newline);
                docs.push_str(indent);
            }
            edits.push((range, docs));
        }
        edits.sort_by_key(|(range, _)| Reverse(range.start));
        for (range, text) in edits {
            source
                .get(range.clone())
                .context("Invalid function edit range")?;
            source.replace_range(range, &text);
        }
        Ok(source)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Functions;
    use anyhow::Result;

    #[test]
    fn switching_main_runtime_preserves_docs_attributes_and_line_endings() -> Result<()> {
        let source = "/// Launch the app.\r\n#[allow(unused)]\r\nfn main() {}\r\n";
        let functions = Functions::parse(source)?;
        let main = &functions.items[0];
        let sync = main.settings(source)?;
        let mut runtime = sync.clone();
        runtime.tokio_main = true;
        let enabled = main.replace_settings(source.to_owned(), (&sync, &runtime))?;
        assert!(enabled.contains("#[tokio::main]\r\n"));
        let configured = enabled.replace(
            "#[tokio::main]",
            "#[tokio::main(flavor = \"current_thread\")]",
        );
        let parsed = Functions::parse(&configured)?;
        let main = &parsed.items[0];
        assert_eq!(main.settings(&configured)?, runtime);
        let disabled = main.replace_settings(configured, (&runtime, &sync))?;
        assert_eq!(disabled, source);
        Ok(())
    }
}
