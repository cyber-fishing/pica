//! Keyboard and IME protection for atomic rich blocks in `LiveWysiwyg` mode.
//!
//! Ensures Math blocks, Mermaid diagrams, Code blocks, and standalone Images
//! stay locked in rendered presentation mode unless the user explicitly enters
//! the Z-axis floating draft editor (`Enter` or Edit icon) or switches to
//! `RawSource` mode.

use std::ops::Range;

use pica_buffer::{
    BufferOffset, TextEdit as BufTextEdit, TextSource as _, Transaction, UndoPolicy,
};
use pica_editor::ProjectionPolicy;
use rune::{Key, KeyEvent, Tx};

use crate::state::{WindowViewMut, WorkbenchRead as _};

use super::{atomic_rich_block_range_at, open_rich_editor_in_window};

fn plugin_flags(state: &WindowViewMut<'_>) -> (bool, bool, bool) {
    let plugins = &state.window.settings_panel.applied_settings().plugins;
    (
        plugins.enabled(pica_workbench::plugins::ids::MATH_PREVIEW),
        plugins.enabled(pica_workbench::plugins::ids::MERMAID),
        plugins.enabled(pica_workbench::plugins::ids::NOTE_MEDIA),
    )
}

fn trailing_line_break_end(rope: &pica_buffer::Rope, end: BufferOffset) -> BufferOffset {
    let tail = rope.slice(end..rope.end());
    let s = tail.as_ref();
    if s.starts_with("\r\n") {
        BufferOffset::new(end.get() + 2)
    } else if s.starts_with('\n') {
        BufferOffset::new(end.get() + 1)
    } else {
        end
    }
}

fn prev_char_boundary(rope: &pica_buffer::Rope, pos: usize) -> BufferOffset {
    let mut p = pos;
    while p > 0 && !rope.is_char_boundary(BufferOffset::new(p)) {
        p -= 1;
    }
    BufferOffset::new(p)
}

fn next_char_boundary(rope: &pica_buffer::Rope, pos: usize) -> BufferOffset {
    let end = rope.end().get();
    let mut p = pos.min(end);
    while p < end && !rope.is_char_boundary(BufferOffset::new(p)) {
        p += 1;
    }
    BufferOffset::new(p)
}

fn active_atomic_block(state: &WindowViewMut<'_>) -> Option<(usize, Range<BufferOffset>, bool)> {
    if state.projection() != Some(ProjectionPolicy::LiveWysiwyg) {
        return None;
    }
    let id = state.active_document()?;
    let (doc, pane) = state.document_and_pane(id)?;
    let sel = pane.selections().primary();
    let (math_enabled, mermaid_enabled, media_enabled) = plugin_flags(state);
    let probe = sel.start();
    let range =
        atomic_rich_block_range_at(doc, probe, math_enabled, mermaid_enabled, media_enabled)?;
    let end_with_nl = trailing_line_break_end(doc.text(), range.end);
    // Lock when selection is strictly inside this atomic block, OR covers the full block
    // including its trailing newline (e.g. triple-click `select_block_at`).
    if sel.end() > end_with_nl {
        return None;
    }
    let block_index = doc.syntax().top_level_index_at(range.start)?;
    let explicit_full_selection =
        !sel.is_empty() && sel.start() <= range.start && sel.end() >= range.end;
    Some((block_index, range, explicit_full_selection))
}

/// Inserts an empty line above leading block `0` (when `above == true`) or below a
/// trailing final atomic block (when `above == false`) in editable `LiveWysiwyg` mode,
/// placing the caret on the newly created blank line so users are never trapped.
pub(crate) fn escape_edge_atomic_block(
    state: &mut WindowViewMut<'_>,
    above: bool,
    tx: &mut Tx,
) -> bool {
    if state.projection() != Some(ProjectionPolicy::LiveWysiwyg) || state.is_read_only() {
        return false;
    }
    let Some(id) = state.active_document() else {
        return false;
    };
    let Some(pane_id) = state.window.active_pane_id(id) else {
        return false;
    };
    let commit_target = {
        let Some(doc) = state.workspace.document_mut(id) else {
            return false;
        };
        let (edit, caret_after) = if above {
            (
                BufTextEdit::insert(BufferOffset::ZERO, "\n"),
                BufferOffset::ZERO,
            )
        } else {
            let end = doc.text().end();
            let ends_nl = end.get() > 0
                && doc
                    .text()
                    .slice(BufferOffset::new(end.get() - 1)..end)
                    .as_ref()
                    == "\n";
            let insert = if ends_nl { "\n" } else { "\n\n" };
            let after = BufferOffset::new(end.get() + insert.len());
            (BufTextEdit::insert(end, insert), after)
        };
        let edit_tx = Transaction::new(vec![edit]).with_undo_policy(UndoPolicy::Boundary);
        if doc
            .commit(
                Some(pane_id),
                &edit_tx,
                None,
                crate::state::monotonic_now_timestamp(),
            )
            .is_err()
        {
            return false;
        }
        doc.break_undo_step();
        caret_after
    };
    state.select_buffer_range(commit_target..commit_target, false);
    state.touch_caret(tx.clock());
    true
}

/// Returns `true` when the active caret sits inside a locked atomic rich block
/// in `LiveWysiwyg` mode (used to suppress stray IME preedit/commit).
#[must_use]
pub(crate) fn is_caret_in_atomic_rich_block(state: &WindowViewMut<'_>) -> bool {
    active_atomic_block(state).is_some()
}

/// Glides the caret cleanly past a locked atomic rich block (above on `up = true`,
/// below on `up = false`), automatically inserting a blank line when escaping
/// above block `0` or below the final block of the document.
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
    enum NavTarget {
        Move(BufferOffset),
        InsertAbove,
        InsertBelow,
    }
    let action = state.workspace.document(id).map(|doc| {
        let end_bound = doc.text().end().get();
        if up {
            if range.start.get() == 0 {
                return NavTarget::InsertAbove;
            }
            NavTarget::Move(prev_char_boundary(
                doc.text(),
                range.start.get().saturating_sub(1),
            ))
        } else {
            if doc
                .text()
                .slice(range.end..doc.text().end())
                .trim()
                .is_empty()
            {
                return NavTarget::InsertBelow;
            }
            let next_pos = (range.end.get() + 1).min(end_bound);
            NavTarget::Move(next_char_boundary(doc.text(), next_pos))
        }
    });
    match action {
        Some(NavTarget::Move(off)) => {
            state.select_buffer_range(off..off, false);
            state.touch_caret(tx.clock());
            true
        }
        Some(NavTarget::InsertAbove) => escape_edge_atomic_block(state, true, tx),
        Some(NavTarget::InsertBelow) => escape_edge_atomic_block(state, false, tx),
        None => false,
    }
}

/// Computes effective Live-mode syntax reveal ranges while excluding probes
/// contained inside closed atomic rich blocks (Math, Mermaid, closed fenced
/// code blocks, and Images) so clicking or arrowing onto them never leaks raw
/// fences (`$$`, ```` ```lang ````, `![alt](url)`) in `LiveWysiwyg`.
pub(crate) fn effective_doc_reveal(
    document: &pica_editor::DocumentSession,
    pane: &pica_editor::PaneState,
    projection: ProjectionPolicy,
    is_focused_pane: bool,
    window: &crate::state::WindowState,
) -> Vec<Range<BufferOffset>> {
    if !is_focused_pane {
        return Vec::new();
    }
    let frozen = window.pointer_reveal_frozen.as_deref();
    let plugins = &window.settings_panel.applied_settings().plugins;
    let math_enabled = plugins.enabled(pica_workbench::plugins::ids::MATH_PREVIEW);
    let mermaid_enabled = plugins.enabled(pica_workbench::plugins::ids::MERMAID);
    let note_media_enabled = plugins.enabled(pica_workbench::plugins::ids::NOTE_MEDIA);
    let mut reveal = crate::document::effective_reveal_ranges(pane, projection, frozen);
    if projection != ProjectionPolicy::LiveWysiwyg || reveal.is_empty() {
        return reveal;
    }
    reveal.retain(|r| {
        if let Some(atomic) = atomic_rich_block_range_at(
            document,
            r.start,
            math_enabled,
            mermaid_enabled,
            note_media_enabled,
        ) && r.end <= atomic.end
        {
            return false;
        }
        true
    });
    reveal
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

/// Checks whether a collapsed caret sits on a line break immediately adjacent to
/// a locked atomic block (`Backspace` right after a closing fence, or `Delete`
/// right before an opening fence), returning that atomic block's range.
fn adjacent_atomic_block_for_delete(
    state: &WindowViewMut<'_>,
    is_backspace: bool,
) -> Option<Range<BufferOffset>> {
    if state.projection() != Some(ProjectionPolicy::LiveWysiwyg) {
        return None;
    }
    let id = state.active_document()?;
    let (doc, pane) = state.document_and_pane(id)?;
    let sel = pane.selections().primary();
    if !sel.is_empty() {
        return None;
    }
    let (math_enabled, mermaid_enabled, media_enabled) = plugin_flags(state);
    let rope = doc.text();
    let pos = sel.head.get();
    if is_backspace {
        if pos == 0 {
            return None;
        }
        let prev = rope.slice(BufferOffset::ZERO..sel.head);
        let prev_s = prev.as_ref();
        let nl_len = if prev_s.ends_with("\r\n") {
            2
        } else if prev_s.ends_with('\n') {
            1
        } else {
            return None;
        };
        let probe_pos = pos.saturating_sub(nl_len);
        let probe = prev_char_boundary(rope, probe_pos.saturating_sub(1));
        let range =
            atomic_rich_block_range_at(doc, probe, math_enabled, mermaid_enabled, media_enabled)?;
        if range.end.get() == probe_pos {
            return Some(range);
        }
    } else {
        let end = rope.end().get();
        if pos >= end {
            return None;
        }
        let next = rope.slice(sel.head..rope.end());
        let next_s = next.as_ref();
        let nl_len = if next_s.starts_with("\r\n") {
            2
        } else if next_s.starts_with('\n') {
            1
        } else {
            return None;
        };
        let probe_pos = pos + nl_len;
        if probe_pos >= end {
            return None;
        }
        let range = atomic_rich_block_range_at(
            doc,
            BufferOffset::new(probe_pos),
            math_enabled,
            mermaid_enabled,
            media_enabled,
        )?;
        if range.start.get() == probe_pos {
            return Some(range);
        }
    }
    None
}

/// If a non-empty selection partially slices one boundary of an atomic rich block,
/// expands it to encompass the entire atomic block so fences can never be split.
fn expand_partial_atomic_selection(state: &mut WindowViewMut<'_>) -> bool {
    if state.projection() != Some(ProjectionPolicy::LiveWysiwyg) {
        return false;
    }
    let (math_enabled, mermaid_enabled, media_enabled) = plugin_flags(state);
    let expanded = state.active_document().and_then(|id| {
        let (doc, pane) = state.document_and_pane(id)?;
        let sel = pane.selections().primary();
        if sel.is_empty() {
            return None;
        }
        let mut new_start = sel.start();
        let mut new_end = sel.end();
        let mut changed = false;

        if let Some(r) = atomic_rich_block_range_at(
            doc,
            sel.start(),
            math_enabled,
            mermaid_enabled,
            media_enabled,
        ) && sel.start() > r.start
            && sel.start() < r.end
        {
            new_start = r.start;
            changed = true;
        }
        let end_probe = prev_char_boundary(doc.text(), sel.end().get().saturating_sub(1));
        if let Some(r) =
            atomic_rich_block_range_at(doc, end_probe, math_enabled, mermaid_enabled, media_enabled)
            && sel.end() > r.start
            && sel.end() < r.end
        {
            new_end = r.end;
            changed = true;
        }
        changed.then_some(new_start..new_end)
    });
    if let Some(r) = expanded {
        state.select_buffer_range(r, false);
        true
    } else {
        false
    }
}

/// Intercepts editor keystrokes while the caret sits on, adjacent to, or partially
/// intersecting a locked atomic rich block in `LiveWysiwyg` mode:
/// - `Enter` / `Shift+Enter` opens the Z-axis floating draft editor.
/// - `Left` / `Right` glides past the block (inserting above block 0 / below final block).
/// - Adjacent `Backspace` / `Delete` selects the whole atomic block instead of eating its fence newline.
/// - Partial cross-boundary selections expand to whole-block boundaries before destructive edits.
/// - Stray direct typing, Tab, inline formatting, or collapsed Backspace/Delete are blocked.
pub(crate) fn intercept_atomic_rich_key(
    state: &mut WindowViewMut<'_>,
    event: &KeyEvent,
    tx: &mut Tx,
) -> Option<bool> {
    let has_mod = event.mods.cmd || event.mods.alt || event.mods.ctrl || event.mods.logo;

    if let Some((block_index, range, explicit_full_sel)) = active_atomic_block(state) {
        if matches!(event.key, Key::Enter) && !has_mod {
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

        if !has_mod && !event.mods.shift {
            match event.key {
                Key::Left => {
                    return Some(intercept_atomic_vertical_nav(state, true, false, tx));
                }
                Key::Right => {
                    return Some(intercept_atomic_vertical_nav(state, false, false, tx));
                }
                _ => {}
            }
        }

        if let Some(cmd) = event.edit_command() {
            return match cmd {
                'b' | 'i' | 'e' => Some(true),
                'x' if !explicit_full_sel => Some(true),
                _ => None,
            };
        }

        return match &event.key {
            Key::Text(t) if !has_mod && !t.is_empty() => Some(true),
            Key::Tab if !has_mod => Some(true),
            Key::Backspace | Key::Delete if !has_mod && !explicit_full_sel => Some(true),
            _ => None,
        };
    }

    // Outside a locked block: guard adjacent fence newlines and partial cross-block selections.
    let is_destructive = matches!(
        event.key,
        Key::Backspace | Key::Delete | Key::Enter | Key::Tab
    ) || matches!(&event.key, Key::Text(t) if !has_mod && !t.is_empty())
        || matches!(event.edit_command(), Some('x'));

    if !has_mod && !event.mods.shift {
        if matches!(event.key, Key::Backspace)
            && let Some(atomic) = adjacent_atomic_block_for_delete(state, true)
        {
            state.select_buffer_range(atomic, false);
            state.touch_caret(tx.clock());
            return Some(true);
        }
        if matches!(event.key, Key::Delete)
            && let Some(atomic) = adjacent_atomic_block_for_delete(state, false)
        {
            state.select_buffer_range(atomic, false);
            state.touch_caret(tx.clock());
            return Some(true);
        }
    }

    if is_destructive && expand_partial_atomic_selection(state) {
        // Selection is now expanded to include the full atomic block boundary;
        // let the normal edit command delete/replace the whole block cleanly.
        return None;
    }

    None
}
