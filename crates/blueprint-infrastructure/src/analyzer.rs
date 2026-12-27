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

mod connection;
#[cfg(test)]
mod session_tests;
use blueprint_application::analyzer::session::{AnalyzerConnection, Documents, Query};
use std::sync::{Arc, atomic::AtomicBool};
pub fn connect(
    root: &Path,
    detached: Option<&Path>,
    stop: Arc<AtomicBool>,
    docs: &Documents,
) -> Result<Box<dyn AnalyzerConnection>> {
    Ok(Box::new(connection::Connection::start(
        root, detached, stop, docs,
    )?))
}

/// Certify that an LSP target is in the actual Rustup rust-src tree. Do
/// not classify similarly named project files as standard library types.
pub fn std_source_path(path: &Path) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let target = path.canonicalize().ok()?;
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|home| PathBuf::from(home).join(".rustup"))
        });
    let root = rustup?.join("toolchains").canonicalize().ok()?;
    let mut relative = target.strip_prefix(root).ok()?.components();
    relative.next()?;
    Some(
        relative
            .as_path()
            .strip_prefix("lib/rustlib/src/rust/library")
            .ok()?
            .to_owned(),
    )
}
