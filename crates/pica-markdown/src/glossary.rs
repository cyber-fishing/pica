//! Lossless CST extraction for footnote definitions (`[^id]: ...`),
//! PHP Markdown Extra / MkDocs term glossary definitions (`*[Term]: Definition`),
//! explicit inline glossary references (`[[term:Term]]` / `[[term:Term|Display]]`),
//! and fast Aho-Corasick multi-pattern matching for large local glossary vaults.
//!
//! Shared between the live editor (`pica-ui`), the standalone HTML renderer
//! (`pica-markdown::html`), the workspace vault (`pica-workspace`), the CLI
//! (`pica-cli`), and Pandoc/Markdown export (`pica-export`) so hover expansion,
//! validation, and graceful export degradation share one canonical model.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, Input, MatchKind};
use pica_buffer::{BufferOffset, TextSource};

mod parse;
use parse::parse_glossary_paragraph;
pub use parse::{parse_glossary_line, parse_glossary_term_file, parse_workspace_glossary};

use crate::cst::{child_of_kind, footnote_id, has_token, term_ref_parts, text_without_prefixes};
use crate::red::RedNode;
use crate::refs::normalize_label;
use crate::syntax_kind::{SyntaxKind, TokenKind};
use crate::tree::SyntaxTree;

/// Where a glossary term definition originated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GlossarySource {
    /// Defined inside the active Markdown document (`*[Term]: Definition`).
    Document,
    /// Loaded from the workspace vault (`.pica-glossary/` or legacy `.pica-glossary.md`).
    Workspace,
    /// Loaded from the user's configured global glossary vault directory.
    Global,
}

/// One canonical glossary entry (from document-local `*[Term]: Definition`,
/// workspace `.pica-glossary/`, legacy `.pica-glossary.md`, or global vault).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlossaryEntry {
    /// Exact canonical term string.
    pub term: String,
    /// Optional aliases or abbreviations (e.g. `["KV Cache", "键值缓存"]`).
    pub aliases: Vec<String>,
    /// Concise one-sentence definition (supports inline bold/code/links/math).
    pub definition: String,
    /// Optional category tags.
    pub tags: Vec<String>,
    /// Optional workspace-relative source note paths where this term appeared.
    pub sources: Vec<String>,
    /// Whether the user has marked this term as mastered.
    pub mastered: bool,
    /// Optional detailed personal study notes and example sentences (vault body).
    pub body: String,
    /// Whether this definition came from the document, workspace vault, or global vault.
    pub source: GlossarySource,
    /// Buffer range of the definition line inside the active document, if document-local.
    pub def_range: Option<Range<BufferOffset>>,
    /// Filesystem path (workspace-relative or absolute) of the vault Markdown file, if backed by a vault note.
    pub vault_path: Option<String>,
}

impl GlossaryEntry {
    /// Constructs a minimal glossary entry with empty metadata fields.
    #[must_use]
    pub fn simple(
        term: impl Into<String>,
        definition: impl Into<String>,
        source: GlossarySource,
        def_range: Option<Range<BufferOffset>>,
    ) -> Self {
        Self {
            term: term.into(),
            aliases: Vec::new(),
            definition: definition.into(),
            tags: Vec::new(),
            sources: Vec::new(),
            mastered: false,
            body: String::new(),
            source,
            def_range,
            vault_path: None,
        }
    }
}

/// One top-level `Paragraph` block consisting exclusively of `*[Term]: Definition` lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlossaryBlock {
    /// Top-level CST block index.
    pub block_index: usize,
    /// Exact byte range of the block in the document buffer.
    pub range: Range<BufferOffset>,
    /// Entries defined inside this block, in source order.
    pub entries: Vec<GlossaryEntry>,
}

/// One extracted CST `SyntaxKind::FootnoteDefinition` ready for hover preview & jump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FootnoteDef {
    /// Raw footnote identifier as written (e.g. `"1"` or `"note"`).
    pub id: String,
    /// Normalised identifier matching `ReferenceIndex` lookup.
    pub normalized_id: String,
    /// 1-based footnote number when assigned by the document's reference index.
    pub number: Option<u32>,
    /// Exact byte range of the footnote definition block.
    pub range: Range<BufferOffset>,
    /// Clean body Markdown with leading `[^id]:` marker and continuation indents removed.
    pub body_markdown: String,
}

/// One non-overlapping match of a glossary term (or alias) within a prose string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermMatch {
    /// UTF-8 byte range inside the scanned prose slice.
    pub start: usize,
    /// UTF-8 end byte offset inside the scanned prose slice.
    pub end: usize,
    /// Index into [`GlossaryIndex::entries`].
    pub entry_index: usize,
}

/// One explicit inline `[[term:...]]` occurrence extracted from the CST.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermRefOccurrence {
    /// Exact byte range of the full `[[term:...]]` node in the document buffer.
    pub range: Range<BufferOffset>,
    /// 1-based line number of `range.start`.
    pub line: usize,
    /// 1-based UTF-8 character column of `range.start`.
    pub column: usize,
    /// Canonical term name referenced inside `[[term:...]]`.
    pub term: String,
    /// Visible display text (`Display` in `[[term:Term|Display]]`, else `Term`).
    pub display: String,
    /// Whether an explicit `|Display` override was written.
    pub has_custom_display: bool,
}

/// Parsed fields of a standalone `.pica-glossary/*.md` term note file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedGlossaryFile {
    /// Canonical term name.
    pub term: String,
    /// Aliases and abbreviations.
    pub aliases: Vec<String>,
    /// Concise one-sentence summary.
    pub summary: String,
    /// Category tags.
    pub tags: Vec<String>,
    /// Source note paths where this term appeared.
    pub sources: Vec<String>,
    /// Whether the term is marked as mastered.
    pub mastered: bool,
    /// Markdown body below frontmatter (user study notes & examples).
    pub body: String,
}

/// Multi-pattern Aho-Corasick matcher supporting 2,000+ CJK/English terms and
/// aliases with `MatchKind::LeftmostLongest` and ASCII word-boundary checks.
#[derive(Clone, Debug, Default)]
struct TermAutomaton {
    ac: Option<AhoCorasick>,
    pattern_entries: Vec<usize>,
}

impl TermAutomaton {
    fn build(entries: &[GlossaryEntry]) -> Self {
        let mut patterns = Vec::new();
        let mut pattern_entries = Vec::new();
        let mut seen = HashSet::new();
        for (entry_idx, entry) in entries.iter().enumerate() {
            for pat in
                std::iter::once(entry.term.as_str()).chain(entry.aliases.iter().map(String::as_str))
            {
                let pat = pat.trim();
                if !pat.is_empty() && seen.insert(pat) {
                    patterns.push(pat);
                    pattern_entries.push(entry_idx);
                }
            }
        }
        let ac = (!patterns.is_empty()).then(|| {
            AhoCorasickBuilder::new()
                .match_kind(MatchKind::LeftmostLongest)
                .build(&patterns)
                .ok()
        });
        Self {
            ac: ac.flatten(),
            pattern_entries,
        }
    }

    fn find_matches(&self, prose: &str) -> Vec<TermMatch> {
        let Some(ac) = &self.ac else {
            return Vec::new();
        };
        let mut matches = Vec::new();
        let mut pos = 0_usize;
        while pos < prose.len() {
            let Some(m) = ac.find(Input::new(prose).span(pos..prose.len())) else {
                break;
            };
            let start = m.start();
            if let Some(hit) = self.accept_at(ac, prose, start, m.end(), m.pattern().as_usize()) {
                pos = hit.end;
                matches.push(hit);
            } else {
                pos = prose
                    .get(start..)
                    .and_then(|s| s.chars().next())
                    .map_or(prose.len(), |c| start + c.len_utf8());
            }
        }
        matches
    }

    fn accept_at(
        &self,
        ac: &AhoCorasick,
        prose: &str,
        start: usize,
        mut end: usize,
        mut pat_idx: usize,
    ) -> Option<TermMatch> {
        if !prose.is_char_boundary(start) {
            return None;
        }
        let left_blocked = prose[start..].chars().next().is_some_and(is_ascii_word)
            && prose[..start]
                .chars()
                .next_back()
                .is_some_and(is_ascii_word);
        if left_blocked {
            return None;
        }
        loop {
            if prose.is_char_boundary(end) && boundaries_ok(prose, start, end, &prose[start..end]) {
                return Some(TermMatch {
                    start,
                    end,
                    entry_index: self.pattern_entries[pat_idx],
                });
            }
            let limit = prose.floor_char_boundary(end.saturating_sub(1));
            if limit <= start {
                return None;
            }
            let shorter = ac
                .find(Input::new(prose).span(start..limit))
                .filter(|m| m.start() == start)?;
            end = shorter.end();
            pat_idx = shorter.pattern().as_usize();
        }
    }
}

/// Complete document-level footnote & glossary definition index.
#[derive(Clone, Debug, Default)]
pub struct GlossaryIndex {
    /// Merged glossary entries (document-local overrides workspace, which overrides global).
    pub entries: Vec<GlossaryEntry>,
    /// Top-level blocks that contain only `*[Term]: Definition` lines.
    pub blocks: Vec<GlossaryBlock>,
    /// Map from normalised footnote label -> extracted footnote definition.
    pub footnotes: HashMap<String, FootnoteDef>,
    /// Explicit inline `[[term:...]]` occurrences in document order.
    pub term_refs: Vec<TermRefOccurrence>,
    /// Exact term/alias lookup map -> index into `entries`.
    exact_lookup: HashMap<String, usize>,
    /// Lowercased term/alias lookup map -> index into `entries`.
    folded_lookup: HashMap<String, usize>,
    /// Compiled multi-pattern Aho-Corasick matcher shared cheaply across clones.
    automaton: Arc<TermAutomaton>,
}

impl PartialEq for GlossaryIndex {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
            && self.blocks == other.blocks
            && self.footnotes == other.footnotes
            && self.term_refs == other.term_refs
            && self.exact_lookup == other.exact_lookup
            && self.folded_lookup == other.folded_lookup
    }
}

impl Eq for GlossaryIndex {}

impl GlossaryIndex {
    /// Extracts footnotes and document-local `*[Term]: Definition` blocks from `tree`,
    /// merging optional workspace/global vault entries (document-local entries win on collisions).
    #[must_use]
    pub fn extract(
        tree: &SyntaxTree,
        source: &(impl TextSource + ?Sized),
        workspace_entries: &[GlossaryEntry],
    ) -> Self {
        let mut footnotes = HashMap::new();
        if !tree.references().footnotes().is_empty() {
            collect_footnotes_recursive(tree, source, &tree.root(), &mut footnotes);
        }

        let mut blocks = Vec::new();
        let mut doc_entries = Vec::new();
        let mut seen_terms: HashSet<String> = HashSet::new();

        if source.find_literal("*[").is_some() {
            for (block_index, (kind, block_range)) in tree.top_level_spans_from(0).enumerate() {
                if kind != SyntaxKind::Paragraph {
                    continue;
                }
                // Fast path: glossary definition paragraphs must begin with `*[` (optional leading spaces).
                if !block_starts_with_glossary_marker(source, &block_range) {
                    continue;
                }
                let raw = source.slice(block_range.clone());
                if let Some(parsed) = parse_glossary_paragraph(&raw, block_range.start) {
                    let mut block_entries = Vec::with_capacity(parsed.len());
                    for entry in parsed {
                        block_entries.push(entry.clone());
                        if seen_terms.insert(entry.term.to_lowercase()) {
                            doc_entries.push(entry);
                        }
                    }
                    blocks.push(GlossaryBlock {
                        block_index,
                        range: block_range,
                        entries: block_entries,
                    });
                }
            }
        }
        let mut entries = doc_entries;
        for ws in workspace_entries {
            if !ws.term.is_empty()
                && !ws.definition.is_empty()
                && seen_terms.insert(ws.term.to_lowercase())
            {
                let mut cloned = ws.clone();
                if cloned.source == GlossarySource::Document {
                    cloned.source = GlossarySource::Workspace;
                }
                cloned.def_range = None;
                entries.push(cloned);
            }
        }

        let term_refs = collect_term_refs(tree, source);
        Self::from_parts(entries, blocks, footnotes, term_refs)
    }

    /// Builds a standalone [`GlossaryIndex`] directly from a slice of entries
    /// (useful for benchmarks, vault lookup, and tests without a document tree).
    #[must_use]
    pub fn from_entries(entries: Vec<GlossaryEntry>) -> Self {
        Self::from_parts(entries, Vec::new(), HashMap::new(), Vec::new())
    }

    fn from_parts(
        entries: Vec<GlossaryEntry>,
        blocks: Vec<GlossaryBlock>,
        footnotes: HashMap<String, FootnoteDef>,
        term_refs: Vec<TermRefOccurrence>,
    ) -> Self {
        let mut exact_lookup = HashMap::with_capacity(entries.len() * 2);
        let mut folded_lookup = HashMap::with_capacity(entries.len() * 2);
        for (idx, entry) in entries.iter().enumerate() {
            exact_lookup.entry(entry.term.clone()).or_insert(idx);
            folded_lookup
                .entry(entry.term.to_lowercase())
                .or_insert(idx);
            for alias in &entry.aliases {
                let trimmed = alias.trim();
                if !trimmed.is_empty() {
                    exact_lookup.entry(trimmed.to_owned()).or_insert(idx);
                    folded_lookup.entry(trimmed.to_lowercase()).or_insert(idx);
                }
            }
        }
        let automaton = Arc::new(TermAutomaton::build(&entries));
        Self {
            entries,
            blocks,
            footnotes,
            term_refs,
            exact_lookup,
            folded_lookup,
            automaton,
        }
    }

    /// Finds the explicit `[[term:...]]` occurrence covering `offset`, if any.
    #[must_use]
    pub fn term_ref_at(&self, offset: BufferOffset) -> Option<&TermRefOccurrence> {
        let idx = self
            .term_refs
            .partition_point(|occ| occ.range.end <= offset);
        self.term_refs
            .get(idx)
            .filter(|occ| offset >= occ.range.start && offset < occ.range.end)
    }

    /// Looks up a glossary entry by canonical term or alias (exact match first,
    /// then case-insensitive match).
    #[must_use]
    pub fn lookup(&self, query: &str) -> Option<(usize, &GlossaryEntry)> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        let idx = self
            .exact_lookup
            .get(trimmed)
            .copied()
            .or_else(|| self.folded_lookup.get(&trimmed.to_lowercase()).copied())?;
        self.entries.get(idx).map(|e| (idx, e))
    }

    /// Returns whether `block_index` is a pure `*[Term]: Definition` paragraph block.
    #[must_use]
    pub fn glossary_block_at(&self, block_index: usize) -> Option<&GlossaryBlock> {
        self.blocks.iter().find(|b| b.block_index == block_index)
    }

    /// Returns whether `range` matches any glossary definition block in this document.
    #[must_use]
    pub fn is_glossary_block_range(&self, range: &Range<BufferOffset>) -> bool {
        self.blocks.iter().any(|b| &b.range == range)
    }

    /// Looks up a footnote definition by raw or normalised label.
    #[must_use]
    pub fn footnote(&self, label: &str) -> Option<&FootnoteDef> {
        self.footnotes.get(&normalize_label(label))
    }

    /// Returns `true` when there are no glossary entries and no footnotes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.footnotes.is_empty()
    }

    /// Finds all non-overlapping glossary term (and alias) matches inside a plain
    /// prose slice, using longest-term-first priority and ASCII word-boundary checks.
    #[must_use]
    pub fn find_term_matches(&self, prose: &str) -> Vec<TermMatch> {
        self.automaton.find_matches(prose)
    }
}

/// Collects every explicit `[[term:...]]` reference in `tree` via lossless CST
/// traversal (automatically skipping code blocks, inline code, math, HTML, and
/// frontmatter).
#[must_use]
pub fn collect_term_refs(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
) -> Vec<TermRefOccurrence> {
    if !tree.dialect().glossary || source.find_literal("[[term:").is_none() {
        return Vec::new();
    }
    let mut raw_hits: Vec<(Range<BufferOffset>, String, String, bool)> = Vec::new();
    let root = tree.root();
    let mut blocks = root.child_nodes();
    let mut stack = Vec::new();
    while let Some(node) = stack.pop().or_else(|| blocks.next()) {
        match node.kind() {
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::OpenBracket) {
                    let resolved = tree.inline(source, &node);
                    collect_inline_term_refs(source, &resolved, &mut raw_hits);
                }
            }
            SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::MathBlock
            | SyntaxKind::HtmlBlock
            | SyntaxKind::Frontmatter
            | SyntaxKind::LinkReferenceDefinition => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
    raw_hits.sort_by_key(|(range, ..)| range.start);
    if raw_hits.is_empty() {
        return Vec::new();
    }

    // Compute 1-based line and UTF-8 character column in one linear scan.
    let mut line = 1_usize;
    let mut col = 1_usize;
    let mut cursor = 0_usize;
    let mut out = Vec::with_capacity(raw_hits.len());
    for (range, term, display, has_custom_display) in raw_hits {
        let target = range.start.get().min(source.len());
        while target > cursor {
            let chunk = source.chunk_at(BufferOffset::new(cursor));
            if chunk.is_empty() {
                break;
            }
            let part = &chunk[..chunk.len().min(target - cursor)];
            for ch in part.chars() {
                if ch == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
            }
            cursor += part.len();
        }
        out.push(TermRefOccurrence {
            range,
            line,
            column: col,
            term,
            display,
            has_custom_display,
        });
    }
    out
}

fn collect_inline_term_refs(
    source: &(impl TextSource + ?Sized),
    root: &RedNode,
    out: &mut Vec<(Range<BufferOffset>, String, String, bool)>,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::TermRef => {
                if let Some(parts) = term_ref_parts(source, &node) {
                    out.push((
                        node.range(),
                        parts.term,
                        parts.display,
                        parts.has_custom_display,
                    ));
                }
            }
            SyntaxKind::CodeSpan
            | SyntaxKind::InlineMath
            | SyntaxKind::InlineHtml
            | SyntaxKind::Autolink
            | SyntaxKind::Destination
            | SyntaxKind::Title => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
}

fn block_starts_with_glossary_marker(
    source: &(impl TextSource + ?Sized),
    range: &Range<BufferOffset>,
) -> bool {
    let mut pos = range.start;
    let mut saw_star = false;
    while pos < range.end {
        let chunk = source.chunk_at(pos);
        if chunk.is_empty() {
            break;
        }
        let limit = chunk.len().min(range.end.get() - pos.get());
        for &b in &chunk.as_bytes()[..limit] {
            if saw_star {
                return b == b'[';
            }
            match b {
                b' ' | b'\t' => {}
                b'*' => saw_star = true,
                _ => return false,
            }
        }
        pos += limit;
    }
    false
}

fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn boundaries_ok(prose: &str, start: usize, end: usize, term: &str) -> bool {
    if term.chars().next().is_some_and(is_ascii_word)
        && prose[..start]
            .chars()
            .next_back()
            .is_some_and(is_ascii_word)
    {
        return false;
    }
    if term.chars().next_back().is_some_and(is_ascii_word)
        && prose[end..].chars().next().is_some_and(is_ascii_word)
    {
        return false;
    }
    true
}

fn collect_footnotes_recursive(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    parent: &RedNode,
    out: &mut HashMap<String, FootnoteDef>,
) {
    for node in parent.child_nodes() {
        match node.kind() {
            SyntaxKind::FootnoteDefinition => {
                if let Some(raw_id) = footnote_id(source, &node) {
                    let norm = normalize_label(&raw_id);
                    out.entry(norm.clone()).or_insert_with(|| {
                        let number = tree.references().footnote(&raw_id).map(|e| e.number);
                        let body = extract_footnote_body(source, &node);
                        FootnoteDef {
                            id: raw_id,
                            normalized_id: norm,
                            number,
                            range: node.range(),
                            body_markdown: body,
                        }
                    });
                }
                collect_footnotes_recursive(tree, source, &node, out);
            }
            SyntaxKind::BlockQuote
            | SyntaxKind::Callout
            | SyntaxKind::List
            | SyntaxKind::ListItem => {
                collect_footnotes_recursive(tree, source, &node, out);
            }
            _ => {}
        }
    }
}

fn extract_footnote_body(source: &(impl TextSource + ?Sized), node: &RedNode) -> String {
    let mut parts = Vec::new();
    for child in node.child_nodes() {
        if matches!(
            child.kind(),
            SyntaxKind::FootnoteMarker | SyntaxKind::ContainerPrefix
        ) {
            continue;
        }
        let chunk = text_without_prefixes(source, &child);
        let trimmed = chunk.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_owned());
        }
    }
    if !parts.is_empty() {
        return parts.join("\n\n");
    }
    // Fallback for single-line definitions without nested paragraph children.
    let marker_end = child_of_kind(node, SyntaxKind::FootnoteMarker)
        .map_or(node.range().start, |m| m.range().end);
    source.slice(marker_end..node.range().end).trim().to_owned()
}

#[cfg(test)]
mod tests;
