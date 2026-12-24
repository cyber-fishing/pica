//! Fast-path top-level `block_ref` lookup avoiding full-document hashing on `1m_long` files.

use pica_buffer::TextSource;

use crate::block_ref::{
    BlockIndex, BlockRef, IndexedBlock, MAX_EXCERPT_CHARS, block_kind_name,
    compute_block_fingerprint, is_addressable_block, summarize_excerpt,
};
use crate::cst::text_without_prefixes;
use crate::tree::SyntaxTree;

impl BlockIndex {
    /// Fast-path top-level resolution for a single `#N~xxxx` reference on large
    /// documents: inspects only the targeted top-level block in `O(1)` when it
    /// has not moved, avoiding hashing every other block in a 1M-char document.
    /// Returns `None` if the block moved, is nested, or is stale (caller should
    /// fall back to [`BlockIndex::build`]).
    #[must_use]
    pub fn try_resolve_top_level_exact(
        tree: &SyntaxTree,
        source: &(impl TextSource + ?Sized),
        reference: &BlockRef,
    ) -> Option<IndexedBlock> {
        if reference.path.len() != 1 {
            return None;
        }
        let target_ordinal = reference.path[0];
        let mut seen = 0usize;
        for index in 0..tree.top_level_count() {
            let kind = tree.top_level_kind(index)?;
            if !is_addressable_block(kind) {
                continue;
            }
            seen += 1;
            if seen != target_ordinal {
                continue;
            }
            let node = tree.top_level_block(index)?;
            let kind_name = block_kind_name(kind);
            let raw = text_without_prefixes(source, &node);
            let fingerprint = compute_block_fingerprint(kind_name, &raw);
            if fingerprint != reference.fingerprint {
                return None;
            }
            return Some(IndexedBlock {
                path: vec![target_ordinal],
                block_ref: format!("#{target_ordinal}~{fingerprint}"),
                fingerprint,
                kind,
                kind_name,
                range: node.range(),
                depth: 0,
                excerpt: summarize_excerpt(&raw, MAX_EXCERPT_CHARS),
            });
        }
        None
    }
}
