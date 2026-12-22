//! Keyboard and IME protection for atomic rich blocks in `LiveWysiwyg` mode.
//!
//! Ensures Math blocks, Mermaid diagrams, Code blocks, and standalone Images
//! stay locked in rendered presentation mode unless the user explicitly enters
//! the Z-axis floating draft editor (`Enter` or Edit icon) or switches to
//! `RawSource` mode.

use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::ProjectionPolicy;
use rune::{Key, KeyEvent, Tx};

use crate::state::{WindowViewMut, WorkbenchRead as _};

use super::{atomic_rich_block_range_at, open_rich_editor_in_window};

fn active_atomic_block(state: &WindowViewMut<'_>) -> Option<(usize, Range<BufferOffset>, bool)> {
    if state.projection() != Some(ProjectionPolicy::LiveWysiwyg) {
        return None;
    }
    let id = state.active_document()?;
    let (doc, pane) = state.document_and_pane(id)?;
    let sel = pane.selections().primary();
    let plugins = &state.window.settings_panel.applied_settings().plugins;
    let math_enabled = plugins.enabled(pica_workbench::plugins::ids::MATH_PREVIEW);
    let mermaid_enabled = plugins.enabled(pica_workbench::plugins::ids::MERMAID);
    let media_enabled = plugins.enabled(pica_workbench::plugins::ids::NOTE_MEDIA);
    let probe = sel.start();
    let range =
        atomic_rich_block_range_at(doc, probe, math_enabled, mermaid_enabled, media_enabled)?;
    // Only lock when the selection is strictly inside this atomic block (a cross-block
    // selection stays free to copy/delete normally).
    if sel.end() > range.end {
        return None;
    }
    let block_index = doc.syntax().top_level_index_at(range.start)?;
    let explicit_full_selection =
        !sel.is_empty() && sel.start() <= range.start && sel.end() >= range.end;
    Some((block_index, range, explicit_full_selection))
}

/// Returns `true` when the active caret sits inside a locked atomic rich block
/// in `LiveWysiwyg` mode (used to suppress stray IME preedit/commit).
#[must_use]
pub(crate) fn is_caret_in_atomic_rich_block(state: &WindowViewMut<'_>) -> bool {
    active_atomic_block(state).is_some()
}

/// Intercepts unmodified `Up` / `Down` arrow navigation over a locked atomic
/// rich block in `LiveWysiwyg` so vertical navigation glides past the block
/// instead of stepping through hidden raw lines.
pub(crate) fn intercept_atomic_vertical_nav(
    state: &mut WindowViewMut<'_>,
    up: bool,
    shift: bool,
    tx: &mut Tx,
) -> bool {
    if shift {
        return false;
    }
    let Some((_, range, _)) = active_atomic_block(state) else {
        return false;
    };
    let Some(id) = state.active_document() else {
        return false;
    };
    let target = state.workspace.document(id).and_then(|doc| {
        let end_bound = doc.text().end().get();
        if up {
            if range.start.get() == 0 {
                return None;
            }
            let mut pos = range.start.get().saturating_sub(1);
            while pos > 0 && !doc.text().is_char_boundary(BufferOffset::new(pos)) {
                pos -= 1;
            }
            Some(BufferOffset::new(pos))
        } else {
            if doc
                .text()
                .slice(range.end..doc.text().end())
                .trim()
                .is_empty()
            {
                return None;
            }
            let mut pos = (range.end.get() + 1).min(end_bound);
            while pos < end_bound && !doc.text().is_char_boundary(BufferOffset::new(pos)) {
                pos += 1;
            }
            Some(BufferOffset::new(pos))
        }
    });
    if let Some(off) = target {
        state.select_buffer_range(off..off, false);
        state.touch_caret(tx.clock());
        true
    } else {
        false
    }
}

/// Runs `enter_interactive` and, if it just auto-closed a brand-new `$$` or
/// fenced code/Mermaid block in `LiveWysiwyg`, immediately opens the Z-axis
/// floating draft editor so the user can type into it without hitting a locked box.
pub(crate) fn enter_or_open_fence(state: &mut WindowViewMut<'_>, shift: bool, tx: &mut Tx) -> bool {
    let handled = state.enter_interactive(shift);
    if handled
        && !shift
        && !tx.key_repeat()
        && let Some((block_index, range, _)) = active_atomic_block(state)
    {
        let _ =
            open_rich_editor_in_window(state.window, state.workspace, block_index, range.start, tx);
    }
    handled
}

/// Intercepts editor keystrokes while the caret sits on a locked atomic rich
/// block in `LiveWysiwyg` mode:
/// - `Enter` explicitly opens the Z-axis floating draft editor.
/// - Stray direct typing, Tab, inline formatting, or collapsed Backspace/Delete
///   are blocked so the underlying Markdown object cannot be accidentally mangled.
pub(crate) fn intercept_atomic_rich_key(
    state: &mut WindowViewMut<'_>,
    event: &KeyEvent,
    tx: &mut Tx,
) -> Option<bool> {
    let (block_index, range, explicit_full_sel) = active_atomic_block(state)?;
    let has_mod = event.mods.cmd || event.mods.alt || event.mods.ctrl || event.mods.logo;

    if matches!(event.key, Key::Enter) && !has_mod && !event.mods.shift {
        if !tx.key_repeat() {
            let _ = open_rich_editor_in_window(
                state.window,
                state.workspace,
                block_index,
                range.start,
                tx,
            );
        }
        return Some(true);
    }

    if let Some(cmd) = event.edit_command() {
        return match cmd {
            'b' | 'i' | 'e' => Some(true),
            'x' if !explicit_full_sel => Some(true),
            _ => None,
        };
    }

    match &event.key {
        Key::Text(t) if !has_mod && !t.is_empty() => Some(true),
        Key::Tab if !has_mod => Some(true),
        Key::Backspace | Key::Delete if !has_mod && !explicit_full_sel => Some(true),
        _ => None,
    }
}
