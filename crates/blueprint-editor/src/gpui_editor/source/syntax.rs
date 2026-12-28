//! Immediate Rust tokenization, refined asynchronously for the exact displayed document.
use super::*;
use blueprint_application::analysis::highlighting::{self, Role, Symbol};
use rustc_lexer::{LiteralKind, TokenKind as K};
use std::collections::BTreeMap;

pub(super) const TEXT: u32 = 0xd6dae3;
pub(super) const NODE: u32 = 0x264564;
pub(super) const MARK: u32 = 0x2c506d;
pub(super) const HIT: u32 = 0x50401f;
pub(super) const CURRENT_HIT: u32 = 0x694914;
pub(super) const ERROR: u32 = 0x622f3a;
pub(super) const PAIR: u32 = 0x20534f;

pub(super) fn ink(role: Role, highlighted: bool) -> u32 {
    use Role::*;
    let base: u32 = match role {
        Keyword => 0xff985f,
        Primitive => 0xf4a972,
        Function => 0x74afff,
        Type => 0x79d4c5,
        Trait => 0x92ccec,
        Generic | Lifetime => 0xbba4ef,
        Constant | Variant => 0xdca0ee,
        Parameter => 0xeac68b,
        Local => TEXT,
        Field => 0xc5a5f6,
        Module => 0xacb9cf,
        Macro => 0x8ed9df,
        Attribute | Escape => 0xe7c36e,
        Number => 0x75c7ef,
        String => 0x92c985,
        Operator => 0xc2c8d3,
        Comment => 0x929ca9,
    };
    if !highlighted {
        return base;
    }
    // Keep the hue while raising the foreground against selection and search fills.
    let lift = |shift: u32| {
        let c = (base >> shift) & 255;
        (c + (255 - c) * 2 / 5) << shift
    };
    lift(16) | lift(8) | lift(0)
}

#[derive(Default)]
pub(super) struct Syntax {
    lexical: Vec<Symbol>,
    semantic: Vec<Symbol>,
    pairs: BTreeMap<usize, usize>,
    task: Option<gpui::Task<()>>,
}

fn identifier(word: &str, prev: &str, next: &str) -> Role {
    use Role::*;
    match word {
        "fn" | "let" | "mut" | "async" | "await" | "pub" | "mod" | "use" | "struct" | "enum"
        | "impl" | "return" | "match" | "if" | "else" | "loop" | "for" | "while" | "self"
        | "Self" | "as" | "move" | "type" | "const" | "static" | "trait" | "unsafe" | "where"
        | "dyn" | "ref" | "in" | "extern" | "crate" | "super" | "continue" | "break" | "true"
        | "false" | "union" | "yield" | "gen" => Keyword,
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
        | "usize" | "f32" | "f64" | "char" | "str" | "bool" => Primitive,
        _ if prev == "fn" => Function,
        _ if prev == "trait" => Trait,
        _ if matches!(prev, "struct" | "type" | "enum" | "union") => Type,
        _ if matches!(prev, "const" | "static") => Constant,
        _ if next.starts_with('!') && !next.starts_with("!=") => Macro,
        _ if word.chars().any(|c| c.is_uppercase()) && !word.chars().any(|c| c.is_lowercase()) => {
            Constant
        }
        _ if word.starts_with(char::is_uppercase) => Type,
        _ if next.starts_with('(') || next.starts_with("::<") => Function,
        _ if prev == "." => Field,
        _ if next.starts_with("::") || prev == "mod" => Module,
        _ => Local,
    }
}

impl Syntax {
    pub fn new(text: &str) -> Self {
        let mut syntax = Self::default();
        let mut offset = 0;
        let mut stack = Vec::new();
        let mut prev = "";
        for t in rustc_lexer::tokenize(text) {
            let start = offset;
            offset += t.len;
            let word = &text[start..offset];
            let kind = t.kind;
            let role = match kind {
                K::Whitespace => continue,
                K::LineComment | K::BlockComment { .. } => Role::Comment,
                K::Literal {
                    kind: LiteralKind::Int { .. } | LiteralKind::Float { .. },
                    ..
                } => Role::Number,
                K::Literal { .. } => Role::String,
                K::Lifetime { .. } => Role::Lifetime,
                K::Ident | K::RawIdent => identifier(word, prev, text[offset..].trim_start()),
                K::Pound => Role::Attribute,
                K::OpenParen | K::OpenBrace | K::OpenBracket => {
                    stack.push((kind, start));
                    Role::Operator
                }
                K::CloseParen | K::CloseBrace | K::CloseBracket => {
                    if let Some((open, at)) = stack.pop()
                        && matches!(
                            (open, kind),
                            (K::OpenParen, K::CloseParen)
                                | (K::OpenBrace, K::CloseBrace)
                                | (K::OpenBracket, K::CloseBracket)
                        )
                    {
                        syntax.pairs.insert(at, start);
                        syntax.pairs.insert(start, at);
                    }
                    Role::Operator
                }
                _ => Role::Operator,
            };
            syntax.lexical.push(Symbol {
                bytes: start..offset,
                role,
                mutable: prev == "mut" && role == Role::Local,
            });
            if role != Role::Comment {
                prev = word;
            }
        }
        syntax
    }

    pub fn pair(&self, cursor: Option<usize>) -> Option<(usize, usize)> {
        let at = cursor?;
        let first = if self.pairs.contains_key(&at) {
            at
        } else {
            at.checked_sub(1)?
        };
        Some((first, *self.pairs.get(&first)?))
    }

    pub fn layers(&self, start: usize, end: usize) -> [&[Symbol]; 2] {
        [&self.semantic, &self.lexical].map(|tokens| {
            let first = tokens.partition_point(|t| t.bytes.end <= start);
            let last = tokens.partition_point(|t| t.bytes.start < end);
            &tokens[first..last]
        })
    }
}

impl Editor {
    pub(super) fn request_source_colors(&mut self, cx: &mut Context<Self>) {
        if self.problem.showing {
            return;
        }
        let Some(view) = self.source_view.as_mut() else {
            return;
        };
        if !view.valid_source || view.syntax.task.is_some() || self.session.document.is_none() {
            return;
        }
        // The view owns the task. Replacing it drops the debounce and its callback.
        view.syntax.task = Some(cx.spawn(async move |editor, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            let Ok(Some(snapshot)) = editor.update(cx, |e, _| {
                let doc = e.session.document.as_ref()?;
                let view = e.source_view.as_ref()?;
                e.session
                    .analyzer
                    .snapshot(&doc.path, &view.text, doc.revision().value())
                    .ok()
            }) else {
                return;
            };
            let stamp = snapshot.stamp().clone();
            let result = cx
                .background_executor()
                .spawn(async move { highlighting::symbols(&snapshot) })
                .await;
            let Ok(symbols) = result else { return };
            let _ = editor.update(cx, |e, cx| {
                if let Some(doc) = &e.session.document
                    && doc.identity == stamp.path
                    && doc.revision().value() == stamp.revision
                    && let Some(view) = &mut e.source_view
                    && view.text == stamp.text.as_ref()
                {
                    view.syntax.semantic = symbols;
                    cx.notify();
                }
            });
        }));
    }
}

pub(super) fn indent_starts(line: &str) -> Vec<usize> {
    let mut columns = 0;
    let mut start = 0;
    let mut guides = Vec::new();
    for (i, b) in line.bytes().enumerate() {
        match b {
            b' ' => columns += 1,
            b'\t' => columns = 4,
            _ => break,
        }
        if columns == 4 {
            guides.push(start);
            start = i + 1;
            columns = 0;
        }
    }
    guides
}
