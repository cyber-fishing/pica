//! Deterministic 3-way and multi-branch Markdown merge engine for Copy-on-Write
//! multi-agent editing.
//!
//! Operates purely on UTF-8 strings (zero filesystem or UI dependencies):
//! - Line-level Myers diffs against a common `base` preserve exact `\n` / `\r\n`
//!   line endings.
//! - Identical edits from two branches deduplicate without false conflicts.
//! - Non-overlapping edits on the same line also attempt sub-line word/CJK-token
//!   3-way merge before declaring a conflict.
//! - Conflicting spans keep `ours` in `merged_text` (never injecting raw git
//!   `<<<<<<<` markers into a Markdown buffer) and emit structured
//!   [`MergeConflict`] records carrying every competing branch variant for
//!   one-click unified inline resolution.

use std::ops::Range;

use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffOp, capture_diff_slices};

/// User choice when resolving a [`MergeConflict`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MergeChoice {
    /// Keep the current live document text (`ours`).
    KeepOurs,
    /// Replace the conflict span with one competing Agent branch's text.
    TakeVariant {
        /// Branch ID of the chosen [`ConflictVariant`].
        branch_id: u64,
    },
    /// Keep `ours` followed by all distinct competing variants cleanly separated.
    KeepBoth,
}

/// One competing Agent proposal inside a [`MergeConflict`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictVariant {
    /// Source CoW branch identifier.
    pub branch_id: u64,
    /// Attributed Agent client name (e.g. `"Claude Code"`, `"Codex"`).
    pub client: String,
    /// Replacement text proposed by this branch for the conflict span.
    pub text: String,
}

/// One overlapping multi-agent (or human-vs-agent) conflict emitted by
/// [`multi_branch_merge`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeConflict {
    /// 1-based conflict sequence number within a merge result.
    pub id: u64,
    /// Byte range in `base` where competing edits overlapped.
    pub base_byte_range: Range<usize>,
    /// Byte range in `merged_text` currently holding `ours_text`.
    pub merged_byte_range: Range<usize>,
    /// Original text in `base`.
    pub base_text: String,
    /// Current live text kept in `merged_text` until the user decides.
    pub ours_text: String,
    /// Competing Agent branch variants that collided with `ours_text` or each other.
    pub variants: Vec<ConflictVariant>,
}

/// One non-conflicting Agent edit that merged cleanly into `merged_text`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedHunk {
    /// Source CoW branch identifier.
    pub branch_id: u64,
    /// Attributed Agent client name.
    pub client: String,
    /// Byte range in `base` replaced by this hunk.
    pub base_byte_range: Range<usize>,
    /// Byte range in `merged_text` occupied by `after_text`.
    pub merged_byte_range: Range<usize>,
    /// Original pre-merge text replaced by this hunk.
    pub before_text: String,
    /// Inserted text from this Agent branch.
    pub after_text: String,
}

/// Input describing one Agent's Copy-on-Write branch text forked from `base`.
#[derive(Clone, Copy, Debug)]
pub struct AgentBranchInput<'a> {
    /// Stable CoW branch ID.
    pub branch_id: u64,
    /// Attributed Agent client name.
    pub client: &'a str,
    /// Full working Markdown text of this branch.
    pub text: &'a str,
}

/// Full result of merging `live` (`ours`) plus zero or more Agent branches
/// against a common `base`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiMergeResult {
    /// Merged document text (conflict sites retain `ours_text`, never raw markers).
    pub merged_text: String,
    /// Cleanly merged hunks attributed to their originating Agent branches.
    pub hunks: Vec<MergedHunk>,
    /// Structured conflicts requiring explicit user selection.
    pub conflicts: Vec<MergeConflict>,
    /// `true` when every branch merged cleanly with zero conflicts.
    pub clean: bool,
}

/// Result of a pairwise 3-way merge (`base` × `ours` × `theirs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreeWayOutcome {
    /// Merged text (`ours` retained at conflict sites).
    pub merged_text: String,
    /// Whether the merge completed with zero conflicts.
    pub clean: bool,
    /// Structured conflicts, if any.
    pub conflicts: Vec<MergeConflict>,
}

/// One base-relative edit operation extracted from `base -> target`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct BasePatch {
    /// Byte span in `base`.
    base_range: Range<usize>,
    /// Replacement text from the branch (or `live`).
    replacement: String,
    /// `None` for live/human (`ours`), `Some((branch_id, client))` for an Agent branch.
    source: Option<(u64, String)>,
}

/// Performs a pairwise 3-way merge of `ours` and `theirs` against `base`.
#[must_use]
pub fn three_way_merge(
    base: &str,
    ours: &str,
    theirs: &str,
    theirs_branch_id: u64,
    theirs_client: &str,
) -> ThreeWayOutcome {
    let res = multi_branch_merge(
        base,
        ours,
        &[AgentBranchInput {
            branch_id: theirs_branch_id,
            client: theirs_client,
            text: theirs,
        }],
    );
    ThreeWayOutcome {
        merged_text: res.merged_text,
        clean: res.clean,
        conflicts: res.conflicts,
    }
}

/// Merges the current `live` document (`ours`) together with one or more
/// concurrent Agent Copy-on-Write branches forked from `base`.
#[must_use]
pub fn multi_branch_merge(
    base: &str,
    live: &str,
    branches: &[AgentBranchInput<'_>],
) -> MultiMergeResult {
    let mut patches: Vec<BasePatch> = Vec::new();
    patches.extend(extract_base_patches(base, live, None));
    for branch in branches {
        patches.extend(extract_base_patches(
            base,
            branch.text,
            Some((branch.branch_id, branch.client.to_owned())),
        ));
    }

    if patches.is_empty() {
        return MultiMergeResult {
            merged_text: live.to_owned(),
            hunks: Vec::new(),
            conflicts: Vec::new(),
            clean: true,
        };
    }

    // Sort by base range start, then end, keeping live (`None`) ahead of agent branches
    // and preserving deterministic branch-ID order.
    patches.sort_by(|a, b| {
        a.base_range
            .start
            .cmp(&b.base_range.start)
            .then_with(|| a.base_range.end.cmp(&b.base_range.end))
            .then_with(|| match (&a.source, &b.source) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Less,
                (Some(_), None) => std::cmp::Ordering::Greater,
                (Some((id_a, _)), Some((id_b, _))) => id_a.cmp(id_b),
            })
    });

    // Partition patches into overlapping clusters in `base` coordinates.
    let mut clusters: Vec<(Range<usize>, Vec<BasePatch>)> = Vec::new();
    for patch in patches {
        if let Some((span, items)) = clusters.last_mut()
            && ranges_overlap(span, &patch.base_range)
        {
            span.end = span.end.max(patch.base_range.end);
            items.push(patch);
        } else {
            let span = patch.base_range.clone();
            clusters.push((span, vec![patch]));
        }
    }

    let mut merged = String::with_capacity(live.len().max(base.len()));
    let mut hunks: Vec<MergedHunk> = Vec::new();
    let mut conflicts: Vec<MergeConflict> = Vec::new();
    let mut cursor = 0usize;
    let mut next_conflict_id = 1u64;

    for (span, items) in clusters {
        if span.start > cursor {
            merged.push_str(&base[cursor..span.start]);
        }
        let base_slice = &base[span.start..span.end];
        let out_start = merged.len();

        // Collect the full text each distinct participant produces for `span`.
        let mut live_edits: Vec<&BasePatch> = Vec::new();
        let mut by_branch: Vec<(u64, String, Vec<&BasePatch>)> = Vec::new();
        for item in &items {
            match &item.source {
                None => live_edits.push(item),
                Some((bid, client)) => {
                    if let Some((_, _, list)) = by_branch.iter_mut().find(|(id, _, _)| id == bid) {
                        list.push(item);
                    } else {
                        by_branch.push((*bid, client.clone(), vec![item]));
                    }
                }
            }
        }

        let ours_text = apply_cluster_patches(base, &span, &live_edits);
        let branch_texts: Vec<(u64, String, String)> = by_branch
            .into_iter()
            .map(|(bid, client, list)| (bid, client, apply_cluster_patches(base, &span, &list)))
            .collect();

        if branch_texts.is_empty() {
            // Live-only human edit in this span: preserve untouched.
            merged.push_str(&ours_text);
        } else if live_edits.is_empty() && branch_texts.len() == 1 {
            // Single Agent edited this span cleanly.
            let (bid, client, after) = &branch_texts[0];
            merged.push_str(after);
            if after != base_slice {
                hunks.push(MergedHunk {
                    branch_id: *bid,
                    client: client.clone(),
                    base_byte_range: span.clone(),
                    merged_byte_range: out_start..merged.len(),
                    before_text: base_slice.to_owned(),
                    after_text: after.clone(),
                });
            }
        } else if live_edits.is_empty()
            && branch_texts.iter().all(|(_, _, t)| t == &branch_texts[0].2)
        {
            // Multiple Agents converged on the exact same text: deduplicate cleanly.
            let (bid, client, after) = &branch_texts[0];
            merged.push_str(after);
            if after != base_slice {
                hunks.push(MergedHunk {
                    branch_id: *bid,
                    client: client.clone(),
                    base_byte_range: span.clone(),
                    merged_byte_range: out_start..merged.len(),
                    before_text: base_slice.to_owned(),
                    after_text: after.clone(),
                });
            }
        } else if !live_edits.is_empty() && branch_texts.iter().all(|(_, _, t)| t == &ours_text) {
            // Agent(s) produced the exact same change as the live document.
            merged.push_str(&ours_text);
        } else if let Some((sub_merged, sub_hunks)) = try_subline_token_merge(
            base_slice,
            &ours_text,
            !live_edits.is_empty(),
            &branch_texts,
            span.start,
            out_start,
        ) {
            merged.push_str(&sub_merged);
            hunks.extend(sub_hunks);
        } else {
            // True conflict: preserve `ours_text` in `merged_text` and collect all
            // distinct competing variants for explicit unified inline resolution.
            merged.push_str(&ours_text);
            let merged_range = out_start..merged.len();
            let mut variants: Vec<ConflictVariant> = Vec::new();
            for (bid, client, text) in branch_texts {
                if text == ours_text {
                    continue;
                }
                if !variants
                    .iter()
                    .any(|v| v.branch_id == bid && v.text == text)
                {
                    variants.push(ConflictVariant {
                        branch_id: bid,
                        client,
                        text,
                    });
                }
            }
            if !variants.is_empty() {
                conflicts.push(MergeConflict {
                    id: next_conflict_id,
                    base_byte_range: span.clone(),
                    merged_byte_range: merged_range,
                    base_text: base_slice.to_owned(),
                    ours_text,
                    variants,
                });
                next_conflict_id = next_conflict_id.saturating_add(1);
            }
        }

        cursor = span.end;
    }

    if cursor < base.len() {
        merged.push_str(&base[cursor..]);
    }

    let clean = conflicts.is_empty();
    MultiMergeResult {
        merged_text: merged,
        hunks,
        conflicts,
        clean,
    }
}

/// Computes the exact replacement string for `conflict` under `choice`.
#[must_use]
pub fn resolve_conflict_text(conflict: &MergeConflict, choice: MergeChoice) -> Option<String> {
    match choice {
        MergeChoice::KeepOurs => Some(conflict.ours_text.clone()),
        MergeChoice::TakeVariant { branch_id } => conflict
            .variants
            .iter()
            .find(|v| v.branch_id == branch_id)
            .map(|v| v.text.clone()),
        MergeChoice::KeepBoth => {
            let mut combined = conflict.ours_text.clone();
            for variant in &conflict.variants {
                if variant.text.is_empty() || variant.text == conflict.ours_text {
                    continue;
                }
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&variant.text);
            }
            Some(combined)
        }
    }
}

/// Applies `choice` directly onto a full merged document string for `conflict`.
#[must_use]
pub fn apply_conflict_resolution(
    merged_text: &str,
    conflict: &MergeConflict,
    choice: MergeChoice,
) -> Option<String> {
    let replacement = resolve_conflict_text(conflict, choice)?;
    let r = &conflict.merged_byte_range;
    if r.start > r.end
        || r.end > merged_text.len()
        || !merged_text.is_char_boundary(r.start)
        || !merged_text.is_char_boundary(r.end)
    {
        return None;
    }
    let mut out = String::with_capacity(merged_text.len() - (r.end - r.start) + replacement.len());
    out.push_str(&merged_text[..r.start]);
    out.push_str(&replacement);
    out.push_str(&merged_text[r.end..]);
    Some(out)
}

/// Splits `text` into lines preserving each line's exact ending (`\n` or `\r\n`)
/// together with its byte start offset in `text`.
fn split_lines_with_offsets(text: &str) -> Vec<(usize, &str)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            let end = idx + 1;
            out.push((start, &text[start..end]));
            start = end;
        }
    }
    if start < text.len() {
        out.push((start, &text[start..]));
    }
    out
}

/// Extracts minimal base-byte-range edit patches transforming `base` into `target`.
fn extract_base_patches(base: &str, target: &str, source: Option<(u64, String)>) -> Vec<BasePatch> {
    if base == target {
        return Vec::new();
    }
    let base_lines = split_lines_with_offsets(base);
    let target_lines = split_lines_with_offsets(target);
    let old_slices: Vec<&str> = base_lines.iter().map(|(_, s)| *s).collect();
    let new_slices: Vec<&str> = target_lines.iter().map(|(_, s)| *s).collect();

    let mut patches = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &old_slices, &new_slices) {
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                let range = line_span_bytes(&base_lines, base.len(), old_index, old_len);
                patches.push(BasePatch {
                    base_range: range,
                    replacement: String::new(),
                    source: source.clone(),
                });
            }
            DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            } => {
                let at = line_start_byte(&base_lines, base.len(), old_index);
                let replacement: String = new_slices[new_index..new_index + new_len]
                    .iter()
                    .copied()
                    .collect();
                patches.push(BasePatch {
                    base_range: at..at,
                    replacement,
                    source: source.clone(),
                });
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let range = line_span_bytes(&base_lines, base.len(), old_index, old_len);
                let replacement: String = new_slices[new_index..new_index + new_len]
                    .iter()
                    .copied()
                    .collect();
                patches.push(BasePatch {
                    base_range: range,
                    replacement,
                    source: source.clone(),
                });
            }
        }
    }
    patches
}

fn line_start_byte(lines: &[(usize, &str)], total_len: usize, index: usize) -> usize {
    lines.get(index).map_or(total_len, |(start, _)| *start)
}

fn line_span_bytes(
    lines: &[(usize, &str)],
    total_len: usize,
    start_idx: usize,
    len: usize,
) -> Range<usize> {
    let start = line_start_byte(lines, total_len, start_idx);
    let end = line_start_byte(lines, total_len, start_idx + len);
    start..end
}

fn ranges_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    if a.is_empty() && b.is_empty() {
        return a.start == b.start;
    }
    if a.is_empty() {
        return b.start <= a.start && a.start <= b.end;
    }
    if b.is_empty() {
        return a.start <= b.start && b.start <= a.end;
    }
    a.start < b.end && b.start < a.end
}

fn apply_cluster_patches(base: &str, span: &Range<usize>, patches: &[&BasePatch]) -> String {
    if patches.is_empty() {
        return base[span.clone()].to_owned();
    }
    let mut out = String::new();
    let mut pos = span.start;
    for patch in patches {
        if patch.base_range.start > pos {
            out.push_str(&base[pos..patch.base_range.start]);
        }
        out.push_str(&patch.replacement);
        pos = patch.base_range.end.max(pos);
    }
    if pos < span.end {
        out.push_str(&base[pos..span.end]);
    }
    out
}

/// Attempts a lossless sub-line word/CJK-token merge when two branches modified
/// strictly disjoint tokens inside the same line(s). Returns `None` if any
/// token edits overlap so the caller emits a clean [`MergeConflict`].
fn try_subline_token_merge(
    base_slice: &str,
    ours_text: &str,
    has_live_edit: bool,
    branches: &[(u64, String, String)],
    base_offset: usize,
    merged_offset: usize,
) -> Option<(String, Vec<MergedHunk>)> {
    let base_tokens = tokenize_subline(base_slice);
    if base_tokens.is_empty() {
        return None;
    }
    let mut token_patches: Vec<BasePatch> = Vec::new();
    if has_live_edit {
        token_patches.extend(extract_token_patches(
            base_slice,
            &base_tokens,
            ours_text,
            None,
        ));
    }
    for (bid, client, text) in branches {
        token_patches.extend(extract_token_patches(
            base_slice,
            &base_tokens,
            text,
            Some((*bid, client.clone())),
        ));
    }
    if token_patches.is_empty() {
        return None;
    }
    token_patches.sort_by(|a, b| {
        a.base_range
            .start
            .cmp(&b.base_range.start)
            .then_with(|| a.base_range.end.cmp(&b.base_range.end))
    });

    // Reject if any two patches from different sources overlap or touch at the same insertion point.
    for pair in token_patches.windows(2) {
        if ranges_overlap(&pair[0].base_range, &pair[1].base_range) {
            return None;
        }
    }

    let mut out = String::with_capacity(base_slice.len().max(ours_text.len()));
    let mut hunks = Vec::new();
    let mut pos = 0usize;
    for patch in token_patches {
        if patch.base_range.start > pos {
            out.push_str(&base_slice[pos..patch.base_range.start]);
        }
        let h_start = merged_offset + out.len();
        out.push_str(&patch.replacement);
        let h_end = merged_offset + out.len();
        if let Some((bid, client)) = patch.source {
            let before = &base_slice[patch.base_range.clone()];
            if before != patch.replacement {
                hunks.push(MergedHunk {
                    branch_id: bid,
                    client,
                    base_byte_range: (base_offset + patch.base_range.start)
                        ..(base_offset + patch.base_range.end),
                    merged_byte_range: h_start..h_end,
                    before_text: before.to_owned(),
                    after_text: patch.replacement,
                });
            }
        }
        pos = patch.base_range.end;
    }
    if pos < base_slice.len() {
        out.push_str(&base_slice[pos..]);
    }
    Some((out, hunks))
}

fn tokenize_subline(text: &str) -> Vec<(usize, &str)> {
    let mut tokens = Vec::new();
    let mut iter = text.char_indices().peekable();
    while let Some((start, ch)) = iter.next() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            let mut end = start + ch.len_utf8();
            while let Some(&(idx, next)) = iter.peek() {
                if next.is_ascii_alphanumeric() || next == '_' {
                    end = idx + next.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
            tokens.push((start, &text[start..end]));
        } else if ch == ' ' || ch == '\t' {
            let mut end = start + ch.len_utf8();
            while let Some(&(idx, next)) = iter.peek() {
                if next == ' ' || next == '\t' {
                    end = idx + next.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
            tokens.push((start, &text[start..end]));
        } else {
            tokens.push((start, &text[start..start + ch.len_utf8()]));
        }
    }
    tokens
}

fn extract_token_patches(
    base: &str,
    base_tokens: &[(usize, &str)],
    target: &str,
    source: Option<(u64, String)>,
) -> Vec<BasePatch> {
    if base == target {
        return Vec::new();
    }
    let target_tokens = tokenize_subline(target);
    let old_s: Vec<&str> = base_tokens.iter().map(|(_, s)| *s).collect();
    let new_s: Vec<&str> = target_tokens.iter().map(|(_, s)| *s).collect();
    let mut patches = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &old_s, &new_s) {
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                let range = line_span_bytes(base_tokens, base.len(), old_index, old_len);
                patches.push(BasePatch {
                    base_range: range,
                    replacement: String::new(),
                    source: source.clone(),
                });
            }
            DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            } => {
                let at = line_start_byte(base_tokens, base.len(), old_index);
                let replacement: String = new_s[new_index..new_index + new_len]
                    .iter()
                    .copied()
                    .collect();
                patches.push(BasePatch {
                    base_range: at..at,
                    replacement,
                    source: source.clone(),
                });
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let range = line_span_bytes(base_tokens, base.len(), old_index, old_len);
                let replacement: String = new_s[new_index..new_index + new_len]
                    .iter()
                    .copied()
                    .collect();
                patches.push(BasePatch {
                    base_range: range,
                    replacement,
                    source: source.clone(),
                });
            }
        }
    }
    patches
}
