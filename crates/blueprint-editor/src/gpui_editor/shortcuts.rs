//! One definition for each graph command and its visible key hint.
use super::*;

const CANVAS: Option<&str> = Some("Blueprint && !TextInput && !ConsoleInput");

macro_rules! shortcuts {
    ($( $id:ident => $action:ident, $context:expr, $label:literal, [$($key:literal),+]; )+) => {
        $(pub(super) const $id: &str = $label;)+
        pub(super) fn bind(cx: &mut App) {
            cx.bind_keys([
                KeyBinding::new("enter", ConfirmForm, Some("ProjectForm")),
                KeyBinding::new("f2", RenameOutline, Some("OutlineSymbols && !TextInput")),
                KeyBinding::new("ctrl-o", OpenProject, None),
                KeyBinding::new("ctrl-n", NewProject, None),
                KeyBinding::new("ctrl-p", FindFile, None),
                KeyBinding::new("ctrl-f", FindGraph, Some("Blueprint")),
                KeyBinding::new("ctrl-shift-f", FindProject, Some("Blueprint")),
                KeyBinding::new("ctrl-а", FindGraph, Some("Blueprint")),
                KeyBinding::new("ctrl-shift-а", FindProject, Some("Blueprint")),
                KeyBinding::new("f5", DebugRun, Some("FloatingPane && !TextInput && !ConsoleInput")),
                KeyBinding::new("f8", DebugPause, Some("FloatingPane && !TextInput && !ConsoleInput")),
                KeyBinding::new("ctrl-shift-f9", ClearProjectBreakpoints, Some("FloatingPane && !TextInput && !ConsoleInput")),
                KeyBinding::new("f9", ToggleBreakpoint, Some("FloatingPane && !TextInput && !ConsoleInput")),
                KeyBinding::new("f10", DebugStepOver, Some("FloatingPane && !TextInput && !ConsoleInput")),
                KeyBinding::new("f11", DebugStepInto, Some("FloatingPane && !TextInput && !ConsoleInput")),
                KeyBinding::new("shift-f5", DebugStop, Some("FloatingPane && !TextInput && !ConsoleInput")),
                KeyBinding::new("shift-f11", DebugStepOut, Some("FloatingPane && !TextInput && !ConsoleInput")),
                $($(KeyBinding::new($key, $action, $context),)+)+
            ]);
        }
    };
}

shortcuts! {
    SAVE => Save, None, "Ctrl+S", ["ctrl-s", "ctrl-ы"];
    COPY => CopyNodes, CANVAS, "Ctrl+C", ["ctrl-c", "ctrl-с"];
    PASTE => PasteNodes, CANVAS, "Ctrl+V", ["ctrl-v", "ctrl-м"];
    DUPLICATE => DuplicateNodes, CANVAS, "Ctrl+D", ["ctrl-d", "ctrl-в"];
    COLLAPSE => CollapseSelection, CANVAS, "Ctrl+G", ["ctrl-g", "ctrl-п"];
    EXPAND => ExpandSelection, CANVAS, "Ctrl+Shift+G", ["ctrl-shift-g", "ctrl-shift-п"];
    MARK => AddBookmark, CANVAS, "Ctrl+B", ["ctrl-b","ctrl-и"];
    BOOKMARKS => ViewBookmarks, CANVAS, "Alt+B", ["alt-b","alt-и"];
    BACK => ViewBack, CANVAS, "Alt+Left", ["alt-left"];
    FORWARD => ViewForward, CANVAS, "Alt+Right", ["alt-right"];
    COMMENT => AddComment, CANVAS, "C", ["c","с"];
    NOTE => NodeNote, CANVAS, "Shift+N", ["shift-n","shift-т"];
    FRAME => FrameSelection, CANVAS, "F", ["f", "а"];
    ARRANGE => ArrangeGraph, CANVAS, "Alt+F", ["alt-f", "alt-а"];
    ARRANGE_SELECTED => ArrangeSelected, CANVAS, "Shift+F", ["shift-f", "shift-а"];
    FIT => FrameGraph, CANVAS, "Home", ["home"];
    REMOVE => RemoveNode, CANVAS, "Del", ["delete"];
    UNDO => Undo, CANVAS, "Ctrl+Z", ["ctrl-z", "ctrl-я"];
    REDO => Redo, CANVAS, "Ctrl+Y", ["ctrl-y", "ctrl-н"];
    DEFINITION => Definition, None, "F12", ["f12"];
    INFO => HoverInfo, None, "Ctrl+I", ["ctrl-i"];
    RUN => Run, None, "Ctrl+F5", ["ctrl-f5"];
    DEBUG_RUN => DebugRun, Some("Blueprint && !TextInput && !ConsoleInput"), "F5", ["f5"];
    CONTENT_DRAWER => ToggleDrawer, CANVAS, "Ctrl+J", ["ctrl-j"];
    NEXT_DIAGNOSTIC => NextDiagnostic, None, "Ctrl+F8", ["ctrl-f8"];
    CHECK => Check, None, "Ctrl+Shift+B", ["ctrl-shift-b"];
    DEBUG_INTO => DebugStepInto, Some("Blueprint && !TextInput && !ConsoleInput"), "F11", ["f11"];
    DEBUG_OVER => DebugStepOver, Some("Blueprint && !TextInput && !ConsoleInput"), "F10", ["f10"];
    DEBUG_OUT => DebugStepOut, Some("Blueprint && !TextInput && !ConsoleInput"), "Shift+F11", ["shift-f11"];
    DEBUG_PAUSE => DebugPause, Some("Blueprint && !TextInput && !ConsoleInput"), "F8", ["f8"];
    DEBUG_STOP => DebugStop, Some("Blueprint && !TextInput && !ConsoleInput"), "Shift+F5", ["shift-f5"];
    CLEAR_BREAKPOINTS => ClearProjectBreakpoints, CANVAS, "Ctrl+Shift+F9", ["ctrl-shift-f9"];
    TOGGLE_BREAKPOINT => ToggleBreakpoint, Some("Blueprint && !TextInput && !ConsoleInput"), "F9", ["f9"];
    CANCEL => ClosePopup, None, "Esc", ["escape"];
}
