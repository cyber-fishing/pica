//! The export panel's key context, actions and bindings.

use gpui::{App, KeyBinding};

pub(super) const KEY_CONTEXT: &str = "PicaExport";

#[allow(
    missing_docs,
    reason = "the `actions!` macro generates undocumented unit structs"
)]
mod defs {
    gpui::actions!(pica_export, [CloseExport, StartExport]);
}
pub(super) use defs::{CloseExport, StartExport};

/// Binds Escape (close) and the primary modifier with Enter (export) while
/// the panel has focus.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings());
}

/// The panel's own bindings.
#[must_use]
pub fn bindings() -> Vec<KeyBinding> {
    let context = Some(KEY_CONTEXT);
    vec![
        KeyBinding::new("escape", CloseExport, context),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-enter"
            } else {
                "ctrl-enter"
            },
            StartExport,
            context,
        ),
    ]
}
