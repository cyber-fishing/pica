//! Every default label the component layer shows, in one table so a
//! translation replaces it in one place.

use gpui::{App, Global, SharedString};

/// The labels components use when the caller gives none. Install another
/// table with [`UiStrings::install`] to translate the chrome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiStrings {
    /// Confirms a dialog.
    pub ok: SharedString,
    /// Dismisses a dialog without acting.
    pub cancel: SharedString,
    /// Closes a surface.
    pub close: SharedString,
    /// Confirms a destructive dialog.
    pub delete: SharedString,
    /// Confirms a rename dialog.
    pub rename: SharedString,
    /// Confirms a create dialog.
    pub create: SharedString,
    /// Shown when a select has no choice.
    pub select_placeholder: SharedString,
    /// The error shown when a required field is left empty.
    pub required: SharedString,
    /// The error shown when a number field holds no number in range;
    /// `{min}` and `{max}` are replaced by the bounds.
    pub number_range: SharedString,
}

impl UiStrings {
    /// The English table.
    #[must_use]
    pub fn english() -> Self {
        Self {
            ok: "OK".into(),
            cancel: "Cancel".into(),
            close: "Close".into(),
            delete: "Delete".into(),
            rename: "Rename".into(),
            create: "Create".into(),
            select_placeholder: "Choose…".into(),
            required: "This field is required.".into(),
            number_range: "Enter a number from {min} to {max}.".into(),
        }
    }

    /// Installs `self` as the table every component reads.
    pub fn install(self, cx: &mut App) {
        cx.set_global(self);
    }

    /// Installs the English table unless a table is already installed.
    pub(super) fn install_default(cx: &mut App) {
        if !cx.has_global::<Self>() {
            Self::english().install(cx);
        }
    }

    /// The installed table, or the English one.
    #[must_use]
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>()
            .cloned()
            .unwrap_or_else(Self::english)
    }
}

impl Global for UiStrings {}
