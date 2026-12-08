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

/// Facts collected while walking the blocks, judged once the walk is done.
#[derive(Clone, Debug, Default)]
pub(super) struct Facts {
    /// Link reference definitions in document order.
    pub links: Vec<Definition>,
    /// Footnote definitions in document order.
    pub footnotes: Vec<Definition>,
    /// The normalised ids of every footnote reference in the document.
    pub referenced_footnotes: HashSet<String>,
}

impl Facts {
    pub fn extend(&mut self, other: Self) {
        self.links.extend(other.links);
        self.footnotes.extend(other.footnotes);
        self.referenced_footnotes.extend(other.referenced_footnotes);
    }

    pub fn rebase(&mut self, delta: isize) {
        for definition in self.links.iter_mut().chain(self.footnotes.iter_mut()) {
            definition.span = super::cache::shift_range(&definition.span, delta);
            definition.owning = super::cache::shift_range(&definition.owning, delta);
        }
    }
}

/// Normalises a label that is known to be non-empty after trimming.
pub(super) fn key_of(label: &str) -> Option<String> {
    let key = normalize_label(label);
    (!key.is_empty()).then_some(key)
}
