//! What the analysers share: the per-block context and the document-level
//! facts that single blocks cannot judge alone.

use std::collections::HashSet;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};

use crate::cst::{child_of_kind, collect_text};
use crate::red::RedNode;
use crate::refs::normalize_label;
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// The inputs every per-block analyser reads.
pub(super) struct Ctx<'a, S: TextSource + ?Sized> {
    /// The tree being analysed.
    pub tree: &'a SyntaxTree,
    /// The text the tree was parsed from.
    pub source: &'a S,
    /// The top-level block being analysed.
    pub owning: Range<BufferOffset>,
}

/// A link reference definition or a footnote definition.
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
#[derive(Default)]
pub(super) struct Facts {
    /// Link reference definitions in document order.
    pub links: Vec<Definition>,
    /// Footnote definitions in document order.
    pub footnotes: Vec<Definition>,
    /// The normalised ids of every footnote reference in the document.
    pub referenced_footnotes: HashSet<String>,
}

/// The text of `node` without the container prefixes between its lines.
pub(super) fn text_of<S: TextSource + ?Sized>(source: &S, node: &RedNode) -> String {
    collect_text(source, node, |kind| kind == SyntaxKind::ContainerPrefix)
}

/// The id inside the `FootnoteMarker` of a footnote reference or definition.
pub(super) fn footnote_id<S: TextSource + ?Sized>(source: &S, node: &RedNode) -> Option<String> {
    let marker = child_of_kind(node, SyntaxKind::FootnoteMarker)?;
    let id = child_of_kind(&marker, SyntaxKind::FootnoteId)?;
    Some(text_of(source, &id))
}

/// Normalises a label that is known to be non-empty after trimming.
pub(super) fn key_of(label: &str) -> Option<String> {
    let key = normalize_label(label);
    (!key.is_empty()).then_some(key)
}
