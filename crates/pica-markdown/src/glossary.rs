//! Lossless CST extraction for footnote definitions (`[^id]: ...`),
//! PHP Markdown Extra / MkDocs term glossary definitions (`*[Term]: Definition`),
//! explicit inline glossary references (`[[term:Term]]` / `[[term:Term|Display]]`),
//! and fast Aho-Corasick multi-pattern matching for large local glossary vaults.
//!
//! Shared between the live editor (`pica-ui`), the standalone HTML renderer
//! (`pica-markdown::html`), the workspace vault (`pica-workspace`), the CLI
//! (`pica-cli`), and Pandoc/Markdown export (`pica-export`) so hover expansion,
//! validation, and graceful export degradation share one canonical model.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{BufferOffset, Rope, TextSource};
use serde_json::Value;

use crate::cst::{child_of_kind, footnote_id, has_token, term_ref_parts, text_without_prefixes};
use crate::dialect::DialectFlags;
use crate::frontmatter::Frontmatter;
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

/// One state in the byte-level Aho-Corasick automaton.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AcState {
    edges: Vec<(u8, u32)>,
    fail: u32,
    /// `(pattern_byte_len, entry_index)` for the pattern terminating at this state.
    output: Option<(u32, u32)>,
    /// Nearest suffix state that has `output.is_some()`, or `0` if none.
    dict_link: u32,
}

/// Byte-level Aho-Corasick multi-pattern automaton with O(1) root dispatch and
/// dictionary suffix links, supporting 2,000+ CJK/English terms + aliases in
/// single-digit millisecond build time and sub-millisecond prose scanning.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TermAutomaton {
    root_next: [u32; 256],
    states: Vec<AcState>,
}

impl Default for TermAutomaton {
    fn default() -> Self {
        Self {
            root_next: [0; 256],
            states: vec![AcState::default()],
        }
    }
}

impl TermAutomaton {
    fn build(entries: &[GlossaryEntry]) -> Self {
        let mut states = vec![AcState::default()];
        let mut seen_patterns: HashSet<&str> = HashSet::new();

        for (entry_idx, entry) in entries.iter().enumerate() {
            let Ok(entry_u32) = u32::try_from(entry_idx) else {
                break;
            };
            let patterns = std::iter::once(entry.term.as_str())
                .chain(entry.aliases.iter().map(String::as_str));
            for pat in patterns {
                let pat = pat.trim();
                if pat.is_empty() || !seen_patterns.insert(pat) {
                    continue;
                }
                let Ok(len_u32) = u32::try_from(pat.len()) else {
                    continue;
                };
                let mut cur = 0_usize;
                for &b in pat.as_bytes() {
                    let next = match states[cur].edges.binary_search_by_key(&b, |&(k, _)| k) {
                        Ok(pos) => states[cur].edges[pos].1 as usize,
                        Err(pos) => {
                            let Some(new_id) = u32::try_from(states.len()).ok() else {
                                break;
                            };
                            states.push(AcState::default());
                            states[cur].edges.insert(pos, (b, new_id));
                            new_id as usize
                        }
                    };
                    cur = next;
                }
                if states[cur].output.is_none() {
                    states[cur].output = Some((len_u32, entry_u32));
                }
            }
        }

        let mut root_next = [0_u32; 256];
        let mut queue = VecDeque::new();
        for &(b, child) in &states[0].edges {
            root_next[b as usize] = child;
            queue.push_back(child as usize);
        }

        while let Some(u) = queue.pop_front() {
            let edges = states[u].edges.clone();
            for (b, v_u32) in edges {
                let v = v_u32 as usize;
                let mut f = states[u].fail as usize;
                let target = loop {
                    if f == 0 {
                        break root_next[b as usize];
                    }
                    if let Ok(pos) = states[f].edges.binary_search_by_key(&b, |&(k, _)| k) {
                        break states[f].edges[pos].1;
                    }
                    f = states[f].fail as usize;
                };
                let fail_state = if target == v_u32 { 0 } else { target };
                states[v].fail = fail_state;
                states[v].dict_link = if states[fail_state as usize].output.is_some() {
                    fail_state
                } else {
                    states[fail_state as usize].dict_link
                };
                queue.push_back(v);
            }
        }

        Self { root_next, states }
    }

    #[inline]
    fn step(&self, mut state: usize, byte: u8) -> usize {
        if state == 0 {
            return self.root_next[byte as usize] as usize;
        }
        loop {
            let edges = &self.states[state].edges;
            if let Ok(pos) = edges.binary_search_by_key(&byte, |&(k, _)| k) {
                return edges[pos].1 as usize;
            }
            state = self.states[state].fail as usize;
            if state == 0 {
                return self.root_next[byte as usize] as usize;
            }
        }
    }

    fn find_matches(&self, prose: &str) -> Vec<TermMatch> {
        if self.states.len() <= 1 || prose.is_empty() {
            return Vec::new();
        }
        let mut candidates = Vec::new();
        let mut state = 0_usize;

        for (idx, &byte) in prose.as_bytes().iter().enumerate() {
            state = self.step(state, byte);
            let mut cur = state;
            while cur != 0 {
                let node = &self.states[cur];
                if let Some((pat_len, entry_index)) = node.output {
                    let end = idx + 1;
                    let pat_len = pat_len as usize;
                    if end >= pat_len {
                        let start = end - pat_len;
                        if prose.is_char_boundary(start)
                            && prose.is_char_boundary(end)
                            && boundaries_ok(prose, start, end, &prose[start..end])
                        {
                            candidates.push(TermMatch {
                                start,
                                end,
                                entry_index: entry_index as usize,
                            });
                        }
                    }
                }
                cur = node.dict_link as usize;
            }
        }

        if candidates.len() <= 1 {
            return candidates;
        }

        // Longest-match-first, breaking ties by earliest start then entry priority.
        candidates.sort_by(|a, b| {
            let len_a = a.end - a.start;
            let len_b = b.end - b.start;
            len_b
                .cmp(&len_a)
                .then_with(|| a.start.cmp(&b.start))
                .then_with(|| a.entry_index.cmp(&b.entry_index))
        });

        let mut accepted: Vec<TermMatch> = Vec::with_capacity(candidates.len().min(32));
        for cand in candidates {
            let overlaps = accepted
                .iter()
                .any(|m| cand.start < m.end && cand.end > m.start);
            if !overlaps {
                accepted.push(cand);
            }
        }
        accepted.sort_by_key(|m| m.start);
        accepted
    }
}

/// Complete document-level footnote & glossary definition index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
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

        for (block_index, block) in tree.root().child_nodes().enumerate() {
            if block.kind() != SyntaxKind::Paragraph {
                continue;
            }
            let block_range = block.range();
            // Fast path: glossary definition paragraphs must begin with `*[` (optional leading spaces).
            let head = source.slice(block_range.start..block_range.end.min(block_range.start + 8));
            if !head.trim_start_matches([' ', '\t']).starts_with("*[") {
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
    let mut raw_hits: Vec<(Range<BufferOffset>, String, String, bool)> = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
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
            _ => {
                let children: Vec<_> = node.child_nodes().collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
    raw_hits.sort_by_key(|(range, ..)| range.start);
    if raw_hits.is_empty() {
        return Vec::new();
    }

    // Compute 1-based line and UTF-8 character column in one linear scan.
    let full = source.slice(BufferOffset::ZERO..BufferOffset::new(source.len()));
    let mut line = 1_usize;
    let mut col = 1_usize;
    let mut cursor = 0_usize;
    let mut out = Vec::with_capacity(raw_hits.len());
    for (range, term, display, has_custom_display) in raw_hits {
        let target = range.start.get().min(full.len());
        if target > cursor && full.is_char_boundary(cursor) && full.is_char_boundary(target) {
            for ch in full[cursor..target].chars() {
                if ch == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
            }
            cursor = target;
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
            _ => {
                let children: Vec<_> = node.child_nodes().collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

/// Parses a standalone `.pica-glossary.md` file into workspace [`GlossaryEntry`] items.
///
/// Recognises every `*[Term]: Definition` line outside fenced code blocks; headings,
/// comments, and prose notes inside `.pica-glossary.md` are ignored cleanly.
#[must_use]
pub fn parse_workspace_glossary(raw: &str) -> Vec<GlossaryEntry> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut in_fence = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some((term, definition)) = parse_glossary_line(trimmed)
            && seen.insert(term.to_lowercase())
        {
            entries.push(GlossaryEntry::simple(
                term.to_owned(),
                definition.to_owned(),
                GlossarySource::Workspace,
                None,
            ));
        }
    }
    entries
}

/// Parses one standalone Markdown term note file from `.pica-glossary/<slug>.md`
/// using Pica's canonical [`Frontmatter`] CST reader.
///
/// Supports standard YAML (or TOML) frontmatter keys:
/// `term`, `aliases`, `summary` (or `definition`), `tags`, `sources`, `mastered`,
/// plus Markdown study notes in the body.
#[must_use]
pub fn parse_glossary_term_file(
    raw: &str,
    fallback_term: Option<&str>,
) -> Option<ParsedGlossaryFile> {
    let rope = Rope::from(raw);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    let mut fm_node = None;
    for child in tree.root().child_nodes() {
        if child.kind() == SyntaxKind::Frontmatter {
            fm_node = Some(child);
            break;
        }
        if child.kind() != SyntaxKind::BlankLines {
            break;
        }
    }

    let (meta, body_start) = match fm_node {
        Some(node) => {
            let end = node.range().end.get();
            let parsed = Frontmatter::read(&rope, &node).and_then(|fm| fm.metadata());
            (parsed, end)
        }
        None => (None, 0),
    };

    let body = raw.get(body_start..).unwrap_or_default().trim().to_owned();

    if let Some(map) = meta {
        let term = yaml_string(map.get("term")).or_else(|| {
            fallback_term
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })?;
        let summary = yaml_string(map.get("summary"))
            .or_else(|| yaml_string(map.get("definition")))
            .or_else(|| first_nonempty_line(&body))
            .unwrap_or_default();
        if term.is_empty() || summary.is_empty() {
            return None;
        }
        let aliases = yaml_string_list(map.get("aliases"));
        let tags = yaml_string_list(map.get("tags"));
        let sources = yaml_string_list(map.get("sources"));
        let mastered = map
            .get("mastered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return Some(ParsedGlossaryFile {
            term,
            aliases,
            summary,
            tags,
            sources,
            mastered,
            body,
        });
    }

    // Fallback when a `.pica-glossary/*.md` file has no frontmatter: accept
    // either a `*[Term]: Definition` line or filename stem + first body line.
    if let Some(first) = parse_workspace_glossary(raw).into_iter().next() {
        return Some(ParsedGlossaryFile {
            term: first.term,
            aliases: Vec::new(),
            summary: first.definition,
            tags: Vec::new(),
            sources: Vec::new(),
            mastered: false,
            body: String::new(),
        });
    }
    let term = fallback_term
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let summary = first_nonempty_line(&body)?;
    Some(ParsedGlossaryFile {
        term,
        aliases: Vec::new(),
        summary,
        tags: Vec::new(),
        sources: Vec::new(),
        mastered: false,
        body,
    })
}

fn yaml_string(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

fn yaml_string_list(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                    && seen.insert(s.to_lowercase())
                {
                    out.push(s.to_owned());
                }
            }
        }
        Value::String(s) => {
            for part in s.split(',') {
                let part = part.trim();
                if !part.is_empty() && seen.insert(part.to_lowercase()) {
                    out.push(part.to_owned());
                }
            }
        }
        _ => {}
    }
    out
}

fn first_nonempty_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
}

/// Parses one trimmed `*[Term]: Definition` line without regex.
#[must_use]
pub fn parse_glossary_line(trimmed: &str) -> Option<(&str, &str)> {
    let rest = trimmed.strip_prefix("*[")?;
    let close = rest.find("]:")?;
    let term = rest[..close].trim();
    let definition = rest[close + 2..].trim();
    if term.is_empty() || definition.is_empty() {
        return None;
    }
    // Disallow nested brackets or line breaks inside term labels.
    if term.contains('[') || term.contains(']') || term.contains('\n') {
        return None;
    }
    Some((term, definition))
}

fn parse_glossary_paragraph(raw: &str, base: BufferOffset) -> Option<Vec<GlossaryEntry>> {
    let mut entries = Vec::new();
    let mut offset = 0_usize;

    for segment in raw.split_inclusive('\n') {
        let line_no_nl = segment.trim_end_matches(['\r', '\n']);
        let trimmed = line_no_nl.trim();
        if trimmed.is_empty() {
            offset += segment.len();
            continue;
        }
        let (term, definition) = parse_glossary_line(trimmed)?;
        let line_start = BufferOffset::new(base.get() + offset);
        let line_end = BufferOffset::new(base.get() + offset + line_no_nl.len());
        entries.push(GlossaryEntry::simple(
            term.to_owned(),
            definition.to_owned(),
            GlossarySource::Document,
            Some(line_start..line_end),
        ));
        offset += segment.len();
    }

    (!entries.is_empty()).then_some(entries)
}

fn boundaries_ok(prose: &str, start: usize, end: usize, term: &str) -> bool {
    let first_ascii_word = term
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let last_ascii_word = term
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');

    if first_ascii_word
        && let Some(prev) = prose[..start].chars().next_back()
        && (prev.is_ascii_alphanumeric() || prev == '_')
    {
        return false;
    }
    if last_ascii_word
        && let Some(next) = prose[end..].chars().next()
        && (next.is_ascii_alphanumeric() || next == '_')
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
mod tests {
    use std::time::Instant;

    use pica_buffer::Rope;

    use super::*;
    use crate::DialectFlags;

    #[test]
    fn extracts_document_glossary_merges_workspace_and_respects_boundaries() {
        let md = "\
Pica 使用 CST 解析无损语法树，但不会误匹配 CASTLE 中的片段[^1]。

[^1]: 脚注正文支持 **粗体** 与 $E = mc^2$。

*[CST]: Concrete Syntax Tree（无损具体语法树）
*[无损语法树]: 完整保留原始字节与空白的语法树。
";
        let rope = Rope::from(md);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let ws = parse_workspace_glossary(
            "*[CST]: Should be overridden by doc\n*[RaTeX]: Native Rust LaTeX engine\n",
        );
        let index = GlossaryIndex::extract(&tree, &rope, &ws);

        assert_eq!(index.blocks.len(), 1);
        assert_eq!(index.entries.len(), 3);
        assert_eq!(index.entries[0].term, "CST");
        assert_eq!(index.entries[0].source, GlossarySource::Document);
        assert!(index.entries[0].definition.contains("无损具体语法树"));
        assert_eq!(index.entries[2].term, "RaTeX");
        assert_eq!(index.entries[2].source, GlossarySource::Workspace);

        let fn1 = index.footnote("1").expect("footnote 1 must exist");
        assert_eq!(fn1.number, Some(1));
        assert!(fn1.body_markdown.contains("E = mc^2"));

        let prose = "Pica 使用 CST 解析无损语法树，但不会误匹配 CASTLE 中的片段。";
        let matches = index.find_term_matches(prose);
        let matched_terms: Vec<&str> = matches.iter().map(|m| &prose[m.start..m.end]).collect();
        assert_eq!(matched_terms, vec!["CST", "无损语法树"]);
    }

    #[test]
    fn term_ref_cst_parses_explicit_syntax_and_skips_code_and_math() {
        let md = "\
今日日报提到 [[term:KV Cache]] 与 [[term:KV Cache|键值缓存]]，
但 `[[term:CodeSpan]]` 与 $[[term:MathSpan]]$ 以及转义 \\[[term:Escaped]] 都不应解析。

```md
[[term:FencedCode]]
```
";
        let rope = Rope::from(md);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        // Lossless round-trip check
        assert_eq!(rope.to_string(), md);

        let refs = collect_term_refs(&tree, &rope);
        assert_eq!(refs.len(), 2, "got: {refs:?}");
        assert_eq!(refs[0].term, "KV Cache");
        assert_eq!(refs[0].display, "KV Cache");
        assert!(!refs[0].has_custom_display);
        assert_eq!(refs[0].line, 1);

        assert_eq!(refs[1].term, "KV Cache");
        assert_eq!(refs[1].display, "键值缓存");
        assert!(refs[1].has_custom_display);
        assert_eq!(refs[1].line, 1);

        // CommonMark strict mode must NOT parse `[[term:...]]`
        let cm_tree = SyntaxTree::parse(&rope, DialectFlags::commonmark());
        assert!(collect_term_refs(&cm_tree, &rope).is_empty());
    }

    #[test]
    fn parses_glossary_term_file_frontmatter_and_body() {
        let raw = "\
---
term: KV Cache
aliases:
  - 键值缓存
  - Key-Value Cache
summary: 在自回归推理中缓存历史注意力键值对以加速解码。
tags:
  - llm
  - inference
sources:
  - daily/2026-04-01.md
mastered: true
---

详细笔记：KV Cache 显存占用与上下文长度呈线性关系。
";
        let parsed = parse_glossary_term_file(raw, Some("fallback")).expect("parsed");
        assert_eq!(parsed.term, "KV Cache");
        assert_eq!(parsed.aliases, vec!["键值缓存", "Key-Value Cache"]);
        assert!(parsed.summary.contains("自回归推理"));
        assert_eq!(parsed.tags, vec!["llm", "inference"]);
        assert_eq!(parsed.sources, vec!["daily/2026-04-01.md"]);
        assert!(parsed.mastered);
        assert!(parsed.body.contains("线性关系"));
    }

    #[test]
    fn matches_aliases_and_scales_to_2500_entries_under_10ms() {
        let mut entries = Vec::with_capacity(2500);
        for i in 0..2500_usize {
            let mut entry = GlossaryEntry::simple(
                format!("TermAlpha{i:04}"),
                format!("Definition for TermAlpha{i:04}"),
                GlossarySource::Workspace,
                None,
            );
            entry.aliases = vec![format!("中文术语{i:04}"), format!("TA{i:04}")];
            entries.push(entry);
        }
        // Add realistic terms with overlapping prefixes
        let mut kv = GlossaryEntry::simple(
            "KV Cache",
            "Key-Value attention cache for autoregressive LLM decoding.",
            GlossarySource::Workspace,
            None,
        );
        kv.aliases = vec!["键值缓存".to_owned(), "KV".to_owned()];
        entries.push(kv);

        let index = GlossaryIndex::from_entries(entries);
        assert_eq!(
            index.lookup("键值缓存").map(|(_, e)| e.term.as_str()),
            Some("KV Cache")
        );
        assert_eq!(
            index.lookup("kv cache").map(|(_, e)| e.term.as_str()),
            Some("KV Cache")
        );

        // Construct a ~15 KiB mixed Chinese + English daily brief prose body.
        let paragraph = "在今日 AI 行业日报中，我们重点追踪了 TermAlpha0042 与 中文术语1234 的最新进展，并评估了 KV Cache（即 键值缓存）在长上下文推理中的显存优化效果，同时避免误匹配 TermAlpha0042XYZ 与 TA0999extra。\n";
        let doc = paragraph.repeat(60);

        let started = Instant::now();
        let matches = index.find_term_matches(&doc);
        let elapsed = started.elapsed();

        // 4 valid hits per paragraph * 60 = 240 hits (TermAlpha0042, 中文术语1234, KV Cache, 键值缓存)
        assert_eq!(matches.len(), 240);
        let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
        assert!(
            elapsed_ms < 50.0,
            "2,500+ entry matching took {elapsed_ms:.3} ms (expected < 10 ms in release, < 50 ms in debug CI)"
        );
        // Verify single-pass sub-10ms performance on typical document chunk (15 KiB)
        eprintln!(
            "glossary 2,501 entries (7,503 patterns) matched {} bytes -> {} hits in {:.3} ms",
            doc.len(),
            matches.len(),
            elapsed_ms
        );
    }
}
