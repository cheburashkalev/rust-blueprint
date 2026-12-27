use super::*;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

/// Resolve a canonical analyzer target to its path relative to the Rust standard library.
pub type StdSourcePath = fn(&Path) -> Option<PathBuf>;

pub type Documents = BTreeMap<PathBuf, Arc<str>>;
pub type Query = (usize, String, Value);
pub trait AnalyzerConnection {
    fn idle(&mut self) -> Result<()>;
    fn sync(&mut self, docs: &Documents) -> Result<()>;
    fn query(&mut self, path: &Path, source: &Arc<str>, queries: &[Query]) -> Result<Vec<Value>>;
    fn pid(&self) -> u32;
}
pub type Connect =
    fn(&Path, Option<&Path>, Arc<AtomicBool>, &Documents) -> Result<Box<dyn AnalyzerConnection>>;
enum Work {
    Sync(Arc<Documents>),
    Query {
        docs: Arc<Documents>,
        path: PathBuf,
        source: Arc<str>,
        queries: Vec<Query>,
        reply: mpsc::Sender<Result<Vec<Value>>>,
    },
    Stop,
    Pid(mpsc::Sender<Option<u32>>),
}

/// An opaque token identifying one exact document state (path + content +
/// revision). A snapshot carries the token it was taken at; before applying a
/// query result the caller compares the token against the document's current
/// one and discards the answer when it no longer matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub path: PathBuf,
    pub revision: u64,
    pub text: Arc<str>,
}

#[derive(Clone)]
pub struct Snapshot {
    pub root: PathBuf,
    tx: mpsc::Sender<Work>,
    docs: Arc<Documents>,
    stamp: Arc<Stamp>,
    std_source_path: Option<StdSourcePath>,
}
impl Snapshot {
    pub(crate) fn with_std_source_path(mut self, lookup: Option<StdSourcePath>) -> Self {
        self.std_source_path = lookup;
        self
    }

    pub fn std_source_path(&self, path: &Path) -> Option<PathBuf> {
        self.std_source_path?(path)
    }

    /// The exact document state this snapshot was taken from. Callers hold it
    /// and compare against the live document before using a result.
    pub fn stamp(&self) -> &Stamp {
        &self.stamp
    }
    pub fn shared_text(&self, path: &Path, text: &str) -> Arc<str> {
        self.docs
            .get(path)
            .filter(|s| s.as_ref() == text)
            .cloned()
            .unwrap_or_else(|| text.into())
    }
    pub fn text(&self, path: &Path) -> Option<&str> {
        self.docs.get(path).map(AsRef::as_ref)
    }
    /// A copy of every document the analyzer currently has loaded. Callers use
    /// this to detect that a file changed between planning and applying edits,
    /// by content rather than by mtime.
    pub fn snapshot_docs(&self) -> std::collections::BTreeMap<PathBuf, String> {
        self.docs
            .iter()
            .map(|(path, text)| (path.clone(), text.to_string()))
            .collect()
    }
    pub fn request(
        &self,
        path: &Path,
        source: &str,
        offset: usize,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        self.request_many(path, source, &[(offset, method, params)])?
            .pop()
            .context("Missing analyzer response")
    }
    pub fn request_many(
        &self,
        path: &Path,
        source: &str,
        queries: &[(usize, &str, Value)],
    ) -> Result<Vec<Value>> {
        let (reply, rx) = mpsc::channel();
        let source = self
            .docs
            .get(path)
            .filter(|s| s.as_ref() == source)
            .cloned()
            .unwrap_or_else(|| source.into());
        let queries = queries
            .iter()
            .map(|(n, m, p)| (*n, (*m).into(), p.clone()))
            .collect();
        self.tx
            .send(Work::Query {
                docs: self.docs.clone(),
                path: path.into(),
                source,
                queries,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("Analyzer session closed"))?;
        rx.recv().context("Analyzer session closed")?
    }
}

pub struct Session {
    pub root: PathBuf,
    pub detached: Option<PathBuf>,
    pub view: Snapshot,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
}

impl Session {
    pub fn process_id(&self) -> Result<u32> {
        let (tx, rx) = mpsc::channel();
        self.view
            .tx
            .send(Work::Pid(tx))
            .map_err(|_| anyhow::anyhow!("session closed"))?;
        rx.recv_timeout(Duration::from_secs(10))?
            .context("process stopped")
    }

    pub fn start_with_wake(
        connect: Connect,
        root: PathBuf,
        detached: Option<PathBuf>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new("Starting".to_owned()));
        let session = Self {
            root: root.clone(),
            detached: detached.clone(),
            view: Snapshot {
                root: root.clone(),
                tx,
                docs: Default::default(),
                std_source_path: None,
                stamp: Arc::new(Stamp {
                    path: PathBuf::new(),
                    revision: 0,
                    text: Arc::default(),
                }),
            },
            stop: stop.clone(),
            status: status.clone(),
        };
        std::thread::Builder::new()
            .name("rust-analyzer-session".into())
            .spawn(move || {
                let set_status = |message: String| {
                    *status.lock().unwrap_or_else(|e| e.into_inner()) = message;
                    wake();
                };
                let mut client: Option<Box<dyn AnalyzerConnection>> = None;
                let mut live: Arc<Documents> = Arc::default();
                let start = |docs: &Documents| {
                    set_status("Indexing".into());
                    connect(&root, detached.as_deref(), stop.clone(), docs)
                };
                let mut retry = true;
                while !stop.load(Ordering::Acquire) {
                    let work = match rx.recv_timeout(Duration::from_millis(400)) {
                        Ok(Work::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if let Some(connection) = &mut client
                                && let Err(e) = connection.idle()
                            {
                                client = None;
                                set_status(format!("Unavailable · {e:#}"));
                                if retry {
                                    retry = false;
                                    Work::Sync(live.clone())
                                } else {
                                    continue;
                                }
                            } else {
                                continue;
                            }
                        }
                        Ok(work) => work,
                    };
                    if let Work::Sync(docs) = &work {
                        live = docs.clone();
                    }
                    if let Work::Pid(reply) = &work {
                        let _ = reply.send(client.as_ref().map(|c| c.pid()));
                        continue;
                    }
                    if client.is_none() {
                        let mut initial = (*live).clone();
                        if let Work::Query { path, source, .. } = &work {
                            initial.insert(path.clone(), source.clone());
                        }
                        match start(&initial) {
                            Ok(c) => {
                                client = Some(c);
                                set_status("Ready".into());
                            }
                            Err(e) => {
                                set_status(format!("Unavailable · {e:#}"));
                                if let Work::Query { reply, .. } = work {
                                    let _ = reply.send(Err(e));
                                }
                                continue;
                            }
                        }
                    }
                    let Some(c) = &mut client else { continue };
                    let result = match work {
                        Work::Sync(_) => c.sync(&live),
                        Work::Query {
                            docs,
                            path,
                            source,
                            queries,
                            reply,
                        } => {
                            let mut result = c
                                .sync(&docs)
                                .and_then(|()| c.query(&path, &source, &queries));
                            // A catalog lookup may temporarily insert a call into the live document.
                            // Restore the editor's latest text before serving another operation.
                            let mut restored = c.sync(&live).and_then(|()| c.idle());
                            if result.is_err() && !stop.load(Ordering::Acquire) {
                                if restored.is_err() {
                                    client = None;
                                    match start(&docs) {
                                        Ok(new) => client = Some(new),
                                        Err(e) => {
                                            set_status(format!("Unavailable · {e:#}"));
                                            let _ = reply.send(Err(e));
                                            continue;
                                        }
                                    }
                                }
                                if let Some(c) = &mut client {
                                    result = c
                                        .sync(&docs)
                                        .and_then(|()| c.query(&path, &source, &queries));
                                    restored = c.sync(&live).and_then(|()| c.idle());
                                    if restored.is_ok() {
                                        set_status("Ready".into());
                                    }
                                }
                            }
                            let _ = reply.send(result);
                            if restored.is_ok() {
                                retry = true;
                            }
                            restored
                        }
                        Work::Stop => break,
                        Work::Pid(_) => continue,
                    };
                    if let Err(e) = result {
                        client = None;
                        set_status(format!("Unavailable · {e:#}"));
                    }
                }
            })?;
        Ok(session)
    }

    pub fn warm(&self) -> Result<()> {
        self.view
            .tx
            .send(Work::Sync(self.view.docs.clone()))
            .map_err(|_| anyhow::anyhow!("Analyzer session closed"))
    }

    pub fn sync(&mut self, docs: Documents) -> Result<bool> {
        if *self.view.docs == docs {
            return Ok(false);
        }
        self.view.docs = Arc::new(docs);
        // Refresh the stamp so snapshots taken after this sync reflect the new
        // state. The revision is caller-supplied via `sync_with_revision`.
        self.refresh_stamp();
        self.warm()?;
        Ok(true)
    }

    /// Sync with an explicit document revision, refreshing the snapshot stamp
    /// so callers can detect staleness.
    pub fn sync_with_revision(&mut self, docs: Documents, revision: u64) -> Result<bool> {
        let changed = self.sync(docs)?;
        if changed || self.view.stamp.revision != revision {
            self.refresh_stamp_revision(revision);
        }
        Ok(changed)
    }

    fn refresh_stamp(&mut self) {
        let (path, text) = self
            .view
            .docs
            .iter()
            .next()
            .map(|(p, t)| (p.clone(), t.clone()))
            .unwrap_or_default();
        self.view.stamp = Arc::new(Stamp {
            path,
            revision: self.view.stamp.revision + 1,
            text,
        });
    }

    fn refresh_stamp_revision(&mut self, revision: u64) {
        let (path, text) = self
            .view
            .docs
            .iter()
            .next()
            .map(|(p, t)| (p.clone(), t.clone()))
            .unwrap_or_default();
        self.view.stamp = Arc::new(Stamp {
            path,
            revision,
            text,
        });
    }
    pub fn status(&self) -> String {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.view.tx.send(Work::Stop);
    }
}
