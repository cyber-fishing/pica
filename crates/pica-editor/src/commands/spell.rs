//! Revision-fenced spell/grammar QuickFix replacement command.
//!
//! All replacements verify the document revision, verify the exact source slice
//! at the target byte range, refuse mutations overlapping CST-protected or
//! skipped regions, respect IME composition freezes, and produce a
//! `TransactionOrigin::User` transaction with `UndoPolicy::Boundary` so `Mod+Z`
//! restores both text and cursor cleanly.

use std::ops::Range;

use pica_buffer::{
    BufferOffset, Revision, TextEdit, TextSource, Transaction, TransactionOrigin, UndoPolicy,
};
use pica_markdown::{SpellRangeOptions, extract_block_spell_ranges, range_overlaps_any};

use super::context::snapped_selections;
use crate::{DocumentSession, PaneState};

/// Builds a revision-fenced `TransactionOrigin::User` QuickFix replacement for
/// `range` using default [`SpellRangeOptions`].
///
/// Returns `None` without modifying anything when:
/// - An IME composition is active (`pane.marked_range().is_some()`),
/// - `session.revision() != expected_revision` (stale background diagnostic),
/// - `range` is out of bounds or not on valid UTF-8 char boundaries,
/// - `session.text()` at `range` does not match `expected_slice` byte-for-byte,
/// - `expected_slice == replacement` (no-op), or
/// - `range` overlaps any CST skip/protected range (code blocks, inline code,
///   math, frontmatter, HTML, links/URLs, file paths, `@handle`, Git SHAs,
///   semver, custom `:::` delimiters, `[[term:...]]`, or silenced non-English
///   prose).
#[must_use]
pub fn replace_spell_range(
    session: &DocumentSession,
    pane: &PaneState,
    expected_revision: Revision,
    range: Range<usize>,
    expected_slice: &str,
    replacement: &str,
) -> Option<Transaction> {
    replace_spell_range_with_options(
        session,
        pane,
        expected_revision,
        range,
        expected_slice,
        replacement,
        &SpellRangeOptions::default(),
    )
}

/// Like [`replace_spell_range`], but checks protected/skip ranges against
/// caller-supplied [`SpellRangeOptions`] (such as workspace custom syntax rules
/// and glossary terms).
#[must_use]
pub fn replace_spell_range_with_options(
    session: &DocumentSession,
    pane: &PaneState,
    expected_revision: Revision,
    range: Range<usize>,
    expected_slice: &str,
    replacement: &str,
    options: &SpellRangeOptions<'_>,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    if session.revision() != expected_revision {
        return None;
    }
    if expected_slice == replacement {
        return None;
    }
    let text = session.text();
    if range.start > range.end || range.end > text.len() {
        return None;
    }
    let start = BufferOffset::new(range.start);
    let end = BufferOffset::new(range.end);
    if text.check_offset(start).is_err() || text.check_offset(end).is_err() {
        return None;
    }

    let buf_range = start..end;
    if text.slice(buf_range.clone()) != expected_slice {
        return None;
    }

    // Refuse mutations overlapping any caller-supplied extra protected ranges.
    if options.extra_protected.iter().any(|protected| {
        if range.start == range.end {
            protected.start < range.start && range.start < protected.end
        } else {
            protected.start < range.end && range.start < protected.end
        }
    }) {
        return None;
    }

    // Refuse mutations overlapping CST skip/protected ranges in the touched top-level blocks.
    let syntax = session.syntax();
    if syntax.top_level_count() > 0 {
        let first_block = syntax.top_level_index_at(start)?;
        let last_block = syntax.top_level_index_at(end)?;
        let reader = text.reader();
        for block_idx in first_block..=last_block {
            if let Some(block_ranges) =
                extract_block_spell_ranges(syntax, &reader, block_idx, options)
                && range_overlaps_any(&block_ranges.skip_ranges, &range)
            {
                return None;
            }
        }
    }

    let edits = vec![TextEdit::replace(buf_range, replacement.to_owned())];
    let after = snapped_selections(session, pane).transform(&edits);
    Some(
        Transaction::new(edits)
            .with_selection(after)
            .with_undo_policy(UndoPolicy::Boundary)
            .with_origin(TransactionOrigin::User),
    )
}
