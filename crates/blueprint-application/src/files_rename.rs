use super::Edit;
use crate::ports::DocumentStore;
use anyhow::{Context, Result, ensure};
use reqwest::Url;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};

pub(super) fn plan(
    documents_store: &dyn DocumentStore,
    session: &crate::analyzer::Snapshot,
    path: &Path,
    source: &str,
    offset: usize,
    name: &str,
) -> Result<Vec<Edit>> {
    // Snapshot the on-disk content of every file the analyzer might edit, so a
    // concurrent write is detected by content rather than by a wall-clock mtime
    // comparison (which is racy: a save landing between the request and the
    // check would false-positive even though the bytes are unchanged).
    let before_request = session.snapshot_docs();
    let edit = session.request(
        path,
        source,
        offset,
        "textDocument/rename",
        json!({"newName": name}),
    )?;
    let mut documents = std::collections::BTreeMap::new();
    if let Some(changes) = edit["documentChanges"].as_array() {
        for change in changes {
            let uri = change["textDocument"]["uri"]
                .as_str()
                .context("Unexpected resource operation during symbol rename")?;
            ensure!(
                documents.insert(uri, &change["edits"]).is_none(),
                "Duplicate document edit"
            );
        }
    } else if let Some(changes) = edit["changes"].as_object() {
        documents.extend(changes.iter().map(|(key, value)| (key.as_str(), value)));
    }
    ensure!(
        !documents.is_empty(),
        "No references found for this declaration"
    );
    let mut edits = Vec::new();
    for (uri, changes) in documents {
        let target: PathBuf = Url::parse(uri)?
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("Invalid source URI"))?;
        let target = documents_store.canonicalize(&target)?;
        ensure!(
            target.starts_with(&session.root),
            "Rename would edit a file outside the project: {}",
            target.display()
        );
        let before = String::from_utf8(documents_store.read(&target)?)?;
        // The analyzer planned its edits against the content it last saw. If
        // the file now differs from what the analyzer analyzed, the rename
        // would clobber newer bytes — report it instead of guessing.
        if let Some(analyzed) = before_request.get(&target) {
            ensure!(
                analyzed == &before,
                "{} changed during analysis. Try again.",
                target.display()
            );
        }
        if target == path {
            ensure!(before == source, "Source changed on disk");
        }
        let after = apply_changes(&before, serde_json::from_value(changes.clone())?)?;
        edits.push(Edit {
            path: target,
            before,
            after,
        });
    }
    ensure!(
        edits
            .iter()
            .any(|edit| edit.path == path && edit.before != edit.after),
        "Analyzer could not resolve this declaration"
    );
    Ok(edits)
}

use crate::analyzer::Position;
#[derive(Deserialize)]
struct Range {
    start: Position,
    end: Position,
}
#[derive(Deserialize)]
struct TextEdit {
    range: Range,
    #[serde(rename = "newText")]
    text: String,
}

pub fn apply_text_edits(before: &str, edits: serde_json::Value) -> Result<String> {
    apply_changes(before, serde_json::from_value(edits)?)
}

fn apply_changes(before: &str, changes: Vec<TextEdit>) -> Result<String> {
    let lines = crate::project::SourceLocation::line_starts(before);
    let offset = |pos: Position| pos.offset(before, &lines);
    let mut ranges = changes
        .into_iter()
        .map(|edit| {
            Ok((
                offset(edit.range.start)?,
                offset(edit.range.end)?,
                edit.text,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    ranges.sort_by_key(|(start, end, _)| (*start, *end));
    let mut after = before.to_owned();
    let mut limit = after.len();
    for (start, end, text) in ranges.into_iter().rev() {
        ensure!(start <= end && end <= limit, "Overlapping rename edits");
        after.replace_range(start..end, &text);
        limit = start;
    }
    Ok(after)
}
