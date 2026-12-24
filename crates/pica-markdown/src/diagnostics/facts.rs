//! What the analysers share: the per-block context and the document-level
//! facts that single blocks cannot judge alone.

use std::cell::Cell;
use std::collections::HashSet;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};

use crate::refs::normalize_label;
use crate::tree::SyntaxTree;

/// The inputs every per-block analyser reads.
pub(super) struct Ctx<'a, S: TextSource + ?Sized> {
    /// The tree being analysed.
    pub tree: &'a SyntaxTree,
    /// The text the tree was parsed from.
    pub source: &'a S,
    /// The top-level block being analysed.
    pub owning: Range<BufferOffset>,
    /// The document's first line ending, which opening-fence fixes preserve.
    pub first_line_ending: Option<&'static str>,
    /// The most recent clean top-level block at or before the owning block.
    /// Computed once during the forward document walk, not by rescanning the
    /// block index for every quick-fix candidate.
    pub inline_fix_restart: usize,
    /// Source start of `inline_fix_restart`.
    pub inline_fix_restart_offset: BufferOffset,
    /// Total source bytes that VMD006 may reparse as clean-restart verification
    /// spans. Shared by every inline content in the owning top-level block.
    pub inline_fix_block_budget: Cell<usize>,
}

/// A link reference definition or a footnote definition.
#[derive(Clone, Debug)]
pub(super) struct Definition {
    /// The normalised label.
    pub key: String,
    /// The label as written, without brackets.
    pub label: String,
    /// The label (links) or marker (footnotes) node.
    pub span: Range<BufferOffset>,
    /// The top-level block that contains the definition.
    pub owning: Range<BufferOffset>,
}

/// Fenced code block summary used by `VMD007` (nested fence escalation).
#[derive(Clone, Debug)]
pub(super) struct FenceFact {
    pub fence_char: u8,
    pub open_len: usize,
    pub open_range: Range<BufferOffset>,
    pub close_range: Option<Range<BufferOffset>>,
    pub owning: Range<BufferOffset>,
    pub has_info_string: bool,
    pub missing_close: bool,
    pub max_inner_fence_len: usize,
    pub continuation_prefix: String,
}

/// Kind of fold delimiter observed in non-literal document structure (`VMD008`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FoldMarkerKind {
    HtmlOpen,
    HtmlClose,
    DirectiveFoldOpen,
    DirectiveOtherOpen,
    DirectiveClose,
}

/// One fold marker occurrence collected for document-level pairing (`VMD008`).
#[derive(Clone, Debug)]
pub(super) struct FoldMarkerFact {
    pub kind: FoldMarkerKind,
    pub span: Range<BufferOffset>,
    pub owning: Range<BufferOffset>,
}

/// One top-level heading fact collected for `VMD105` (level skip / duplicate slug).
#[derive(Clone, Debug)]
pub(super) struct HeadingFact {
    pub level: u8,
    pub is_atx: bool,
    pub marker_span: Range<BufferOffset>,
    pub title_span: Range<BufferOffset>,
    pub owning: Range<BufferOffset>,
    pub slug: String,
}

/// Facts collected while walking the blocks, judged once the walk is done.
#[derive(Clone, Debug, Default)]
pub(super) struct Facts {
    /// Link reference definitions in document order.
    pub links: Vec<Definition>,
    /// Footnote definitions in document order.
    pub footnotes: Vec<Definition>,
    /// The normalised ids of every footnote reference in the document.
    pub referenced_footnotes: HashSet<String>,
    /// Fenced code blocks in document order (`VMD007`).
    pub fences: Vec<FenceFact>,
    /// Fold markers in document order (`VMD008`).
    pub fold_markers: Vec<FoldMarkerFact>,
    /// Top-level headings in document order (`VMD105`).
    pub headings: Vec<HeadingFact>,
}

impl Facts {
    pub fn extend(&mut self, other: Self) {
        self.links.extend(other.links);
        self.footnotes.extend(other.footnotes);
        self.referenced_footnotes.extend(other.referenced_footnotes);
        self.fences.extend(other.fences);
        self.fold_markers.extend(other.fold_markers);
        self.headings.extend(other.headings);
    }

    pub fn rebase(&mut self, delta: isize) {
        for definition in self.links.iter_mut().chain(self.footnotes.iter_mut()) {
            definition.span = super::cache::shift_range(&definition.span, delta);
            definition.owning = super::cache::shift_range(&definition.owning, delta);
        }
        for fence in &mut self.fences {
            fence.open_range = super::cache::shift_range(&fence.open_range, delta);
            if let Some(ref mut close) = fence.close_range {
                *close = super::cache::shift_range(close, delta);
            }
            fence.owning = super::cache::shift_range(&fence.owning, delta);
        }
        for marker in &mut self.fold_markers {
            marker.span = super::cache::shift_range(&marker.span, delta);
            marker.owning = super::cache::shift_range(&marker.owning, delta);
        }
        for heading in &mut self.headings {
            heading.marker_span = super::cache::shift_range(&heading.marker_span, delta);
            heading.title_span = super::cache::shift_range(&heading.title_span, delta);
            heading.owning = super::cache::shift_range(&heading.owning, delta);
        }
    }
}

/// Normalises a label that is known to be non-empty after trimming.
pub(super) fn key_of(label: &str) -> Option<String> {
    let key = normalize_label(label);
    (!key.is_empty()).then_some(key)
}
