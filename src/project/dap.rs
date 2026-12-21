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

pub(crate) struct Client {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
    pending: VecDeque<Value>,
    sequence: u64,
}

impl Client {
    pub(crate) fn start(adapter: &Path) -> Result<Self> {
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
                while let Ok(Some(message)) = read_message(&mut reader) {
                    if tx.send(message).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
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
        let deadline = Instant::now() + timeout;
        let mut deferred = VecDeque::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.pending.append(&mut deferred);
                bail!("DAP request `{command}` timed out");
            }
            let message = if let Some(message) = self.pending.pop_front() {
                message
            } else {
                match self.messages.recv_timeout(remaining) {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => {
                        self.pending.append(&mut deferred);
                        bail!("DAP request `{command}` timed out");
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        self.pending.append(&mut deferred);
                        if let Some(status) = self.child.try_wait()? {
                            bail!("DAP adapter exited with {status}");
                        }
                        bail!("DAP adapter closed its output channel");
                    }
                }
            };
            if message.get("type").and_then(Value::as_str) == Some("response")
                && message.get("request_seq").and_then(Value::as_u64) == Some(sequence)
            {
                let success = message.get("success").and_then(Value::as_bool) != Some(false);
                self.pending.append(&mut deferred);
                ensure!(
                    success,
                    "DAP `{command}` failed: {}",
                    message
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("adapter returned an error")
                );
                return Ok(message.get("body").cloned().unwrap_or(Value::Null));
            }
            deferred.push_back(message);
        }
    }

    pub(crate) fn defer(&mut self, message: Value) {
        self.pending.push_back(message);
    }

    pub(crate) fn process_id(&self) -> u32 {
        self.child.id()
    }

    #[cfg(test)]
    pub(crate) fn disconnect_channel_for_test(&mut self) {
        let (_sender, messages) = mpsc::channel();
        self.messages = messages;
    }

    pub(crate) fn receive_timeout(&mut self, timeout: Duration) -> Result<Option<Value>> {
        if let Some(message) = self.pending.pop_front() {
            return Ok(Some(message));
        }
        match self.messages.recv_timeout(timeout) {
            Ok(message) => Ok(Some(message)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(status) = self.child.try_wait()? {
                    bail!("DAP adapter exited with {status}");
                }
                bail!("DAP adapter closed its output channel")
            }
        }
    }

    pub(crate) fn terminate(&mut self) {
        let _ = self.request(
            "terminate",
            json!({ "restart": false }),
            Duration::from_secs(2),
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn is_disconnected(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        let message = cause.to_string();
        message == "DAP adapter closed its output channel"
            || message.starts_with("DAP adapter exited with ")
    })
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn read_message(reader: &mut impl BufRead) -> Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut line = String::new();
        let count = reader.read_line(&mut line)?;
        if count == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<usize>()?);
        }
    }
    let length = length.context("DAP message omitted Content-Length")?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).context("DAP adapter sent invalid JSON")
}
