//! Level 2 constructive formatting: safe structural repairs composed with
//! Level 1 strict formatting into one minimal, atomic, idempotent edit batch.

use std::ops::Range;

use pica_buffer::{BufferOffset, InputEdit, Rope, TextEdit, TextSource};
use pica_markdown::{
    CodeActionKind, DiagnosticCode, DiagnosticSet, RedElement, RedNode, SyntaxKind, SyntaxTree,
    diagnostics_with_lints, preferred_diagnostic_edits,
};

use super::{FormatOptions, plan, verify};

/// Plans and verifies Level 2 constructive formatting edits over either the
/// whole document (`scope == None`) or only the top-level blocks overlapping
/// `scope == Some(ranges)`.
pub(super) fn format_constructive(
    text: &Rope,
    tree: &SyntaxTree,
    scope: Option<&[Range<BufferOffset>]>,
    options: &FormatOptions,
) -> Vec<TextEdit> {
    let affected_indices = match scope {
        Some(ranges) => plan::top_level_indices_for_ranges(tree, ranges),
        None => (0..tree.top_level_count()).collect(),
    };
    if affected_indices.is_empty() {
        return Vec::new();
    }

    let allowed_spans: Vec<Range<BufferOffset>> = affected_indices
        .iter()
        .filter_map(|&idx| tree.top_level_range(idx))
        .collect();
    let in_scope = |range: &Range<BufferOffset>| -> bool {
        scope.is_none()
            || allowed_spans.iter().any(|span| {
                range.start < span.end && range.end > span.start
                    || range.start == span.start && range.end == span.start
            })
    };

    // Stage A: constructive safe diagnostic repairs + ordered list renumbering.
    let before_diags = diagnostics_with_lints(tree, text, &options.lint);
    let mut stage_a_edits = constructive_diagnostic_edits(&before_diags, &in_scope);
    if options.renumber_ordered_lists {
        let mut renumber = Vec::new();
        for &idx in &affected_indices {
            if let Some(block) = tree.top_level_block(idx) {
                collect_ordered_list_renumbering(text, &block, &mut renumber);
            }
        }
        stage_a_edits = merge_non_overlapping(stage_a_edits, renumber);
    }

    // Apply Stage A on a CoW trial copy, keeping it only if it does not introduce
    // new structural errors (`VMD001`, `VMD002`, `VMD005`, `VMD007`, `VMD008`).
    let (trial_text, trial_tree, effective_stage_a) = if !stage_a_edits.is_empty() {
        let mut candidate = text.clone();
        if candidate.apply_edits(&stage_a_edits).is_ok() {
            let reparsed = match InputEdit::covering(&stage_a_edits) {
                Some(input) => tree.reparse(&candidate, input),
                None => tree.clone(),
            };
            let after_diags = diagnostics_with_lints(&reparsed, &candidate, &options.lint);
            if structural_error_count(&after_diags) <= structural_error_count(&before_diags) {
                (candidate, reparsed, stage_a_edits)
            } else {
                (text.clone(), tree.clone(), Vec::new())
            }
        } else {
            (text.clone(), tree.clone(), Vec::new())
        }
    } else {
        (text.clone(), tree.clone(), Vec::new())
    };

    // Stage B: run Level 1 strict formatting on the Stage A result (scoped to the
    // transformed ranges when formatting a subset of blocks).
    let stage_b_scope: Option<Vec<Range<BufferOffset>>> = scope.map(|ranges| {
        ranges
            .iter()
            .map(|r| map_range_through_edits(r, &effective_stage_a))
            .collect()
    });
    let stage_b_groups = match stage_b_scope.as_deref() {
        Some(ranges) => plan::plan_for_ranges(&trial_text, &trial_tree, ranges, options),
        None => plan::plan_with_options(&trial_text, &trial_tree, options),
    };
    let stage_b_edits = verify::accept(
        &trial_text,
        &trial_tree,
        &stage_b_groups,
        options.cjk_spacing,
    );

    if effective_stage_a.is_empty() {
        return stage_b_edits;
    }
    if stage_b_edits.is_empty() {
        return effective_stage_a;
    }

    // Compose Stage A + Stage B into minimal non-overlapping edits against `text`.
    let mut final_text = trial_text;
    if final_text.apply_edits(&stage_b_edits).is_err() {
        return effective_stage_a;
    }
    compose_minimal_block_edits(text, &final_text, &effective_stage_a, &stage_b_edits)
}

fn constructive_diagnostic_edits(
    set: &DiagnosticSet,
    in_scope: &impl Fn(&Range<BufferOffset>) -> bool,
) -> Vec<TextEdit> {
    let filtered: DiagnosticSet = set
        .iter()
        .filter(|diag| in_scope(&diag.owning_block))
        .filter_map(|diag| {
            let fixes: Vec<_> = diag
                .fixes
                .iter()
                .filter(|fix| {
                    fix.is_preferred
                        && matches!(
                            fix.kind,
                            CodeActionKind::PadTableRow
                                | CodeActionKind::NormalizeListMarker
                                | CodeActionKind::PadEmphasisDelimiter
                                | CodeActionKind::EscalateCodeFence
                                | CodeActionKind::RemoveTrailingWhitespace
                                | CodeActionKind::CollapseBlankLines
                        )
                })
                .cloned()
                .collect();
            if fixes.is_empty() {
                return None;
            }
            let mut copy = diag.clone();
            copy.fixes = fixes;
            Some(copy)
        })
        .collect();
    preferred_diagnostic_edits(&filtered).unwrap_or_default()
}

fn structural_error_count(set: &DiagnosticSet) -> usize {
    set.iter()
        .filter(|diag| {
            matches!(
                diag.code,
                DiagnosticCode::Vmd001
                    | DiagnosticCode::Vmd002
                    | DiagnosticCode::Vmd005
                    | DiagnosticCode::Vmd007
                    | DiagnosticCode::Vmd008
            )
        })
        .count()
}

fn collect_ordered_list_renumbering(text: &Rope, node: &RedNode, out: &mut Vec<TextEdit>) {
    let mut stack = vec![node.clone()];
    while let Some(current) = stack.pop() {
        if current.kind() == SyntaxKind::List {
            plan_one_ordered_list(text, &current, out);
        }
        let children: Vec<RedNode> = current.child_nodes().collect();
        stack.extend(children.into_iter().rev());
    }
}

fn plan_one_ordered_list(text: &Rope, list: &RedNode, out: &mut Vec<TextEdit>) {
    let mut items = Vec::new();
    for item in list
        .child_nodes()
        .filter(|child| child.kind() == SyntaxKind::ListItem)
    {
        let marker = item.children().find_map(|child| match child {
            RedElement::Node(node) if node.kind() == SyntaxKind::ListMarker => Some(node),
            _ => None,
        });
        let Some(marker) = marker else {
            return;
        };
        let range = marker.range();
        let raw = text.slice(range.clone());
        let Some((num, delim)) = parse_ordered_marker(&raw) else {
            return;
        };
        items.push((range, num, delim));
    }
    let Some(&(_, start_num, delim)) = items.first() else {
        return;
    };
    for (idx, (range, found, found_delim)) in items.into_iter().enumerate() {
        let Some(expected) = start_num.checked_add(idx as u64) else {
            break;
        };
        if found != expected || found_delim != delim {
            out.push(TextEdit::replace(range, format!("{expected}{delim}")));
        }
    }
}

fn parse_ordered_marker(raw: &str) -> Option<(u64, char)> {
    let delim = raw.chars().last()?;
    if !matches!(delim, '.' | ')') {
        return None;
    }
    let digits = &raw[..raw.len() - 1];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().map(|n| (n, delim))
}

fn merge_non_overlapping(mut a: Vec<TextEdit>, b: Vec<TextEdit>) -> Vec<TextEdit> {
    a.extend(b);
    a.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let mut out: Vec<TextEdit> = Vec::with_capacity(a.len());
    for edit in a {
        if let Some(prev) = out.last()
            && edit.range.start < prev.range.end
        {
            continue;
        }
        out.push(edit);
    }
    out
}

fn map_range_through_edits(range: &Range<BufferOffset>, edits: &[TextEdit]) -> Range<BufferOffset> {
    let mut start = range.start.get() as isize;
    let mut end = range.end.get() as isize;
    for edit in edits {
        let old_len = (edit.range.end.get() - edit.range.start.get()) as isize;
        let delta = edit.replacement.len() as isize - old_len;
        if edit.range.end <= range.start {
            start += delta;
            end += delta;
        } else if edit.range.start < range.end {
            end += delta;
        }
    }
    let s = BufferOffset::new(start.max(0) as usize);
    let e = BufferOffset::new(end.max(start.max(0)) as usize);
    s..e
}

/// Composes `stage_a` (in `original` coordinates) followed by `stage_b` (in the
/// coordinates after `stage_a`) into minimal, sorted, non-overlapping edits
/// against `original`.
pub(super) fn compose_two_stage_edits(
    original: &Rope,
    final_text: &Rope,
    stage_a: &[TextEdit],
    stage_b: &[TextEdit],
) -> Vec<TextEdit> {
    compose_minimal_block_edits(original, final_text, stage_a, stage_b)
}

/// Maps original edit spans to their resulting post-edit spans in the text
/// produced by applying `edits`.
pub(super) fn post_edit_ranges(edits: &[TextEdit]) -> Vec<Range<BufferOffset>> {
    let mut ranges = Vec::with_capacity(edits.len());
    let mut delta: isize = 0;
    for edit in edits {
        let old_s = edit.range.start.get();
        let old_e = edit.range.end.get();
        let new_s = (old_s as isize + delta).max(0) as usize;
        let new_e = new_s + edit.replacement.len();
        ranges.push(BufferOffset::new(new_s)..BufferOffset::new(new_e));
        delta += edit.replacement.len() as isize - (old_e - old_s) as isize;
    }
    ranges
}

/// Composes Stage A (in original coordinates) and Stage B (in Stage A coordinates)
/// into one minimal non-overlapping edit list in original coordinates.
fn compose_minimal_block_edits(
    original: &Rope,
    final_text: &Rope,
    stage_a: &[TextEdit],
    stage_b: &[TextEdit],
) -> Vec<TextEdit> {
    let orig_str = original.to_string();
    let final_str = final_text.to_string();
    if orig_str == final_str {
        return Vec::new();
    }
    // Map every Stage B edit back to an enclosing original span, merge with
    // Stage A spans, and emit one minimal prefix/suffix-trimmed edit per cluster.
    let mut clusters: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    let mut delta_acc: isize = 0;
    for edit in stage_a {
        let old_s = edit.range.start.get();
        let old_e = edit.range.end.get();
        let new_s = (old_s as isize + delta_acc).max(0) as usize;
        let new_e = new_s + edit.replacement.len();
        clusters.push((old_s..old_e, new_s..new_e));
        delta_acc += edit.replacement.len() as isize - (old_e - old_s) as isize;
    }

    // Also project Stage B edit spans through Stage A inversely.
    let mut b_delta_acc: isize = 0;
    for edit in stage_b {
        let a_s = edit.range.start.get();
        let a_e = edit.range.end.get();
        let orig_s = inv_map_offset(a_s, stage_a, false);
        let orig_e = inv_map_offset(a_e, stage_a, true);
        let final_s = (a_s as isize + b_delta_acc).max(0) as usize;
        let final_e = final_s + edit.replacement.len();
        clusters.push((orig_s..orig_e, final_s..final_e));
        b_delta_acc += edit.replacement.len() as isize - (a_e - a_s) as isize;
    }

    // Recompute exact final positions by hulling overlapping original spans.
    let mut orig_spans: Vec<Range<usize>> = clusters.into_iter().map(|(o, _)| o).collect();
    orig_spans.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::new();
    for span in orig_spans {
        if let Some(last) = merged.last_mut()
            && span.start <= last.end
        {
            last.end = last.end.max(span.end);
        } else {
            merged.push(span);
        }
    }

    let mut out = Vec::with_capacity(merged.len());
    for span in merged {
        let a_start = fwd_map_offset(span.start, stage_a, false);
        let a_end = fwd_map_offset(span.end, stage_a, true);
        let f_start = fwd_map_offset(a_start, stage_b, false);
        let f_end = fwd_map_offset(a_end, stage_b, true);
        if span.end <= orig_str.len()
            && f_end <= final_str.len()
            && orig_str.is_char_boundary(span.start)
            && orig_str.is_char_boundary(span.end)
            && final_str.is_char_boundary(f_start)
            && final_str.is_char_boundary(f_end)
        {
            let before = &orig_str[span.start..span.end];
            let after = &final_str[f_start..f_end];
            if before != after {
                out.push(trim_edit(span.start, before, after));
            }
        }
    }
    if out.is_empty() && orig_str != final_str {
        out.push(trim_edit(0, &orig_str, &final_str));
    }
    out
}

fn fwd_map_offset(offset: usize, edits: &[TextEdit], end_bias: bool) -> usize {
    let mut acc = offset as isize;
    for edit in edits {
        let s = edit.range.start.get();
        let e = edit.range.end.get();
        let rep_len = edit.replacement.len() as isize;
        let old_len = (e - s) as isize;
        if e < offset || (e == offset && (end_bias || s < e)) {
            acc += rep_len - old_len;
        } else if s < offset && offset < e {
            acc = (s as isize) + (acc - offset as isize) + if end_bias { rep_len } else { 0 };
            break;
        } else if s == offset && end_bias && s == e {
            acc += rep_len;
        }
    }
    acc.max(0) as usize
}

fn inv_map_offset(after_offset: usize, edits: &[TextEdit], end_bias: bool) -> usize {
    let mut delta: isize = 0;
    for edit in edits {
        let old_s = edit.range.start.get();
        let old_e = edit.range.end.get();
        let new_s = (old_s as isize + delta).max(0) as usize;
        let new_e = new_s + edit.replacement.len();
        if after_offset < new_s {
            return (after_offset as isize - delta).max(0) as usize;
        }
        if after_offset <= new_e {
            return if end_bias { old_e } else { old_s };
        }
        delta += edit.replacement.len() as isize - (old_e - old_s) as isize;
    }
    (after_offset as isize - delta).max(0) as usize
}

fn trim_edit(orig_start: usize, before: &str, after: &str) -> TextEdit {
    let b_bytes = before.as_bytes();
    let a_bytes = after.as_bytes();
    let mut prefix = b_bytes
        .iter()
        .zip(a_bytes)
        .take_while(|(x, y)| x == y)
        .count();
    while prefix > 0 && (!before.is_char_boundary(prefix) || !after.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let max_suffix = (before.len() - prefix).min(after.len() - prefix);
    let mut suffix = b_bytes[before.len() - max_suffix..]
        .iter()
        .rev()
        .zip(a_bytes[after.len() - max_suffix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    while suffix > 0
        && (!before.is_char_boundary(before.len() - suffix)
            || !after.is_char_boundary(after.len() - suffix))
    {
        suffix -= 1;
    }
    let start = BufferOffset::new(orig_start + prefix);
    let end = BufferOffset::new(orig_start + before.len() - suffix);
    TextEdit::replace(start..end, &after[prefix..after.len() - suffix])
}
