use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Problem {
    pub severity: Severity,
    pub location: Option<SourceLocation>,
    pub code: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceLocation {
    pub path: PathBuf,
    identity: PathBuf,
    pub line: usize,
    pub column: usize,
    pub checked_line: Option<String>,
    pub generated: bool,
}

impl SourceLocation {
    pub fn matches_file(&self, path: &Path, identity: &Path) -> bool {
        !self.generated && (self.path == path || self.identity == identity)
    }

    pub fn line_starts(source: &str) -> Vec<usize> {
        std::iter::once(0)
            .chain(source.match_indices('\n').map(|(index, _)| index + 1))
            .collect()
    }

    pub fn offset(&self, source: &str, starts: &[usize]) -> Option<usize> {
        let line = self.line.checked_sub(1)?;
        let mut start = *starts.get(line)?;
        let end = starts.get(line + 1).copied().unwrap_or(source.len());
        let text = source.get(start..end)?.trim_end_matches(['\r', '\n']);
        let text = if line == 0
            && let Some(without_bom) = text.strip_prefix('\u{feff}')
        {
            start += '\u{feff}'.len_utf8();
            without_bom
        } else {
            text
        };
        if self
            .checked_line
            .as_deref()
            .is_some_and(|checked| checked != text)
        {
            return None;
        }
        Some(
            text.char_indices()
                .nth(self.column.saturating_sub(1))
                .map_or(start + text.len(), |(column, _)| start + column),
        )
    }
}

#[derive(Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub(super) enum CargoMessage {
    CompilerMessage {
        message: Diagnostic,
        manifest_path: Option<PathBuf>,
    },
    CompilerArtifact,
    BuildScriptExecuted,
    BuildFinished {
        success: bool,
    },
}

#[derive(Deserialize)]
pub(super) struct Diagnostic {
    message: String,
    level: String,
    code: Option<Code>,
    spans: Vec<Span>,
    rendered: Option<String>,
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
struct Span {
    file_name: PathBuf,
    line_start: usize,
    column_start: usize,
    is_primary: bool,
    #[serde(default)]
    text: Vec<SpanLine>,
    expansion: Option<Box<Expansion>>,
}

#[derive(Deserialize)]
struct Expansion {
    span: Span,
}

#[derive(Deserialize)]
struct SpanLine {
    text: String,
}

impl Diagnostic {
    pub(super) fn into_problem(
        self,
        root: &Path,
        manifest: Option<&Path>,
        generated: Option<&Path>,
    ) -> (Option<Problem>, String) {
        let severity = match self.level.as_str() {
            "warning" => Some(Severity::Warning),
            level if level == "error" || level.starts_with("error:") => Some(Severity::Error),
            _ => None,
        };
        let output = self
            .rendered
            .unwrap_or_else(|| format!("{}: {}\n", self.level, self.message));
        let problem = severity.map(|severity| {
            let location = self
                .spans
                .into_iter()
                .filter(|span| span.is_primary)
                .find_map(|span| {
                    std::iter::successors(Some(&span), |span| {
                        span.expansion.as_ref().map(|expansion| &expansion.span)
                    })
                    .find_map(|span| {
                        let mut path = root.join(&span.file_name);
                        if !path.is_file()
                            && let Some(package) = manifest.and_then(Path::parent)
                        {
                            path = package.join(&span.file_name);
                        }
                        if span.line_start == 0
                            || !path.extension().is_some_and(|ext| ext == "rs")
                            || !path.is_file()
                        {
                            return None;
                        }
                        let identity = path.canonicalize().unwrap_or_else(|_| path.clone());
                        Some(SourceLocation {
                            generated: generated
                                .is_some_and(|main| main == path || main == identity),
                            identity,
                            path,
                            line: span.line_start,
                            column: span.column_start,
                            checked_line: span.text.first().map(|line| line.text.clone()),
                        })
                    })
                });
            Problem {
                severity,
                location,
                code: self.code.map(|code| code.code),
                message: self.message,
            }
        });
        (problem, output)
    }
}
