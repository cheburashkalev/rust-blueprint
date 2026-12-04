use crate::analyzer::{Position, Session, Snapshot, session::Documents};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

#[derive(Clone, Copy)]
pub(super) enum Query {
    Definition,
    Hover,
}
pub(super) enum Reply {
    Definition {
        path: PathBuf,
        source: String,
        offset: usize,
    },
    Hover(String),
}

#[derive(Default)]
pub(super) struct Analyzer {
    session: Option<Session>,
    pending: Option<mpsc::Receiver<Result<Reply>>>,
}

impl Analyzer {
    pub(super) fn snapshot(&mut self, path: &Path, source: &str) -> Result<Snapshot> {
        self.sync(path, source)?;
        Ok(self
            .session
            .as_ref()
            .context("Missing analyzer session")?
            .view
            .clone())
    }
    pub(super) fn sync(&mut self, path: &Path, source: &str) -> Result<()> {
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
            self.session = Some(Session::start_with_wake(root, detached, Arc::new(|| {}))?);
        }
        let session = self.session.as_mut().context("Missing analyzer session")?;
        session.sync(Documents::from([(
            path.clone(),
            session.view.shared_text(&path, source),
        )]))?;
        Ok(())
    }

    pub(super) fn request(
        &mut self,
        path: &Path,
        source: String,
        offset: usize,
        query: Query,
    ) -> Result<()> {
        let session = self.snapshot(path, &source)?;
        let path = path.canonicalize()?;
        let (sender, pending) = mpsc::channel();
        std::thread::Builder::new()
            .name("gpui-analyzer-query".into())
            .spawn(move || {
                let _ = sender.send(resolve(&session, &path, &source, offset, query));
            })?;
        self.pending = Some(pending);
        Ok(())
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn poll(&mut self) -> Option<Result<Reply>> {
        let result = match self.pending.as_ref()?.try_recv() {
            Ok(reply) => reply,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("Analyzer query stopped")),
        };
        self.pending = None;
        Some(result)
    }

    pub(super) fn status(&self) -> String {
        self.session
            .as_ref()
            .map_or_else(|| "Idle".into(), Session::status)
    }

    pub(super) fn restart(&mut self) {
        self.pending = None;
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

fn resolve(
    session: &Snapshot,
    path: &Path,
    source: &str,
    offset: usize,
    query: Query,
) -> Result<Reply> {
    let method = match query {
        Query::Definition => "textDocument/definition",
        Query::Hover => "textDocument/hover",
    };
    let reply = session.request(path, source, offset, method, serde_json::json!({}))?;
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
    }
}
