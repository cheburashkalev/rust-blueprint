//! One definition for each graph command and its visible key hint.
use super::*;

const CANVAS: Option<&str> = Some("Blueprint && !TextInput");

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
    FIT => FrameGraph, CANVAS, "Home", ["home"];
    REMOVE => RemoveNode, CANVAS, "Del", ["delete"];
    UNDO => Undo, CANVAS, "Ctrl+Z", ["ctrl-z", "ctrl-я"];
    REDO => Redo, CANVAS, "Ctrl+Y", ["ctrl-y", "ctrl-н"];
    DEFINITION => Definition, None, "F12", ["f12"];
    INFO => HoverInfo, None, "Ctrl+I", ["ctrl-i"];
    RUN => Run, None, "F5", ["f5"];
    NEXT_DIAGNOSTIC => NextDiagnostic, None, "F8", ["f8"];
    CHECK => Check, None, "Ctrl+Shift+B", ["ctrl-shift-b"];
    CANCEL => ClosePopup, None, "Esc", ["escape"];
}
