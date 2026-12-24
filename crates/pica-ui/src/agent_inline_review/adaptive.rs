//! Adaptive WYSIWYG diff strategy classification (`change_ratio × block_type`)
//! for unified Agent review (#585).
//!
//! Prevents red/green word-mosaic fatigue on heavy rewrites while preserving
//! crisp in-place editorial track changes on light prose edits and native visual
//! comparisons for math, Mermaid, images, tables, and code blocks.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope};
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_workspace::{DocumentId, WorkspacePath};

use super::block_diff::{BlockFamily, diff_editorial_tokens, parse_review_blocks};
use super::{DiffOp, ReviewNavTarget};

/// One file row inside the single-line Review Bar's Change List dropdown (#585 §3).
#[derive(Clone, Debug)]
pub(crate) struct UnifiedFileChangeEntry {
    pub path: WorkspacePath,
    pub document: Option<DocumentId>,
    pub change_count: usize,
    pub hunk_count: usize,
    pub conflict_count: usize,
    pub proposal_ids: Vec<u64>,
    pub first_target: ReviewNavTarget,
    pub first_range: Range<BufferOffset>,
}

/// Prose edits modifying at least 40% of non-whitespace characters switch from
/// in-place word strikethrough/highlight to clean new-prose preview with an
/// on-demand "Compare original" toggle (#585 research synthesis).
pub(crate) const HEAVY_REWRITE_THRESHOLD: f32 = 0.40;

/// Minimum window viewport width (pt) required to expand side-by-side (`Compare`)
/// columns (`#585 §4`); narrower viewports gracefully degrade to equal-typography
/// stacked `Before / After`.
pub(crate) const SIDE_BY_SIDE_VIEWPORT_MIN_WIDTH: f32 = 960.0;

/// Minimum editor content column width (pt) required for side-by-side columns
/// (protects narrow split panes inside a wide window).
pub(crate) const SIDE_BY_SIDE_MIN_WIDTH: f32 = 520.0;

/// Visual presentation strategy chosen automatically for one pending review block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdaptiveDiffStrategy {
    /// Light prose / heading / list edit (`change_ratio < 0.40`, structure intact):
    /// render in-place editorial track changes (soft terracotta strikethrough +
    /// subtle insertion wash directly inside rendered prose).
    InPlaceEditorial,
    /// Pure addition (no pre-edit content): render clean new block with subtle
    /// insertion wash and zero deleted strip.
    PureInsertion,
    /// Pure deletion (replacement is empty): render deleted content in-place with
    /// soft strikethrough.
    PureDeletion,
    /// Heavy rewrite (`change_ratio >= 0.40`) or cross-block structural rewrite:
    /// render clean new prose by default so the reader can judge readability first,
    /// with a quiet one-click "Compare original" toggle.
    HeavyRewriteClean,
    /// Math formula, Mermaid diagram, or Image: render native visual before/after
    /// comparison with optional source diff toggle.
    VisualMedia,
    /// Markdown table: preserve 2D table structure with changed-cell & row highlights.
    StructuredTable,
    /// Fenced or indented code block: syntax-highlighted line-level `+ / -` diff.
    CodeLineDiff,
}

/// Computes the normalized non-whitespace character change ratio in `0.0..=1.0`
/// between `before` and `after`.
///
/// Uses Sørensen–Dice distance over word/CJK editorial diff ops:
/// `(deleted_chars + inserted_chars) / (2 * equal_chars + deleted_chars + inserted_chars)`.
#[must_use]
pub(crate) fn compute_change_ratio(before: &str, after: &str) -> f32 {
    if before.trim() == after.trim() {
        return 0.0;
    }
    let ops = diff_editorial_tokens(before, after);
    let (mut equal_chars, mut del_chars, mut ins_chars) = (0usize, 0usize, 0usize);
    for op in &ops {
        let count = |s: &str| s.chars().filter(|c| !c.is_whitespace()).count();
        match op {
            DiffOp::Equal(s) => equal_chars += count(s),
            DiffOp::Delete(s) => del_chars += count(s),
            DiffOp::Insert(s) => ins_chars += count(s),
        }
    }
    let denom = 2 * equal_chars + del_chars + ins_chars;
    if denom == 0 {
        return 0.0;
    }
    ((del_chars + ins_chars) as f32 / denom as f32).clamp(0.0, 1.0)
}

/// Classifies the optimal default WYSIWYG diff presentation strategy for a hunk
/// from its `before` / `after` Markdown and whether it spans multiple blocks.
#[must_use]
pub(crate) fn classify_adaptive_diff(
    before_md: &str,
    after_md: &str,
    spans_multiple_blocks: bool,
) -> AdaptiveDiffStrategy {
    let before_empty = before_md.trim().is_empty();
    let after_empty = after_md.trim().is_empty();
    if before_empty && !after_empty {
        return AdaptiveDiffStrategy::PureInsertion;
    }
    if after_empty && !before_empty {
        return AdaptiveDiffStrategy::PureDeletion;
    }
    if spans_multiple_blocks {
        return AdaptiveDiffStrategy::HeavyRewriteClean;
    }

    let dialect = DialectFlags::pica();
    let before_rope = Rope::from(before_md);
    let before_tree = SyntaxTree::parse(&before_rope, dialect);
    let after_rope = Rope::from(after_md);
    let after_tree = SyntaxTree::parse(&after_rope, dialect);

    let before_blocks = parse_review_blocks(&before_rope, &before_tree);
    let after_blocks = parse_review_blocks(&after_rope, &after_tree);

    // Cross-block restructuring (e.g. 1 paragraph split into 3, or heading + list).
    if before_blocks.len() != 1 || after_blocks.len() != 1 {
        return AdaptiveDiffStrategy::HeavyRewriteClean;
    }

    let bf = before_blocks[0].family;
    let af = after_blocks[0].family;
    if bf != af {
        return AdaptiveDiffStrategy::HeavyRewriteClean;
    }

    match af {
        BlockFamily::Math | BlockFamily::Mermaid | BlockFamily::Image => {
            AdaptiveDiffStrategy::VisualMedia
        }
        BlockFamily::Table => AdaptiveDiffStrategy::StructuredTable,
        BlockFamily::Code => AdaptiveDiffStrategy::CodeLineDiff,
        BlockFamily::Paragraph
        | BlockFamily::Heading
        | BlockFamily::List
        | BlockFamily::QuoteOrCallout
        | BlockFamily::Html
        | BlockFamily::ThematicBreak => {
            let ratio = compute_change_ratio(before_md, after_md);
            if ratio >= HEAVY_REWRITE_THRESHOLD {
                AdaptiveDiffStrategy::HeavyRewriteClean
            } else {
                AdaptiveDiffStrategy::InPlaceEditorial
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_prose_edit_uses_in_place_editorial_and_heavy_rewrite_uses_clean_preview() {
        let before = "这是一段用于测试中文排版与修订呈现的示例段落，包含若干技术细节。";
        let light_after = "这是一段用于测试中文排版与智能修订呈现的示例段落，包含若干技术细节。";
        assert!(compute_change_ratio(before, light_after) < HEAVY_REWRITE_THRESHOLD);
        assert_eq!(
            classify_adaptive_diff(before, light_after, false),
            AdaptiveDiffStrategy::InPlaceEditorial
        );

        let heavy_after =
            "全新改写的总结章节：系统现已切换至零抖动布局管线，并全面移除冗余卡片边框。";
        assert!(compute_change_ratio(before, heavy_after) >= HEAVY_REWRITE_THRESHOLD);
        assert_eq!(
            classify_adaptive_diff(before, heavy_after, false),
            AdaptiveDiffStrategy::HeavyRewriteClean
        );
    }

    #[test]
    fn pure_insert_delete_and_specialized_blocks_classify_cleanly() {
        assert_eq!(
            classify_adaptive_diff("", "New paragraph.", false),
            AdaptiveDiffStrategy::PureInsertion
        );
        assert_eq!(
            classify_adaptive_diff("Old paragraph.", "", false),
            AdaptiveDiffStrategy::PureDeletion
        );
        assert_eq!(
            classify_adaptive_diff("$$\nx + 1\n$$", "$$\nx + 2\n$$", false),
            AdaptiveDiffStrategy::VisualMedia
        );
        assert_eq!(
            classify_adaptive_diff(
                "```mermaid\nflowchart TD\nA-->B\n```",
                "```mermaid\nflowchart TD\nA-->C\n```",
                false
            ),
            AdaptiveDiffStrategy::VisualMedia
        );
        assert_eq!(
            classify_adaptive_diff(
                "| a | b |\n| - | - |\n| 1 | 2 |",
                "| a | b |\n| - | - |\n| 1 | 3 |",
                false
            ),
            AdaptiveDiffStrategy::StructuredTable
        );
        assert_eq!(
            classify_adaptive_diff(
                "```rust\nlet x = 1;\n```",
                "```rust\nlet x = 2;\n```",
                false
            ),
            AdaptiveDiffStrategy::CodeLineDiff
        );
        assert_eq!(
            classify_adaptive_diff("Single paragraph.", "Para 1.\n\nPara 2.", false),
            AdaptiveDiffStrategy::HeavyRewriteClean
        );
    }
}
