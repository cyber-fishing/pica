//! CST block-aligned visual diff engine and per-card review view preferences.
//!
//! Decomposes before/after Markdown strings into top-level CST blocks, aligns
//! unchanged context vs. modified/inserted/deleted blocks using two-stage
//! `similar` diffing (`Patience` + same-family Dice similarity), and computes
//! semantic inline word + atomic `$...$` math diffs so humans review rendered
//! blocks instead of raw truncated Markdown/LaTeX source.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{BufferOffset, Rope, TextSource as _};
use pica_editor::{DocumentSession, LeafKind, ProjectionPolicy, ViewportProjection};
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};

pub(crate) use super::inline_atoms::{ProjectedInlineAtom, diff_inline_atoms, project_leaf_atoms};
use super::{DiffOp, ReviewNavTarget};

/// Tokenizes prose into Latin/numeric words, whitespace runs, punctuation, and
/// individual CJK/emoji clusters so word-level diffs pinpoint exact edits in
/// both English and Chinese text without highlighting whole paragraphs.
pub(crate) fn tokenize_editorial(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            let mut end = start + ch.len_utf8();
            while let Some(&(idx, next)) = chars.peek() {
                if next.is_ascii_alphanumeric() || next == '_' {
                    end = idx + next.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(&text[start..end]);
        } else if ch.is_whitespace() && ch != '\n' {
            let mut end = start + ch.len_utf8();
            while let Some(&(idx, next)) = chars.peek() {
                if next.is_whitespace() && next != '\n' {
                    end = idx + next.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(&text[start..end]);
        } else {
            tokens.push(&text[start..start + ch.len_utf8()]);
        }
    }
    tokens
}

/// Computes a merged word/CJK-level editorial diff between `before` and `after`
/// using `similar`'s Myers algorithm (no DP table size ceiling).
#[must_use]
pub(crate) fn diff_editorial_tokens(before: &str, after: &str) -> Vec<DiffOp> {
    if before == after {
        return if before.is_empty() {
            Vec::new()
        } else {
            vec![DiffOp::Equal(before.to_owned())]
        };
    }
    if before.is_empty() {
        return vec![DiffOp::Insert(after.to_owned())];
    }
    if after.is_empty() {
        return vec![DiffOp::Delete(before.to_owned())];
    }

    let a = tokenize_editorial(before);
    let b = tokenize_editorial(after);
    let mut ops: Vec<DiffOp> = Vec::new();
    let push_slice = |ops: &mut Vec<DiffOp>, kind: u8, slice: &[&str]| {
        if slice.is_empty() {
            return;
        }
        let joined: String = slice.iter().copied().collect();
        match (ops.last_mut(), kind) {
            (Some(DiffOp::Equal(s)), 0) => s.push_str(&joined),
            (Some(DiffOp::Delete(s)), 1) => s.push_str(&joined),
            (Some(DiffOp::Insert(s)), 2) => s.push_str(&joined),
            (_, 0) => ops.push(DiffOp::Equal(joined)),
            (_, 1) => ops.push(DiffOp::Delete(joined)),
            _ => ops.push(DiffOp::Insert(joined)),
        }
    };

    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &a, &b) {
        match op {
            similar::DiffOp::Equal { old_index, len, .. } => {
                push_slice(&mut ops, 0, &a[old_index..old_index + len]);
            }
            similar::DiffOp::Delete {
                old_index, old_len, ..
            } => {
                push_slice(&mut ops, 1, &a[old_index..old_index + old_len]);
            }
            similar::DiffOp::Insert {
                new_index, new_len, ..
            } => {
                push_slice(&mut ops, 2, &b[new_index..new_index + new_len]);
            }
            similar::DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                push_slice(&mut ops, 1, &a[old_index..old_index + old_len]);
                push_slice(&mut ops, 2, &b[new_index..new_index + new_len]);
            }
        }
    }
    ops
}

/// Per-card interactive view state (source-diff toggle, expanded unchanged
/// context pills, and expanded overflow block lists).
#[derive(Debug, Default)]
pub(super) struct ReviewViewPrefs {
    source_mode_targets: HashSet<ReviewNavTarget>,
    compare_expanded_targets: HashSet<ReviewNavTarget>,
    expanded_unchanged: HashSet<(ReviewNavTarget, usize)>,
    expanded_overflow: HashSet<ReviewNavTarget>,
}

impl ReviewViewPrefs {
    pub(super) fn is_source_mode(&self, target: ReviewNavTarget) -> bool {
        self.source_mode_targets.contains(&target)
    }

    pub(super) fn toggle_source_mode(&mut self, target: ReviewNavTarget) {
        if !self.source_mode_targets.remove(&target) {
            self.source_mode_targets.insert(target);
        }
    }

    pub(super) fn is_compare_expanded(&self, target: ReviewNavTarget) -> bool {
        self.compare_expanded_targets.contains(&target)
    }

    pub(super) fn toggle_compare_expanded(&mut self, target: ReviewNavTarget) {
        if !self.compare_expanded_targets.remove(&target) {
            self.compare_expanded_targets.insert(target);
        }
    }

    pub(super) fn is_unchanged_expanded(&self, target: ReviewNavTarget, hunk_idx: usize) -> bool {
        self.expanded_unchanged.contains(&(target, hunk_idx))
    }

    pub(super) fn toggle_unchanged(&mut self, target: ReviewNavTarget, hunk_idx: usize) {
        if !self.expanded_unchanged.remove(&(target, hunk_idx)) {
            self.expanded_unchanged.insert((target, hunk_idx));
        }
    }

    pub(super) fn is_overflow_expanded(&self, target: ReviewNavTarget) -> bool {
        self.expanded_overflow.contains(&target)
    }

    pub(super) fn toggle_overflow(&mut self, target: ReviewNavTarget) {
        if !self.expanded_overflow.remove(&target) {
            self.expanded_overflow.insert(target);
        }
    }

    pub(super) fn target_sig(&self, target: ReviewNavTarget) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        if self.source_mode_targets.contains(&target) {
            h ^= 1;
        }
        if self.expanded_overflow.contains(&target) {
            h ^= 2;
        }
        if self.compare_expanded_targets.contains(&target) {
            h ^= 4;
        }
        let mut unc: u64 = 0;
        for &(t, idx) in &self.expanded_unchanged {
            if t == target {
                unc = unc.wrapping_add(((idx as u64).wrapping_add(1)).wrapping_mul(0x9e37_79b9));
            }
        }
        (h ^ unc).wrapping_mul(0x0100_0000_01b3)
    }

    pub(super) fn clear_proposal(&mut self, proposal_id: Option<u64>) {
        let matches = |t: &ReviewNavTarget| match (t, proposal_id) {
            (ReviewNavTarget::ProposalEdit { .. } | ReviewNavTarget::ProposalFile(_), None) => true,
            (
                ReviewNavTarget::ProposalEdit {
                    proposal_id: pid, ..
                }
                | ReviewNavTarget::ProposalFile(pid),
                Some(target),
            ) => *pid == target,
            _ => false,
        };
        self.source_mode_targets.retain(|t| !matches(t));
        self.compare_expanded_targets.retain(|t| !matches(t));
        self.expanded_unchanged.retain(|(t, _)| !matches(t));
        self.expanded_overflow.retain(|t| !matches(t));
    }
}

/// High-level visual family of a top-level Markdown block used for smart pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockFamily {
    Heading,
    Paragraph,
    Math,
    Mermaid,
    Code,
    Table,
    List,
    QuoteOrCallout,
    ThematicBreak,
    Image,
    Html,
}

impl BlockFamily {
    /// Localized short badge label for the block kind.
    #[must_use]
    pub(crate) fn badge_i18n_key(self) -> &'static str {
        match self {
            Self::Heading => "review.kind_heading",
            Self::Paragraph | Self::Html => "review.kind_prose",
            Self::Math => "review.kind_math",
            Self::Mermaid => "review.kind_mermaid",
            Self::Code => "review.kind_code",
            Self::Table => "review.kind_table",
            Self::List => "review.kind_list",
            Self::QuoteOrCallout => "review.kind_callout",
            Self::ThematicBreak => "review.kind_prose",
            Self::Image => "review.kind_image",
        }
    }
}

/// One parsed non-blank top-level block inside a before/after review snapshot.
#[derive(Clone, Debug)]
pub(crate) struct ParsedReviewBlock {
    pub tree_index: usize,
    pub family: BlockFamily,
    /// Extended byte range including trailing `BlankLines` for clean splicing.
    pub splice_range: Range<usize>,
    /// Trimmed source text used for exact and Dice similarity matching.
    pub norm_src: String,
    /// Compact 1-line human summary for collapsed unchanged context pills.
    pub summary_line: String,
}

/// One aligned row in a block-structured visual diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VisualBlockHunk {
    /// One or more consecutive unchanged blocks collapsed into a summary strip.
    Unchanged {
        before_indices: Range<usize>,
        after_indices: Range<usize>,
        summary: String,
    },
    /// Paired before/after block rendered with visual/inline diff highlights.
    Modified { before_idx: usize, after_idx: usize },
    /// Block present only in `before`.
    Deleted { before_idx: usize },
    /// Block present only in `after`.
    Inserted { after_idx: usize },
}

/// Complete block-aligned visual diff plan ready for rendering.
pub(crate) struct VisualBlockDiffPlan {
    pub before_rope: Rope,
    pub before_tree: SyntaxTree,
    pub after_rope: Rope,
    pub after_tree: SyntaxTree,
    pub before_blocks: Vec<ParsedReviewBlock>,
    pub after_blocks: Vec<ParsedReviewBlock>,
    pub hunks: Vec<VisualBlockHunk>,
    pub changed_count: usize,
    pub is_plain_single_paragraph: bool,
}

/// Expands a possibly sub-block `range` edit in `document` to enclosing complete
/// top-level CST blocks so headings, math, lists, and tables always parse cleanly.
///
/// Returns `(block_range, block_before, block_after, edit_prefix_bytes)`.
#[must_use]
pub(crate) fn expand_to_block_context(
    document: &DocumentSession,
    range: &Range<BufferOffset>,
    replacement: &str,
) -> (Range<BufferOffset>, String, String, usize) {
    let syntax = document.syntax();
    let count = syntax.top_level_count();
    let doc_end = document.text().end();
    let start = range.start.min(doc_end);
    let end = range.end.min(doc_end).max(start);
    if count == 0 {
        let before = document.text().slice(start..end).into_owned();
        return (start..end, before, replacement.to_owned(), 0);
    }

    let first_idx = syntax
        .top_level_index_at(start)
        .unwrap_or_else(|| count.saturating_sub(1));
    let probe_end = if end > start {
        BufferOffset::new(end.get().saturating_sub(1))
    } else {
        start
    };
    let last_idx = syntax
        .top_level_index_at(probe_end)
        .unwrap_or(first_idx)
        .max(first_idx);

    let blk_start = syntax
        .top_level_range(first_idx)
        .map_or(start, |r| r.start.min(start));
    let blk_end = syntax
        .top_level_range(last_idx)
        .map_or(end, |r| r.end.max(end))
        .min(doc_end);
    let prefix = document.text().slice(blk_start..start);
    let suffix = document.text().slice(end..blk_end);
    let block_before = document.text().slice(blk_start..blk_end).into_owned();
    let mut block_after = String::with_capacity(prefix.len() + replacement.len() + suffix.len());
    block_after.push_str(&prefix);
    block_after.push_str(replacement);
    block_after.push_str(&suffix);
    (blk_start..blk_end, block_before, block_after, prefix.len())
}

fn classify_block(rope: &Rope, tree: &SyntaxTree, idx: usize) -> BlockFamily {
    let Some(kind) = tree.top_level_kind(idx) else {
        return BlockFamily::Paragraph;
    };
    match kind {
        SyntaxKind::Heading => BlockFamily::Heading,
        SyntaxKind::MathBlock => BlockFamily::Math,
        SyntaxKind::Table => BlockFamily::Table,
        SyntaxKind::List | SyntaxKind::ListItem => BlockFamily::List,
        SyntaxKind::BlockQuote => BlockFamily::QuoteOrCallout,
        SyntaxKind::ThematicBreak => BlockFamily::ThematicBreak,
        SyntaxKind::HtmlBlock => BlockFamily::Html,
        SyntaxKind::FencedCodeBlock => {
            let vp = ViewportProjection::new(rope, tree, ProjectionPolicy::Reading, &[], None);
            if let Some(blk) = pica_editor::present_block(rope, tree, &vp, idx)
                && blk.leaves.iter().any(|l| {
                    matches!(&l.kind, LeafKind::CodeBlock { language: Some(lang) }
                        if crate::rich_islands::is_mermaid_language(lang.as_str()))
                })
            {
                BlockFamily::Mermaid
            } else {
                BlockFamily::Code
            }
        }
        SyntaxKind::IndentedCodeBlock => BlockFamily::Code,
        SyntaxKind::Paragraph => {
            if let Some(range) = tree.top_level_range(idx) {
                let raw = rope.slice(range);
                let trimmed = raw.trim();
                if trimmed.starts_with("![") && trimmed.ends_with(')') && !trimmed.contains('\n') {
                    return BlockFamily::Image;
                }
            }
            BlockFamily::Paragraph
        }
        _ => BlockFamily::Paragraph,
    }
}

fn compact_summary_line(raw: &str) -> String {
    let first = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && *l != "$$" && !l.starts_with("```"))
        .unwrap_or("")
        .trim_start_matches(['#', '>', '-', '*', ' ']);
    let mut out = String::new();
    for (i, ch) in first.chars().enumerate() {
        if i >= 40 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

pub(crate) fn parse_review_blocks(rope: &Rope, tree: &SyntaxTree) -> Vec<ParsedReviewBlock> {
    let count = tree.top_level_count();
    let mut out = Vec::new();
    for idx in 0..count {
        if tree.top_level_kind(idx) == Some(SyntaxKind::BlankLines) {
            continue;
        }
        let Some(range) = tree.top_level_range(idx) else {
            continue;
        };
        let mut splice_end = range.end.get();
        if idx + 1 < count
            && tree.top_level_kind(idx + 1) == Some(SyntaxKind::BlankLines)
            && let Some(blank) = tree.top_level_range(idx + 1)
        {
            splice_end = blank.end.get();
        }
        let raw = rope.slice(range.clone());
        let norm_src = raw.trim().to_owned();
        if norm_src.is_empty() {
            continue;
        }
        out.push(ParsedReviewBlock {
            tree_index: idx,
            family: classify_block(rope, tree, idx),
            splice_range: range.start.get()..splice_end,
            summary_line: compact_summary_line(&norm_src),
            norm_src,
        });
    }
    out
}

fn token_dice_similarity_pretokenized(
    a_raw: &str,
    b_raw: &str,
    a_set: &HashSet<&str>,
    a_len: usize,
    b_tokens: &[&str],
) -> f32 {
    if a_raw == b_raw {
        return 1.0;
    }
    if a_len == 0 || b_tokens.is_empty() {
        return 0.0;
    }
    let common = b_tokens.iter().filter(|t| a_set.contains(**t)).count();
    (2.0 * common as f32) / (a_len + b_tokens.len()) as f32
}

fn pair_replace_slice(
    before: &[ParsedReviewBlock],
    after: &[ParsedReviewBlock],
    old_start: usize,
    old_len: usize,
    new_start: usize,
    new_len: usize,
    out: &mut Vec<VisualBlockHunk>,
) {
    if old_len == 1 && new_len == 1 && before[old_start].family == after[new_start].family {
        out.push(VisualBlockHunk::Modified {
            before_idx: old_start,
            after_idx: new_start,
        });
        return;
    }
    if old_len > 64 || new_len > 64 {
        let paired = old_len.min(new_len);
        for k in 0..paired {
            if before[old_start + k].family == after[new_start + k].family {
                out.push(VisualBlockHunk::Modified {
                    before_idx: old_start + k,
                    after_idx: new_start + k,
                });
            } else {
                out.push(VisualBlockHunk::Deleted {
                    before_idx: old_start + k,
                });
                out.push(VisualBlockHunk::Inserted {
                    after_idx: new_start + k,
                });
            }
        }
        for i in paired..old_len {
            out.push(VisualBlockHunk::Deleted {
                before_idx: old_start + i,
            });
        }
        for j in paired..new_len {
            out.push(VisualBlockHunk::Inserted {
                after_idx: new_start + j,
            });
        }
        return;
    }

    // Pre-tokenize each block ONCE outside the DP loop so pairing never allocates
    // up to 4,096 temporary HashSets inside the inner grid (#599 L3).
    let before_toks: Vec<(HashSet<&str>, usize)> = (0..old_len)
        .map(|i| {
            let toks: Vec<&str> = tokenize_editorial(&before[old_start + i].norm_src)
                .into_iter()
                .filter(|t| !t.trim().is_empty())
                .collect();
            let len = toks.len();
            (toks.into_iter().collect(), len)
        })
        .collect();
    let after_toks: Vec<Vec<&str>> = (0..new_len)
        .map(|j| {
            tokenize_editorial(&after[new_start + j].norm_src)
                .into_iter()
                .filter(|t| !t.trim().is_empty())
                .collect()
        })
        .collect();

    // Small monotonic DP maximizing same-family Dice similarity.
    let mut dp = vec![vec![0.0_f32; new_len + 1]; old_len + 1];
    let mut choice = vec![vec![0_u8; new_len + 1]; old_len + 1]; // 1=del, 2=ins, 3=pair
    for i in (0..old_len).rev() {
        for j in (0..new_len).rev() {
            let mut best = dp[i + 1][j];
            let mut ch = 1_u8;
            if dp[i][j + 1] > best {
                best = dp[i][j + 1];
                ch = 2;
            }
            if before[old_start + i].family == after[new_start + j].family {
                let sim = token_dice_similarity_pretokenized(
                    &before[old_start + i].norm_src,
                    &after[new_start + j].norm_src,
                    &before_toks[i].0,
                    before_toks[i].1,
                    &after_toks[j],
                );
                if sim >= 0.20 {
                    let score = dp[i + 1][j + 1] + sim + 0.05;
                    if score > best {
                        best = score;
                        ch = 3;
                    }
                }
            }
            dp[i][j] = best;
            choice[i][j] = ch;
        }
    }
    let (mut i, mut j) = (0usize, 0usize);
    while i < old_len && j < new_len {
        match choice[i][j] {
            3 => {
                out.push(VisualBlockHunk::Modified {
                    before_idx: old_start + i,
                    after_idx: new_start + j,
                });
                i += 1;
                j += 1;
            }
            1 => {
                out.push(VisualBlockHunk::Deleted {
                    before_idx: old_start + i,
                });
                i += 1;
            }
            _ => {
                out.push(VisualBlockHunk::Inserted {
                    after_idx: new_start + j,
                });
                j += 1;
            }
        }
    }
    while i < old_len {
        out.push(VisualBlockHunk::Deleted {
            before_idx: old_start + i,
        });
        i += 1;
    }
    while j < new_len {
        out.push(VisualBlockHunk::Inserted {
            after_idx: new_start + j,
        });
        j += 1;
    }
}

fn is_plain_paragraph_side(blocks: &[ParsedReviewBlock], rope: &Rope, tree: &SyntaxTree) -> bool {
    if blocks.len() != 1 || blocks[0].family != BlockFamily::Paragraph {
        return false;
    }
    let raw = &blocks[0].norm_src;
    if raw.contains('$') || raw.contains("\\(") || raw.contains("\\[") || raw.contains('\n') {
        return false;
    }
    let vp = ViewportProjection::new(rope, tree, ProjectionPolicy::Reading, &[], None);
    let Some(presented) = pica_editor::present_block(rope, tree, &vp, blocks[0].tree_index) else {
        return false;
    };
    presented.leaves.len() == 1
        && presented.leaves[0].containers.is_empty()
        && presented.leaves[0].runs.iter().all(|r| r.style.is_empty())
}

/// Builds (or reuses a cached) block-aligned visual diff plan between `before_md`
/// and `after_md` so scroll, hover, and unrelated block frames perform zero
/// redundant full `SyntaxTree::parse` calls or Patience diffs (#599 L3).
#[must_use]
pub(crate) fn compute_visual_block_diff(
    before_md: &str,
    after_md: &str,
) -> Arc<VisualBlockDiffPlan> {
    super::diff_cache::get_or_compute(before_md, after_md, || {
        compute_visual_block_diff_uncached(before_md, after_md)
    })
}

fn compute_visual_block_diff_uncached(before_md: &str, after_md: &str) -> VisualBlockDiffPlan {
    let before_rope = Rope::from(before_md);
    let before_tree = SyntaxTree::parse(&before_rope, DialectFlags::pica());
    let after_rope = Rope::from(after_md);
    let after_tree = SyntaxTree::parse(&after_rope, DialectFlags::pica());

    let before_blocks = parse_review_blocks(&before_rope, &before_tree);
    let after_blocks = parse_review_blocks(&after_rope, &after_tree);
    let before_norms: Vec<&str> = before_blocks.iter().map(|b| b.norm_src.as_str()).collect();
    let after_norms: Vec<&str> = after_blocks.iter().map(|b| b.norm_src.as_str()).collect();

    let mut hunks = Vec::new();
    for op in
        similar::capture_diff_slices(similar::Algorithm::Patience, &before_norms, &after_norms)
    {
        match op {
            similar::DiffOp::Equal {
                old_index,
                new_index,
                len,
            } if len > 0 => {
                let summary = before_blocks[old_index].summary_line.clone();
                hunks.push(VisualBlockHunk::Unchanged {
                    before_indices: old_index..old_index + len,
                    after_indices: new_index..new_index + len,
                    summary,
                });
            }
            similar::DiffOp::Delete {
                old_index, old_len, ..
            } => {
                for i in old_index..old_index + old_len {
                    hunks.push(VisualBlockHunk::Deleted { before_idx: i });
                }
            }
            similar::DiffOp::Insert {
                new_index, new_len, ..
            } => {
                for j in new_index..new_index + new_len {
                    hunks.push(VisualBlockHunk::Inserted { after_idx: j });
                }
            }
            similar::DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                pair_replace_slice(
                    &before_blocks,
                    &after_blocks,
                    old_index,
                    old_len,
                    new_index,
                    new_len,
                    &mut hunks,
                );
            }
            _ => {}
        }
    }

    let changed_count = hunks
        .iter()
        .filter(|h| !matches!(h, VisualBlockHunk::Unchanged { .. }))
        .count();
    let is_plain_single_paragraph =
        is_plain_paragraph_side(&before_blocks, &before_rope, &before_tree)
            && is_plain_paragraph_side(&after_blocks, &after_rope, &after_tree);

    VisualBlockDiffPlan {
        before_rope,
        before_tree,
        after_rope,
        after_tree,
        before_blocks,
        after_blocks,
        hunks,
        changed_count,
        is_plain_single_paragraph,
    }
}
