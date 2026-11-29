//! The export panel's key context, actions and bindings.

use gpui::KeyBinding;

use crate::keymap::{CURRENT_PLATFORM, ShortcutPlatform};

pub(super) const KEY_CONTEXT: &str = "PicaExport";

#[allow(
    missing_docs,
    reason = "the `actions!` macro generates undocumented unit structs"
)]
mod defs {
    gpui::actions!(pica_export, [CloseExport, StartExport]);
}
pub(super) use defs::{CloseExport, StartExport};

/// The panel's own bindings.
#[must_use]
pub fn bindings() -> Vec<KeyBinding> {
    bindings_for(CURRENT_PLATFORM)
}

pub(crate) fn bindings_for(platform: ShortcutPlatform) -> Vec<KeyBinding> {
    let context = Some(KEY_CONTEXT);
    vec![
        KeyBinding::new("escape", CloseExport, context),
        KeyBinding::new(
            if platform == ShortcutPlatform::Mac {
                "cmd-enter"
            } else {
                "ctrl-enter"
            },
            StartExport,
            context,
        ),
    ]
}
