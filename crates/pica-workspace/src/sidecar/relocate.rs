//! Deterministic 3-tier W3C `TextQuoteSelector` anchor relocation algorithm:
//! 1. Exact match (disambiguated by `prefix` / `suffix` when repeated);
//! 2. Context-assisted fuzzy relocation (prefix/suffix bracketing, single-anchor
//!    refinement, or bounded seed-guided similarity search via `similar`);
//! 3. [`AnchorMatch::Orphaned`] fallback preserving thread data safely.

use std::collections::HashSet;
use std::ops::Range;

use similar::TextDiff;

use crate::sidecar::comments::{AnchorMatch, SELECTOR_CONTEXT_CHARS, TextQuoteSelector};

/// Minimum combined confidence score required to accept a fuzzy relocation.
const MIN_FUZZY_SCORE: f32 = 0.58;
/// Minimum quote similarity required for unbracketed fuzzy matches.
const MIN_UNBRACKETED_EXACT_SIM: f32 = 0.60;
/// Minimum quote similarity required when both prefix and suffix bracket the edit.
const MIN_BRACKETED_EXACT_SIM: f32 = 0.45;
/// Maximum character count for fine-grained character diffing before line fallback.
const MAX_CHAR_DIFF_LEN: usize = 512;
/// Cap on seed candidate positions evaluated during unanchored fuzzy search.
const MAX_SEED_CANDIDATES: usize = 64;

/// Deterministically relocates `selector` inside `doc_text`:
/// 1. Exact match (disambiguated by `prefix` / `suffix` when repeated);
/// 2. Context-assisted fuzzy relocation when text shifted or minor edits occurred;
/// 3. [`AnchorMatch::Orphaned`] fallback preserving full thread data.
#[must_use]
pub fn relocate_selector(doc_text: &str, selector: &TextQuoteSelector) -> AnchorMatch {
    if selector.exact.is_empty() || doc_text.is_empty() {
        return AnchorMatch::Orphaned;
    }

    // Tier 1: Exact match (disambiguated by prefix/suffix when repeated).
    let exact_hits: Vec<Range<usize>> = doc_text
        .match_indices(&selector.exact)
        .map(|(start, matched)| start..start + matched.len())
        .collect();
    if let [single] = exact_hits.as_slice() {
        return AnchorMatch::Exact {
            range: single.clone(),
        };
    }
    if !exact_hits.is_empty() {
        let mut best_range: Option<Range<usize>> = None;
        let mut best_score = -1.0_f32;
        for range in exact_hits {
            let score = context_match_score(doc_text, &range, &selector.prefix, &selector.suffix);
            if score > best_score {
                best_score = score;
                best_range = Some(range);
            }
        }
        if let Some(range) = best_range {
            return AnchorMatch::Exact { range };
        }
    }

    // Tier 2: Context-assisted fuzzy relocation.
    if let Some((range, score)) = fuzzy_relocate(doc_text, selector) {
        return AnchorMatch::Fuzzy { range, score };
    }

    // Tier 3: Orphaned fallback.
    AnchorMatch::Orphaned
}

fn fuzzy_relocate(doc_text: &str, selector: &TextQuoteSelector) -> Option<(Range<usize>, f32)> {
    let exact = &selector.exact;
    let exact_chars = exact.chars().count();
    let max_span_bytes = exact.len().saturating_mul(3).max(exact.len() + 128);

    let mut best: Option<(Range<usize>, f32)> = None;

    // 2a. Prefix + suffix anchor bracketing.
    let prefix_ends = find_prefix_anchor_ends(doc_text, &selector.prefix);
    let suffix_starts = find_suffix_anchor_starts(doc_text, &selector.suffix);
    if !prefix_ends.is_empty() && !suffix_starts.is_empty() {
        for &p_end in &prefix_ends {
            for &s_start in &suffix_starts {
                if s_start > p_end
                    && s_start - p_end <= max_span_bytes
                    && let Some(candidate) = doc_text.get(p_end..s_start)
                {
                    let sim = text_similarity(exact, candidate);
                    consider_fuzzy_candidate(
                        doc_text,
                        selector,
                        p_end..s_start,
                        sim,
                        true,
                        &mut best,
                    );
                }
            }
        }
    }

    // 2b. Single-anchor local refinement (prefix-only or suffix-only).
    for &p_end in prefix_ends.iter().take(16) {
        if let Some((range, sim)) = best_span_from_prefix(doc_text, p_end, exact, exact_chars) {
            consider_fuzzy_candidate(doc_text, selector, range, sim, false, &mut best);
        }
    }
    for &s_start in suffix_starts.iter().take(16) {
        if let Some((range, sim)) = best_span_before_suffix(doc_text, s_start, exact, exact_chars) {
            consider_fuzzy_candidate(doc_text, selector, range, sim, false, &mut best);
        }
    }

    // 2c. Seed-guided bounded search when surrounding context also changed.
    if best.is_none() {
        for approx_start in collect_seed_positions(doc_text, exact, exact_chars) {
            if let Some((range, sim)) =
                refine_around_position(doc_text, approx_start, exact, exact_chars)
            {
                consider_fuzzy_candidate(doc_text, selector, range, sim, false, &mut best);
            }
        }
    }

    best
}

fn consider_fuzzy_candidate(
    doc_text: &str,
    selector: &TextQuoteSelector,
    range: Range<usize>,
    exact_sim: f32,
    bracketed: bool,
    best: &mut Option<(Range<usize>, f32)>,
) {
    if range.is_empty()
        || range.end > doc_text.len()
        || !doc_text.is_char_boundary(range.start)
        || !doc_text.is_char_boundary(range.end)
    {
        return;
    }
    let min_exact = if bracketed {
        MIN_BRACKETED_EXACT_SIM
    } else {
        MIN_UNBRACKETED_EXACT_SIM
    };
    if exact_sim < min_exact {
        return;
    }
    let combined = combined_fuzzy_score(
        doc_text,
        &range,
        exact_sim,
        &selector.prefix,
        &selector.suffix,
    );
    if combined < MIN_FUZZY_SCORE {
        return;
    }
    let replace = match best {
        None => true,
        Some((best_range, best_score)) => {
            combined > *best_score + f32::EPSILON
                || ((combined - *best_score).abs() <= f32::EPSILON
                    && (range.start, range.end) < (best_range.start, best_range.end))
        }
    };
    if replace {
        *best = Some((range, combined.min(0.999)));
    }
}

fn find_prefix_anchor_ends(doc_text: &str, prefix: &str) -> Vec<usize> {
    for len in [SELECTOR_CONTEXT_CHARS, 16, 8] {
        let needle = cap_prefix_chars(prefix, len);
        if needle.chars().count() < 4 {
            continue;
        }
        let hits: Vec<usize> = doc_text
            .match_indices(&needle)
            .map(|(start, m)| start + m.len())
            .take(32)
            .collect();
        if !hits.is_empty() {
            return hits;
        }
    }
    Vec::new()
}

fn find_suffix_anchor_starts(doc_text: &str, suffix: &str) -> Vec<usize> {
    for len in [SELECTOR_CONTEXT_CHARS, 16, 8] {
        let needle = cap_suffix_chars(suffix, len);
        if needle.chars().count() < 4 {
            continue;
        }
        let hits: Vec<usize> = doc_text
            .match_indices(&needle)
            .map(|(start, _)| start)
            .take(32)
            .collect();
        if !hits.is_empty() {
            return hits;
        }
    }
    Vec::new()
}

fn best_span_from_prefix(
    doc_text: &str,
    p_end: usize,
    exact: &str,
    exact_chars: usize,
) -> Option<(Range<usize>, f32)> {
    let tail = doc_text.get(p_end..)?;
    let max_chars = exact_chars.saturating_mul(2).saturating_add(16);
    let char_bounds = collect_char_bounds(tail, max_chars);
    if char_bounds.len() < 2 {
        return None;
    }
    let min_end = (exact_chars / 2).max(1).min(char_bounds.len() - 1);
    let mut best: Option<(Range<usize>, f32)> = None;
    for &end_byte in &char_bounds[min_end..] {
        if end_byte == 0 {
            continue;
        }
        let candidate = tail.get(..end_byte)?;
        let sim = text_similarity(exact, candidate);
        if best.as_ref().is_none_or(|(_, s)| sim > *s) {
            best = Some((p_end..p_end + end_byte, sim));
        }
    }
    best
}

fn best_span_before_suffix(
    doc_text: &str,
    s_start: usize,
    exact: &str,
    exact_chars: usize,
) -> Option<(Range<usize>, f32)> {
    let head = doc_text.get(..s_start)?;
    let max_chars = exact_chars.saturating_mul(2).saturating_add(16);
    let window_start = back_n_chars(head, max_chars);
    let window = head.get(window_start..)?;
    let char_bounds = collect_char_bounds(window, max_chars + 1);
    let total_chars = char_bounds.len().saturating_sub(1);
    if total_chars == 0 {
        return None;
    }
    let min_len = (exact_chars / 2).max(1).min(total_chars);
    let mut best: Option<(Range<usize>, f32)> = None;
    for &start_byte in &char_bounds[..=total_chars.saturating_sub(min_len)] {
        let candidate = window.get(start_byte..)?;
        let sim = text_similarity(exact, candidate);
        if best.as_ref().is_none_or(|(_, s)| sim > *s) {
            best = Some((window_start + start_byte..s_start, sim));
        }
    }
    best
}

fn collect_seed_positions(doc_text: &str, exact: &str, exact_chars: usize) -> Vec<usize> {
    let bounds = collect_char_bounds(exact, exact_chars);
    let n_chars = bounds.len().saturating_sub(1);
    if n_chars == 0 {
        return Vec::new();
    }
    let seed_len = (n_chars / 3).clamp(2, 8).min(n_chars);
    let max_offset = n_chars.saturating_sub(seed_len);
    let step = (max_offset / 4).max(1);
    let mut positions: Vec<usize> = Vec::new();
    let mut seen_buckets: HashSet<usize> = HashSet::new();
    let bucket_size = (exact.len() / 2).max(8);

    let mut char_pos = 0;
    loop {
        let byte_start = bounds[char_pos];
        let byte_end = bounds[char_pos + seed_len];
        if let Some(seed) = exact.get(byte_start..byte_end) {
            for (hit, _) in doc_text.match_indices(seed) {
                let approx = hit.saturating_sub(byte_start);
                let bucket = approx / bucket_size;
                if seen_buckets.insert(bucket) {
                    positions.push(snap_to_char_boundary_floor(doc_text, approx));
                    if positions.len() >= MAX_SEED_CANDIDATES {
                        positions.sort_unstable();
                        return positions;
                    }
                }
            }
        }
        if char_pos >= max_offset {
            break;
        }
        char_pos = (char_pos + step).min(max_offset);
    }
    positions.sort_unstable();
    positions
}

fn refine_around_position(
    doc_text: &str,
    approx_start: usize,
    exact: &str,
    exact_chars: usize,
) -> Option<(Range<usize>, f32)> {
    let lead_chars = (exact_chars / 2).clamp(4, 24);
    let window_start = back_n_chars(doc_text.get(..approx_start)?, lead_chars);
    let max_window_chars = exact_chars
        .saturating_mul(2)
        .saturating_add(lead_chars + 16);
    let tail = doc_text.get(window_start..)?;
    let bounds = collect_char_bounds(tail, max_window_chars);
    let total_chars = bounds.len().saturating_sub(1);
    if total_chars == 0 {
        return None;
    }

    let min_len = (exact_chars * 3 / 4).max(1).min(total_chars);
    let max_len = (exact_chars * 5 / 4 + 2).min(total_chars);
    let nominal = exact_chars.clamp(min_len, max_len);
    let mut best_start_idx = 0_usize;
    let mut best_sim = -1.0_f32;
    let coarse_step = if total_chars > 96 { 2 } else { 1 };
    let mut s = 0;
    while s + nominal <= total_chars {
        let slice = tail.get(bounds[s]..bounds[s + nominal])?;
        let sim = text_similarity(exact, slice);
        if sim > best_sim {
            best_sim = sim;
            best_start_idx = s;
        }
        s += coarse_step;
    }
    if best_sim < 0.35 {
        return None;
    }

    let s_lo = best_start_idx.saturating_sub(6);
    let s_hi = (best_start_idx + 6).min(total_chars.saturating_sub(1));
    let mut best: Option<(Range<usize>, f32)> = None;
    for start_idx in s_lo..=s_hi {
        let e_lo = (start_idx + min_len).min(total_chars);
        let e_hi = (start_idx + max_len).min(total_chars);
        for end_idx in e_lo..=e_hi {
            if end_idx <= start_idx {
                continue;
            }
            let slice = tail.get(bounds[start_idx]..bounds[end_idx])?;
            let sim = text_similarity(exact, slice);
            if best.as_ref().is_none_or(|(_, prev)| sim > *prev) {
                best = Some((
                    window_start + bounds[start_idx]..window_start + bounds[end_idx],
                    sim,
                ));
            }
        }
    }
    best
}

fn context_match_score(doc_text: &str, range: &Range<usize>, prefix: &str, suffix: &str) -> f32 {
    let before = doc_text.get(..range.start).unwrap_or("");
    let after = doc_text.get(range.end..).unwrap_or("");
    let p_score = if prefix.is_empty() {
        None
    } else {
        let actual_prefix = cap_prefix_chars(before, prefix.chars().count());
        Some(text_similarity(prefix, &actual_prefix))
    };
    let s_score = if suffix.is_empty() {
        None
    } else {
        let actual_suffix = cap_suffix_chars(after, suffix.chars().count());
        Some(text_similarity(suffix, &actual_suffix))
    };
    match (p_score, s_score) {
        (Some(p), Some(s)) => 0.5 * p + 0.5 * s,
        (Some(p), None) => p,
        (None, Some(s)) => s,
        (None, None) => 0.0,
    }
}

fn combined_fuzzy_score(
    doc_text: &str,
    range: &Range<usize>,
    exact_sim: f32,
    prefix: &str,
    suffix: &str,
) -> f32 {
    if prefix.is_empty() && suffix.is_empty() {
        return exact_sim;
    }
    let ctx = context_match_score(doc_text, range, prefix, suffix);
    0.75 * exact_sim + 0.25 * ctx
}

fn text_similarity(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a.chars().count() <= MAX_CHAR_DIFF_LEN && b.chars().count() <= MAX_CHAR_DIFF_LEN {
        TextDiff::from_chars(a, b).ratio()
    } else {
        TextDiff::from_lines(a, b).ratio()
    }
}

/// Returns the last `max_chars` Unicode scalar characters of `text`.
#[must_use]
pub(crate) fn cap_prefix_chars(text: &str, max_chars: usize) -> String {
    let start = back_n_chars(text, max_chars);
    text.get(start..).unwrap_or("").to_owned()
}

/// Returns the first `max_chars` Unicode scalar characters of `text`.
#[must_use]
pub(crate) fn cap_suffix_chars(text: &str, max_chars: usize) -> String {
    let end = text
        .char_indices()
        .nth(max_chars)
        .map_or(text.len(), |(idx, _)| idx);
    text.get(..end).unwrap_or("").to_owned()
}

fn back_n_chars(text: &str, n: usize) -> usize {
    if n == 0 {
        return text.len();
    }
    text.char_indices()
        .rev()
        .nth(n.saturating_sub(1))
        .map_or(0, |(idx, _)| idx)
}

fn collect_char_bounds(text: &str, max_chars: usize) -> Vec<usize> {
    let mut bounds = Vec::with_capacity(max_chars.min(text.len()) + 1);
    for (idx, _) in text.char_indices().take(max_chars) {
        bounds.push(idx);
    }
    let end = text
        .char_indices()
        .nth(max_chars)
        .map_or(text.len(), |(idx, _)| idx);
    bounds.push(end);
    bounds
}

fn snap_to_char_boundary_floor(text: &str, mut byte_idx: usize) -> usize {
    byte_idx = byte_idx.min(text.len());
    while byte_idx > 0 && !text.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn selector_caps_cjk_and_emoji_context_at_32_chars() {
        let before = "这是一段非常非常长的前导上下文内容用来验证三十二字符截断边界🙂🚀";
        let quote = "核心批注目标";
        let after = "后续说明文字同样超过三十二个Unicode字符以确保不会切坏UTF8边界✨🎉";
        let doc = format!("{before}{quote}{after}");
        let start = before.len();
        let end = start + quote.len();

        let sel = TextQuoteSelector::from_range(&doc, start..end, Some("p[0]".into())).unwrap();
        assert_eq!(sel.exact, quote);
        assert_eq!(sel.prefix.chars().count(), SELECTOR_CONTEXT_CHARS);
        assert_eq!(sel.suffix.chars().count(), SELECTOR_CONTEXT_CHARS);
        assert_eq!(
            relocate_selector(&doc, &sel),
            AnchorMatch::Exact { range: start..end }
        );
    }

    #[test]
    fn disambiguates_repeated_exact_matches_using_prefix_and_suffix() {
        let doc = "Alpha TODO first item.\nBeta TODO second item.\nGamma TODO third item.\n";
        let second_start = doc.find("Beta TODO").unwrap() + "Beta ".len();
        let second_end = second_start + "TODO".len();
        let sel = TextQuoteSelector::from_range(doc, second_start..second_end, None).unwrap();

        let shifted = format!("# Inserted header\n\n{doc}");
        let expected_start = shifted.find("Beta TODO").unwrap() + "Beta ".len();
        assert_eq!(
            relocate_selector(&shifted, &sel),
            AnchorMatch::Exact {
                range: expected_start..expected_start + "TODO".len()
            }
        );
    }

    #[test]
    fn relocates_minor_edits_fuzzily_and_marks_deleted_quotes_orphaned() {
        let orig = "Intro text before the target sentence. The quick brown fox jumps over the lazy dog. Trailing context here.";
        let start = orig.find("The quick brown fox").unwrap();
        let end = start + "The quick brown fox".len();
        let sel = TextQuoteSelector::from_range(orig, start..end, None).unwrap();

        let edited = "Intro text before the target sentence. The quick red fox jumps over the lazy dog. Trailing context here.";
        match relocate_selector(edited, &sel) {
            AnchorMatch::Fuzzy { range, score } => {
                assert_eq!(&edited[range], "The quick red fox");
                assert!(score >= MIN_FUZZY_SCORE);
            }
            other => panic!("expected Fuzzy match, got {other:?}"),
        }

        let rewritten = "Completely unrelated document about Rust compilers and syntax trees.";
        assert_eq!(relocate_selector(rewritten, &sel), AnchorMatch::Orphaned);
    }
}
