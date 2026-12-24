//! Self-verifying CST block fingerprints (`#<path>~<4char>`).
//!
//! Every substantive Markdown block in the lossless CST receives:
//! - a 1-based structural path (e.g. `#3` for the third top-level block,
//!   `#3.1` for the first child block inside a list or blockquote), and
//! - a deterministic 4-character unambiguous Base32 fingerprint (20 bits from
//!   SHA-1 over `kind\0normalized_text`, using an alphabet that omits `0`, `1`,
//!   `l`, and `o`).
//!
//! When an agent edits by `block_ref`, unrelated edits elsewhere in the
//! document do not invalidate the target: if the block shifted to a new path
//! and its fingerprint remains globally unique in the document, resolution
//! auto-tracks it; if the block's content changed, resolution returns a
//! structured [`StaleBlockRef`] with a <= 60-character excerpt of the current
//! block and a recovery hint.

use std::fmt;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};

use crate::cst::{normalize_newlines, text_without_prefixes};
use crate::red::RedNode;
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// Unambiguous 32-character lowercase Base32 alphabet omitting `0`, `1`, `l`, `o`.
pub const FINGERPRINT_ALPHABET: &[u8; 32] = b"23456789abcdefghijkmnpqrstuvwxyz";

/// Exact character length of a block content fingerprint.
pub const FINGERPRINT_LEN: usize = 4;

/// Maximum character length of a block summary excerpt in diagnostics.
pub const MAX_EXCERPT_CHARS: usize = 60;

/// Error returned when parsing a malformed block reference string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockRefParseError {
    /// Human-readable explanation of what was malformed.
    pub message: String,
}

impl fmt::Display for BlockRefParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BlockRefParseError {}

/// A parsed self-verifying block reference (`#<path>~<4char>`, e.g. `#3~k7f2`
/// or `#3.1~k7f2`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlockRef {
    /// 1-based structural path segments from the document root (each >= 1).
    pub path: Vec<usize>,
    /// 4-character unambiguous Base32 fingerprint.
    pub fingerprint: String,
}

impl BlockRef {
    /// Parses a self-verifying block reference such as `#3~k7f2` or `#3.1~k7f2`.
    ///
    /// # Errors
    ///
    /// Returns [`BlockRefParseError`] if the prefix, 1-based path, separator,
    /// or 4-character Base32 fingerprint is malformed.
    pub fn parse(raw: &str) -> Result<Self, BlockRefParseError> {
        let trimmed = raw.trim();
        let Some(rest) = trimmed.strip_prefix('#') else {
            return Err(BlockRefParseError {
                message: format!("block_ref {raw:?} must start with '#' (e.g. #3~k7f2)"),
            });
        };
        let Some((path_part, fp_part)) = rest.split_once('~') else {
            return Err(BlockRefParseError {
                message: format!(
                    "block_ref {raw:?} must contain '~<4-char fingerprint>' (e.g. #3~k7f2)"
                ),
            });
        };
        if path_part.is_empty() {
            return Err(BlockRefParseError {
                message: format!("block_ref {raw:?} has an empty structural path"),
            });
        }
        let mut path = Vec::new();
        for segment in path_part.split('.') {
            if segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_digit()) {
                return Err(BlockRefParseError {
                    message: format!("invalid path segment {segment:?} in block_ref {raw:?}"),
                });
            }
            let index = segment.parse::<usize>().map_err(|_| BlockRefParseError {
                message: format!("path segment {segment:?} overflows in block_ref {raw:?}"),
            })?;
            if index == 0 {
                return Err(BlockRefParseError {
                    message: format!("block_ref paths are 1-based; got 0 in {raw:?}"),
                });
            }
            path.push(index);
        }
        let fp = fp_part.to_ascii_lowercase();
        if fp.len() != FINGERPRINT_LEN
            || !fp
                .as_bytes()
                .iter()
                .all(|byte| FINGERPRINT_ALPHABET.contains(byte))
        {
            return Err(BlockRefParseError {
                message: format!(
                    "invalid fingerprint {fp_part:?} in block_ref {raw:?}; expected \
                     {FINGERPRINT_LEN} unambiguous Base32 chars (without 0/1/l/o)"
                ),
            });
        }
        Ok(Self {
            path,
            fingerprint: fp,
        })
    }

    /// Formats the 1-based dot-separated structural path without `#` or fingerprint.
    #[must_use]
    pub fn path_str(&self) -> String {
        format_path(&self.path)
    }
}

impl fmt::Display for BlockRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}~{}", format_path(&self.path), self.fingerprint)
    }
}

/// One addressable CST block with its structural path, fingerprint, and byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedBlock {
    /// 1-based structural path segments from the document root.
    pub path: Vec<usize>,
    /// Formatted self-verifying reference (`#<path>~<4char>`).
    pub block_ref: String,
    /// 4-character unambiguous Base32 fingerprint.
    pub fingerprint: String,
    /// CST node kind.
    pub kind: SyntaxKind,
    /// Canonical lowercase kind tag included in the fingerprint input.
    pub kind_name: &'static str,
    /// Exact UTF-8 byte range in the document buffer.
    pub range: Range<BufferOffset>,
    /// Nesting depth (`0` for top-level blocks, `1` for direct children of containers).
    pub depth: usize,
    /// Compact single-line summary excerpt (at most 60 characters).
    pub excerpt: String,
}

/// Why a [`BlockRef`] failed to resolve cleanly against the current CST.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaleRefReason {
    /// A block still exists at the requested path, but its content changed.
    ContentChanged,
    /// No block exists at the requested path and the fingerprint was not found.
    NotFound,
    /// The block moved, but multiple blocks share the same 4-character fingerprint.
    AmbiguousMove,
}

impl StaleRefReason {
    /// Machine-readable reason identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ContentChanged => "content_changed",
            Self::NotFound => "not_found",
            Self::AmbiguousMove => "ambiguous_move",
        }
    }
}

/// Structured diagnostic returned when a [`BlockRef`] is stale or ambiguous.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleBlockRef {
    /// The original block reference requested by the caller.
    pub requested_ref: String,
    /// Machine-readable classification of the mismatch.
    pub reason: StaleRefReason,
    /// Current `block_ref` at the requested path, if a block still occupies it.
    pub current_ref: Option<String>,
    /// Current block summary excerpt (<= 60 characters), or empty if absent.
    pub current_excerpt: String,
    /// Candidate `block_ref`s when an ambiguous move matched multiple blocks.
    pub candidate_refs: Vec<String>,
    /// Actionable recovery suggestion for the caller.
    pub suggested_action: String,
}

/// Resolution outcome of looking up a [`BlockRef`] in a [`BlockIndex`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockRefResolution<'a> {
    /// Exact match at the requested structural path and fingerprint.
    Exact(&'a IndexedBlock),
    /// The block relocated from `from_path` to `block.path` and was uniquely
    /// auto-tracked by its 4-character content fingerprint.
    Moved {
        /// The relocated block at its current path and byte range.
        block: &'a IndexedBlock,
        /// The path originally requested by the caller.
        from_path: Vec<usize>,
    },
    /// The target block changed content, disappeared, or moved ambiguously.
    Stale(StaleBlockRef),
}

/// Indexed table of all addressable CST blocks in document pre-order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockIndex {
    blocks: Vec<IndexedBlock>,
}

impl BlockIndex {
    /// Builds the block fingerprint index for `tree` against `source`.
    ///
    /// Traverses the lossless CST with an explicit stack so deeply nested
    /// containers never overflow the call stack.
    #[must_use]
    pub fn build(tree: &SyntaxTree, source: &(impl TextSource + ?Sized)) -> Self {
        let mut blocks = Vec::new();
        let root = tree.root();
        let top_children = collect_addressable_children(&root);
        let mut stack: Vec<(RedNode, Vec<usize>)> = Vec::with_capacity(top_children.len());
        for (idx, child) in top_children.into_iter().enumerate().rev() {
            stack.push((child, vec![idx + 1]));
        }

        while let Some((node, path)) = stack.pop() {
            let kind = node.kind();
            let kind_name = block_kind_name(kind);
            let raw = text_without_prefixes(source, &node);
            let fingerprint = compute_block_fingerprint(kind_name, &raw);
            let block_ref = format!("#{}~{fingerprint}", format_path(&path));
            let excerpt = summarize_excerpt(&raw, MAX_EXCERPT_CHARS);
            let depth = path.len().saturating_sub(1);
            blocks.push(IndexedBlock {
                path: path.clone(),
                block_ref,
                fingerprint,
                kind,
                kind_name,
                range: node.range(),
                depth,
                excerpt,
            });

            if is_container_block(kind) {
                let nested = collect_addressable_children(&node);
                for (child_idx, child) in nested.into_iter().enumerate().rev() {
                    let mut child_path = Vec::with_capacity(path.len() + 1);
                    child_path.extend_from_slice(&path);
                    child_path.push(child_idx + 1);
                    stack.push((child, child_path));
                }
            }
        }

        Self { blocks }
    }

    /// Every indexed block (top-level and nested) in document pre-order.
    #[must_use]
    pub fn blocks(&self) -> &[IndexedBlock] {
        &self.blocks
    }

    /// Only the top-level blocks (`depth == 0`) in document order.
    pub fn top_level_blocks(&self) -> impl Iterator<Item = &IndexedBlock> {
        self.blocks.iter().filter(|block| block.depth == 0)
    }

    /// Looks up a block by its exact 1-based structural path.
    #[must_use]
    pub fn by_path(&self, path: &[usize]) -> Option<&IndexedBlock> {
        self.blocks.iter().find(|block| block.path == path)
    }

    /// Looks up the first block matching an exact byte range (for example a
    /// heading returned by [`crate::outline`]).
    #[must_use]
    pub fn by_range(&self, range: &Range<BufferOffset>) -> Option<&IndexedBlock> {
        self.blocks.iter().find(|block| block.range == *range)
    }

    /// Returns all indexed blocks whose byte range overlaps `range`.
    #[must_use]
    pub fn in_range(&self, range: &Range<BufferOffset>) -> Vec<&IndexedBlock> {
        self.blocks
            .iter()
            .filter(|block| block.range.start < range.end && block.range.end > range.start)
            .collect()
    }

    /// Resolves a parsed [`BlockRef`] against the current document CST.
    ///
    /// - Exact path + fingerprint match returns [`BlockRefResolution::Exact`].
    /// - If the path no longer matches but the 4-character fingerprint is
    ///   globally unique in the document, returns [`BlockRefResolution::Moved`].
    /// - Otherwise returns [`BlockRefResolution::Stale`] with the current block
    ///   excerpt (<= 60 chars) and recovery suggestion.
    #[must_use]
    pub fn resolve(&self, reference: &BlockRef) -> BlockRefResolution<'_> {
        let at_path = self.by_path(&reference.path);
        if let Some(block) = at_path
            && block.fingerprint == reference.fingerprint
        {
            return BlockRefResolution::Exact(block);
        }

        let fp_matches: Vec<&IndexedBlock> = self
            .blocks
            .iter()
            .filter(|block| block.fingerprint == reference.fingerprint)
            .collect();

        if fp_matches.len() == 1
            && let Some(&moved) = fp_matches.first()
        {
            return BlockRefResolution::Moved {
                block: moved,
                from_path: reference.path.clone(),
            };
        }

        let requested_ref = reference.to_string();
        if fp_matches.len() > 1 {
            let candidate_refs: Vec<String> = fp_matches
                .iter()
                .map(|block| block.block_ref.clone())
                .collect();
            let current_excerpt = at_path
                .map(|block| block.excerpt.clone())
                .or_else(|| fp_matches.first().map(|block| block.excerpt.clone()))
                .unwrap_or_default();
            let suggested_action = format!(
                "Fingerprint '{}' matched {} blocks ({}); re-read with doc_outline or doc_read \
                 and address the intended block_ref explicitly.",
                reference.fingerprint,
                candidate_refs.len(),
                candidate_refs.join(", ")
            );
            return BlockRefResolution::Stale(StaleBlockRef {
                requested_ref,
                reason: StaleRefReason::AmbiguousMove,
                current_ref: at_path.map(|block| block.block_ref.clone()),
                current_excerpt,
                candidate_refs,
                suggested_action,
            });
        }

        if let Some(current) = at_path {
            let suggested_action = format!(
                "Block at #{} changed to {}; re-read with doc_read(block_ref: \"{}\") or \
                 doc_outline before retrying.",
                format_path(&reference.path),
                current.block_ref,
                current.block_ref
            );
            BlockRefResolution::Stale(StaleBlockRef {
                requested_ref,
                reason: StaleRefReason::ContentChanged,
                current_ref: Some(current.block_ref.clone()),
                current_excerpt: current.excerpt.clone(),
                candidate_refs: Vec::new(),
                suggested_action,
            })
        } else {
            let suggested_action =
                "Target block no longer exists at this path and its fingerprint was not found; \
                 run doc_outline or doc_read to inspect fresh block_ref values."
                    .to_owned();
            BlockRefResolution::Stale(StaleBlockRef {
                requested_ref,
                reason: StaleRefReason::NotFound,
                current_ref: None,
                current_excerpt: String::new(),
                candidate_refs: Vec::new(),
                suggested_action,
            })
        }
    }

    /// Parses `raw` and resolves it against this index.
    ///
    /// # Errors
    ///
    /// Returns [`BlockRefParseError`] when `raw` is not a valid `#path~4char` string.
    pub fn resolve_str(&self, raw: &str) -> Result<BlockRefResolution<'_>, BlockRefParseError> {
        let parsed = BlockRef::parse(raw)?;
        Ok(self.resolve(&parsed))
    }
}

/// Computes the deterministic 4-character unambiguous Base32 fingerprint for a
/// block kind and raw block text.
///
/// Line endings are normalized to `\n` and trailing newlines are trimmed so
/// CRLF vs LF and end-of-file movement do not spuriously alter the fingerprint.
#[must_use]
pub fn compute_block_fingerprint(kind_name: &str, raw_text: &str) -> String {
    let normalized = normalize_newlines(raw_text);
    let trimmed = normalized.trim_end_matches('\n');
    let mut hasher = Sha1::new();
    hasher.update(kind_name.as_bytes());
    hasher.update(b"\0");
    hasher.update(trimmed.as_bytes());
    let digest = hasher.finalize();
    encode_fingerprint_20bits(&digest)
}

/// Canonical lowercase kind tag for an addressable CST block.
#[must_use]
pub const fn block_kind_name(kind: SyntaxKind) -> &'static str {
    match kind {
        SyntaxKind::Frontmatter => "frontmatter",
        SyntaxKind::Heading => "heading",
        SyntaxKind::Paragraph => "paragraph",
        SyntaxKind::ThematicBreak => "thematic_break",
        SyntaxKind::FencedCodeBlock => "fenced_code_block",
        SyntaxKind::IndentedCodeBlock => "indented_code_block",
        SyntaxKind::MathBlock => "math_block",
        SyntaxKind::HtmlBlock => "html_block",
        SyntaxKind::LinkReferenceDefinition => "link_definition",
        SyntaxKind::Table => "table",
        SyntaxKind::BlockQuote => "block_quote",
        SyntaxKind::Callout => "callout",
        SyntaxKind::List => "list",
        SyntaxKind::ListItem => "list_item",
        SyntaxKind::FootnoteDefinition => "footnote_definition",
        _ => "block",
    }
}

/// Formats a 1-based structural path as dot-separated segments (e.g. `"3.1"`).
#[must_use]
pub fn format_path(path: &[usize]) -> String {
    let mut out = String::new();
    for (idx, seg) in path.iter().enumerate() {
        if idx > 0 {
            out.push('.');
        }
        out.push_str(&seg.to_string());
    }
    out
}

/// Builds a compact single-line summary excerpt bounded to `max_chars` Unicode
/// scalar values, appending `'…'` when truncated.
#[must_use]
pub fn summarize_excerpt(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut collapsed = String::new();
    let mut in_ws = true;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            collapsed.push(ch);
            in_ws = false;
        }
    }
    let trimmed = collapsed.trim_end();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut excerpt: String = trimmed.chars().take(keep).collect();
    excerpt.push('…');
    excerpt
}

pub(crate) const fn is_addressable_block(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Frontmatter
            | SyntaxKind::Heading
            | SyntaxKind::Paragraph
            | SyntaxKind::ThematicBreak
            | SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::MathBlock
            | SyntaxKind::HtmlBlock
            | SyntaxKind::LinkReferenceDefinition
            | SyntaxKind::Table
            | SyntaxKind::BlockQuote
            | SyntaxKind::Callout
            | SyntaxKind::List
            | SyntaxKind::ListItem
            | SyntaxKind::FootnoteDefinition
    )
}

const fn is_container_block(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::BlockQuote
            | SyntaxKind::Callout
            | SyntaxKind::List
            | SyntaxKind::ListItem
            | SyntaxKind::FootnoteDefinition
    )
}

fn collect_addressable_children(node: &RedNode) -> Vec<RedNode> {
    node.child_nodes()
        .filter(|child| is_addressable_block(child.kind()))
        .collect()
}

fn encode_fingerprint_20bits(digest: &[u8; 20]) -> String {
    let bits: u32 =
        (u32::from(digest[0]) << 12) | (u32::from(digest[1]) << 4) | (u32::from(digest[2]) >> 4);
    let mut out = String::with_capacity(FINGERPRINT_LEN);
    for shift in [15u32, 10, 5, 0] {
        let idx = ((bits >> shift) & 0x1F) as usize;
        let byte = FINGERPRINT_ALPHABET.get(idx).copied().unwrap_or(b'2');
        out.push(char::from(byte));
    }
    out
}

/// Minimal zero-unsafe FIPS 180-4 SHA-1 hasher for deterministic content
/// fingerprinting without extra crate dependencies.
struct Sha1 {
    state: [u32; 5],
    block: [u8; 64],
    block_len: usize,
    total_bytes: u64,
}

impl Sha1 {
    const fn new() -> Self {
        Self {
            state: [
                0x6745_2301,
                0xEFCD_AB89,
                0x98BA_DCFE,
                0x1032_5476,
                0xC3D2_E1F0,
            ],
            block: [0; 64],
            block_len: 0,
            total_bytes: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(data.len() as u64);
        if self.block_len > 0 {
            let need = 64 - self.block_len;
            let take = need.min(data.len());
            if let (Some(dst), Some(src)) = (
                self.block.get_mut(self.block_len..self.block_len + take),
                data.get(..take),
            ) {
                dst.copy_from_slice(src);
            }
            self.block_len += take;
            data = data.get(take..).unwrap_or_default();
            if self.block_len == 64 {
                let block = self.block;
                self.compress(&block);
                self.block_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut chunk = [0u8; 64];
            if let Some(src) = data.get(..64) {
                chunk.copy_from_slice(src);
            }
            self.compress(&chunk);
            data = data.get(64..).unwrap_or_default();
        }
        if !data.is_empty() {
            if let Some(dst) = self.block.get_mut(..data.len()) {
                dst.copy_from_slice(data);
            }
            self.block_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 20] {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.update(&[0x80]);
        if self.block_len > 56 {
            let pad = 64 - self.block_len;
            self.update(&[0u8; 64][..pad]);
        }
        let pad = 56 - self.block_len;
        if pad > 0 {
            self.update(&[0u8; 56][..pad]);
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 20];
        for (i, word) in self.state.iter().enumerate() {
            let bytes = word.to_be_bytes();
            if let Some(dst) = out.get_mut(i * 4..i * 4 + 4) {
                dst.copy_from_slice(&bytes);
            }
        }
        out
    }

    fn compress(&mut self, chunk: &[u8; 64]) {
        let mut w = [0u32; 80];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let base = i * 4;
            *slot = u32::from_be_bytes([
                chunk[base],
                chunk[base + 1],
                chunk[base + 2],
                chunk[base + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = self.state;
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::DialectFlags;

    fn sha1_hex(input: &[u8]) -> String {
        let mut h = Sha1::new();
        h.update(input);
        let d = h.finalize();
        let mut s = String::with_capacity(40);
        for b in d {
            use std::fmt::Write as _;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    #[test]
    fn sha1_matches_fips_180_4_test_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn fingerprint_alphabet_has_32_unique_unambiguous_chars() {
        assert_eq!(FINGERPRINT_ALPHABET.len(), 32);
        let unique: HashSet<u8> = FINGERPRINT_ALPHABET.iter().copied().collect();
        assert_eq!(unique.len(), 32);
        for forbidden in *b"01lo" {
            assert!(
                !FINGERPRINT_ALPHABET.contains(&forbidden),
                "forbidden char {}",
                char::from(forbidden)
            );
        }
    }

    #[test]
    fn block_fingerprints_are_deterministic_and_crlf_invariant() {
        let lf = "# Title\n\nFirst paragraph.\n\n- item one\n- item two\n\n> quoted line\n";
        let crlf = lf.replace('\n', "\r\n");
        let tree_lf = SyntaxTree::parse(lf, DialectFlags::pica());
        let tree_crlf = SyntaxTree::parse(crlf.as_str(), DialectFlags::pica());
        let idx_lf = BlockIndex::build(&tree_lf, lf);
        let idx_crlf = BlockIndex::build(&tree_crlf, crlf.as_str());

        let refs_lf: Vec<&str> = idx_lf
            .blocks()
            .iter()
            .map(|b| b.block_ref.as_str())
            .collect();
        let refs_crlf: Vec<&str> = idx_crlf
            .blocks()
            .iter()
            .map(|b| b.block_ref.as_str())
            .collect();
        assert_eq!(refs_lf, refs_crlf);

        // Verify nested paths (#3.1, #3.1.1, #3.2, #4.1) are present.
        let paths: Vec<String> = idx_lf
            .blocks()
            .iter()
            .map(|b| format_path(&b.path))
            .collect();
        assert!(paths.contains(&"1".to_owned()));
        assert!(paths.contains(&"2".to_owned()));
        assert!(paths.contains(&"3".to_owned()));
        assert!(paths.contains(&"3.1".to_owned()));
        assert!(paths.contains(&"3.2".to_owned()));
        assert!(paths.contains(&"4.1".to_owned()));
    }

    #[test]
    fn moved_block_auto_tracks_when_fingerprint_is_unique() {
        let before = "# Intro\n\nTarget paragraph stays intact.\n\n## End\n";
        let tree_before = SyntaxTree::parse(before, DialectFlags::pica());
        let idx_before = BlockIndex::build(&tree_before, before);
        let target = idx_before.by_path(&[2]).unwrap();
        let old_ref = BlockRef::parse(&target.block_ref).unwrap();
        assert_eq!(old_ref.path, vec![2]);

        // Human inserts two new blocks above the target paragraph.
        let after = "# Intro\n\nHuman preamble.\n\nSecond preamble.\n\nTarget paragraph stays intact.\n\n## End\n";
        let tree_after = SyntaxTree::parse(after, DialectFlags::pica());
        let idx_after = BlockIndex::build(&tree_after, after);

        match idx_after.resolve(&old_ref) {
            BlockRefResolution::Moved { block, from_path } => {
                assert_eq!(from_path, vec![2]);
                assert_eq!(block.path, vec![4]);
                assert_eq!(block.fingerprint, target.fingerprint);
                assert_eq!(
                    &after[block.range.start.get()..block.range.end.get()],
                    "Target paragraph stays intact.\n"
                );
            }
            other => panic!("expected Moved resolution, got {other:?}"),
        }
    }

    #[test]
    fn modified_block_returns_stale_ref_with_60_char_capped_excerpt() {
        let before = "# Intro\n\nOriginal paragraph.\n";
        let tree_before = SyntaxTree::parse(before, DialectFlags::pica());
        let idx_before = BlockIndex::build(&tree_before, before);
        let target = idx_before.by_path(&[2]).unwrap();
        let old_ref = BlockRef::parse(&target.block_ref).unwrap();

        let long_text = "Modified paragraph with quite a bit of extra中文 content exceeding sixty characters easily!";
        let after = format!("# Intro\n\n{long_text}\n");
        let tree_after = SyntaxTree::parse(after.as_str(), DialectFlags::pica());
        let idx_after = BlockIndex::build(&tree_after, after.as_str());

        match idx_after.resolve(&old_ref) {
            BlockRefResolution::Stale(stale) => {
                assert_eq!(stale.reason, StaleRefReason::ContentChanged);
                assert_eq!(stale.requested_ref, target.block_ref);
                assert!(stale.current_ref.is_some());
                assert!(stale.current_excerpt.chars().count() <= MAX_EXCERPT_CHARS);
                assert!(stale.current_excerpt.ends_with('…'));
                assert!(!stale.suggested_action.is_empty());
            }
            other => panic!("expected Stale resolution, got {other:?}"),
        }
    }

    #[test]
    fn ambiguous_moved_duplicate_blocks_report_ambiguous_move() {
        let before = "# Top\n\nSame text.\n\nSame text.\n";
        let tree_before = SyntaxTree::parse(before, DialectFlags::pica());
        let idx_before = BlockIndex::build(&tree_before, before);
        let target = idx_before.by_path(&[2]).unwrap();
        let old_ref = BlockRef::parse(&target.block_ref).unwrap();

        // Insert a new block before both duplicates so path [2] is no longer "Same text."
        let after = "# Top\n\nInserted.\n\nSame text.\n\nSame text.\n";
        let tree_after = SyntaxTree::parse(after, DialectFlags::pica());
        let idx_after = BlockIndex::build(&tree_after, after);

        match idx_after.resolve(&old_ref) {
            BlockRefResolution::Stale(stale) => {
                assert_eq!(stale.reason, StaleRefReason::AmbiguousMove);
                assert_eq!(stale.candidate_refs.len(), 2);
            }
            other => panic!("expected Stale(AmbiguousMove), got {other:?}"),
        }
    }

    #[test]
    fn parse_rejects_malformed_and_ambiguous_chars() {
        assert!(BlockRef::parse("3~abcd").is_err());
        assert!(BlockRef::parse("#0~abcd").is_err());
        assert!(BlockRef::parse("#1~abc").is_err());
        assert!(BlockRef::parse("#1~abcde").is_err());
        assert!(BlockRef::parse("#1~0bcd").is_err());
        assert!(BlockRef::parse("#1~1bcd").is_err());
        assert!(BlockRef::parse("#1~lbcd").is_err());
        assert!(BlockRef::parse("#1~obcd").is_err());
        let ok = BlockRef::parse("#3.2~k7f2").unwrap();
        assert_eq!(ok.path, vec![3, 2]);
        assert_eq!(ok.fingerprint, "k7f2");
        assert_eq!(ok.to_string(), "#3.2~k7f2");
    }
}
