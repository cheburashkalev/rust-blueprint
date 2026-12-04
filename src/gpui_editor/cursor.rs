use gpui::{CursorStyle, Window};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Default)]
pub(super) struct GestureCursor(Rc<Cell<Option<CursorStyle>>>);

impl GestureCursor {
    pub(super) fn paint(&self, style: Option<CursorStyle>, window: &mut Window) {
        // GPUI 0.2 on Windows normally applies shape changes on WM_SETCURSOR.
        // Mouse capture suppresses that message. A visibility transition makes
        // GPUI apply the native cursor even while the pointer is stationary.
        if self.0.replace(style) != style && cfg!(windows) {
            window.set_window_cursor_style(CursorStyle::None);
            window.request_animation_frame();
        } else if let Some(style) = style {
            window.set_window_cursor_style(style);
        }
    }
}
