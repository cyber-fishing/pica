//! Shared vertical metrics for measured and estimated editor geometry.

use pica_editor::{Leaf, LeafKind};
use pica_markdown::{SyntaxKind, SyntaxTree};

use super::style::{Mode, SizeRole};
use crate::theme::Theme;

impl SizeRole {
    pub(super) fn text_metrics(self, theme: &Theme) -> (f32, f32) {
        match self {
            Self::Body => (
                theme.base_font_size,
                theme.base_font_size * theme.line_height_ratio,
            ),
            Self::Heading(level) => {
                let size = theme.heading_size(level);
                (size, size * theme.heading_line_height_ratio)
            }
        }
    }
}

/// Live compresses whitespace-only rows. A container marker reserves a
/// regular editing row even when its source text is folded.
pub(super) fn compact_blank_height(
    theme: &Theme,
    mode: Mode,
    kind: &LeafKind,
    line_height: f32,
) -> Option<f32> {
    (mode == Mode::Live && matches!(kind, LeafKind::Blank))
        .then_some(line_height * theme.blank_line_ratio)
}

/// The space after a top-level block. An explicit blank block can supply
/// some or all of the space at a section boundary.
#[derive(Clone, Copy, Debug)]
pub(crate) enum BlockGap {
    After(f32),
    Fill(f32),
    BeforeHeading(f32),
}

impl BlockGap {
    pub(crate) fn cache_key(self) -> (u8, u32) {
        match self {
            Self::After(gap) => (0, gap.to_bits()),
            Self::Fill(height) => (1, height.to_bits()),
            Self::BeforeHeading(minimum) => (2, minimum.to_bits()),
        }
    }

    pub(super) fn with_body_height(
        self,
        height: f32,
        leaves: &[Leaf],
        layout: &[super::layout::LeafLayout],
    ) -> f32 {
        match self {
            Self::After(gap) => height + gap,
            Self::Fill(minimum) => height.max(minimum),
            Self::BeforeHeading(minimum) => {
                let trailing = leaves
                    .iter()
                    .zip(layout)
                    .rev()
                    .take_while(|(leaf, _)| matches!(leaf.kind, LeafKind::Blank))
                    .map(|(_, drawn)| drawn.height)
                    .sum::<f32>();
                height + (minimum - trailing).max(0.0)
            }
        }
    }
}

pub(crate) fn block_gap(theme: &Theme, mode: Mode, tree: &SyntaxTree, index: usize) -> BlockGap {
    if mode == Mode::Source {
        return BlockGap::After(0.0);
    }
    let current = tree.top_level_kind(index);
    let next = tree.top_level_kind(index + 1);
    let before = theme.heading_space_before.max(theme.block_spacing);
    let after = theme.heading_space_after.max(theme.block_spacing);
    if current == Some(SyntaxKind::BlankLines) {
        return match (
            next,
            index.checked_sub(1).and_then(|at| tree.top_level_kind(at)),
        ) {
            (Some(SyntaxKind::Heading), Some(previous)) if previous != SyntaxKind::BlankLines => {
                let already_reserved = if previous == SyntaxKind::Heading {
                    heading_gap_before_blank(theme, after)
                } else {
                    theme.block_spacing
                };
                BlockGap::Fill((before - already_reserved).max(0.0))
            }
            _ => BlockGap::After(0.0),
        };
    }
    if next == Some(SyntaxKind::Heading) {
        return BlockGap::BeforeHeading(before);
    }
    let gap = match (current, next) {
        (Some(SyntaxKind::Heading), Some(SyntaxKind::BlankLines)) => {
            heading_gap_before_blank(theme, after)
        }
        (Some(SyntaxKind::Heading), Some(_)) => after,
        _ => theme.block_spacing,
    };
    BlockGap::After(gap)
}

fn heading_gap_before_blank(theme: &Theme, after: f32) -> f32 {
    let blank_row = theme.base_font_size * theme.line_height_ratio * theme.blank_line_ratio;
    (after - blank_row).max(0.0)
}

pub(super) fn leaf_gap(theme: &Theme, mode: Mode, leaf: &Leaf, next: Option<&Leaf>) -> f32 {
    let Some(next) = next else {
        return 0.0;
    };
    if mode == Mode::Source
        || matches!(leaf.kind, LeafKind::Blank)
        || matches!(next.kind, LeafKind::Blank)
    {
        return 0.0;
    }
    let before = if matches!(next.kind, LeafKind::Heading { .. }) {
        theme.heading_space_before
    } else {
        0.0
    };
    let after = if matches!(leaf.kind, LeafKind::Heading { .. }) {
        theme.heading_space_after
    } else {
        0.0
    };
    theme.leaf_spacing.max(before).max(after)
}
