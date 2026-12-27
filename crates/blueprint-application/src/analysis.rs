use super::checks::Phase;
use crate::analyzer::{Position, Session, Snapshot, session::Documents};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{
    fs,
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
    /// The document revision the query was issued against.
    revision: u64,
}

#[derive(Default)]
pub struct Analyzer {
    connect: Option<crate::analyzer::session::Connect>,
    session: Option<Session>,
    running: Option<Running>,
    pub phase: Phase,
    /// The revision the caller most recently reported for the open document.
    current_revision: u64,
}

impl Analyzer {
    pub fn new(connect: crate::analyzer::session::Connect) -> Self {
        Self {
            connect: Some(connect),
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
            .clone())
    }
    pub fn sync(&mut self, path: &Path, source: &str, revision: u64) -> Result<()> {
        self.sync_document(path, source, revision).inspect_err(|_| {
            self.running = None;
            self.phase = Phase::Failed;
        })
    }
    fn sync_document(&mut self, path: &Path, source: &str, revision: u64) -> Result<()> {
        let path = path.canonicalize()?;
        let cargo = path.ancestors().find(|p| p.join("Cargo.toml").is_file());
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
        self.current_revision = revision;
        let session = self.session.as_mut().context("Missing analyzer session")?;
        let changed = session.sync_with_revision(
            Documents::from([(path.clone(), session.view.shared_text(&path, source))]),
            revision,
        )?;
        if changed && self.phase != Phase::Idle {
            self.invalidate();
        }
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
        let path = path.canonicalize()?;
        let (sender, receiver) = mpsc::channel();
        let worker_path = path;
        let worker_source = source;
        std::thread::Builder::new()
            .name("blueprint-analyzer-query".into())
            .spawn(move || {
                let _ = sender.send(resolve(
                    &session,
                    &worker_path,
                    &worker_source,
                    offset,
                    query,
                ));
            })?;
        self.running = Some(Running { receiver, revision });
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
        if running.revision != self.current_revision {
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

pub fn resolve(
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
                .map_err(|_| anyhow::anyhow!("Definition is not a local file"))?
                .canonicalize()?;
            let text = if target == path {
                source.to_owned()
            } else if let Some(text) = session.text(&target) {
                text.to_owned()
            } else {
                fs::read_to_string(&target)?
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
                let text = if target == path {
                    source.to_owned()
                } else if let Some(text) = session.text(&target) {
                    text.to_owned()
                } else {
                    fs::read_to_string(&target)?
                };
                let lines = crate::project::SourceLocation::line_starts(&text);
                let offset = location.range.start.offset(&text, &lines)?;
                references.push(ReferenceLocation {
                    path: target.canonicalize().unwrap_or(target),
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
fn bp103_old_revision_and_same_revision_edit_drop_late_answers() {
    for edit in [false, true] {
        let (sender, receiver) = mpsc::channel();
        let mut analyzer = Analyzer {
            current_revision: if edit { 1 } else { 2 },
            running: Some(Running {
                receiver,
                revision: 1,
            }),
            phase: Phase::Checking,
            ..Default::default()
        };
        if edit {
            analyzer.invalidate();
            assert!(sender.send(Ok(Reply::Hover("old".into()))).is_err());
        } else {
            assert!(sender.send(Ok(Reply::Hover("old".into()))).is_ok());
        }
        assert!(analyzer.poll().is_none());
        assert_eq!(analyzer.phase, Phase::Stale);
        assert!(!analyzer.busy());
    }
}
