//! PDF key context, actions and default bindings.

use gpui::{App, KeyBinding};

use crate::editor::{Copy, MoveDocEnd, MoveDocStart, PageDown, PageUp, SelectAll};
use crate::keymap::{CURRENT_PLATFORM, ShortcutPlatform};

pub(super) const KEY_CONTEXT: &str = "PicaPdf";

/// Binds keyboard scrolling, zoom and text copy only while a PDF has focus.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings_for(CURRENT_PLATFORM));
}

/// The PDF scrolling and zoom bindings for one platform (#37).
#[must_use]
pub fn bindings_for(platform: ShortcutPlatform) -> Vec<KeyBinding> {
    let context = Some(KEY_CONTEXT);
    let mac = platform == ShortcutPlatform::Mac;
    let p = move |mac_keys: &'static str, other: &'static str| if mac { mac_keys } else { other };
    vec![
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("home", MoveDocStart, context),
        KeyBinding::new("end", MoveDocEnd, context),
        KeyBinding::new(p("cmd-up", "ctrl-home"), MoveDocStart, context),
        KeyBinding::new(p("cmd-down", "ctrl-end"), MoveDocEnd, context),
        KeyBinding::new(p("cmd-=", "ctrl-="), ZoomIn, context),
        KeyBinding::new(p("cmd-+", "ctrl-+"), ZoomIn, context),
        KeyBinding::new(p("cmd--", "ctrl--"), ZoomOut, context),
        KeyBinding::new(p("cmd-0", "ctrl-0"), ZoomFitWidth, context),
        KeyBinding::new(p("cmd-9", "ctrl-9"), ZoomFitPage, context),
        KeyBinding::new(p("cmd-c", "ctrl-c"), Copy, context),
        KeyBinding::new(p("cmd-a", "ctrl-a"), SelectAll, context),
    ]
}

#[allow(
    missing_docs,
    reason = "the `actions!` macro generates undocumented unit structs"
)]
mod defs {
    gpui::actions!(pica_pdf, [ZoomIn, ZoomOut, ZoomFitWidth, ZoomFitPage]);
}
pub(super) use defs::{ZoomFitPage, ZoomFitWidth, ZoomIn, ZoomOut};
