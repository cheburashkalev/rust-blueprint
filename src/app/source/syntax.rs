use eframe::egui::{
    self, Color32, FontId, TextFormat,
    cache::{ComputerMut, FrameCache},
    text::LayoutJob,
};
use rustc_lexer::{LiteralKind, TokenKind};
use std::ops::Range;

type Key<'a> = (
    &'a str,
    &'a FontId,
    Color32,
    &'a [Range<usize>],
    Option<&'a Range<usize>>,
);

pub(super) fn layout(
    ui: &egui::Ui,
    code: &str,
    selected: &[Range<usize>],
    diagnostic: Option<&Range<usize>>,
) -> LayoutJob {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let normal = ui.visuals().text_color();
    ui.ctx().memory_mut(|m| {
        m.caches
            .cache::<FrameCache<LayoutJob, Highlighter>>()
            .get((code, &font, normal, selected, diagnostic))
    })
}

#[derive(Default)]
struct Highlighter;

impl ComputerMut<Key<'_>, LayoutJob> for Highlighter {
    fn compute(&mut self, (code, font, normal, selected, diagnostic): Key<'_>) -> LayoutJob {
        let mut job = LayoutJob::default();
        let mut offset = 0;
        for token in rustc_lexer::tokenize(code) {
            let end = offset + token.len;
            let text = &code[offset..end];
            let color = match token.kind {
                TokenKind::LineComment | TokenKind::BlockComment { .. } => {
                    Color32::from_rgb(143, 166, 138)
                }
                TokenKind::Literal {
                    kind: LiteralKind::Int { .. } | LiteralKind::Float { .. },
                    ..
                } => Color32::from_rgb(232, 177, 127),
                TokenKind::Literal { .. } => Color32::from_rgb(171, 205, 147),
                TokenKind::Lifetime { .. } => Color32::from_rgb(226, 173, 122),
                TokenKind::Ident
                    if matches!(
                        text,
                        "as" | "async"
                            | "await"
                            | "break"
                            | "const"
                            | "continue"
                            | "crate"
                            | "dyn"
                            | "else"
                            | "enum"
                            | "extern"
                            | "false"
                            | "fn"
                            | "for"
                            | "gen"
                            | "if"
                            | "impl"
                            | "in"
                            | "let"
                            | "loop"
                            | "match"
                            | "mod"
                            | "move"
                            | "mut"
                            | "pub"
                            | "ref"
                            | "return"
                            | "self"
                            | "static"
                            | "struct"
                            | "super"
                            | "trait"
                            | "true"
                            | "type"
                            | "union"
                            | "unsafe"
                            | "use"
                            | "where"
                            | "while"
                            | "yield"
                    ) =>
                {
                    Color32::from_rgb(201, 161, 235)
                }
                TokenKind::Ident
                    if text.starts_with(char::is_uppercase)
                        || matches!(
                            text,
                            "str"
                                | "bool"
                                | "char"
                                | "f32"
                                | "f64"
                                | "u8"
                                | "u16"
                                | "u32"
                                | "u64"
                                | "u128"
                                | "usize"
                                | "i8"
                                | "i16"
                                | "i32"
                                | "i64"
                                | "i128"
                                | "isize"
                        ) =>
                {
                    Color32::from_rgb(114, 199, 198)
                }
                TokenKind::Ident | TokenKind::RawIdent
                    if code[end..].trim_start().starts_with(['(', '!']) =>
                {
                    Color32::from_rgb(134, 194, 239)
                }
                _ => normal,
            };
            while offset < end {
                let mut stop = end;
                let mut background = Color32::TRANSPARENT;
                let next = selected.get(selected.partition_point(|r| r.end <= offset));
                for (range, fill) in [
                    (diagnostic, Color32::from_rgb(82, 62, 34)),
                    (next, Color32::from_rgb(45, 80, 108)),
                ] {
                    if let Some(r) = range {
                        if r.contains(&offset) {
                            background = fill;
                            stop = stop.min(r.end);
                        } else if r.start > offset {
                            stop = stop.min(r.start);
                        }
                    }
                }
                job.append(
                    &code[offset..stop],
                    0.0,
                    TextFormat {
                        font_id: font.clone(),
                        color,
                        background,
                        ..Default::default()
                    },
                );
                offset = stop;
            }
        }
        job
    }
}
