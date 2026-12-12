//! Deterministic 3-tier W3C `TextQuoteSelector` anchor relocation algorithm:
//! 1. Exact match (disambiguated by `prefix` / `suffix` when repeated);
//! 2. Context-assisted fuzzy relocation (prefix/suffix bracketing, single-anchor
//!    refinement, or bounded seed-guided character similarity search);
//! 3. [`AnchorMatch::Orphaned`] fallback preserving thread data safely.

use std::collections::HashSet;
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
mod similarity;
use crate::sidecar::ResolvedCommentThread;
use similarity::{QuoteContext, QuotePattern};

use crate::sidecar::comments::{AnchorMatch, SELECTOR_CONTEXT_CHARS, TextQuoteSelector};

/// Minimum combined confidence score required to accept a fuzzy relocation.
const MIN_FUZZY_SCORE: f32 = 0.58;
/// Minimum quote similarity required for unbracketed fuzzy matches.
const MIN_UNBRACKETED_EXACT_SIM: f32 = 0.60;
/// Minimum quote similarity required when both prefix and suffix bracket the edit.
const MIN_BRACKETED_EXACT_SIM: f32 = 0.45;
/// Largest quote for which we refine every possible end of a candidate span.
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

    if let Some(range) = contextual_match(doc_text, selector) {
        return AnchorMatch::Exact { range };
    }
    relocate_after_context_miss(doc_text, selector)
}

/// Searching for the entire quote with both flanks at once also handles
/// overlapping matches. A perfect score can never be beaten by another hit.
fn contextual_match(
    source: &(impl TextSource + ?Sized),
    selector: &TextQuoteSelector,
) -> Option<Range<usize>> {
    let TextQuoteSelector {
        prefix,
        exact,
        suffix,
        ..
    } = selector;
    let size = prefix
        .len()
        .checked_add(exact.len())?
        .checked_add(suffix.len())?;
    if exact.is_empty() || size > source.len() {
        return None;
    }
    if prefix.is_empty() && suffix.is_empty() {
        let start = source.find_literal(exact)?.get();
        return Some(start..start + exact.len());
    }
    // Keep scratch space bounded for whole-chapter selections. A large
    // quote can still match via the regular exact search below.
    if size > 64 * 1024 {
        return None;
    }
    let mut pattern = String::with_capacity(size);
    pattern.push_str(prefix);
    pattern.push_str(exact);
    pattern.push_str(suffix);
    let start = source.find_literal(&pattern)?.get() + prefix.len();
    Some(start..start + exact.len())
}

/// An unchanged quote can usually be checked against just a few neighbouring
/// rope chunks. Always verify both flanks before reusing an old position.
fn still_matches(text: &Rope, selector: &TextQuoteSelector, at: usize) -> bool {
    if selector.exact.is_empty() {
        return false;
    }
    let Some(mut pos) = at.checked_sub(selector.prefix.len()) else {
        return false;
    };
    for part in [&selector.prefix, &selector.exact, &selector.suffix] {
        let Some(end) = pos.checked_add(part.len()) else {
            return false;
        };
        let range = BufferOffset::new(pos)..BufferOffset::new(end);
        if text.check_range(&range).is_err() {
            return false;
        }
        let mut rest = part.as_str();
        for chunk in text.chunks_in_range(range) {
            let Some(tail) = rest.strip_prefix(chunk) else {
                return false;
            };
            rest = tail;
        }
        if !rest.is_empty() {
            return false;
        }
        pos = end;
    }
    true
}

impl ResolvedCommentThread {
    /// Refreshes anchors after an edit. Once positions and complete context
    /// have been tried directly on the rope, only a changed quote or context
    /// requires a flat snapshot, shared across the remaining slow searches.
    pub fn relocate_all(threads: &mut [Self], text: &Rope) {
        let mut snapshot = None;
        for item in threads {
            let selector = &item.thread.selector;
            if let AnchorMatch::Exact { range } = &item.anchor
                && range.len() == selector.exact.len()
                && still_matches(text, selector, range.start)
            {
                continue;
            }
            item.anchor = if text.is_empty() || selector.exact.is_empty() {
                AnchorMatch::Orphaned
            } else if let Some(range) = contextual_match(text, selector) {
                AnchorMatch::Exact { range }
            } else {
                let doc = snapshot.get_or_insert_with(|| text.to_string());
                relocate_after_context_miss(doc, selector)
            };
        }
    }
}

fn relocate_after_context_miss(doc_text: &str, selector: &TextQuoteSelector) -> AnchorMatch {
    let mut hits = doc_text
        .match_indices(&selector.exact)
        .map(|(at, matched)| at..at + matched.len())
        .peekable();
    if let Some(mut best) = hits.next() {
        if hits.peek().is_some() {
            let context = QuoteContext::new(selector);
            let mut best_score = context.score(doc_text, &best);
            for range in hits {
                let score = context.score(doc_text, &range);
                if score > best_score {
                    best_score = score;
                    best = range;
                    if score >= 1.0 {
                        break;
                    }
                }
            }
        }
        return AnchorMatch::Exact { range: best };
    }

    // Tier 2: Context-assisted fuzzy relocation.
    if let Some((range, score)) = fuzzy_relocate(doc_text, selector) {
        return AnchorMatch::Fuzzy {
            range,
            score: score.min(0.999),
        };
    }

    // Tier 3: Orphaned fallback.
    AnchorMatch::Orphaned
}

fn fuzzy_relocate(doc_text: &str, selector: &TextQuoteSelector) -> Option<(Range<usize>, f32)> {
    let exact = &selector.exact;
    let exact_chars = exact.chars().count();
    let mut search = Search {
        text: doc_text,
        context: (!selector.prefix.is_empty() || !selector.suffix.is_empty())
            .then(|| QuoteContext::new(selector)),
        best: None,
    };
    let prefix_ends = find_prefix_anchor_ends(doc_text, &selector.prefix);
    let suffix_starts = find_suffix_anchor_starts(doc_text, &selector.suffix);
    if exact_chars > MAX_CHAR_DIFF_LEN {
        search.long_quote(selector, exact_chars, prefix_ends, suffix_starts);
        return search.best;
    }

    // 2a. Prefix + suffix anchor bracketing.
    let pattern = QuotePattern::new(exact.chars());
    let max_span_bytes = (exact.len() * 3).max(exact.len() + 128);
    for &p_end in &prefix_ends {
        for &s_start in &suffix_starts {
            if s_start > p_end && s_start - p_end <= max_span_bytes {
                let sim = pattern.score(doc_text[p_end..s_start].chars());
                search.consider(p_end..s_start, sim, true);
            }
        }
    }

    // 2b. Single-anchor refinement. The reversed pattern lets us score
    // every possible start before a suffix with one backwards pass.
    for &start in prefix_ends.iter().take(16) {
        if let Some((bytes, sim)) = best_length(doc_text[start..].chars(), &pattern, false) {
            search.consider(start..start + bytes, sim, false);
        }
    }
    if !suffix_starts.is_empty() {
        let reversed = QuotePattern::new(exact.chars().rev());
        for &end in suffix_starts.iter().take(16) {
            if let Some((bytes, sim)) = best_length(doc_text[..end].chars().rev(), &reversed, true)
            {
                search.consider(end - bytes..end, sim, false);
            }
        }
    }

    // 2c. Seed-guided bounded search when surrounding context also changed.
    if search.best.is_none() {
        for approx_start in collect_seed_positions(doc_text, exact, exact_chars) {
            if let Some((range, sim)) = refine_around_position(doc_text, approx_start, &pattern) {
                search.consider(range, sim, false);
            }
        }
    }
    search.best
}

struct Search<'a> {
    text: &'a str,
    context: Option<QuoteContext>,
    best: Option<(Range<usize>, f32)>,
}

impl Search<'_> {
    fn consider(&mut self, range: Range<usize>, exact_sim: f32, bracketed: bool) {
        let min_exact = if bracketed {
            MIN_BRACKETED_EXACT_SIM
        } else {
            MIN_UNBRACKETED_EXACT_SIM
        };
        if range.is_empty() || exact_sim < min_exact {
            return;
        }
        let combined = self.context.as_ref().map_or(exact_sim, |context| {
            0.75 * exact_sim + 0.25 * context.score(self.text, &range)
        });
        if combined < MIN_FUZZY_SCORE {
            return;
        }
        if self.best.as_ref().is_none_or(|(prev, score)| {
            combined > *score + f32::EPSILON
                || ((combined - *score).abs() <= f32::EPSILON
                    && (range.start, range.end) < (prev.start, prev.end))
        }) {
            self.best = Some((range, combined));
        }
    }

    // Never build a byte offset for every character in a chapter and
    // compare all possible spans. Use the surrounding anchors and the
    // two ends of the quote, then check a bounded number of close spans.
    // Matching the common prefix and non-overlapping suffix gives a
    // conservative lower bound on similarity after an interior edit.
    fn long_quote(
        &mut self,
        selector: &TextQuoteSelector,
        len: usize,
        mut starts: Vec<usize>,
        mut ends: Vec<usize>,
    ) {
        let exact = &selector.exact;
        if selector.prefix.is_empty() {
            starts.push(0);
        }
        if selector.suffix.is_empty() {
            ends.push(self.text.len());
        }
        let strong_starts = starts.len();
        let strong_ends = ends.len();
        let head = cap_suffix_chars(exact, SELECTOR_CONTEXT_CHARS);
        let tail = cap_prefix_chars(exact, SELECTOR_CONTEXT_CHARS);
        starts.extend(self.text.match_indices(&head).take(16).map(|(i, _)| i));
        ends.extend(
            self.text
                .rmatch_indices(&tail)
                .take(16)
                .map(|(i, s)| i + s.len()),
        );
        let mut spans = Vec::new();
        for (i, start) in starts.into_iter().enumerate() {
            for (j, &end) in ends.iter().enumerate() {
                if end > start && end - start <= exact.len().saturating_mul(3) {
                    let weak = usize::from(i >= strong_starts) + usize::from(j >= strong_ends);
                    spans.push((weak, exact.len().abs_diff(end - start), start, end));
                }
            }
        }
        spans.sort_unstable();
        let mut seen = HashSet::new();
        for (_, _, start, end) in spans
            .into_iter()
            .filter(|&(_, _, s, e)| seen.insert((s, e)))
            .take(8)
        {
            let candidate = &self.text[start..end];
            let n = candidate.chars().count();
            let head = exact
                .chars()
                .zip(candidate.chars())
                .take_while(|(a, b)| a == b)
                .count();
            let tail = exact
                .chars()
                .rev()
                .zip(candidate.chars().rev())
                .take(len.min(n) - head)
                .take_while(|(a, b)| a == b)
                .count();
            let sim = 2.0 * (head + tail) as f32 / (len + n) as f32;
            self.consider(start..end, sim, false);
        }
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

fn best_length(
    chars: impl Iterator<Item = char> + Clone,
    pattern: &QuotePattern,
    reversed: bool,
) -> Option<(usize, f32)> {
    let window = chars.take(2 * pattern.len + 16);
    let min_len = (pattern.len / 2).max(1).min(window.clone().count());
    let mut bytes = 0;
    let mut best = None;
    for (i, (c, score)) in window.clone().zip(pattern.scores(window)).enumerate() {
        bytes += c.len_utf8();
        if i + 1 >= min_len && best.is_none_or(|(_, s)| score > s || (reversed && score == s)) {
            best = Some((bytes, score));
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
    pattern: &QuotePattern,
) -> Option<(Range<usize>, f32)> {
    let exact_chars = pattern.len;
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
    let coarse_step = total_chars.div_ceil(96).max(1);
    let mut s = 0;
    while s + nominal <= total_chars {
        let slice = tail.get(bounds[s]..bounds[s + nominal])?;
        let sim = pattern.score(slice.chars());
        if sim > best_sim {
            best_sim = sim;
            best_start_idx = s;
        }
        s += coarse_step;
    }
    if best_sim < 0.35 {
        return None;
    }

    let radius = coarse_step.max(6);
    let s_lo = best_start_idx.saturating_sub(radius);
    let s_hi = (best_start_idx + radius).min(total_chars.saturating_sub(1));
    let mut best: Option<(Range<usize>, f32)> = None;
    for start_idx in s_lo..=s_hi {
        let e_lo = (start_idx + min_len).min(total_chars);
        let e_hi = (start_idx + max_len).min(total_chars);
        let window = &tail[bounds[start_idx]..bounds[e_hi]];
        for (end_idx, sim) in (start_idx + 1..=e_hi).zip(pattern.scores(window.chars())) {
            if end_idx >= e_lo && best.as_ref().is_none_or(|(_, prev)| sim > *prev) {
                best = Some((
                    window_start + bounds[start_idx]..window_start + bounds[end_idx],
                    sim,
                ));
            }
        }
    }
    best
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
mod tests;
