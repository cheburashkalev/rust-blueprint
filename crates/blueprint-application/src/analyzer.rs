use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{path::Path, sync::mpsc, time::Duration};
pub mod session;
pub use session::{Session, Snapshot};

#[derive(serde::Deserialize)]
pub struct Position {
    line: usize,
    character: usize,
}

impl Position {
    pub fn offset(self, source: &str, lines: &[usize]) -> Result<usize> {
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
