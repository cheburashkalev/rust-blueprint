use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::hide_console;

#[derive(Debug)]
pub(crate) struct Rejected(String);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rejected {}

pub(crate) struct Client<'a> {
    stop: Option<&'a Receiver<()>>,
    cancelled: bool,
    debuggee: Option<u32>,
    exited: bool,
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Result<Value>>,
    pending: VecDeque<Value>,
    sequence: u64,
}

impl<'a> Client<'a> {
    pub(crate) fn start(adapter: &Path, stop: &'a Receiver<()>) -> Result<Self> {
        ensure!(
            adapter.is_file(),
            "DAP adapter does not exist: {}",
            adapter.display()
        );
        let mut command = Command::new(adapter);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        hide_console(&mut command);
        let mut child = command
            .spawn()
            .with_context(|| format!("Could not start DAP adapter {}", adapter.display()))?;
        let stdin = child
            .stdin
            .take()
            .context("DAP adapter stdin is unavailable")?;
        let stdout = child
            .stdout
            .take()
            .context("DAP adapter stdout is unavailable")?;
        let (tx, messages) = mpsc::channel();
        thread::Builder::new()
            .name("blueprint-dap-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    match read_message(&mut reader, |text| {
                        let _ = tx.send(Ok(json!({"type":"event", "event":"output",
                            "body":{"category":"stdout", "output":text}})));
                    }) {
                        Ok(Some(message)) => {
                            if tx.send(Ok(message)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            let _ = tx.send(Err(error.context("Invalid DAP stream")));
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            stop: Some(stop),
            cancelled: false,
            debuggee: None,
            exited: false,
            child,
            stdin,
            messages,
            pending: VecDeque::new(),
            sequence: 1,
        })
    }

    pub(crate) fn request(
        &mut self,
        command: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let sequence = self.send_request(command, arguments)?;
        self.wait_response(sequence, command, timeout)
    }

    pub(crate) fn send_request(&mut self, command: &str, arguments: Value) -> Result<u64> {
        ensure!(!self.cancelled(), "DAP launch cancelled");
        let sequence = self.sequence;
        self.sequence = self.sequence.saturating_add(1);
        let payload = serde_json::to_vec(&json!({
            "seq": sequence,
            "type": "request",
            "command": command,
            "arguments": arguments,
        }))?;
        write!(self.stdin, "Content-Length: {}\r\n\r\n", payload.len())?;
        self.stdin.write_all(&payload)?;
        self.stdin.flush()?;
        Ok(sequence)
    }

    pub(crate) fn wait_response(
        &mut self,
        sequence: u64,
        command: &str,
        timeout: Duration,
    ) -> Result<Value> {
        self.wait_matching(command, timeout, |message| {
            message["type"] == "response" && message["request_seq"] == sequence
        })
    }

    /// Preserve early process/stop events and a successful launch reply until
    /// configurationDone, but surface a launch rejection immediately.
    pub(crate) fn wait_initialized(&mut self, launch: u64, timeout: Duration) -> Result<()> {
        self.wait_matching("launch", timeout, |m| {
            (m["type"] == "event" && m["event"] == "initialized")
                || (m["type"] == "response" && m["request_seq"] == launch && m["success"] == false)
        })?;
        Ok(())
    }

    fn wait_matching(
        &mut self,
        command: &str,
        timeout: Duration,
        matches: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        let deadline = Instant::now() + timeout;
        let mut queued = self
            .pending
            .iter()
            .position(&matches)
            .and_then(|i| self.pending.remove(i));
        loop {
            ensure!(!self.cancelled(), "Stopped waiting for DAP `{command}`");
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "DAP request `{command}` timed out");
            let message = if let Some(message) = queued.take() {
                message
            } else if let Some(message) =
                self.read_next(remaining.min(Duration::from_millis(40)))?
            {
                message
            } else {
                continue;
            };
            if !matches(&message) {
                self.pending.push_back(message);
                continue;
            }
            if message["success"] == false {
                return Err(Rejected(format!(
                    "DAP `{command}` failed: {}",
                    message["message"]
                        .as_str()
                        .unwrap_or("adapter returned an error")
                ))
                .into());
            }
            return Ok(message.get("body").cloned().unwrap_or(Value::Null));
        }
    }

    pub(crate) fn cancelled(&mut self) -> bool {
        if self
            .stop
            .is_some_and(|stop| !matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)))
        {
            self.cancelled = true;
        }
        self.cancelled
    }

    pub(crate) fn process_id(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn disconnect_channel_for_test(&mut self) {
        let (_sender, messages) = mpsc::channel();
        self.messages = messages;
    }

    pub(crate) fn receive_timeout(&mut self, timeout: Duration) -> Result<Option<Value>> {
        if let Some(message) = self.pending.pop_front() {
            return Ok(Some(message));
        }
        self.read_next(timeout)
    }

    fn read_next(&mut self, timeout: Duration) -> Result<Option<Value>> {
        match self.messages.recv_timeout(timeout) {
            Ok(message) => {
                let message = message?;
                match message["event"].as_str() {
                    Some("process") => {
                        let body = &message["body"];
                        self.debuggee = body["systemProcessId"]
                            .as_u64()
                            .or_else(|| body["processId"].as_u64())
                            .and_then(|id| u32::try_from(id).ok())
                            .filter(|id| *id > 1 && *id != std::process::id());
                    }
                    Some("exited") => self.exited = true,
                    _ => {}
                }
                Ok(Some(message))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(status) = self.child.try_wait()? {
                    bail!("DAP adapter exited with {status}");
                }
                bail!("DAP adapter closed its output channel")
            }
        }
    }

    pub(crate) fn shutdown(&mut self) -> Result<()> {
        self.stop = None;
        self.cancelled = false;
        if self.exited {
            return Ok(());
        }
        let acknowledged = self
            .request(
                "terminate",
                json!({ "restart": false }),
                Duration::from_secs(1),
            )
            .is_ok();
        let deadline = Instant::now() + Duration::from_millis(750);
        while !self.exited && Instant::now() < deadline {
            if self.read_next(Duration::from_millis(40)).is_err() {
                break;
            }
        }
        if self.exited {
            return Ok(());
        }
        if let Some(pid) = self.debuggee {
            if !super::runner::debug_process_alive(pid)? {
                return Ok(());
            }
        } else if self.child.try_wait()?.is_some() {
            ensure!(
                acknowledged,
                "Adapter exited without confirming termination"
            );
            return Ok(());
        }
        let killed = super::runner::terminate_debug_process(self.process_id(), self.debuggee)?;
        if let Some(pid) = self.debuggee {
            let deadline = Instant::now() + Duration::from_secs(1);
            while super::runner::debug_process_alive(pid)? {
                ensure!(
                    Instant::now() < deadline,
                    "Debug process {pid} did not exit"
                );
                thread::sleep(Duration::from_millis(40));
            }
        } else {
            ensure!(killed, "Operating system did not confirm adapter cleanup");
        }
        Ok(())
    }
}

pub(crate) fn is_disconnected(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        let message = cause.to_string();
        message == "DAP adapter closed its output channel"
            || message.starts_with("DAP adapter exited with ")
    })
}

impl Drop for Client<'_> {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn read_message(reader: &mut impl BufRead, mut output: impl FnMut(&str)) -> Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut bytes = Vec::new();
        let count = std::io::Read::take(&mut *reader, 64 * 1024).read_until(b'\n', &mut bytes)?;
        let line = String::from_utf8_lossy(&bytes);
        if length.is_none() && count == 64 * 1024 && !line.ends_with('\n') {
            output(&line);
            continue;
        }
        if count == 0 {
            ensure!(length.is_none(), "Truncated DAP header");
            return Ok(None);
        }
        // CodeLLDB on Windows can inherit stdout for the debuggee. libtest
        // starts with a blank line and can write a partial line before a frame.
        // Only treat bytes outside the framed payload as console output.
        if length.is_none() {
            let lower = line.to_ascii_lowercase();
            if let Some(offset) = lower.rfind("content-length:") {
                if offset > 0 {
                    output(&line[..offset]);
                }
                length = Some(
                    line[offset + "content-length:".len()..]
                        .trim()
                        .parse::<usize>()?,
                );
            } else if !lower.starts_with("content-type:") {
                output(&line);
            }
        } else if line == "\r\n" || line == "\n" {
            break;
        } else {
            ensure!(line.contains(':'), "Malformed DAP header");
        }
    }
    let length = length.context("DAP message omitted Content-Length")?;
    ensure!(length <= 32 * 1024 * 1024, "DAP message too large");
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).context("DAP adapter sent invalid JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dap_peer_orders_events_and_interrupts_a_stalled_request() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let peer = dir
            .path()
            .join(format!("peer{}", std::env::consts::EXE_SUFFIX));
        let status = Command::new("rustc")
            .arg("--edition=2024")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/bp16/fake_adapter.rs"
            ))
            .arg("-o")
            .arg(&peer)
            .status()?;
        ensure!(status.success(), "Could not compile fake adapter");
        let (tx, stop) = mpsc::channel();
        let mut client = Client::start(&peer, &stop)?;
        let timeout = Duration::from_secs(5);
        client.request("initialize", Value::Null, timeout)?;
        let launch = client.send_request("launch", Value::Null)?;
        client.wait_initialized(launch, timeout)?;
        client.wait_response(launch, "launch", timeout)?;
        let process = client.receive_timeout(timeout)?.context("process")?;
        assert_eq!(process["event"], "process");
        let pid = client.debuggee.context("missing fixture PID")?;
        let failed = client.send_request("rejectLaunch", Value::Null)?;
        let error = client.wait_initialized(failed, timeout).unwrap_err();
        assert!(error.to_string().contains("fixture launch error"));
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            let _ = tx.send(());
        });
        let start = Instant::now();
        assert!(client.request("variables", Value::Null, timeout).is_err());
        assert!(client.cancelled());
        assert!(start.elapsed() < Duration::from_secs(1));
        client.shutdown()?;
        assert!(!super::super::runner::debug_process_alive(pid)?);
        assert!(sender.join().is_ok());
        Ok(())
    }

    #[test]
    fn dap_reader_separates_test_harness_text_from_framed_replies() -> Result<()> {
        let mut input = &b"\nrunning 1 test\ntest x ... Content-Length: 2\r\n\r\n{}"[..];
        let mut text = String::new();
        assert_eq!(
            read_message(&mut input, |s| text.push_str(s))?,
            Some(json!({}))
        );
        assert_eq!(text, "\nrunning 1 test\ntest x ... ");
        Ok(())
    }

    #[test]
    fn dap_reader_rejects_invalid_frame_before_allocating_payload() {
        for message in [
            b"Content-Length: 999999999\r\n\r\n".as_slice(),
            b"Content-Length: invalid\r\n\r\nnull",
            b"Content-Length: 1\r\n\r\n{",
        ] {
            assert!(read_message(&mut &message[..], |_| {}).is_err());
        }
    }
}
