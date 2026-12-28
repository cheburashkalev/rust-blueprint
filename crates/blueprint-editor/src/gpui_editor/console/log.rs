//! A projection over the raw transcript. Byte offsets refer to the original stream.
use super::*;
use std::ops::Range;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stream {
    #[default]
    All,
    Build,
    Program,
    Warnings,
    Errors,
    Raw,
}
impl Stream {
    pub fn title(self) -> &'static str {
        match self {
            Self::All => "All output",
            Self::Program => "Program",
            Self::Build => "Build",
            Self::Warnings => "Warnings",
            Self::Errors => "Errors",
            Self::Raw => "Raw output",
        }
    }
    fn accepts(self, kind: Kind) -> bool {
        match self {
            Self::All | Self::Raw => true,
            Self::Build => kind != Kind::Output,
            Self::Program => matches!(kind, Kind::Running | Kind::Output),
            Self::Warnings => matches!(kind, Kind::Warning(_)),
            Self::Errors => matches!(kind, Kind::Error(_)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Command,
    Directory,
    Build,
    Running,
    Warning(Option<usize>),
    Error(Option<usize>),
    Output,
    Plain,
    Fold(usize),
    Snippet(usize),
    Help(usize),
}
impl Kind {
    pub fn issue(self) -> Option<usize> {
        match self {
            Self::Warning(i) | Self::Error(i) => i,
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub kind: Kind,
    pub text: String,
    pub number: usize,
    pub continuation: bool,
    pub offset: usize,
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Options {
    pub stream: Stream,
    pub query: String,
    pub columns: usize,
    pub inline: Option<usize>,
    pub full_command: bool,
    pub fold: bool,
    pub start: usize,
}
#[derive(Default)]
pub(super) struct Log {
    pub rows: Vec<Entry>,
    pub hits: Vec<(usize, Range<usize>)>,
    pub hit: usize,
    pub widest: Option<usize>,
    pub options: Options,
    seen: usize,
    resume: usize,
    running: bool,
    numbered: usize,
    max_width: usize,
}

fn short_command(cmd: &str) -> String {
    // The runner quotes each argument as a JSON string, including Windows paths.
    let Ok(args) = serde_json::Deserializer::from_str(cmd)
        .into_iter::<String>()
        .collect::<Result<Vec<_>, _>>()
    else {
        return cmd.into();
    };
    let mut short = Vec::new();
    let mut skip = false;
    for arg in args.iter().skip(1) {
        if skip {
            skip = false;
            continue;
        }
        if matches!(arg.as_str(), "--color" | "--package" | "--manifest-path") {
            skip = true;
            continue;
        }
        if arg.starts_with("--message-format=") {
            continue;
        }
        short.push(if arg.contains(char::is_whitespace) {
            format!("{arg:?}")
        } else {
            arg.clone()
        });
    }
    if short.is_empty() {
        cmd.to_owned()
    } else {
        short.join(" ")
    }
}

fn classify(line: &str, program: bool, full: bool) -> (Kind, String) {
    if program {
        return (Kind::Output, line.into());
    }
    let s = line.trim_start();
    if let Some(cmd) = s.strip_prefix("Cargo command: ") {
        (
            Kind::Command,
            if full { cmd.into() } else { short_command(cmd) },
        )
    } else if let Some(dir) = s.strip_prefix("Working directory: ") {
        (Kind::Directory, dir.trim_start_matches(r"\\?\").into())
    } else if let Some(exe) = s.strip_prefix("Running ") {
        (Kind::Running, exe.trim_matches(char::from(96)).into())
    } else if let Some(profile) = s.strip_prefix("Finished ") {
        (Kind::Build, profile.into())
    } else if let Some(warning) = s.strip_prefix("warning: ") {
        (Kind::Warning(None), warning.into())
    } else if s.starts_with("error[") || s.starts_with("error:") {
        (Kind::Error(None), s.trim_start_matches("error: ").into())
    } else {
        (Kind::Plain, line.into())
    }
}

impl Log {
    fn push(&mut self, kind: Kind, text: String, offset: usize, number: usize) {
        let mut ranges = Vec::new();
        let mut start = 0;
        let mut width = 0;
        let cols = self.options.columns;
        if cols > 0 {
            for (i, c) in text.char_indices() {
                let n = if c == '\t' {
                    4
                } else if c as u32 >= 0x2e80 {
                    2
                } else {
                    1
                };
                if width + n > cols && width > 0 {
                    ranges.push(start..i);
                    start = i;
                    width = 0;
                }
                width += n;
            }
        }
        ranges.push(start..text.len());
        let mut matches = text
            .match_indices(&self.options.query)
            .filter(|_| !self.options.query.is_empty())
            .peekable();
        for r in ranges {
            let value = &text[r.clone()];
            let count = value.chars().count();
            if self.widest.is_none() || count > self.max_width {
                self.max_width = count;
                self.widest = Some(self.rows.len());
            }
            if !self.options.query.is_empty() {
                while let Some(&(i, st)) = matches.peek() {
                    if i >= r.end {
                        break;
                    }
                    self.hits.push((
                        self.rows.len(),
                        i.saturating_sub(r.start)..(i + st.len()).min(r.end) - r.start,
                    ));
                    matches.next();
                }
            }
            self.rows.push(Entry {
                kind,
                text: value.into(),
                number,
                continuation: r.start != 0,
                offset,
            });
        }
    }

    /// Reuse completed lines while a process streams chunks, including prompts without LF.
    pub fn sync(
        &mut self,
        raw: &str,
        issues: &std::collections::BTreeMap<usize, Report>,
        opts: Options,
    ) -> bool {
        if opts != self.options || raw.len() < self.seen || self.seen == 0 {
            // Clear only sets the visible offset. The Cargo-to-program boundary
            // and program line numbers are properties of the original stream.
            let mut running = false;
            let mut numbered = 0;
            let mut offset = 0;
            while offset < opts.start {
                if let Some(report) = issues.get(&offset) {
                    offset = report.end;
                    continue;
                }
                let tail = &raw[offset..opts.start];
                let Some(newline) = tail.find('\n') else {
                    break;
                };
                let line = tail[..newline].trim_end_matches('\r');
                if running {
                    numbered += 1;
                } else if classify(line, false, false).0 == Kind::Running {
                    running = true;
                }
                offset += newline + 1;
            }
            *self = Self {
                resume: opts.start,
                options: opts,
                running,
                numbered,
                ..Default::default()
            };
        } else if self.seen == raw.len() {
            return false;
        }
        if self.resume < self.seen {
            while self.rows.last().is_some_and(|r| r.offset >= self.resume) {
                self.rows.pop();
            }
            self.hits.retain(|(i, _)| *i < self.rows.len());
            if self.widest.is_some_and(|i| i >= self.rows.len()) {
                self.widest = None;
                self.max_width = 0;
            }
        }
        let mut offset = self.resume;
        self.seen = raw.len();
        let mut folded = false;
        let mut program = self.running;
        let mut number = self.numbered;
        while offset < raw.len() {
            let tail = &raw[offset..];
            let len = tail.find('\n').map_or(tail.len(), |i| i + 1);
            let line = tail[..len].trim_end_matches(['\r', '\n']);
            let mut end = offset + len;
            let (kind, mut text) = if self.options.stream == Stream::Raw {
                (Kind::Plain, line.into())
            } else if let Some(report) = issues.get(&offset) {
                let p = &report.problem;
                let k = if p.severity == Severity::Error {
                    Kind::Error(Some(offset))
                } else {
                    Kind::Warning(Some(offset))
                };
                end = report.end;
                (k, p.message.clone())
            } else {
                classify(line, program, self.options.full_command)
            };
            if kind == Kind::Command
                && !self.options.full_command
                && !self.options.query.is_empty()
                && !text.contains(&self.options.query)
            {
                let (_, full) = classify(line, program, true);
                if full.contains(&self.options.query) {
                    text = full;
                }
            }
            if kind == Kind::Output {
                number += 1;
            }
            if self.options.stream.accepts(kind) {
                if !self.options.query.is_empty() && kind.issue().is_some() {
                    let detail = &raw[offset..end];
                    if detail.matches(&self.options.query).count()
                        > text.matches(&self.options.query).count()
                    {
                        text = detail
                            .lines()
                            .filter(|l| l.contains(&self.options.query))
                            .collect::<Vec<_>>()
                            .join("  ");
                    }
                }
                if kind == Kind::Output && self.options.fold && !folded {
                    folded = true;
                    let lines = tail.lines().count();
                    if lines > 24 {
                        let keep = tail
                            .trim_end_matches(['\r', '\n'])
                            .rfind('\n')
                            .map_or(0, |i| i + 1);
                        if keep > 0 {
                            let n = tail[..keep].lines().count();
                            self.push(
                                Kind::Fold(n),
                                format!(
                                    "{n} lines   ·   {}  …",
                                    line.chars().take(40).collect::<String>()
                                ),
                                offset,
                                number,
                            );
                            offset += keep;
                            self.resume = offset;
                            number += n - 1;
                            continue;
                        }
                    }
                }
                self.push(kind, text, offset, number);
                if let Some(id) = kind.issue().filter(|id| Some(*id) == self.options.inline) {
                    self.push(Kind::Snippet(id), String::new(), offset, 0);
                    self.push(Kind::Help(id), String::new(), offset, 0);
                }
            }
            if kind == Kind::Running {
                program = true;
            }
            if raw[..end].ends_with('\n') || kind.issue().is_some() {
                self.resume = end;
                self.running = program;
                self.numbered = number;
            }
            offset = end;
        }
        self.hit = self.hit.min(self.hits.len().saturating_sub(1));
        true
    }
}
