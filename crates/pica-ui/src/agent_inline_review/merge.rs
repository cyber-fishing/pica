//! Mathematically exact CoW-Rope multi-hunk coalescing for [`InlineReviewStore`].
//!
//! Guarantees that after any sequence of Agent edits—including partial overlaps,
//! enclosing 2..N existing hunks, zero-width pure deletions, pure insertions,
//! multi-edit transactions, and UTF-8 / CJK / emoji boundaries—all pending hunks
//! on a document remain strictly non-overlapping and `revert_all()` restores the
//! exact original bytes (#599 G3).

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, Selection, SelectionSet, TextSource as _};
use pica_editor::DocumentSession;
use pica_mcp::{AgentChange, AgentEditRange};
use pica_workspace::WorkspacePath;

use super::InlineChangeHunk;

struct WorkingHunk {
    id: u64,
    path: WorkspacePath,
    client: String,
    range: Range<BufferOffset>,
    before_text: String,
    unsaved_in_memory: bool,
}

fn ranges_overlap_for_merge(hunk: &Range<BufferOffset>, edit: &Range<BufferOffset>) -> bool {
    if hunk.start < hunk.end && edit.start < edit.end {
        hunk.start < edit.end && edit.start < hunk.end
    } else if hunk.start == hunk.end {
        // Pure deletion hunk sitting inside or on the boundary of the new edit.
        edit.start <= hunk.start && hunk.start <= edit.end
    } else {
        // Pure insertion edit landing inside or on the boundary of an existing hunk.
        hunk.start <= edit.start && edit.start <= hunk.end
    }
}

fn reconstruct_pre_change_rope(post_text: &Rope, edits: &[AgentEditRange]) -> Rope {
    let mut rope = post_text.clone();
    for edit in edits.iter().rev() {
        let limit = rope.end();
        let start = edit.after.start.min(limit);
        let end = edit.after.end.min(limit).max(start);
        let _ = rope.replace(start..end, &edit.before_text);
    }
    rope
}

fn inverse_offset(pos: BufferOffset, edits: &[AgentEditRange]) -> BufferOffset {
    let mut cur = pos.get();
    for edit in edits.iter().rev() {
        let a_start = edit.after.start.get();
        let a_end = edit.after.end.get();
        let b_start = edit.before.start.get();
        let b_end = edit.before.end.get();
        if cur >= a_end {
            cur = cur.saturating_sub(a_end).saturating_add(b_end);
        } else if cur > a_start {
            cur = b_start;
        }
    }
    BufferOffset::new(cur)
}

fn resolve_pre_range(
    hunk: &InlineChangeHunk,
    doc: &DocumentSession,
    pre_rope: &Rope,
    edits: &[AgentEditRange],
) -> Option<Range<BufferOffset>> {
    // Fast exact path: `last_range` already tracks the exact pre-change byte span
    // (updated on every Agent commit and user edit), so even zero-width pure
    // deletions and multi-hunk enclosures resolve to their exact original offset.
    if hunk.last_range.end <= pre_rope.end()
        && pre_rope.slice(hunk.last_range.clone()) == hunk.after_text
    {
        return Some(hunk.last_range.clone());
    }
    let cur = doc.tracked(hunk.track)?.primary().range();
    let limit = pre_rope.end();
    let start = inverse_offset(cur.start, edits).min(limit);
    let end = inverse_offset(cur.end, edits).min(limit).max(start);
    Some(start..end)
}

fn shift_offset(off: BufferOffset, delta: isize, limit: usize) -> BufferOffset {
    let next = (off.get() as isize)
        .saturating_add(delta)
        .clamp(0, limit as isize) as usize;
    BufferOffset::new(next)
}

pub(super) fn record_change_coalesced(
    hunks: &mut Vec<InlineChangeHunk>,
    next_id: &mut u64,
    active_hunk_id: &mut Option<u64>,
    doc: &mut DocumentSession,
    change: &AgentChange,
    client: &str,
) -> bool {
    if change.edits.is_empty() {
        return false;
    }

    let mut r_step = reconstruct_pre_change_rope(doc.text(), &change.edits);

    // Extract all existing hunks for `change.document`, resolve their exact pre-change
    // ranges, and untrack their old `TrackId`s so we re-bind clean disjoint tracks at the end.
    let mut other_hunks = Vec::with_capacity(hunks.len());
    let mut doc_hunks: Vec<WorkingHunk> = Vec::new();
    for h in hunks.drain(..) {
        if h.document == change.document {
            let pre_range = resolve_pre_range(&h, doc, &r_step, &change.edits);
            doc.untrack(h.track);
            if let Some(range) = pre_range {
                doc_hunks.push(WorkingHunk {
                    id: h.id,
                    path: h.path,
                    client: h.client,
                    range,
                    before_text: h.before_text,
                    unsaved_in_memory: h.unsaved_in_memory,
                });
            } else if *active_hunk_id == Some(h.id) {
                *active_hunk_id = None;
            }
        } else {
            other_hunks.push(h);
        }
    }
    doc_hunks.sort_by_key(|h| (h.range.start, h.range.end, h.id));

    let mut cumulative_shift: isize = 0;
    for edit in &change.edits {
        let step_limit = r_step.len();
        let e_start = shift_offset(edit.before.start, cumulative_shift, step_limit);
        let e_end = shift_offset(edit.before.end, cumulative_shift, step_limit).max(e_start);
        let e_pre = e_start..e_end;

        let mut overlapping = Vec::new();
        let mut disjoint = Vec::with_capacity(doc_hunks.len());
        for h in doc_hunks.drain(..) {
            if ranges_overlap_for_merge(&h.range, &e_pre) {
                overlapping.push(h);
            } else {
                disjoint.push(h);
            }
        }
        overlapping.sort_by_key(|h| (h.range.start, h.range.end, h.id));

        let union_start = overlapping
            .iter()
            .map(|h| h.range.start)
            .fold(e_pre.start, BufferOffset::min);
        let union_end = overlapping
            .iter()
            .map(|h| h.range.end)
            .fold(e_pre.end, BufferOffset::max);

        // Reconstruct exact pre-Agent `combined_before` across `union_start..union_end`
        // by splicing every absorbed hunk's original `before_text` into `r_step`.
        let mut combined_before = String::new();
        let mut cursor = union_start;
        for ov in &overlapping {
            if ov.range.start > cursor {
                combined_before.push_str(&r_step.slice(cursor..ov.range.start));
            }
            combined_before.push_str(&ov.before_text);
            cursor = cursor.max(ov.range.end);
        }
        if union_end > cursor {
            combined_before.push_str(&r_step.slice(cursor..union_end));
        }

        // Advance `r_step` by applying `edit` in current step coordinates.
        let _ = r_step.replace(e_pre.clone(), &edit.after_text);
        let delta: isize = (edit.after_text.len() as isize)
            - (e_pre.end.get().saturating_sub(e_pre.start.get()) as isize);
        let next_limit = r_step.len();
        let union_after_end = shift_offset(union_end, delta, next_limit).max(union_start);
        let union_after = union_start..union_after_end;

        // Shift every surviving disjoint hunk strictly after `e_pre.end`.
        for h in &mut disjoint {
            if h.range.start >= e_pre.end {
                h.range.start = shift_offset(h.range.start, delta, next_limit);
                h.range.end = shift_offset(h.range.end, delta, next_limit).max(h.range.start);
            }
        }

        let reused_id = overlapping.first().map(|h| h.id);
        let was_unsaved = overlapping.iter().any(|h| h.unsaved_in_memory);
        let merged_id = reused_id.unwrap_or_else(|| {
            *next_id = next_id.saturating_add(1);
            *next_id
        });
        // If any absorbed non-primary hunk held `active_hunk_id`, transfer focus to `merged_id`.
        if overlapping
            .iter()
            .skip(1)
            .any(|h| *active_hunk_id == Some(h.id))
        {
            *active_hunk_id = Some(merged_id);
        }
        disjoint.push(WorkingHunk {
            id: merged_id,
            path: change.path.clone(),
            client: client.to_owned(),
            range: union_after,
            before_text: combined_before,
            unsaved_in_memory: was_unsaved || change.in_memory_only,
        });
        disjoint.sort_by_key(|h| (h.range.start, h.range.end, h.id));
        // Coalesce any zero-width pure deletion touching an adjacent hunk's boundary so
        // hunks remain strictly disjoint with unambiguous document ordering (#599 G3).
        let mut compacted: Vec<WorkingHunk> = Vec::with_capacity(disjoint.len());
        for h in disjoint {
            if let Some(prev) = compacted.last_mut()
                && prev.range.end == h.range.start
                && (prev.range.is_empty() || h.range.is_empty())
            {
                prev.range.end = h.range.end;
                prev.before_text.push_str(&h.before_text);
                prev.unsaved_in_memory |= h.unsaved_in_memory;
                if *active_hunk_id == Some(h.id) {
                    *active_hunk_id = Some(prev.id);
                }
            } else {
                compacted.push(h);
            }
        }
        doc_hunks = compacted;
        cumulative_shift = cumulative_shift.saturating_add(delta);
    }

    // Re-bind surviving non-noop hunks to fresh `TrackId`s on `doc`.
    let doc_end = doc.text().end();
    *hunks = other_hunks;
    for wh in doc_hunks {
        let start = wh.range.start.min(doc_end);
        let end = wh.range.end.min(doc_end).max(start);
        let clamped = start..end;
        let live_after = doc.text().slice(clamped.clone()).into_owned();
        if live_after == wh.before_text {
            if *active_hunk_id == Some(wh.id) {
                *active_hunk_id = None;
            }
            continue;
        }
        let track = doc.track(SelectionSet::single(Selection::new(
            clamped.start,
            clamped.end,
        )));
        if active_hunk_id.is_none() {
            *active_hunk_id = Some(wh.id);
        }
        hunks.push(InlineChangeHunk {
            id: wh.id,
            document: change.document,
            path: wh.path,
            client: wh.client,
            track,
            last_range: clamped,
            before_text: wh.before_text,
            after_text: live_after,
            unsaved_in_memory: wh.unsaved_in_memory,
        });
    }
    true
}
