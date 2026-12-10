//! Lossless CST extraction for footnote definitions (`[^id]: ...`) and
//! PHP Markdown Extra / MkDocs term glossary definitions (`*[Term]: Definition`).
//!
//! Shared between the live editor (`pica-rune-ui`), the standalone HTML renderer
//! (`pica-markdown::html`), and Pandoc/static-site export (`pica-export`) so
//! hover expansion and graceful export degradation share one canonical model.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};

use crate::cst::{child_of_kind, footnote_id, text_without_prefixes};
use crate::red::RedNode;
use crate::refs::normalize_label;
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// Where a glossary term definition originated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GlossarySource {
    /// Defined inside the active Markdown document (`*[Term]: Definition`).
    Document,
    /// Loaded from the workspace-root `.pica-glossary.md` file.
    Workspace,
}

/// One parsed `*[Term]: Definition` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlossaryEntry {
    /// Exact term string to match in prose.
    pub term: String,
    /// Markdown-capable definition text (supports inline bold/code/links/math).
    pub definition: String,
    /// Whether this definition came from the document itself or the workspace glossary.
    pub source: GlossarySource,
    /// Buffer range of the definition line inside the active document, if document-local.
    pub def_range: Option<Range<BufferOffset>>,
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

/// One non-overlapping match of a glossary term within a prose string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermMatch {
    /// UTF-8 byte range inside the scanned prose slice.
    pub start: usize,
    /// UTF-8 end byte offset inside the scanned prose slice.
    pub end: usize,
    /// Index into [`GlossaryIndex::entries`].
    pub entry_index: usize,
}

/// Complete document-level footnote & glossary definition index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlossaryIndex {
    /// Merged glossary entries (document-local definitions override workspace entries).
    pub entries: Vec<GlossaryEntry>,
    /// Top-level blocks that contain only `*[Term]: Definition` lines.
    pub blocks: Vec<GlossaryBlock>,
    /// Map from normalised footnote label -> extracted footnote definition.
    pub footnotes: HashMap<String, FootnoteDef>,
    /// Indices into `entries` sorted by descending term byte length for longest-first matching.
    match_order: Vec<usize>,
}

impl GlossaryIndex {
    /// Extracts footnotes and document-local `*[Term]: Definition` blocks from `tree`,
    /// merging optional workspace-level entries (document-local entries win on collisions).
    #[must_use]
    pub fn extract(
        tree: &SyntaxTree,
        source: &(impl TextSource + ?Sized),
        workspace_entries: &[GlossaryEntry],
    ) -> Self {
        let mut footnotes = HashMap::new();
        collect_footnotes_recursive(tree, source, &tree.root(), &mut footnotes);

        let mut blocks = Vec::new();
        let mut doc_entries = Vec::new();
        let mut seen_terms: HashSet<String> = HashSet::new();

        for (block_index, block) in tree.root().child_nodes().enumerate() {
            if block.kind() != SyntaxKind::Paragraph {
                continue;
            }
            let block_range = block.range();
            let raw = source.slice(block_range.clone());
            if let Some(parsed) = parse_glossary_paragraph(&raw, block_range.start) {
                let mut block_entries = Vec::with_capacity(parsed.len());
                for entry in parsed {
                    block_entries.push(entry.clone());
                    if seen_terms.insert(entry.term.clone()) {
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
                && seen_terms.insert(ws.term.clone())
            {
                entries.push(GlossaryEntry {
                    term: ws.term.clone(),
                    definition: ws.definition.clone(),
                    source: GlossarySource::Workspace,
                    def_range: None,
                });
            }
        }

        let mut match_order: Vec<usize> = (0..entries.len()).collect();
        match_order.sort_by(|&a, &b| {
            entries[b]
                .term
                .len()
                .cmp(&entries[a].term.len())
                .then_with(|| a.cmp(&b))
        });

        Self {
            entries,
            blocks,
            footnotes,
            match_order,
        }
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

    /// Finds all non-overlapping glossary term matches inside a plain prose slice,
    /// using longest-term-first priority and ASCII word-boundary checks.
    #[must_use]
    pub fn find_term_matches(&self, prose: &str) -> Vec<TermMatch> {
        if self.entries.is_empty() || prose.is_empty() {
            return Vec::new();
        }
        let mut occupied = vec![false; prose.len()];
        let mut matches = Vec::new();

        for &entry_index in &self.match_order {
            let term = &self.entries[entry_index].term;
            if term.is_empty() || term.len() > prose.len() {
                continue;
            }
            let mut search_from = 0;
            while search_from < prose.len() {
                let Some(rel) = prose[search_from..].find(term.as_str()) else {
                    break;
                };
                let start = search_from + rel;
                let end = start + term.len();
                let free = occupied[start..end].iter().all(|&used| !used);
                if free && boundaries_ok(prose, start, end, term) {
                    for slot in &mut occupied[start..end] {
                        *slot = true;
                    }
                    matches.push(TermMatch {
                        start,
                        end,
                        entry_index,
                    });
                    search_from = end;
                } else {
                    // Advance by one UTF-8 char to avoid skipping overlapping candidates.
                    let step = prose[start..].chars().next().map_or(1, char::len_utf8);
                    search_from = start + step;
                }
            }
        }

        matches.sort_by_key(|m| m.start);
        matches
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
            && seen.insert(term.to_owned())
        {
            entries.push(GlossaryEntry {
                term: term.to_owned(),
                definition: definition.to_owned(),
                source: GlossarySource::Workspace,
                def_range: None,
            });
        }
    }
    entries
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
        entries.push(GlossaryEntry {
            term: term.to_owned(),
            definition: definition.to_owned(),
            source: GlossarySource::Document,
            def_range: Some(line_start..line_end),
        });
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
}
