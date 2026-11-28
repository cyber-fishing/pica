//! Small stateless building blocks shared by shell and sidebar chrome.

use gpui::{InteractiveElement, StatefulInteractiveElement, Styled, div, px};

use super::DocumentSaveState;
use crate::components::tooltip;

use crate::theme::Theme;

/// The unsaved-changes dot.
pub(crate) fn dirty_dot(theme: &Theme) -> gpui::Div {
    let shell = theme.shell;
    div()
        .flex_none()
        .size(px(shell.dot_size))
        .rounded_full()
        .bg(shell.dirty_dot)
}

/// The tab marker of a document that is being saved, failed to save or
/// conflicts with its file: a dot in the matching colour with the state as its
/// tooltip.
pub(crate) fn save_state_dot(
    state: DocumentSaveState,
    pane: usize,
    index: usize,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let shell = theme.shell;
    let (color, label) = match state {
        DocumentSaveState::Saving => (shell.accent, "save_state.saving"),
        DocumentSaveState::Failed => (shell.danger, "save_state.failed"),
        DocumentSaveState::Conflict => (shell.warning, "save_state.conflict"),
    };
    div()
        .id((
            gpui::ElementId::from(("save-state", pane)),
            index.to_string(),
        ))
        .flex_none()
        .size(px(shell.dot_size))
        .rounded_full()
        .bg(color)
        .tooltip(tooltip(crate::i18n::tr(label)))
}
