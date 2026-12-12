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
    pub moved_at: Vec<SourceLocation>,
    pub related: Vec<(SourceLocation, String)>,
    pub code: Option<String>,
    pub message: String,
    pub explanation: String,
    pub suggestions: Vec<Suggestion>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Suggestion {
    pub message: String,
    pub site: SourceLocation,
    pub replacement: String,
    pub automatic: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceLocation {
    pub path: PathBuf,
    identity: PathBuf,
    pub line: usize,
    pub column: usize,
    pub checked_line: Option<String>,
    end_line: usize,
    end_column: usize,
    checked_lines: Vec<String>,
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

    /// Rust columns count Unicode scalar values. Reject changed lines and invalid
    /// columns instead of silently navigating to byte zero or to another token.
    pub fn checked_range(&self, source: &str) -> Option<std::ops::Range<usize>> {
        let starts = Self::line_starts(source);
        let line_text = |number: usize| {
            let i = number.checked_sub(1)?;
            let a = *starts.get(i)?;
            let b = starts.get(i + 1).copied().unwrap_or(source.len());
            let raw = source.get(a..b)?.trim_end_matches(['\r', '\n']);
            let text = if i == 0 {
                raw.strip_prefix('\u{feff}').unwrap_or(raw)
            } else {
                raw
            };
            Some((a + raw.len() - text.len(), text))
        };
        let point = |number: usize, column: usize| {
            let (a, text) = line_text(number)?;
            let at = text
                .char_indices()
                .map(|(i, _)| i)
                .chain(std::iter::once(text.len()))
                .nth(column.checked_sub(1)?)?;
            Some(a + at)
        };
        for (i, expected) in self.checked_lines.iter().enumerate() {
            if line_text(self.line.checked_add(i)?)?.1 != expected {
                return None;
            }
        }
        let start = point(self.line, self.column)?;
        let end = point(self.end_line, self.end_column)?;
        (start <= end).then_some(start..end)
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
    #[serde(default)]
    children: Vec<Diagnostic>,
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
    #[serde(default)]
    line_end: Option<usize>,
    #[serde(default)]
    column_end: Option<usize>,
    suggested_replacement: Option<String>,
    suggestion_applicability: Option<String>,
    is_primary: bool,
    label: Option<String>,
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

#[cfg(test)]
impl Problem {
    pub(crate) fn from_rustc_json(line: &str, root: &Path) -> Option<Self> {
        serde_json::from_str::<Diagnostic>(line)
            .ok()?
            .into_problem(root, None, None)
            .0
    }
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
            let locate = |span: &Span| {
                std::iter::successors(Some(span), |span| {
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
                        generated: generated.is_some_and(|main| main == path || main == identity),
                        identity,
                        path,
                        line: span.line_start,
                        column: span.column_start,
                        end_line: span.line_end.unwrap_or(span.line_start),
                        end_column: span.column_end.unwrap_or(span.column_start),
                        checked_lines: span.text.iter().map(|l| l.text.clone()).collect(),
                        checked_line: span.text.first().map(|line| line.text.clone()),
                    })
                })
            };
            let location = self
                .spans
                .iter()
                .filter(|span| span.is_primary)
                .find_map(locate);
            let moved_at = if self.code.as_ref().is_some_and(|code| code.code == "E0382") {
                self.spans
                    .iter()
                    .filter(|span| {
                        !span.is_primary
                            && span.label.as_deref().is_some_and(|label| {
                                label.contains("moved here")
                                    || label.contains("moved into")
                                    || label.contains("moved due to")
                            })
                    })
                    .filter_map(locate)
                    .collect()
            } else {
                Vec::new()
            };
            let ownership = matches!(
                self.code.as_ref().map(|c| c.code.as_str()),
                Some(
                    "E0382"
                        | "E0499"
                        | "E0500"
                        | "E0501"
                        | "E0502"
                        | "E0503"
                        | "E0505"
                        | "E0506"
                        | "E0507"
                        | "E0515"
                        | "E0521"
                        | "E0597"
                        | "E0621"
                        | "E0716"
                        | "E0106"
                        | "E0261"
                        | "E0373"
                )
            ) || self.message.contains("lifetime may not live long enough");
            let related = if ownership {
                self.spans
                    .iter()
                    .filter_map(|span| {
                        let site = locate(span)?;
                        if Some(&site) == location.as_ref() {
                            return None;
                        }
                        Some((
                            site,
                            span.label
                                .clone()
                                .unwrap_or_else(|| "Related location".into()),
                        ))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let mut details = self
                .spans
                .iter()
                .filter(|s| s.is_primary)
                .filter_map(|s| s.label.clone())
                .collect::<Vec<_>>();
            let mut suggestions = Vec::new();
            for child in &self.children {
                details.push(format!("{} · {}", child.level, child.message));
                // Never apply an individual part of a multipart suggestion.
                let mut edits = child
                    .spans
                    .iter()
                    .filter(|s| s.suggested_replacement.is_some());
                let Some(span) = edits.next() else { continue };
                if edits.next().is_some() || span.expansion.is_some() {
                    continue;
                }
                let Some(site) = locate(span) else { continue };
                let automatic = span.suggestion_applicability.as_deref()
                    == Some("MachineApplicable")
                    && span.line_end.is_some()
                    && span.column_end.is_some()
                    && site
                        .end_line
                        .checked_sub(site.line)
                        .and_then(|n| n.checked_add(1))
                        == Some(site.checked_lines.len());
                suggestions.push(Suggestion {
                    message: child.message.clone(),
                    site,
                    replacement: span.suggested_replacement.clone().unwrap_or_default(),
                    automatic,
                });
            }
            Problem {
                explanation: details.join("\n"),
                suggestions,
                related,
                moved_at,
                severity,
                location,
                code: self.code.map(|code| code.code),
                message: self.message,
            }
        });
        (problem, output)
    }
}
