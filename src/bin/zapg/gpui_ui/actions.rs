//! GPUI actions and context-scoped keybindings.

use gpui::{actions, App, KeyBinding};

actions!(
    zap,
    [
        PickFiles,
        PickFolders,
        CycleMode,
        StartDeletion,
        RemoveSelected,
        SelectPrev,
        SelectNext,
        OpenSettings,
        EscapeBack,
        TogglePause,
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-o", PickFiles, Some("ZapMain")),
        KeyBinding::new("ctrl-shift-o", PickFolders, Some("ZapMain")),
        KeyBinding::new("m", CycleMode, Some("ZapMain")),
        KeyBinding::new("m", CycleMode, Some("ZapQueue")),
        KeyBinding::new("enter", StartDeletion, Some("ZapQueue")),
        KeyBinding::new("backspace", RemoveSelected, Some("ZapQueue")),
        KeyBinding::new("delete", RemoveSelected, Some("ZapQueue")),
        KeyBinding::new("up", SelectPrev, Some("ZapQueue")),
        KeyBinding::new("down", SelectNext, Some("ZapQueue")),
        KeyBinding::new("space", TogglePause, Some("ZapProcessing")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("ZapRoot")),
        KeyBinding::new("escape", EscapeBack, Some("ZapRoot")),
    ]);
}
