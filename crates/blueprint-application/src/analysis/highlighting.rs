//! Semantic classifications for one immutable editor snapshot.
use crate::analyzer::Snapshot;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Keyword,
    Primitive,
    Type,
    Trait,
    Variant,
    Generic,
    Module,
    Field,
    Function,
    Macro,
    Local,
    Parameter,
    Constant,
    Attribute,
    Lifetime,
    Escape,
    Number,
    String,
    Comment,
    Operator,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub bytes: Range<usize>,
    pub role: Role,
    pub mutable: bool,
}

pub fn symbols(snapshot: &Snapshot) -> Result<Vec<Symbol>> {
    let doc = snapshot.stamp();
    let result = snapshot.request(
        &doc.path,
        &doc.text,
        0,
        "textDocument/semanticTokens/full",
        json!({}),
    )?;
    decode(&doc.text, &result)
}

fn classify(kind: &str, constant: bool) -> Option<Role> {
    use Role::*;
    Some(match kind {
        "namespace" | "toolModule" => Module,
        "type" | "struct" | "class" | "enum" | "typeAlias" | "union" => Type,
        "typeParameter" => Generic,
        "builtinType" => Primitive,
        "interface" | "trait" => Trait,
        "property" => Field,
        "enumMember" => Variant,
        "function" | "method" => Function,
        "macro" | "deriveMacro" | "procMacro" => Macro,
        "parameter" => Parameter,
        "variable" if constant => Constant,
        "variable" => Local,
        "const" | "static" => Constant,
        "decorator" | "attribute" | "derive" => Attribute,
        "lifetime" | "label" => Lifetime,
        "escapeSequence" | "formatSpecifier" => Escape,
        "boolean" | "keyword" | "selfKeyword" | "selfTypeKeyword" | "modifier" => Keyword,
        _ => return None,
    })
}

/// Advance from the previous token start, without rescanning long lines. Reject
/// indices within surrogate pairs or beyond the current physical line.
fn advance(text: &str, start: usize, units: usize) -> Result<usize> {
    let mut rest = units;
    let mut pos = start;
    for ch in text[start..].chars() {
        if rest == 0 {
            break;
        }
        ensure!(!matches!(ch, '\n' | '\r'), "Token crosses a line break");
        rest = rest
            .checked_sub(ch.len_utf16())
            .context("Invalid UTF-16 boundary")?;
        pos += ch.len_utf8();
    }
    ensure!(rest == 0, "Token outside document");
    Ok(pos)
}

fn decode(source: &str, result: &Value) -> Result<Vec<Symbol>> {
    let legend = &result["legend"];
    let kinds = legend["tokenTypes"]
        .as_array()
        .context("No semantic legend")?;
    let flags = legend["tokenModifiers"]
        .as_array()
        .context("No modifiers")?;
    let mask = |name: &str| {
        flags
            .iter()
            .take(32)
            .position(|f| f == name)
            .map_or(0, |i| 1usize << i)
    };
    let mutable = mask("mutable");
    let constant = mask("constant") | mask("static");
    let data = result["data"].as_array().context("No semantic tokens")?;
    ensure!(data.len() % 5 == 0, "Incomplete semantic token");
    let starts = crate::project::SourceLocation::line_starts(source);
    let mut line = 0usize;
    let mut start = 0;
    let mut out = Vec::new();
    for token in data.chunks_exact(5) {
        let num = |i: usize| -> Result<usize> {
            Ok(usize::try_from(
                token[i].as_u64().context("Invalid token")?,
            )?)
        };
        let delta = num(0)?;
        if delta != 0 {
            line = line.checked_add(delta).context("Invalid line delta")?;
            start = *starts.get(line).context("Token outside document")?;
        }
        start = advance(source, start, num(1)?)?;
        let end = advance(source, start, num(2)?)?;
        let Some(kind) = kinds.get(num(3)?).and_then(Value::as_str) else {
            continue;
        };
        let modifiers = num(4)?;
        if start < end
            && let Some(role) = classify(kind, modifiers & constant != 0)
        {
            out.push(Symbol {
                bytes: start..end,
                role,
                mutable: modifiers & mutable != 0,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_server_legend_utf16_deltas_and_modifiers() {
        let text = "🦀 я x\r\n  RED";
        let mut reply = json!({"legend":{"tokenTypes":["variable","parameter"],"tokenModifiers":["constant","mutable"]},
            "data":[0,3,1,1,0, 0,2,1,0,2, 1,2,3,0,1]});
        let rows = decode(text, &reply).unwrap();
        assert_eq!(
            rows.iter()
                .map(|s| (&text[s.bytes.clone()], s.role, s.mutable))
                .collect::<Vec<_>>(),
            [
                ("я", Role::Parameter, false),
                ("x", Role::Local, true),
                ("RED", Role::Constant, false)
            ]
        );
        reply["data"][1] = json!(1);
        assert!(decode(text, &reply).is_err());
        reply["data"] = json!([0, 0, 200, 0, 0]);
        assert!(decode(text, &reply).is_err());
    }
}
