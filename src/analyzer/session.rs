use super::{connection::Connection, *};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) type Documents = BTreeMap<PathBuf, Arc<str>>;
pub(super) type Query = (usize, String, Value);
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
    #[cfg(test)]
    Pid(mpsc::Sender<Option<u32>>),
}

/// An opaque token identifying one exact document state (path + content +
/// revision). A snapshot carries the token it was taken at; before applying a
/// query result the caller compares the token against the document's current
/// one and discards the answer when it no longer matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub path: PathBuf,
    pub revision: u64,
    pub text: Arc<str>,
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub root: PathBuf,
    tx: mpsc::Sender<Work>,
    docs: Arc<Documents>,
    stamp: Arc<Stamp>,
}
impl Snapshot {
    /// The exact document state this snapshot was taken from. Callers hold it
    /// and compare against the live document before using a result.
    pub(crate) fn stamp(&self) -> &Stamp {
        &self.stamp
    }
    pub(crate) fn shared_text(&self, path: &Path, text: &str) -> Arc<str> {
        self.docs
            .get(path)
            .filter(|s| s.as_ref() == text)
            .cloned()
            .unwrap_or_else(|| text.into())
    }
    pub(crate) fn text(&self, path: &Path) -> Option<&str> {
        self.docs.get(path).map(AsRef::as_ref)
    }
    /// A copy of every document the analyzer currently has loaded. Callers use
    /// this to detect that a file changed between planning and applying edits,
    /// by content rather than by mtime.
    pub(crate) fn snapshot_docs(&self) -> std::collections::BTreeMap<PathBuf, String> {
        self.docs
            .iter()
            .map(|(path, text)| (path.clone(), text.to_string()))
            .collect()
    }
    pub(crate) fn request(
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
    pub(crate) fn request_many(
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

pub(crate) struct Session {
    pub root: PathBuf,
    pub detached: Option<PathBuf>,
    pub view: Snapshot,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
}

impl Session {
    pub(crate) fn start_with_wake(
        root: PathBuf,
        detached: Option<PathBuf>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        Self::launch(root, detached, wake, None)
    }

    fn launch(
        root: PathBuf,
        detached: Option<PathBuf>,
        wake: Arc<dyn Fn() + Send + Sync>,
        directory: Option<tempfile::TempDir>,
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
                // Windows releases the working directory only after the child has exited.
                let _directory = directory;
                let set_status = |message: String| {
                    *status.lock().unwrap_or_else(|e| e.into_inner()) = message;
                    wake();
                };
                let mut client = None;
                let mut live: Arc<Documents> = Arc::default();
                let start = |docs: &Documents| {
                    set_status("Indexing".into());
                    Connection::start(&root, detached.as_deref(), stop.clone(), docs)
                };
                let mut retry = true;
                while !stop.load(Ordering::Acquire) {
                    let work = match rx.recv_timeout(Duration::from_millis(400)) {
                        Ok(Work::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if let Some(connection) = &mut client
                                && let Err(e) = Connection::idle(connection)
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
                    #[cfg(test)]
                    if let Work::Pid(reply) = &work {
                        let _ = reply.send(client.as_ref().map(Connection::pid));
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
                        #[cfg(test)]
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

    pub(crate) fn warm(&self) -> Result<()> {
        self.view
            .tx
            .send(Work::Sync(self.view.docs.clone()))
            .map_err(|_| anyhow::anyhow!("Analyzer session closed"))
    }

    pub(crate) fn sync(&mut self, docs: Documents) -> Result<bool> {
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
    pub(crate) fn sync_with_revision(&mut self, docs: Documents, revision: u64) -> Result<bool> {
        let changed = self.sync(docs)?;
        if changed {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn one_process_tracks_unsaved_sibling_edits_and_closes_buffers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let main = "mod api;\nfn main() { let value = api::answer(); dbg!(value); }\n";
        let original = "pub fn answer() -> bool { true }\n";
        crate::project::write_project(main, dir.path(), &Default::default())?;
        let root = dir.path().canonicalize()?;
        let path = root.join("src/main.rs");
        let api = root.join("src/api.rs");
        fs::write(&api, original)?;
        let mut session = Session::start_with_wake(root, None, Arc::new(|| {}))?;
        let mut docs =
            Documents::from([(path.clone(), main.into()), (api.clone(), original.into())]);
        session.sync(docs.clone())?;
        let pid = |session: &Session| -> Result<u32> {
            let (tx, rx) = mpsc::channel();
            session
                .view
                .tx
                .send(Work::Pid(tx))
                .map_err(|_| anyhow::anyhow!("session closed"))?;
            rx.recv_timeout(Duration::from_secs(10))?
                .context("process stopped")
        };
        let hover = |view: &Snapshot, source: &str| -> Result<String> {
            let result = view.request(
                &path,
                source,
                source.find("value").context("no binding")?,
                "textDocument/hover",
                json!({}),
            )?;
            Ok(result["contents"]["value"]
                .as_str()
                .context("missing hover text")?
                .into())
        };
        assert!(hover(&session.view, main)?.contains("value: bool"));
        let first = pid(&session)?;
        docs.insert(
            api.clone(),
            "// 🦀\r\npub fn answer() -> u16 { 42 }\r\n".into(),
        );
        session.sync(docs.clone())?;
        assert!(hover(&session.view, main)?.contains("value: u16"));
        let offset = main.find("answer").context("missing function call")?;
        let def =
            session
                .view
                .request(&path, main, offset, "textDocument/definition", json!({}))?;
        assert!(def.to_string().contains("api.rs"), "{def}");
        let edit = session.view.request(
            &path,
            main,
            offset,
            "textDocument/rename",
            json!({"newName":"answer_count"}),
        )?;
        assert!(edit.to_string().contains("answer_count"), "{edit}");
        assert!(
            hover(&session.view, "mod api; fn main() { let value = 1u8; }")?.contains("value: u8")
        );
        assert!(hover(&session.view, main)?.contains("value: u16"));
        docs.remove(&api);
        session.sync(docs)?;
        assert!(hover(&session.view, main)?.contains("value: bool"));
        assert_eq!(fs::read_to_string(api)?, original);
        assert_eq!(pid(&session)?, first);
        let closed = session.view.clone();
        drop(session);
        assert!(hover(&closed, main).is_err());
        Ok(())
    }

    #[test]
    fn snapshot_stamp_tracks_document_revision() -> Result<()> {
        let dir = tempfile::tempdir()?;
        crate::project::write_project("fn main() {}\n", dir.path(), &Default::default())?;
        let root = dir.path().canonicalize()?;
        let path = root.join("src/main.rs");
        let source = "fn main() { let x = 1; }\n";
        fs::write(&path, source)?;
        let mut session = Session::start_with_wake(root, None, Arc::new(|| {}))?;
        // Sync at revision 7; the snapshot stamp must carry that revision so a
        // caller can detect that the document moved on.
        session.sync_with_revision(Documents::from([(path.clone(), Arc::from(source))]), 7)?;
        assert_eq!(session.view.stamp().revision, 7);
        // A later sync at a higher revision updates the stamp.
        session.sync_with_revision(
            Documents::from([(path.clone(), Arc::from("fn main() { let x = 2; }\n"))]),
            8,
        )?;
        assert_eq!(session.view.stamp().revision, 8);
        assert!(7 < session.view.stamp().revision);
        Ok(())
    }
}
