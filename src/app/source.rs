use super::Editor;
use crate::{compiler::NodeSpans, graph::NodeId};
use eframe::egui::{self, TextBuffer};
use std::{borrow::Cow, collections::BTreeSet, ops::Range};

mod syntax;
#[cfg(test)]
mod tests;

pub(super) struct Preview<'a> {
    pub code: Cow<'a, str>,
    pub spans: NodeSpans,
    pub active: Option<usize>,
    pub functions: Vec<Range<usize>>,
}

pub(super) enum Selection {
    Nodes(BTreeSet<NodeId>),
    Function(usize, Range<usize>),
}

impl Preview<'_> {
    pub(super) fn selection(&self, range: Range<usize>) -> Selection {
        let touches = |f: &Range<usize>| {
            f.contains(&range.start) || (f.start < range.end && range.start < f.end)
        };
        if !self
            .active
            .and_then(|index| self.functions.get(index))
            .is_some_and(touches)
            && let Some(index) = self.functions.iter().position(touches)
        {
            Selection::Function(index, range)
        } else {
            Selection::Nodes(self.spans.nodes_in(range))
        }
    }
}

impl Editor {
    pub(super) fn live_source_panel(&mut self, ui: &mut egui::Ui) {
        ui.add(egui::Label::new(&self.status).truncate());
        ui.separator();
        let selected = self.canvas.selection().collect();
        let action =
            if let Some((path, text)) = self.cargo_project.as_ref().and_then(|c| c.source()) {
                ui.label(path.display().to_string());
                code_view(ui, ui.id().with(path), text, &[], None);
                None
            } else if let Some((path, preview)) = self.rust_source_preview() {
                ui.add(egui::Label::new(path.display().to_string()).truncate());
                match preview {
                    Ok(preview) => {
                        let ranges = highlights(&preview.spans, &selected);
                        code_view(ui, ui.id().with(path), &preview.code, &ranges, None)
                            .map(|r| preview.selection(r))
                    }
                    Err(error) => {
                        ui.weak(format!("{error:#}"));
                        None
                    }
                }
            } else if self.cargo_project.is_some() {
                ui.weak("Open a Rust file to view its source.");
                None
            } else {
                match self.plugins.compile_mapped(&self.graph) {
                    Ok(compiled) => {
                        let ranges = highlights(&compiled.nodes, &selected);
                        code_view(
                            ui,
                            ui.id().with(("generated", &self.path)),
                            &compiled.code,
                            &ranges,
                            None,
                        )
                        .map(|range| Selection::Nodes(compiled.nodes.nodes_in(range)))
                    }
                    Err(error) => {
                        ui.weak(format!("{error:#}"));
                        None
                    }
                }
            };
        if let Some(action) = action {
            self.apply_source_selection(ui, action);
        }
    }

    pub(super) fn apply_source_selection(&mut self, ui: &egui::Ui, action: Selection) {
        let nodes = match action {
            Selection::Nodes(nodes) => nodes,
            Selection::Function(index, range) => {
                if let Err(error) = self.select_source_function(index) {
                    self.report(Err(error));
                    return;
                }
                let Some((_, Ok(preview))) = self.rust_source_preview() else {
                    return;
                };
                preview.spans.nodes_in(range)
            }
        };
        self.canvas.select_from_source(nodes);
        ui.ctx().request_repaint();
    }
}

pub(super) fn highlights(spans: &NodeSpans, selected: &BTreeSet<NodeId>) -> Vec<Range<usize>> {
    let mut ranges: Vec<_> = spans
        .entries()
        .filter(|(_, n)| selected.contains(n))
        .map(|(r, _)| r.clone())
        .collect();
    ranges.sort_by_key(|r| r.start);
    let mut merged = Vec::<Range<usize>>::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && last.end >= range.start
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

/// Diagnostic line and whether it should be scrolled into view on this frame.
pub(super) fn code_view(
    ui: &mut egui::Ui,
    id: egui::Id,
    mut code: &str,
    highlights: &[Range<usize>],
    diagnostic: Option<(Range<usize>, bool)>,
) -> Option<Range<usize>> {
    let prior = egui::TextEdit::load_state(ui.ctx(), id).and_then(|s| s.cursor.char_range());
    let mut selection = None;
    let prev_key = id.with("highlighted-spans");
    let changed = ui.data_mut(|data| {
        let last = data.get_temp_mut_or_default::<Vec<Range<usize>>>(prev_key);
        if last.as_slice() == highlights {
            false
        } else {
            last.clear();
            last.extend_from_slice(highlights);
            true
        }
    });
    let target = diagnostic
        .as_ref()
        .filter(|(_, jump)| *jump)
        .map(|(r, _)| r.start)
        .or_else(|| {
            changed
                .then(|| highlights.first().map(|r| r.start))
                .flatten()
        });
    let mut scroll = egui::ScrollArea::both()
        .id_salt(id.with("scroll"))
        .auto_shrink([false; 2]);
    if let Some((line, true)) = &diagnostic {
        let row = code[..line.start]
            .bytes()
            .filter(|&byte| byte == b'\n')
            .count();
        scroll = scroll.vertical_scroll_offset(
            row.saturating_sub(3) as f32 * ui.text_style_height(&egui::TextStyle::Monospace),
        );
    }
    scroll.show(ui, |ui| {
        let mut layouter = |ui: &egui::Ui, buf: &dyn TextBuffer, _: f32| {
            let job = syntax::layout(
                ui,
                buf.as_str(),
                highlights,
                diagnostic.as_ref().map(|(r, _)| r),
            );
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        ui.horizontal_top(|ui| {
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let gutter = ui
                .allocate_space(egui::vec2(
                    if diagnostic.is_some() {
                        font.size * 3.8
                    } else {
                        0.0
                    },
                    1.0,
                ))
                .1;
            let output = egui::TextEdit::multiline(&mut code)
                .id(id)
                .code_editor()
                .frame(false)
                .desired_width(f32::INFINITY)
                .layouter(&mut layouter)
                .show(ui);
            if diagnostic.is_some() {
                for (i, row) in output.galley.rows.iter().enumerate() {
                    let rect = row.rect().translate(output.galley_pos.to_vec2());
                    if ui.clip_rect().intersects(rect) {
                        ui.painter().text(
                            egui::pos2(gutter.right(), rect.top()),
                            egui::Align2::RIGHT_TOP,
                            (i + 1).to_string(),
                            font.clone(),
                            ui.visuals().weak_text_color(),
                        );
                    }
                }
            }
            if let Some(byte) = target
                && (diagnostic.as_ref().is_some_and(|(_, jump)| *jump)
                    || !output.response.has_focus())
            {
                let cursor =
                    egui::text::CCursor::new(code.char_index_from_byte_index(byte.min(code.len())));
                let rect = output
                    .galley
                    .pos_from_cursor(cursor)
                    .translate(output.galley_pos.to_vec2());
                ui.scroll_to_rect(rect, None);
            }
            if let Some(cursor) = output.cursor_range
                && output.response.has_focus()
                && (Some(cursor) != prior || output.response.clicked())
            {
                let chars = cursor.as_sorted_char_range();
                selection = Some(
                    code.byte_index_from_char_index(chars.start)
                        ..code.byte_index_from_char_index(chars.end),
                );
            }
        });
    });
    selection
}
