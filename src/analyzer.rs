use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use serde_json::{Value, json};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Server {
    fn send(&mut self, mut message: Value) -> Result<()> {
        message["jsonrpc"] = json!("2.0");
        let body = serde_json::to_vec(&message)?;
        let input = self.0.stdin.as_mut().context("Analyzer input closed")?;
        write!(input, "Content-Length: {}\r\n\r\n", body.len())?;
        input.write_all(&body)?;
        input.flush()?;
        Ok(())
    }
}

fn message(reader: &mut impl BufRead) -> Result<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        ensure!(
            reader.read_line(&mut line)? > 0,
            "rust-analyzer stopped. Check that the rust-analyzer component is installed."
        );
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length:") {
            length = Some(value.trim().parse::<usize>()?);
        }
    }
    let mut body = vec![0; length.context("Missing LSP message length")?];
    reader.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

fn uri(path: &Path) -> Result<Url> {
    Url::from_file_path(path).map_err(|_| anyhow::anyhow!("Invalid file path {}", path.display()))
}

#[path = "app/rust_files/analyzer/connection.rs"]
mod connection;
#[path = "app/rust_files/analyzer/session.rs"]
pub(crate) mod session;
pub(crate) use session::{Session, Snapshot};

#[derive(serde::Deserialize)]
pub(crate) struct Position {
    line: usize,
    character: usize,
}

impl Position {
    pub(crate) fn offset(self, source: &str, lines: &[usize]) -> Result<usize> {
        let start = *lines
            .get(self.line)
            .context("Invalid line in analyzer response")?;
        let line = source[start..]
            .split('\n')
            .next()
            .unwrap_or("")
            .trim_end_matches('\r');
        let mut units = 0;
        for (index, ch) in line.char_indices() {
            if units == self.character {
                return Ok(start + index);
            }
            units += ch.len_utf16();
        }
        ensure!(units == self.character, "Invalid UTF-16 character position");
        Ok(start + line.len())
    }
}
