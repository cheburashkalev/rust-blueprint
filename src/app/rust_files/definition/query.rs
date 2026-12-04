use super::super::analyzer;
use super::{NodeId, Target};
use anyhow::{Context, Result, bail};
use reqwest::Url;
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) enum Query {
    File {
        path: PathBuf,
        source: String,
        offset: usize,
    },
    Blueprint {
        modules: String,
        path: String,
    },
}

impl Query {
    pub(super) fn run(self, method: String, session: &analyzer::Snapshot) -> Result<Target> {
        match self {
            Self::File {
                path,
                source,
                offset,
            } => resolve(session, &path, source, offset, method),
            Self::Blueprint { path, modules } => {
                let source = format!("{modules}fn main() {{ let _ = {path}; }}");
                let offset =
                    modules.len() + "fn main() { let _ = ".len() + path.len() - method.len();
                resolve(
                    session,
                    &session.root.join("src/main.rs"),
                    source,
                    offset,
                    method,
                )
            }
        }
    }
}

pub(super) fn call_offset(
    code: &str,
    spans: &crate::compiler::NodeSpans,
    id: NodeId,
    method: &str,
) -> Option<usize> {
    for (range, _) in spans.entries().filter(|(_, node)| *node == id) {
        let code = code.get(range.clone())?;
        let mut offset = 0;
        use rustc_lexer::TokenKind;
        for token in rustc_lexer::tokenize(code) {
            let start = offset;
            offset += token.len;
            if &code[start..offset] != method {
                continue;
            }
            // In run::run::<T>(), the first "run" is a module.
            let mut after = rustc_lexer::tokenize(&code[offset..])
                .map(|token| token.kind)
                .filter(|kind| {
                    !matches!(
                        kind,
                        TokenKind::Whitespace
                            | TokenKind::LineComment
                            | TokenKind::BlockComment { .. }
                    )
                });
            let call = match after.next() {
                Some(TokenKind::OpenParen) => true,
                Some(TokenKind::Colon) => {
                    after.next() == Some(TokenKind::Colon) && after.next() == Some(TokenKind::Lt)
                }
                _ => false,
            };
            let position = range.start + start;
            if call && spans.node_at(position) == Some(id) {
                return Some(position);
            }
        }
    }
    None
}

#[derive(Deserialize)]
struct Location {
    #[serde(rename = "targetUri")]
    uri: String,
    #[serde(rename = "targetSelectionRange")]
    selection: Range,
    #[serde(rename = "targetRange")]
    range: Range,
}
#[derive(Deserialize)]
struct Range {
    start: analyzer::Position,
    end: analyzer::Position,
}
fn resolve(
    session: &analyzer::Snapshot,
    path: &Path,
    source: String,
    offset: usize,
    method: String,
) -> Result<Target> {
    let reply = session.request(
        path,
        &source,
        offset,
        "textDocument/definition",
        serde_json::json!({}),
    )?;
    let location = match reply.as_array() {
        Some(items) if items.len() > 1 => bail!("Several implementations match {method}"),
        Some(items) => items.first(),
        None => (!reply.is_null()).then_some(&reply),
    }.with_context(|| format!("No source definition found for {method}. Standard library source requires the rust-src component."))?;
    let location: Location = serde_json::from_value(location.clone())?;
    let target = Url::parse(&location.uri)?
        .to_file_path()
        .map_err(|_| anyhow::anyhow!("No local source file for {method}"))?
        .canonicalize()?;
    let source = if target == path {
        source
    } else if let Some(text) = session.text(&target) {
        text.to_owned()
    } else {
        fs::read_to_string(&target)?
    };
    let lines = crate::project::SourceLocation::line_starts(&source);
    let offset = location.selection.start.offset(&source, &lines)?;
    let range = location.range.start.offset(&source, &lines)?
        ..location.range.end.offset(&source, &lines)?;
    Ok(Target {
        path: target,
        source,
        offset,
        range,
        method,
    })
}
