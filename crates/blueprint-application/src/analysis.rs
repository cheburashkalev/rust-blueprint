pub mod diagnostics;
pub mod highlighting;
pub mod local_usage;
pub mod references;

use super::checks::Phase;
use crate::analyzer::{
    Position, Session, Snapshot,
    session::{Documents, Stamp, StdSourcePath},
};
use crate::ports::DocumentStore;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

#[derive(Clone, Copy)]
pub enum Query {
    Definition,
    Hover,
    References,
}
pub enum Reply {
    Definition {
        path: PathBuf,
        source: String,
        offset: usize,
    },
    Hover(String),
    References(Vec<ReferenceLocation>),
}

pub struct ReferenceLocation {
    pub path: PathBuf,
    pub offset: usize,
}

/// A query belongs to a specific document snapshot and byte offset.
struct Running {
    receiver: mpsc::Receiver<Result<Reply>>,
    stamp: Stamp,
}

#[derive(Default)]
pub struct Analyzer {
    connect: Option<crate::analyzer::session::Connect>,
    documents: Option<&'static dyn DocumentStore>,
    std_source_path: Option<StdSourcePath>,
    session: Option<Session>,
    running: Option<Running>,
    pub phase: Phase,
    /// Full identity of the document currently presented to the analyzer.
    current: Option<Stamp>,
}

impl Analyzer {
    pub fn new(
        connect: crate::analyzer::session::Connect,
        documents: &'static dyn DocumentStore,
        std_source_path: StdSourcePath,
    ) -> Self {
        Self {
            connect: Some(connect),
            documents: Some(documents),
            std_source_path: Some(std_source_path),
            ..Self::default()
        }
    }
    /// Sync the analyzer with `source` at `revision`, then return a snapshot
    /// stamped with that revision. Callers compare the stamp against the live
    /// document before using a result.
    pub fn snapshot(&mut self, path: &Path, source: &str, revision: u64) -> Result<Snapshot> {
        self.sync(path, source, revision)?;
        Ok(self
            .session
            .as_ref()
            .context("Missing analyzer session")?
            .view
            .clone()
            .with_std_source_path(self.std_source_path))
    }
    pub fn sync(&mut self, path: &Path, source: &str, revision: u64) -> Result<()> {
        self.sync_document(path, source, revision).inspect_err(|_| {
            self.running = None;
            self.phase = Phase::Failed;
        })
    }
    fn sync_document(&mut self, path: &Path, source: &str, revision: u64) -> Result<()> {
        let documents = self.documents.context("No analyzer document store")?;
        let path = documents.canonicalize(path)?;
        let cargo = path
            .ancestors()
            .find(|p| documents.is_file(&p.join("Cargo.toml")));
        let root = cargo
            .or_else(|| path.parent())
            .context("Missing source directory")?
            .to_owned();
        let detached = cargo.is_none().then(|| path.clone());
        if self
            .session
            .as_ref()
            .is_none_or(|session| session.root != root || session.detached != detached)
        {
            self.session = Some(Session::start_with_wake(
                self.connect.context("No analyzer provider")?,
                root,
                detached,
                Arc::new(|| {}),
            )?);
        }
        let session = self.session.as_mut().context("Missing analyzer session")?;
        let text = session.view.shared_text(&path, source);
        session.sync_with_revision(Documents::from([(path, text)]), revision)?;
        let stamp = session.view.stamp().clone();
        if self.current.as_ref() != Some(&stamp) && self.phase != Phase::Idle {
            self.invalidate();
        }
        self.current = Some(stamp);
        Ok(())
    }

    /// Issue a query against the live source. Old offsets cannot be reused after edits.
    pub fn request(
        &mut self,
        path: &Path,
        source: String,
        offset: usize,
        query: Query,
        revision: u64,
    ) -> Result<()> {
        self.running = None;
        let session = self.snapshot(path, &source, revision)?;
        self.phase = Phase::Failed;
        let documents = self.documents.context("No analyzer document store")?;
        let stamp = self
            .current
            .clone()
            .context("Missing analyzer document snapshot")?;
        let (sender, receiver) = mpsc::channel();
        let worker_path = stamp.path.clone();
        let worker_source = source;
        std::thread::Builder::new()
            .name("blueprint-analyzer-query".into())
            .spawn(move || {
                let _ = sender.send(resolve(
                    documents,
                    &session,
                    &worker_path,
                    &worker_source,
                    offset,
                    query,
                ));
            })?;
        self.running = Some(Running { receiver, stamp });
        self.phase = Phase::Checking;
        Ok(())
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub fn invalidate(&mut self) {
        self.running = None;
        self.phase.invalidate();
    }
    pub fn poll(&mut self) -> Option<Result<Reply>> {
        let running = self.running.as_ref()?;
        if self.current.as_ref() != Some(&running.stamp) {
            self.invalidate();
            return None;
        }
        let result = match running.receiver.try_recv() {
            Ok(reply) => reply,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("Analyzer query stopped")),
        };
        self.running = None;
        self.phase = if result.is_ok() {
            Phase::Passed
        } else {
            Phase::Failed
        };
        Some(result)
    }

    pub fn status(&self) -> String {
        self.session
            .as_ref()
            .map_or_else(|| "Idle".into(), Session::status)
    }

    pub fn restart(&mut self) {
        self.running = None;
        self.phase = Phase::Idle;
        self.session = None;
        self.current = None;
    }
}

#[derive(Deserialize)]
struct Location {
    #[serde(alias = "targetUri")]
    uri: String,
    #[serde(alias = "targetSelectionRange")]
    range: Range,
}
#[derive(Deserialize)]
struct Range {
    start: Position,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Locations {
    Many(Vec<Location>),
    One(Location),
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Marked {
    Text(String),
    Content { value: String },
}
impl Marked {
    fn text(self) -> String {
        match self {
            Self::Text(text) | Self::Content { value: text } => text,
        }
    }
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Contents {
    Many(Vec<Marked>),
    One(Marked),
}
#[derive(Deserialize)]
struct Hover {
    contents: Contents,
}

pub(crate) fn resolve(
    documents: &dyn DocumentStore,
    session: &Snapshot,
    path: &Path,
    source: &str,
    offset: usize,
    query: Query,
) -> Result<Reply> {
    let method = match query {
        Query::Definition => "textDocument/definition",
        Query::Hover => "textDocument/hover",
        Query::References => "textDocument/references",
    };
    let params = if matches!(query, Query::References) {
        serde_json::json!({"context": {"includeDeclaration": false}})
    } else {
        serde_json::json!({})
    };
    let reply = session.request(path, source, offset, method, params)?;
    match query {
        Query::Hover => {
            let hover: Option<Hover> = serde_json::from_value(reply)?;
            let hover = hover.context("No hover information at this location")?;
            let text = match hover.contents {
                Contents::One(text) => text.text(),
                Contents::Many(parts) => parts
                    .into_iter()
                    .map(Marked::text)
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            };
            Ok(Reply::Hover(text))
        }
        Query::Definition => {
            let locations: Option<Locations> = serde_json::from_value(reply)?;
            let location = match locations
                .context("No source definition found; standard library definitions need rust-src")?
            {
                Locations::One(location) => location,
                Locations::Many(mut locations) => {
                    if locations.len() > 1 {
                        bail!("Several implementations match this call");
                    }
                    locations.pop().context("No source definition found")?
                }
            };
            let target = reqwest::Url::parse(&location.uri)?
                .to_file_path()
                .map_err(|_| anyhow::anyhow!("Definition is not a local file"))?;
            let target = documents.canonicalize(&target)?;
            let text = if target == path {
                source.to_owned()
            } else if let Some(text) = session.text(&target) {
                text.to_owned()
            } else {
                String::from_utf8(documents.read(&target)?)?
            };
            let lines = crate::project::SourceLocation::line_starts(&text);
            let offset = location.range.start.offset(&text, &lines)?;
            Ok(Reply::Definition {
                path: target,
                source: text,
                offset,
            })
        }
        Query::References => {
            let locations: Option<Vec<Location>> = serde_json::from_value(reply)?;
            let mut references = Vec::new();
            for location in locations.unwrap_or_default() {
                let target = reqwest::Url::parse(&location.uri)?
                    .to_file_path()
                    .map_err(|_| anyhow::anyhow!("Reference is not a local file"))?;
                let target = documents.canonicalize(&target).unwrap_or(target);
                let text = if target == path {
                    source.to_owned()
                } else if let Some(text) = session.text(&target) {
                    text.to_owned()
                } else {
                    String::from_utf8(documents.read(&target)?)?
                };
                let lines = crate::project::SourceLocation::line_starts(&text);
                let offset = location.range.start.offset(&text, &lines)?;
                references.push(ReferenceLocation {
                    path: target,
                    offset,
                });
            }
            references.sort_by(|a, b| (&a.path, a.offset).cmp(&(&b.path, b.offset)));
            references.dedup_by(|a, b| a.path == b.path && a.offset == b.offset);
            Ok(Reply::References(references))
        }
    }
}

#[cfg(test)]
#[test]
fn bp103_old_revision_document_and_same_revision_edit_drop_late_answers() {
    let request = Stamp {
        path: PathBuf::from("main.rs"),
        revision: 1,
        text: "fn main() {}".into(),
    };
    for (current, accepted) in [
        (request.clone(), true),
        (
            Stamp {
                path: PathBuf::from("other.rs"),
                ..request.clone()
            },
            false,
        ),
        (
            Stamp {
                revision: 2,
                ..request.clone()
            },
            false,
        ),
        (
            Stamp {
                text: "fn main() { f(); }".into(),
                ..request.clone()
            },
            false,
        ),
    ] {
        let (sender, receiver) = mpsc::channel();
        let mut analyzer = Analyzer {
            current: Some(current),
            running: Some(Running {
                receiver,
                stamp: request.clone(),
            }),
            phase: Phase::Checking,
            ..Default::default()
        };
        assert!(sender.send(Ok(Reply::Hover("old".into()))).is_ok());
        assert_eq!(analyzer.poll().is_some(), accepted);
        assert_eq!(
            analyzer.phase,
            if accepted {
                Phase::Passed
            } else {
                Phase::Stale
            }
        );
        assert!(!analyzer.busy());
    }
}
