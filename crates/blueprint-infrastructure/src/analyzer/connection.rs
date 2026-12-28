use super::*;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) struct Connection {
    process: Server,
    incoming: mpsc::Receiver<Result<Value>>,
    stop: Arc<AtomicBool>,
    next_id: u64,
    initialized: bool,
    semantic_legend: Value,
    documents: BTreeMap<PathBuf, (u64, Arc<str>)>,
}

impl Connection {
    pub(super) fn start(
        root: &Path,
        detached: Option<&Path>,
        stop: Arc<AtomicBool>,
        documents: &Documents,
    ) -> Result<Self> {
        Self::start_with_command(
            Command::new("rust-analyzer"),
            root,
            detached,
            stop,
            documents,
        )
    }

    fn start_with_command(
        mut command: Command,
        root: &Path,
        detached: Option<&Path>,
        stop: Arc<AtomicBool>,
        documents: &Documents,
    ) -> Result<Self> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut process = Server(command.current_dir(root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .spawn().context("Could not start rust-analyzer. Install it with rustup component add rust-analyzer.")?);
        let mut stdout = BufReader::new(process.0.stdout.take().context("Analyzer output closed")?);
        let (send, incoming) = mpsc::channel();
        std::thread::Builder::new()
            .name("rust-analyzer-output".into())
            .spawn(move || {
                loop {
                    let item = message(&mut stdout);
                    let done = item.is_err();
                    if send.send(item).is_err() || done {
                        break;
                    }
                }
            })?;
        let mut client = Self {
            process,
            incoming,
            stop,
            next_id: 2,
            initialized: false,
            semantic_legend: Value::Null,
            documents: BTreeMap::new(),
        };
        let root_uri = uri(root)?;
        let mut options = json!({"checkOnSave":false,"files":{"watcher":"server"},"cargo":{"buildScripts":{"enable":false}},"procMacro":{"enable":false}});
        if let Some(file) = detached {
            let file = uri(file)?
                .to_file_path()
                .map_err(|_| anyhow::anyhow!("Invalid detached Rust file"))?;
            options["detachedFiles"] = json!([file]);
        }
        client.process.send(json!({"id":1,"method":"initialize","params":{
            "processId":std::process::id(),"rootUri":root_uri.as_str(),"workspaceFolders":[{"uri":root_uri.as_str(),"name":"project"}],
            "initializationOptions":options,"capabilities":{"experimental":{"serverStatusNotification":true},
            "workspace":{"workspaceEdit":{"documentChanges":true}},"textDocument":{
                "semanticTokens":{
                    "requests":{"full":true},"formats":["relative"],
                    "tokenTypes":["namespace","type","class","enum","interface","struct","typeParameter",
                        "parameter","variable","property","enumMember","function","method","macro","keyword",
                        "modifier","comment","string","number","operator","decorator","builtinType","const",
                        "static","lifetime","typeAlias","union","boolean","selfKeyword","selfTypeKeyword",
                        "attribute","derive","escapeSequence","formatSpecifier","label","toolModule"],
                    "tokenModifiers":["declaration","definition","readonly","static","deprecated","async",
                        "mutable","reference","constant","defaultLibrary","unsafe","documentation"],
                    "multilineTokenSupport":false,"overlappingTokenSupport":false
                },
                "codeAction":{"codeActionLiteralSupport":{"codeActionKind":{"valueSet":["refactor","refactor.extract","quickfix"]}}},"definition":{"linkSupport":true},"hover":{"contentFormat":["markdown"]}}}
        }}))?;
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let msg = client.receive(deadline)?;
            if msg["id"] == 1 && msg.get("method").is_none() {
                ensure!(
                    msg.get("error").is_none(),
                    "Analyzer initialization failed: {}",
                    msg["error"]
                );
                client.semantic_legend =
                    msg["result"]["capabilities"]["semanticTokensProvider"]["legend"].clone();
                client
                    .process
                    .send(json!({"method":"initialized","params":{}}))?;
                client.sync(documents)?;
                client.initialized = true;
            } else if client.initialized
                && msg["method"] == "experimental/serverStatus"
                && msg["params"]["quiescent"] == true
            {
                return Ok(client);
            } else {
                client.notify(&msg)?;
            }
        }
    }

    fn receive(&self, deadline: Instant) -> Result<Value> {
        loop {
            ensure!(
                !self.stop.load(Ordering::Acquire),
                "Analyzer session closed"
            );
            let left = deadline.saturating_duration_since(Instant::now());
            ensure!(!left.is_zero(), "Timed out waiting for rust-analyzer");
            match self
                .incoming
                .recv_timeout(left.min(Duration::from_millis(200)))
            {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("Analyzer output closed"),
            }
        }
    }

    fn notify(&mut self, msg: &Value) -> Result<()> {
        if msg.get("method").is_some()
            && let Some(id) = msg.get("id")
        {
            self.process.send(json!({"id":id,"result":null}))?;
        }
        Ok(())
    }

    pub(super) fn idle(&mut self) -> Result<()> {
        while let Ok(msg) = self.incoming.try_recv() {
            self.notify(&msg?)?;
        }
        ensure!(self.process.0.try_wait()?.is_none(), "rust-analyzer exited");
        Ok(())
    }

    pub(super) fn sync(&mut self, docs: &Documents) -> Result<()> {
        let closed: Vec<_> = self
            .documents
            .keys()
            .filter(|p| !docs.contains_key(*p))
            .cloned()
            .collect();
        for path in closed {
            // didClose reloads from disk asynchronously in rust-analyzer. Reconcile
            // the overlay first so a query on a sibling cannot see discarded edits.
            if let Ok(disk) = std::fs::read_to_string(&path) {
                self.document(&path, &disk.into())?;
            }
            self.process.send(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":uri(&path)?.as_str()}}}))?;
            self.documents.remove(&path);
        }
        for (path, text) in docs {
            self.document(path, text)?;
        }
        Ok(())
    }

    fn document(&mut self, path: &Path, text: &Arc<str>) -> Result<()> {
        let version = match self.documents.get(path) {
            Some((_, old)) if Arc::ptr_eq(old, text) || old == text => return Ok(()),
            Some((previous, old)) => {
                let version = previous + 1;
                self.process.send(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri(path)?.as_str(),"version":version},
                    "contentChanges":[text_change(old,text)]}}))?;
                version
            }
            None => {
                self.process.send(json!({"method":"textDocument/didOpen","params":{"textDocument":{
                    "uri":uri(path)?.as_str(),"version":1,"languageId":"rust","text":text.as_ref()}}}))?;
                1
            }
        };
        self.documents
            .insert(path.into(), (version, Arc::clone(text)));
        Ok(())
    }

    pub(super) fn query(
        &mut self,
        path: &Path,
        source: &Arc<str>,
        queries: &[Query],
    ) -> Result<Vec<Value>> {
        self.document(path, source)?;
        let lines = crate::project::SourceLocation::line_starts(source);
        let file = uri(path)?;
        let first = self.next_id;
        for (offset, method, params) in queries {
            let line = lines.partition_point(|start| start <= offset) - 1;
            let prefix = source
                .get(lines[line]..*offset)
                .context("Invalid analyzer position")?;
            let mut params = params.clone();
            if method != "textDocument/semanticTokens/full" && params.get("position").is_none() {
                params["position"] = json!({"line":line,"character":prefix.encode_utf16().count()});
            }
            params["textDocument"] = json!({"uri":file.as_str()});
            self.process
                .send(json!({"id":self.next_id,"method":method,"params":params}))?;
            self.next_id += 1;
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut replies = vec![Value::Null; queries.len()];
        let mut pending = queries.len();
        let mut error = None;
        while pending > 0 {
            let msg = self.receive(deadline)?;
            if msg.get("method").is_some() {
                self.notify(&msg)?;
                continue;
            }
            let Some(id) = msg["id"]
                .as_u64()
                .filter(|id| (first..self.next_id).contains(id))
            else {
                continue;
            };
            if let Some(e) = msg.get("error") {
                error = Some(e["message"].as_str().unwrap_or("Request failed").to_owned());
            }
            let index = usize::try_from(id - first)?;
            let mut result = msg["result"].clone();
            // Indices in a token stream are local to this server connection.
            if queries[index].1 == "textDocument/semanticTokens/full" && result.is_object() {
                result["legend"] = self.semantic_legend.clone();
            }
            replies[index] = result;
            pending -= 1;
        }
        if let Some(error) = error {
            bail!("rust-analyzer: {error}")
        }
        Ok(replies)
    }

    pub(super) fn pid(&self) -> u32 {
        self.process.0.id()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if !self.initialized || self.process.0.try_wait().ok().flatten().is_some() {
            return;
        }
        let id = self.next_id;
        if self
            .process
            .send(json!({"id":id,"method":"shutdown","params":null}))
            .is_err()
        {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(800);
        while let Ok(Ok(msg)) = self
            .incoming
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if msg["id"] == id && msg.get("method").is_none() {
                let _ = self.process.send(json!({"method":"exit"}));
                self.process.0.stdin.take();
                while Instant::now() < deadline && matches!(self.process.0.try_wait(), Ok(None)) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                break;
            }
            if Instant::now() >= deadline || self.notify(&msg).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
#[test]
fn missing_analyzer_reports_how_to_install_it() -> Result<()> {
    let root = tempfile::tempdir()?;
    let missing = root.path().join("missing-rust-analyzer.exe");
    let error = Connection::start_with_command(
        Command::new(missing),
        root.path(),
        None,
        Arc::new(AtomicBool::new(false)),
        &Documents::default(),
    )
    .err()
    .context("Starting a missing analyzer should fail")?;
    anyhow::ensure!(
        error
            .to_string()
            .contains("Install it with rustup component add rust-analyzer"),
        "Unexpected error: {error}"
    );
    Ok(())
}

fn text_change(old: &str, new: &str) -> Value {
    // Keep complete lines at either end so CRLF and multi-byte characters stay intact.
    let prefix: usize = old
        .split_inclusive('\n')
        .zip(new.split_inclusive('\n'))
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum();
    let suffix: usize = old[prefix..]
        .split_inclusive('\n')
        .rev()
        .zip(new[prefix..].split_inclusive('\n').rev())
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum();
    let position = |offset| {
        let text: &str = &old[..offset];
        json!({"line":text.bytes().filter(|&b| b == b'\n').count(),"character":text.rsplit('\n').next().unwrap_or_default().encode_utf16().count()})
    };
    json!({"range":{"start":position(prefix),"end":position(old.len()-suffix)},"text":&new[prefix..new.len()-suffix]})
}

impl AnalyzerConnection for Connection {
    fn idle(&mut self) -> Result<()> {
        self.idle()
    }
    fn sync(&mut self, docs: &Documents) -> Result<()> {
        self.sync(docs)
    }
    fn query(&mut self, path: &Path, source: &Arc<str>, queries: &[Query]) -> Result<Vec<Value>> {
        self.query(path, source, queries)
    }
    fn pid(&self) -> u32 {
        self.pid()
    }
}
