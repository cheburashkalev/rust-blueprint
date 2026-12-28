// Native input adapted from the Apache-2.0 GPUI 0.2.2 input example.
use crate::gpui_editor::graphite as theme;
use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine,
    SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, hsla,
    point, prelude::*, px, relative, rgb, rgba, size,
};
use unicode_segmentation::*;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        ShowCharacterPalette,
        SubmitProperty,
        InsertNewline,
        Up,
        Down,
        SelectUp,
        SelectDown,
        DocumentHome,
        DocumentEnd,
        Paste,
        Cut,
        Copy,
    ]
);

pub(super) struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    compact_search: bool,
    graphite_search: bool,
    large_project_field: bool,
    project_url_field: bool,
    multiline: bool,
    property: bool,
    canvas_scale: Option<f32>,
    canvas_text: bool,
    commit_edit: bool,
    staged_argument: bool,
    argument_focused: bool,
    argument_focus: Option<gpui::Subscription>,
    dirty: bool,
    blur: Option<gpui::Subscription>,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Vec<LineLayout>,
    last_line_height: Pixels,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    scroll_x: Pixels,
}

pub(super) struct Commit {
    pub save_document: bool,
}
impl gpui::EventEmitter<Commit> for TextInput {}

pub(super) struct CancelArgument;
impl gpui::EventEmitter<CancelArgument> for TextInput {}

pub(super) struct Change;
impl gpui::EventEmitter<Change> for TextInput {}

impl TextInput {
    pub(super) fn new(value: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: value.into(),
            placeholder: "".into(),
            compact_search: false,
            graphite_search: false,
            large_project_field: false,
            project_url_field: false,
            multiline: false,
            property: false,
            canvas_scale: None,
            canvas_text: false,
            commit_edit: false,
            staged_argument: false,
            argument_focused: false,
            argument_focus: None,
            dirty: false,
            blur: None,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: Vec::new(),
            last_line_height: px(20.),
            last_bounds: None,
            is_selecting: false,
            scroll_x: px(0.),
        }
    }

    pub(super) fn large_project_field(mut self) -> Self {
        self.large_project_field = true;
        self
    }

    pub(super) fn project_url_field(mut self) -> Self {
        self.large_project_field = true;
        self.project_url_field = true;
        self.focus_handle = self.focus_handle.tab_stop(true).tab_index(1);
        self
    }

    pub(super) fn with_placeholder(mut self, placeholder: &'static str) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub(super) fn property(value: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            property: true,
            ..Self::new(value, cx)
        }
    }

    pub(super) fn canvas_property(
        value: impl Into<SharedString>,
        zoom: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            canvas_scale: Some(zoom),
            ..Self::property(value, cx)
        }
    }

    pub(super) fn multiline_property(
        value: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            multiline: true,
            ..Self::property(value, cx)
        }
    }

    pub(super) fn canvas_text_property(
        value: impl Into<SharedString>,
        zoom: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        Self { canvas_text: true, ..Self::canvas_property(value, zoom, cx) }
    }

    pub(super) fn multiline_canvas_text(
        value: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self { canvas_text: true, ..Self::multiline_property(value, cx) }
    }

    pub(super) fn is_multiline(&self) -> bool {
        self.multiline
    }

    fn expand_canvas_text(&mut self, added: &str) {
        if self.canvas_text && added.contains(['\n', '\r']) {
            self.multiline = true;
            self.canvas_scale = None;
        }
    }

    fn line_count(&self) -> usize {
        if self.multiline {
            self.content.split('\n').count()
        } else {
            1
        }
    }

    pub(super) fn inspector_field(value: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            commit_edit: true,
            ..Self::property(value, cx)
        }
    }

    pub(super) fn argument_field(
        value: String, plain_text: bool, placeholder: &'static str, cx: &mut Context<Self>,
    ) -> Self {
        Self {
            multiline: value.contains(['\n', '\r']),
            canvas_text: plain_text,
            staged_argument: true,
            placeholder: placeholder.into(),
            ..Self::inspector_field(value, cx)
        }
    }

    pub(super) fn argument_edited(&self) -> bool {
        self.dirty
    }

    pub(super) fn argument_focused(&self) -> bool {
        self.argument_focused
    }

    pub(super) fn reset_argument_value(&mut self, value: String, placeholder: &'static str, cx: &mut Context<Self>) {
        self.multiline = value.contains(['\n', '\r']);
        self.placeholder = placeholder.into();
        if self.content.as_ref() != value {
            self.set_value(value, cx);
        } else {
            // Do not move the caret just because Enter accepted the value.
            self.dirty = false;
            cx.notify();
        }
    }

    pub(super) fn finish_edit(&mut self, save_document: bool, cx: &mut Context<Self>) {
        if self.staged_argument || std::mem::take(&mut self.dirty) || save_document {
            cx.emit(Commit { save_document });
        }
    }

    pub(super) fn compact_search(mut self) -> Self {
        self.compact_search = true;
        self
    }

    pub(super) fn graphite_search(mut self) -> Self {
        self.graphite_search = true;
        self
    }

    pub(super) fn value(&self) -> &str {
        &self.content
    }

    pub(super) fn set_value(&mut self, value: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.dirty = false;
        self.content = value.into();
        self.selected_range = self.content.len()..self.content.len();
        self.marked_range = None;
        self.scroll_x = px(0.);
        cx.notify();
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_and_select_all(window, cx);
    }

    pub(super) fn focus_and_select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let offset = self.cursor_offset();
        let start = if self.multiline {
            self.content[..offset]
                .rfind('\n')
                .map_or(0, |index| index + 1)
        } else {
            0
        };
        self.move_to(start, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let offset = self.cursor_offset();
        let end = if self.multiline {
            self.content[offset..]
                .find('\n')
                .map_or(self.content.len(), |index| offset + index)
        } else {
            self.content.len()
        };
        self.move_to(end, cx);
    }

    fn insert_newline(&mut self, _: &InsertNewline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
        cx.stop_propagation();
    }

    fn vertical(&mut self, delta: isize, select: bool, cx: &mut Context<Self>) {
        let offset = self.cursor_offset();
        let row = self
            .last_layout
            .partition_point(|line| line.range.end < offset);
        if let Some(current) = self.last_layout.get(row)
            && let Some(next) = row
                .checked_add_signed(delta)
                .and_then(|n| self.last_layout.get(n))
        {
            let x = current
                .line
                .x_for_index(offset.saturating_sub(current.range.start));
            let offset = next.range.start + next.line.closest_index_for_x(x);
            if select {
                self.select_to(offset, cx);
            } else {
                self.move_to(offset, cx);
            }
        }
        cx.stop_propagation();
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opening_multiline_preview = self.staged_argument && self.multiline
            && !self.focus_handle.is_focused(window);
        window.focus(&self.focus_handle, cx);
        if opening_multiline_preview {
            self.move_to(0, cx);
            self.select_to(self.content.len(), cx);
            return;
        }
        self.is_selecting = true;

        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let content = if self.canvas_text { text } else { pasted_text(&text, self.multiline) };
            self.replace_text_in_range(None, &content, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }

        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let row =
            (f32::from(position.y - bounds.top()) / f32::from(self.last_line_height)) as usize;
        self.last_layout
            .get(row)
            .map_or(self.content.len(), |line| {
                line.range.start
                    + line
                        .line
                        .closest_index_for_x(position.x - bounds.left())
                        .min(line.range.len())
            })
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.expand_canvas_text(new_text);
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range.take();
        self.dirty = self.commit_edit;
        cx.emit(Change);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.expand_canvas_text(new_text);
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|selected| {
                let offset = |utf16| {
                    let mut count = 0;
                    new_text
                        .char_indices()
                        .find_map(|(index, character)| {
                            if count >= utf16 {
                                return Some(index);
                            }
                            count += character.len_utf16();
                            None
                        })
                        .unwrap_or(new_text.len())
                };
                range.start + offset(selected.start)..range.start + offset(selected.end)
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());

        self.dirty = self.commit_edit;
        cx.emit(Change);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let position = |offset: usize| {
            let row = self
                .last_layout
                .partition_point(|line| line.range.end < offset);
            let line = self.last_layout.get(row)?;
            Some(point(
                bounds.left() - self.scroll_x + line.line.x_for_index(offset - line.range.start),
                bounds.top() + self.last_line_height * row as f32,
            ))
        };
        let from = position(range.start)?;
        let to = position(range.end)?;
        Some(Bounds::from_corners(
            from,
            point(to.x.max(from.x), to.y + self.last_line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let index = if self.multiline {
            self.index_for_mouse_position(point)
        } else {
            self.last_layout
                .first()?
                .line
                .index_for_x(point.x - bounds.left())?
        };
        Some(self.offset_to_utf16(index))
    }
}

fn pasted_text(text: &str, multiline: bool) -> String {
    if multiline {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.replace('\n', " ")
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct LineLayout {
    range: Range<usize>,
    line: ShapedLine,
}

struct PrepaintState {
    lines: Vec<LineLayout>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    scroll_x: Pixels,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (window.line_height() * self.input.read(cx).line_count() as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.as_ref();
        let cursor_offset = input.cursor_offset();
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let (display, text_color) = if content.is_empty() {
            (input.placeholder.as_ref(), hsla(0., 0., 0.65, 1.))
        } else {
            (content, style.color)
        };
        let segments = display.splitn(if input.multiline { usize::MAX } else { 1 }, '\n');
        let mut start = 0;
        let lines = segments
            .map(|text| {
                let end = start + text.len();
                let run = TextRun {
                    len: text.len(),
                    font: style.font(),
                    color: text_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let runs = if let Some(mark) = &input.marked_range
                    && mark.end > start
                    && mark.start < end
                {
                    let a = mark.start.max(start) - start;
                    let b = mark.end.min(end) - start;
                    vec![
                        TextRun {
                            len: a,
                            ..run.clone()
                        },
                        TextRun {
                            len: b - a,
                            underline: Some(UnderlineStyle {
                                color: Some(run.color),
                                thickness: px(1.),
                                wavy: false,
                            }),
                            ..run.clone()
                        },
                        TextRun {
                            len: text.len() - b,
                            ..run
                        },
                    ]
                    .into_iter()
                    .filter(|run| run.len > 0)
                    .collect()
                } else {
                    vec![run]
                };
                let line =
                    window
                        .text_system()
                        .shape_line(text.to_owned().into(), font_size, &runs, None);
                let range = start..end;
                start = end + 1;
                LineLayout { range, line }
            })
            .collect::<Vec<_>>();

        let cursor_row = lines.partition_point(|line| line.range.end < cursor_offset);
        let cursor_x = lines.get(cursor_row).map_or(px(0.), |line| {
            line.line.x_for_index(cursor_offset - line.range.start)
        });
        let available = (bounds.size.width - px(6.)).max(px(1.));
        let scroll_x = input
            .scroll_x
            .min(cursor_x)
            .max(cursor_x - available)
            .max(px(0.));
        let left = bounds.left() - scroll_x;
        let top = |row| bounds.top() + line_height * row as f32;
        let selection = &input.selected_range;
        let cursor = selection.is_empty().then(|| {
            fill(
                Bounds::new(
                    point(left + cursor_x, top(cursor_row)),
                    size(px(2.), line_height),
                ),
                gpui::blue(),
            )
        });
        let selections = if cursor.is_some() {
            Vec::new()
        } else {
            lines
                .iter()
                .enumerate()
                .filter_map(|(row, line)| {
                    if selection.start > line.range.end || selection.end <= line.range.start {
                        return None;
                    }
                    let x = |index: usize| {
                        line.line.x_for_index(
                            index.clamp(line.range.start, line.range.end) - line.range.start,
                        )
                    };
                    let includes_newline = input.multiline && selection.end > line.range.end;
                    Some(fill(
                        Bounds::from_corners(
                            point(left + x(selection.start), top(row)),
                            point(
                                left + x(selection.end)
                                    + if includes_newline { px(5.) } else { px(0.) },
                                top(row + 1),
                            ),
                        ),
                        rgba(theme::SELECTION),
                    ))
                })
                .collect()
        };
        PrepaintState {
            lines,
            cursor,
            selections,
            scroll_x,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        for selection in prepaint.selections.drain(..) {
            window.paint_quad(selection);
        }
        let line_height = window.line_height();
        let text_bounds = Bounds::new(
            point(bounds.left() - prepaint.scroll_x, bounds.top()),
            bounds.size,
        );
        for (row, line) in prepaint.lines.iter().enumerate() {
            let origin = point(
                text_bounds.left(),
                text_bounds.top() + line_height * row as f32,
            );
            if let Err(error) =
                line.line
                    .paint(origin, line_height, Default::default(), None, window, cx)
            {
                eprintln!("Text input paint failed: {error}");
            }
        }

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        self.input.update(cx, |input, _cx| {
            input.last_layout = std::mem::take(&mut prepaint.lines);
            input.last_bounds = Some(text_bounds);
            input.last_line_height = line_height;
            input.scroll_x = prepaint.scroll_x;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let canvas_size = self.canvas_scale.map(super::canvas::canvas_literal_size);
        if self.staged_argument && self.argument_focus.is_none() {
            self.argument_focus = Some(cx.on_focus(&self.focus_handle, window, |input, _, cx| {
                input.argument_focused = true;
                cx.notify();
            }));
        }
        if self.commit_edit && self.blur.is_none() {
            self.blur = Some(cx.on_blur(&self.focus_handle, window, |input, _, cx| {
                input.argument_focused = false;
                if !input.staged_argument || input.dirty {
                    input.finish_edit(false, cx);
                }
                cx.notify();
            }));
        }
        let compact_argument = self.staged_argument && self.multiline && !self.focus_handle.is_focused(window);
        let preview = compact_argument.then(|| self.content.escape_debug().to_string());
        self.argument_focused = self.staged_argument && self.focus_handle.is_focused(window);
        div()
            .flex()
            .when(self.staged_argument, |d| d.w_full().min_w_0().line_height(px(20.)).text_size(px(13.)))
            .key_context(if self.multiline && self.staged_argument {
                "TextInput MultilineText StagedArgument"
            } else if self.multiline {
                "TextInput MultilineText"
            } else if self.canvas_text && self.staged_argument {
                "TextInput CanvasText StagedArgument"
            } else if self.canvas_text {
                "TextInput CanvasText"
            } else if self.staged_argument {
                "TextInput StagedArgument"
            } else if self.commit_edit {
                "TextInput PropertyText"
            } else {
                "TextInput"
            })
            .track_focus(&self.focus_handle(cx))
            .tab_index(0)
            .focus(|style| style.border_color(rgb(theme::ACCENT)))
            .cursor(CursorStyle::IBeam)
            .when(self.commit_edit, |d| {
                d.on_mouse_down_out(cx.listener(|input, _, _, cx| {
                    if !input.staged_argument || input.dirty {
                        input.finish_edit(false, cx);
                    }
                }))
            })
            .when(self.staged_argument, |d| {
                d.on_action(cx.listener(|_, _: &super::ClosePopup, _, cx| {
                    cx.emit(CancelArgument);
                    cx.stop_propagation();
                }))
                .on_action(cx.listener(|input, _: &super::Undo, _, cx| {
                    if input.dirty {
                        cx.emit(CancelArgument);
                        cx.stop_propagation();
                    }
                }))
            })
            .when(self.commit_edit, |d| {
                d.on_action(cx.listener(|input, _: &SubmitProperty, _, cx| {
                        input.finish_edit(false, cx);
                        cx.stop_propagation();
                    }))
                    .on_action(cx.listener(|input, _: &super::Save, _, cx| {
                        input.finish_edit(true, cx);
                        cx.stop_propagation();
                    }))
            })
            .when(self.multiline || self.canvas_text, |d| d.on_action(cx.listener(Self::insert_newline)))
            .when(self.multiline, |d| {
                d.on_action(cx.listener(|input, _: &Up, _, cx| input.vertical(-1, false, cx)))
                    .on_action(cx.listener(|input, _: &Down, _, cx| input.vertical(1, false, cx)))
                    .on_action(
                        cx.listener(|input, _: &SelectUp, _, cx| input.vertical(-1, true, cx)),
                    )
                    .on_action(
                        cx.listener(|input, _: &SelectDown, _, cx| input.vertical(1, true, cx)),
                    )
                    .on_action(cx.listener(|input, _: &DocumentHome, _, cx| input.move_to(0, cx)))
                    .on_action(cx.listener(|input, _: &DocumentEnd, _, cx| {
                        input.move_to(input.content.len(), cx)
                    }))
            })
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .bg(rgb(theme::FIELD))
            .text_color(rgb(theme::TEXT))
            .border_1()
            .border_color(rgb(theme::FIELD_BORDER))
            .rounded(gpui::px(theme::CONTROL_RADIUS))
            .overflow_hidden()
            .line_height(px(22.))
            .text_size(px(13.))
            .when(self.large_project_field, |d| {
                d.w_full().min_w_0().items_center().h(px(if f32::from(window.viewport_size().width) < 1144. { 40. } else { 48. })).rounded(px(8.))
                    .bg(rgb(0x1b1e24)).font_family("Consolas").text_size(px(17.)).line_height(px(24.))
            })
            .when(self.property, |s| {
                s.line_height(px(20.)).text_size(px(12.))
            })
            .when_some(canvas_size, |field, (height, font, _)| {
                field.w_full().items_center().h(px(height)).line_height(px(height - 4.)).text_size(px(font))
            })
            .when(self.compact_search, |field| {
                field
                    .items_center()
                    .rounded_full()
                    .bg(rgb(theme::FIELD))
                    .pl(px(7.))
                    .line_height(px(18.))
                    .text_size(px(12.))
                    .child(
                        div()
                            .relative()
                            .w(px(12.))
                            .h(px(12.))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .absolute()
                                    .top(px(1.))
                                    .left(px(0.))
                                    .w(px(8.))
                                    .h(px(8.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(rgb(theme::QUIET)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top(px(8.))
                                    .left(px(7.))
                                    .w(px(3.))
                                    .h(px(2.))
                                    .bg(rgb(theme::QUIET)),
                            ),
                    )
            })
            .when(self.graphite_search, |field| {
                use super::graphite::{self, Icon};
                field
                    .items_center()
                    .rounded(px(4.))
                    .bg(rgb(graphite::FIELD))
                    .border_color(rgb(graphite::BORDER))
                    .pl(px(8.))
                    .gap(px(4.))
                    .line_height(px(22.))
                    .text_size(px(14.))
                    .child(graphite::glyph(Icon::Search, graphite::QUIET))
            })
            .when(self.project_url_field, |d| {
                use super::graphite::{self, Icon};
                d.pl(px(13.)).child(graphite::glyph(Icon::Link, graphite::ACCENT))
            })
            .child(
                div()
                    .h(px(30.))
                    .w_full()
                    .p(px(4.))
                    .bg(rgb(theme::FIELD))
                    .when(self.large_project_field, |d| d.px(px(13.)).py_0().bg(rgb(0x1b1e24)))
                    .when(self.project_url_field, |d| d.flex_1().min_w_0().w_auto().pl(px(10.)))
                    .when(self.property, |s| s.h(px(20.)).py(px(1.)))
                    .when_some(canvas_size, |input, (height, _, inset)| {
                        input.min_w_0().h(px(height - 2.)).px(px(inset)).py(px(1.))
                    })
                    .when(self.staged_argument && !self.multiline, |s| s.h(px(24.)).px(px(6.)))
                    .when(self.multiline && !compact_argument, |s| {
                        let lines = self.line_count();
                        if self.staged_argument {
                            s.h(px((20. * lines as f32 + 2.).max(24.))).px(px(6.))
                        } else {
                            s.h(px(20. * lines.max(3) as f32 + 2.))
                        }
                    })
                    .when(compact_argument, |s| s.h(px(24.)).px(px(6.)))
                    .when(self.compact_search, |input| {
                        input
                            .flex_1()
                            .min_w_0()
                            .h(px(21.))
                            .py(px(1.))
                            .bg(rgb(theme::FIELD))
                    })
                    .when(self.graphite_search, |input| {
                        input.flex_1().min_w_0().bg(rgb(super::graphite::FIELD))
                    })
                    .when(!compact_argument, |d| d.child(TextElement { input: cx.entity() }))
                    .when_some(preview, |d, preview| d.child(div().min_w_0().truncate().child(preview))),
            )
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", SubmitProperty, Some("PropertyText")),
        KeyBinding::new("ctrl-enter", SubmitProperty, Some("StagedArgument")),
        KeyBinding::new("enter", InsertNewline, Some("MultilineText && !StagedArgument")),
        KeyBinding::new("enter", SubmitProperty, Some("StagedArgument")),
        KeyBinding::new("shift-enter", InsertNewline, Some("MultilineText && StagedArgument")),
        KeyBinding::new("ctrl-z", super::Undo, Some("StagedArgument")),
        KeyBinding::new("ctrl-y", super::Redo, Some("StagedArgument")),
        KeyBinding::new("shift-enter", InsertNewline, Some("CanvasText")),
        KeyBinding::new("up", Up, Some("MultilineText")),
        KeyBinding::new("down", Down, Some("MultilineText")),
        KeyBinding::new("shift-up", SelectUp, Some("MultilineText")),
        KeyBinding::new("shift-down", SelectDown, Some("MultilineText")),
        KeyBinding::new("ctrl-home", DocumentHome, Some("MultilineText")),
        KeyBinding::new("ctrl-end", DocumentEnd, Some("MultilineText")),
        KeyBinding::new("backspace", Backspace, Some("TextInput")),
        KeyBinding::new("delete", Delete, Some("TextInput")),
        KeyBinding::new("left", Left, Some("TextInput")),
        KeyBinding::new("right", Right, Some("TextInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
        KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
        KeyBinding::new("ctrl-a", SelectAll, Some("TextInput")),
        KeyBinding::new("ctrl-v", Paste, Some("TextInput")),
        KeyBinding::new("ctrl-c", Copy, Some("TextInput")),
        KeyBinding::new("ctrl-x", Cut, Some("TextInput")),
        KeyBinding::new("home", Home, Some("TextInput")),
        KeyBinding::new("end", End, Some("TextInput")),
    ]);
}

#[cfg(test)]
mod tests {
    use super::pasted_text;

    #[test]
    fn multiline_text_preserves_empty_and_edge_lines_but_single_line_paste_does_not_change() {
        assert_eq!(pasted_text("", true), "");
        assert_eq!(
            pasted_text("\r\nfirst\r\n\r\nhi 🦀\nlast\r", true),
            "\nfirst\n\nhi 🦀\nlast\n"
        );
        assert_eq!(pasted_text("a\nb", false), "a b");
    }
}
