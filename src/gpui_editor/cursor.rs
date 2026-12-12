use gpui::{CursorStyle, Window};

#[derive(Clone, Default)]
pub(super) struct GestureCursor;

impl GestureCursor {
    pub(super) fn paint(&self, style: Option<CursorStyle>, window: &mut Window) {
        // GPUI 0.3 removed CursorStyle::None. Set the style directly; the
        // Windows platform applies it via WM_GPUI_CURSOR_STYLE_CHANGED.
        if let Some(style) = style {
            window.set_window_cursor_style(style);
        }
    }
}
