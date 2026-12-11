//! Lossless CST spellcheck & grammar skip-range and natural-language span
//! extractor.
//!
//! Walks Pica's single incremental [`SyntaxTree`] — with zero second Markdown
//! parsers and zero regex preprocessors — to produce sorted, merged,
//! UTF-8-boundary-valid byte `Range<usize>` skip ranges (for `El::spellcheck_skip`
//! and background worker masking) alongside clean natural-language prose
//! `checkable_spans` split at block/paragraph boundaries.

use std::ops::Range;

use pica_buffer::TextSource;

use crate::custom_syntax::{CompiledSyntaxRules, InlineExportStrategy};
use crate::glossary::{GlossaryIndex, parse_glossary_line};
use crate::red::{RedElement, RedNode};
use crate::spell_filter::{
    is_code_like_identifier, is_ignorable_token, should_silence_non_english_prose,
    trim_token_wrappers_bounds,
};
use crate::syntax_kind::{SyntaxKind, TokenKind};
use crate::tree::SyntaxTree;

/// Configuration for [`extract_spell_ranges`] and [`extract_block_spell_ranges`].
#[derive(Clone, Debug)]
pub struct SpellRangeOptions<'a> {
    /// Optional compiled user-defined custom syntax rules (`:::` blocks and
    /// inline delimiters/patterns).
    pub custom_syntax: Option<&'a CompiledSyntaxRules>,
    /// Optional glossary index whose matched terms/aliases in prose are skipped
    /// (explicit `[[term:...]]` CST nodes and `*[Term]:` prefixes are always
    /// skipped regardless of whether a glossary index is supplied).
    pub glossary: Option<&'a GlossaryIndex>,
    /// Extra caller-supplied document byte ranges to treat as skipped/protected.
    pub extra_protected: &'a [Range<usize>],
    /// Whether to skip code-like identifiers (`snake_case`, `camelCase`,
    /// `UPPER_SNAKE`, multi-hump `PascalCase`, `Foo::bar`, `--cli-flags`).
    /// Defaults to `true`.
    pub skip_code_identifiers: bool,
    /// Whether to silence prose paragraphs/cells containing CJK or other
    /// non-Latin prose whose English anchor share is below
    /// [`crate::ENGLISH_ANCHOR_SILENCE_THRESHOLD`] (`0.35`).
    /// Defaults to `true`.
    pub silence_non_english_prose: bool,
}

impl Default for SpellRangeOptions<'_> {
    fn default() -> Self {
        Self {
            custom_syntax: None,
            glossary: None,
            extra_protected: &[],
            skip_code_identifiers: true,
            silence_non_english_prose: true,
        }
    }
}

impl<'a> SpellRangeOptions<'a> {
    /// Attaches compiled user-defined custom syntax rules.
    #[must_use]
    pub const fn with_custom_syntax(mut self, rules: &'a CompiledSyntaxRules) -> Self {
        self.custom_syntax = Some(rules);
        self
    }

    /// Attaches a document/workspace [`GlossaryIndex`].
    #[must_use]
    pub const fn with_glossary(mut self, glossary: &'a GlossaryIndex) -> Self {
        self.glossary = Some(glossary);
        self
    }

    /// Attaches additional document byte ranges to skip.
    #[must_use]
    pub const fn with_extra_protected(mut self, ranges: &'a [Range<usize>]) -> Self {
        self.extra_protected = ranges;
        self
    }

    /// Enables or disables skipping code-like identifiers (`snake_case`,
    /// `camelCase`, `UPPER_SNAKE`, `SyntaxTree`, `El::spellcheck_skip`).
    #[must_use]
    pub const fn with_skip_code_identifiers(mut self, enabled: bool) -> Self {
        self.skip_code_identifiers = enabled;
        self
    }

    /// Enables or disables silencing non-English / CJK-dominant prose.
    #[must_use]
    pub const fn with_silence_non_english_prose(mut self, enabled: bool) -> Self {
        self.silence_non_english_prose = enabled;
        self
    }
}

/// Extracted skip ranges and natural-language checkable spans for a single
/// top-level CST block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockSpellRanges {
    /// Zero-based index of the top-level block in [`SyntaxTree`].
    pub block_index: usize,
    /// Absolute UTF-8 byte range of this top-level block in the document.
    pub block_range: Range<usize>,
    /// Sorted, merged, UTF-8-boundary-valid document byte ranges inside
    /// `block_range` that must be skipped during spell/grammar checking.
    pub skip_ranges: Vec<Range<usize>>,
    /// Sorted, non-overlapping, UTF-8-boundary-valid document byte ranges of
    /// natural-language prose inside `block_range`, split cleanly at
    /// paragraph/heading/cell boundaries.
    pub checkable_spans: Vec<Range<usize>>,
    /// `true` when this block contained prose that was silenced by the
    /// non-English / CJK-dominant heuristic and has no remaining checkable spans.
    pub silenced_non_english: bool,
}

impl BlockSpellRanges {
    /// Returns [`Self::skip_ranges`] translated into 0-based byte offsets
    /// relative to `self.block_range.start` (ready for per-block
    /// `El::spellcheck_skip`).
    #[must_use]
    pub fn block_relative_skip_ranges(&self) -> Vec<Range<usize>> {
        let base = self.block_range.start;
        self.skip_ranges
            .iter()
            .filter_map(|r| {
                let start = r.start.checked_sub(base)?;
                let end = r.end.checked_sub(base)?;
                (start < end).then_some(start..end)
            })
            .collect()
    }

    /// Returns [`Self::checkable_spans`] translated into 0-based byte offsets
    /// relative to `self.block_range.start`.
    #[must_use]
    pub fn block_relative_checkable_spans(&self) -> Vec<Range<usize>> {
        let base = self.block_range.start;
        self.checkable_spans
            .iter()
            .filter_map(|r| {
                let start = r.start.checked_sub(base)?;
                let end = r.end.checked_sub(base)?;
                (start < end).then_some(start..end)
            })
            .collect()
    }
}

/// Extracted skip ranges and natural-language checkable spans for an entire
/// document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentSpellRanges {
    /// Per-top-level-block breakdown in document order.
    pub blocks: Vec<BlockSpellRanges>,
    /// Document-wide sorted, merged, UTF-8-boundary-valid skip ranges.
    pub skip_ranges: Vec<Range<usize>>,
    /// Document-wide sorted, non-overlapping, UTF-8-boundary-valid checkable
    /// prose spans (never merged across block/paragraph boundaries).
    pub checkable_spans: Vec<Range<usize>>,
}

impl DocumentSpellRanges {
    /// Returns `true` when `offset` falls inside any skipped byte range.
    #[must_use]
    pub fn is_offset_skipped(&self, offset: usize) -> bool {
        let idx = self.skip_ranges.partition_point(|r| r.end <= offset);
        self.skip_ranges
            .get(idx)
            .is_some_and(|r| r.start <= offset && offset < r.end)
    }

    /// Returns `true` when `range` overlaps any skipped byte range (or, for an
    /// empty insertion range `p..p`, lies strictly inside a skip range).
    #[must_use]
    pub fn overlaps_skip(&self, range: &Range<usize>) -> bool {
        range_overlaps_any(&self.skip_ranges, range)
    }
}

/// Returns `true` when `query` overlaps any range in the sorted, non-overlapping
/// `sorted_ranges` slice.
///
/// For an empty insertion point `p..p`, returns `true` only when `p` lies
/// strictly inside a range (`r.start < p && p < r.end`).
#[must_use]
pub fn range_overlaps_any(sorted_ranges: &[Range<usize>], query: &Range<usize>) -> bool {
    if sorted_ranges.is_empty() || query.start > query.end {
        return false;
    }
    if query.start == query.end {
        let pos = query.start;
        let idx = sorted_ranges.partition_point(|r| r.end <= pos);
        return sorted_ranges
            .get(idx)
            .is_some_and(|r| r.start < pos && pos < r.end);
    }
    let idx = sorted_ranges.partition_point(|r| r.end <= query.start);
    sorted_ranges
        .get(idx)
        .is_some_and(|r| r.start < query.end && query.start < r.end)
}

/// Sorts and merges overlapping or adjacent byte ranges, discarding empty ones.
#[must_use]
pub fn merge_byte_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if r.start >= r.end {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            if r.end > last.end {
                last.end = r.end;
            }
            continue;
        }
        merged.push(r);
    }
    merged
}

/// Extracts skip ranges and natural-language checkable spans for the entire
/// document by walking Pica's lossless [`SyntaxTree`].
#[must_use]
pub fn extract_spell_ranges(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    options: &SpellRangeOptions<'_>,
) -> DocumentSpellRanges {
    let block_count = tree.top_level_count();
    let mut blocks = Vec::with_capacity(block_count);
    let mut all_skips = Vec::new();
    let mut all_checkable = Vec::new();

    for block_index in 0..block_count {
        if let Some(block) = extract_block_spell_ranges(tree, source, block_index, options) {
            all_skips.extend(block.skip_ranges.iter().cloned());
            all_checkable.extend(block.checkable_spans.iter().cloned());
            blocks.push(block);
        }
    }

    DocumentSpellRanges {
        blocks,
        skip_ranges: merge_byte_ranges(all_skips),
        checkable_spans: all_checkable,
    }
}

/// Extracts skip ranges and natural-language checkable spans for a single
/// top-level CST block at `block_index`.
///
/// Complexity is proportional to the size of that single block (`O(block_len)`),
/// making it safe for lazy viewport-prioritized checks on 1M-word documents.
#[must_use]
pub fn extract_block_spell_ranges(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    block_index: usize,
    options: &SpellRangeOptions<'_>,
) -> Option<BlockSpellRanges> {
    let block_node = tree.top_level_block(block_index)?;
    let block_range = block_node.range().start.get()..block_node.range().end.get();
    let mut block_skips = Vec::new();
    let mut block_checkable = Vec::new();
    let mut prose_units_total = 0_usize;
    let mut prose_units_silenced = 0_usize;

    // Iterative explicit-stack walk of the block CST.
    let mut stack: Vec<(RedElement, SyntaxKind)> =
        vec![(RedElement::Node(block_node), SyntaxKind::Document)];
    while let Some((element, parent_kind)) = stack.pop() {
        match element {
            RedElement::Token(token) => {
                let r = token.range();
                if r.start < r.end {
                    block_skips.push(r.start.get()..r.end.get());
                }
            }
            RedElement::Node(node) => match node.kind() {
                SyntaxKind::FencedCodeBlock
                | SyntaxKind::IndentedCodeBlock
                | SyntaxKind::MathBlock
                | SyntaxKind::Frontmatter
                | SyntaxKind::HtmlBlock
                | SyntaxKind::LinkReferenceDefinition
                | SyntaxKind::ThematicBreak
                | SyntaxKind::BlankLines
                | SyntaxKind::TableDelimiterRow
                | SyntaxKind::ContainerPrefix
                | SyntaxKind::HeadingMarker
                | SyntaxKind::QuoteMarker
                | SyntaxKind::ListMarker
                | SyntaxKind::TaskCheckbox
                | SyntaxKind::FootnoteMarker
                | SyntaxKind::OpenFence
                | SyntaxKind::CloseFence
                | SyntaxKind::InfoString
                | SyntaxKind::CodeBody
                | SyntaxKind::FrontmatterBody
                | SyntaxKind::OpenMathFence
                | SyntaxKind::CloseMathFence
                | SyntaxKind::MathBody => {
                    let r = node.range();
                    if r.start < r.end {
                        block_skips.push(r.start.get()..r.end.get());
                    }
                }
                SyntaxKind::InlineContent => {
                    let outcome = process_inline_content(
                        tree,
                        source,
                        &node,
                        parent_kind,
                        options,
                        &mut block_skips,
                        &mut block_checkable,
                    );
                    if outcome.had_prose {
                        prose_units_total += 1;
                        if outcome.silenced_non_english {
                            prose_units_silenced += 1;
                        }
                    }
                }
                kind => {
                    let children: Vec<RedElement> = node.children().collect();
                    for child in children.into_iter().rev() {
                        stack.push((child, kind));
                    }
                }
            },
        }
    }

    // Clip any caller-supplied extra_protected ranges that fall inside this block
    // (snapped to UTF-8 char boundaries of the block's text).
    if !options.extra_protected.is_empty() && block_range.start < block_range.end {
        let block_text = source.slice(
            pica_buffer::BufferOffset::new(block_range.start)
                ..pica_buffer::BufferOffset::new(block_range.end),
        );
        for extra in options.extra_protected {
            if extra.end <= block_range.start || extra.start >= block_range.end {
                continue;
            }
            let rel_start =
                floor_char_boundary(&block_text, extra.start.saturating_sub(block_range.start));
            let rel_end = ceil_char_boundary(
                &block_text,
                extra
                    .end
                    .min(block_range.end)
                    .saturating_sub(block_range.start),
            );
            if rel_start < rel_end {
                block_skips.push((block_range.start + rel_start)..(block_range.start + rel_end));
            }
        }
    }

    let skip_ranges = merge_byte_ranges(block_skips);
    let silenced_non_english = prose_units_total > 0 && prose_units_silenced == prose_units_total;

    Some(BlockSpellRanges {
        block_index,
        block_range,
        skip_ranges,
        checkable_spans: block_checkable,
        silenced_non_english,
    })
}

struct InlineOutcome {
    had_prose: bool,
    silenced_non_english: bool,
}

fn process_inline_content(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    inline_node: &RedNode,
    parent_kind: SyntaxKind,
    options: &SpellRangeOptions<'_>,
    out_skips: &mut Vec<Range<usize>>,
    out_checkable: &mut Vec<Range<usize>>,
) -> InlineOutcome {
    let content_range = inline_node.range();
    let content_start = content_range.start.get();
    let content_end = content_range.end.get();
    if content_start >= content_end {
        return InlineOutcome {
            had_prose: false,
            silenced_non_english: false,
        };
    }

    let raw = source.slice(content_range);
    let resolved = tree.inline(source, inline_node);

    // 1. Collect CST-level inline skips iteratively (code spans, math, HTML,
    //    autolinks, footnote refs, term refs, link destinations/ref labels/delimiters,
    //    escapes, character references, formatting delimiters, hard breaks, container prefixes).
    let mut cst_skips = Vec::new();
    let mut container_prefixes = Vec::new();
    collect_inline_cst_skips(&resolved, &mut cst_skips, &mut container_prefixes);
    let merged_cst_skips = merge_byte_ranges(cst_skips);
    let merged_prefixes = merge_byte_ranges(container_prefixes);

    let mut inline_skips = merged_cst_skips.clone();

    // 2. Clip caller-supplied extra_protected ranges to this InlineContent (char-boundary safe).
    for extra in options.extra_protected {
        if extra.end <= content_start || extra.start >= content_end {
            continue;
        }
        let rel_start = floor_char_boundary(&raw, extra.start.saturating_sub(content_start));
        let rel_end = ceil_char_boundary(
            &raw,
            extra.end.min(content_end).saturating_sub(content_start),
        );
        if rel_start < rel_end {
            inline_skips.push((content_start + rel_start)..(content_start + rel_end));
        }
    }

    // 3. Skip glossary definition line prefixes (`*[Term]:`) and custom block fence
    //    delimiters (`:::type ... {attrs}` and closing `:::`) inside paragraphs/headings.
    if matches!(parent_kind, SyntaxKind::Paragraph | SyntaxKind::Heading) {
        collect_line_directive_skips(
            &raw,
            content_start,
            parent_kind == SyntaxKind::Paragraph,
            &merged_prefixes,
            &merged_cst_skips,
            &mut inline_skips,
        );
    }

    // 4. Skip user-defined custom inline syntax delimiters (or whole span for Code/un-captured rules).
    if let Some(compiled) = options.custom_syntax {
        let hits = compiled.scan_inline(&raw, content_start, &merged_cst_skips);
        for hit in hits {
            let is_code_strategy = compiled
                .inline_rule(hit.rule_index)
                .is_some_and(|r| r.export == InlineExportStrategy::Code);
            if is_code_strategy || hit.content_range == hit.full_range {
                inline_skips.push(
                    (content_start + hit.full_range.start)..(content_start + hit.full_range.end),
                );
            } else {
                if hit.content_range.start > hit.full_range.start {
                    inline_skips.push(
                        (content_start + hit.full_range.start)
                            ..(content_start + hit.content_range.start),
                    );
                }
                if hit.full_range.end > hit.content_range.end {
                    inline_skips.push(
                        (content_start + hit.content_range.end)
                            ..(content_start + hit.full_range.end),
                    );
                }
            }
        }
    }

    // 5. Compute intermediate prose slices and scan them for glossary term matches
    //    plus technical tokens (URLs, file paths, `@handle`, Git SHAs, semver,
    //    hex literals, technical compounds, and code-like identifiers).
    let pre_token_skips = merge_byte_ranges(inline_skips);
    let mut final_skips = pre_token_skips.clone();

    for slice_range in subtract_ranges(content_start..content_end, &pre_token_skips) {
        let rel_start = slice_range.start - content_start;
        let rel_end = slice_range.end - content_start;
        let Some(slice_text) = raw.get(rel_start..rel_end) else {
            continue;
        };

        if let Some(glossary) = options.glossary {
            for hit in glossary.find_term_matches(slice_text) {
                if hit.start < hit.end
                    && slice_text.is_char_boundary(hit.start)
                    && slice_text.is_char_boundary(hit.end)
                {
                    final_skips
                        .push((slice_range.start + hit.start)..(slice_range.start + hit.end));
                }
            }
        }

        scan_prose_token_skips(
            slice_text,
            slice_range.start,
            options.skip_code_identifiers,
            &mut final_skips,
        );
    }

    let merged_final_skips = merge_byte_ranges(final_skips);

    // 6. Build trimmed candidate natural-language checkable spans.
    let mut candidates = Vec::new();
    let mut combined_prose = String::new();
    for gap in subtract_ranges(content_start..content_end, &merged_final_skips) {
        let rel_start = gap.start - content_start;
        let rel_end = gap.end - content_start;
        let Some(slice_text) = raw.get(rel_start..rel_end) else {
            continue;
        };
        let Some((trim_start, trim_end)) = trim_whitespace_range(slice_text) else {
            continue;
        };
        let trimmed = &slice_text[trim_start..trim_end];
        if !trimmed.chars().any(char::is_alphanumeric) {
            continue;
        }
        if !combined_prose.is_empty() {
            combined_prose.push(' ');
        }
        combined_prose.push_str(trimmed);
        candidates.push((gap.start + trim_start)..(gap.start + trim_end));
    }

    if candidates.is_empty() {
        out_skips.extend(merged_final_skips);
        return InlineOutcome {
            had_prose: false,
            silenced_non_english: false,
        };
    }

    // 7. Apply mixed CJK / non-Latin silencing heuristic on the cleaned prose of
    //    this paragraph / heading / table cell.
    if options.silence_non_english_prose && should_silence_non_english_prose(&combined_prose) {
        out_skips.push(content_start..content_end);
        return InlineOutcome {
            had_prose: true,
            silenced_non_english: true,
        };
    }

    out_skips.extend(merged_final_skips);
    out_checkable.extend(candidates);
    InlineOutcome {
        had_prose: true,
        silenced_non_english: false,
    }
}

/// Iteratively walks a resolved `InlineContent` CST node and records all
/// byte ranges that belong to non-prose syntax or protected inline nodes.
fn collect_inline_cst_skips(
    resolved: &RedNode,
    out: &mut Vec<Range<usize>>,
    container_prefixes: &mut Vec<Range<usize>>,
) {
    let mut stack: Vec<RedElement> = vec![RedElement::Node(resolved.clone())];
    while let Some(element) = stack.pop() {
        let RedElement::Node(node) = element else {
            continue;
        };
        match node.kind() {
            SyntaxKind::ContainerPrefix => {
                let r = node.range();
                if r.start < r.end {
                    let span = r.start.get()..r.end.get();
                    container_prefixes.push(span.clone());
                    out.push(span);
                }
            }
            SyntaxKind::CodeSpan
            | SyntaxKind::InlineMath
            | SyntaxKind::InlineHtml
            | SyntaxKind::Autolink
            | SyntaxKind::FootnoteRef
            | SyntaxKind::TermRef
            | SyntaxKind::Destination
            | SyntaxKind::RefLabel
            | SyntaxKind::Title
            | SyntaxKind::CharacterReference
            | SyntaxKind::Escape
            | SyntaxKind::HardBreak
            | SyntaxKind::OpenDelim
            | SyntaxKind::CloseDelim
            | SyntaxKind::OpenMathDelim
            | SyntaxKind::CloseMathDelim => {
                let r = node.range();
                if r.start < r.end {
                    out.push(r.start.get()..r.end.get());
                }
            }
            SyntaxKind::Link | SyntaxKind::Image => {
                // Keep inner LinkText prose checkable; skip `!`, `[`, `]`,
                // `(`, Destination, Title, `)`, and RefLabel.
                let children: Vec<RedElement> = node.children().collect();
                for child in children.into_iter().rev() {
                    match &child {
                        RedElement::Node(child_node)
                            if child_node.kind() == SyntaxKind::LinkText =>
                        {
                            stack.push(child);
                        }
                        _ => {
                            let r = child.range();
                            if r.start < r.end {
                                out.push(r.start.get()..r.end.get());
                            }
                        }
                    }
                }
            }
            SyntaxKind::LinkText => {
                let children: Vec<RedElement> = node.children().collect();
                let count = children.len();
                for (index, child) in children.into_iter().enumerate().rev() {
                    let is_outer_bracket = matches!(
                        &child,
                        RedElement::Token(tok)
                            if (index == 0 && tok.kind() == TokenKind::OpenBracket)
                                || (index + 1 == count && tok.kind() == TokenKind::CloseBracket)
                    );
                    if is_outer_bracket {
                        let r = child.range();
                        if r.start < r.end {
                            out.push(r.start.get()..r.end.get());
                        }
                    } else {
                        stack.push(child);
                    }
                }
            }
            SyntaxKind::SoftBreak => {}
            _ => {
                let children: Vec<RedElement> = node.children().collect();
                for child in children.into_iter().rev() {
                    stack.push(child);
                }
            }
        }
    }
}

/// Detects glossary definition prefixes (`*[Term]:`) and custom block fence
/// delimiters (`:::type ... {attrs}` and closing `:::`) inside an inline
/// paragraph/heading slice without touching CST-protected regions.
fn collect_line_directive_skips(
    raw: &str,
    content_start: usize,
    allow_glossary_def: bool,
    container_prefixes: &[Range<usize>],
    cst_skips: &[Range<usize>],
    out: &mut Vec<Range<usize>>,
) {
    let mut offset = 0_usize;
    for segment in raw.split_inclusive('\n') {
        let line_no_nl = segment.trim_end_matches(['\r', '\n']);
        let line_doc_start = content_start + offset;
        let line_doc_end = line_doc_start + line_no_nl.len();

        // Advance past leading ContainerPrefix skips (e.g. `> ` in blockquotes) or spaces.
        let mut scan_rel = 0_usize;
        while scan_rel < line_no_nl.len() {
            let doc_pos = line_doc_start + scan_rel;
            let idx = container_prefixes.partition_point(|r| r.end <= doc_pos);
            if let Some(prefix) = container_prefixes.get(idx)
                && prefix.start <= doc_pos
                && doc_pos < prefix.end
            {
                scan_rel = prefix.end.min(line_doc_end).saturating_sub(line_doc_start);
                continue;
            }
            if let Some(ch) = line_no_nl[scan_rel..].chars().next()
                && matches!(ch, ' ' | '\t')
            {
                scan_rel += ch.len_utf8();
                continue;
            }
            break;
        }

        let trimmed_start = &line_no_nl[scan_rel..];
        let trimmed = trimmed_start.trim_end();

        // 1. Glossary definition line: `*[Term]: Definition` -> skip `*[Term]:`
        if allow_glossary_def
            && trimmed.starts_with("*[")
            && parse_glossary_line(trimmed).is_some()
            && let Some(close_rel) = trimmed_start.find("]:")
        {
            let prefix_end = scan_rel + close_rel + 2;
            let skip_range = (line_doc_start + scan_rel)..(line_doc_start + prefix_end);
            if skip_range.start < skip_range.end {
                out.push(skip_range);
            }
        }

        // 2. Custom syntax fence delimiters: closing `:::` or opening `:::type ... {attrs}`.
        if let Some(after_colons) = trimmed.strip_prefix(":::") {
            let fence_doc_start = line_doc_start + scan_rel;
            let fence_doc_end = fence_doc_start + trimmed.len();
            if !range_overlaps_any(cst_skips, &(fence_doc_start..fence_doc_end)) {
                if after_colons.is_empty() || after_colons.bytes().all(|b| b == b':') {
                    // Closing fence line (`:::` / `::::`).
                    out.push(fence_doc_start..fence_doc_end);
                } else {
                    // Opening fence header: `:::type [Title] [{k=v ...}]`.
                    let extra_colons = after_colons.bytes().take_while(|&b| b == b':').count();
                    let after_all_colons = &after_colons[extra_colons..];
                    let ws_len = after_all_colons.len() - after_all_colons.trim_start().len();
                    let after_ws = &after_all_colons[ws_len..];
                    let type_end = after_ws
                        .find(|c: char| c.is_whitespace() || c == '{')
                        .unwrap_or(after_ws.len());
                    let fence_type = &after_ws[..type_end];
                    let valid_type = !fence_type.is_empty()
                        && fence_type
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
                    if valid_type {
                        let header_prefix_len = 3 + extra_colons + ws_len + type_end;
                        out.push(fence_doc_start..(fence_doc_start + header_prefix_len));
                        // Also skip trailing `{key=value ...}` attribute block if present.
                        let remainder = &trimmed[header_prefix_len..];
                        if let Some(brace_rel) = remainder.rfind('{')
                            && remainder.ends_with('}')
                        {
                            let attr_start = fence_doc_start + header_prefix_len + brace_rel;
                            out.push(attr_start..fence_doc_end);
                        }
                    }
                }
            }
        }

        offset += segment.len();
    }
}

/// Scans a plain prose slice for skippable technical tokens (URLs, emails,
/// local file paths, `@handle`, Git SHAs, semver, hex literals, technical
/// compounds, and optionally code-like identifiers) in a single linear pass.
fn scan_prose_token_skips(
    slice_text: &str,
    base_offset: usize,
    skip_code_identifiers: bool,
    out: &mut Vec<Range<usize>>,
) {
    let mut chars = slice_text.char_indices().peekable();
    while let Some(&(start, ch)) = chars.peek() {
        // Split at Unicode whitespace and non-ASCII boundaries so ASCII
        // technical tokens embedded directly inside CJK text without spaces
        // (e.g. `查看crates/pica-ui/src/lib.rs或者@alice`) are detected cleanly.
        if ch.is_whitespace() || !ch.is_ascii() {
            chars.next();
            continue;
        }
        let mut end = start;
        while let Some(&(idx, next_ch)) = chars.peek() {
            if next_ch.is_whitespace() || !next_ch.is_ascii() {
                break;
            }
            end = idx + next_ch.len_utf8();
            chars.next();
        }
        let raw_run = &slice_text[start..end];
        check_and_record_token(raw_run, base_offset + start, skip_code_identifiers, out);
    }
}

fn check_and_record_token(
    raw_run: &str,
    run_doc_start: usize,
    skip_code_identifiers: bool,
    out: &mut Vec<Range<usize>>,
) {
    let Some((rel_start, rel_end)) = trim_token_wrappers_bounds(raw_run) else {
        return;
    };
    let trimmed = &raw_run[rel_start..rel_end];
    if should_skip_token(trimmed, skip_code_identifiers) {
        out.push((run_doc_start + rel_start)..(run_doc_start + rel_end));
        return;
    }

    // If the whole run wasn't matched (for example `(@alice,@bob)` or `commit:76a81aa`
    // or `path=./foo/bar.png`), inspect punctuation-delimited sub-tokens.
    let mut pos = rel_start;
    let bytes = raw_run.as_bytes();
    while pos < rel_end {
        if is_subtoken_separator(bytes, pos, rel_end) {
            pos += 1;
            continue;
        }
        let sub_start = pos;
        while pos < rel_end && !is_subtoken_separator(bytes, pos, rel_end) {
            pos += 1;
        }
        let sub_end = pos;
        if sub_start == rel_start && sub_end == rel_end {
            break;
        }
        let sub_raw = &raw_run[sub_start..sub_end];
        if let Some((s_start, s_end)) = trim_token_wrappers_bounds(sub_raw) {
            let sub_tok = &sub_raw[s_start..s_end];
            if should_skip_token(sub_tok, skip_code_identifiers) {
                out.push(
                    (run_doc_start + sub_start + s_start)..(run_doc_start + sub_start + s_end),
                );
            }
        }
    }
}

fn is_subtoken_separator(bytes: &[u8], pos: usize, limit: usize) -> bool {
    match bytes[pos] {
        b',' | b';' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'"' | b'\'' | b'=' | b'<'
        | b'>' | b'|' => true,
        b':' => {
            // Preserve `::` (Rust/C++ path), `://` (URL scheme), `C:\` / `C:/` (Windows drive),
            // and `mailto:` (email scheme).
            let prev_colon = pos > 0 && bytes[pos - 1] == b':';
            let next_colon = pos + 1 < limit && bytes[pos + 1] == b':';
            let next_slash_or_bs = pos + 1 < limit && matches!(bytes[pos + 1], b'/' | b'\\');
            let is_mailto = pos >= 6 && bytes[pos - 6..pos].eq_ignore_ascii_case(b"mailto");
            !(prev_colon || next_colon || next_slash_or_bs || is_mailto)
        }
        _ => false,
    }
}

fn should_skip_token(token: &str, skip_code_identifiers: bool) -> bool {
    is_ignorable_token(token) || (skip_code_identifiers && is_code_like_identifier(token))
}

/// Computes the complement of sorted, merged `skips` inside `outer`.
fn subtract_ranges(outer: Range<usize>, skips: &[Range<usize>]) -> Vec<Range<usize>> {
    if outer.start >= outer.end {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cursor = outer.start;
    let start_idx = skips.partition_point(|r| r.end <= outer.start);
    for skip in &skips[start_idx..] {
        if skip.start >= outer.end {
            break;
        }
        if skip.start > cursor {
            out.push(cursor..skip.start.min(outer.end));
        }
        if skip.end > cursor {
            cursor = skip.end;
        }
        if cursor >= outer.end {
            break;
        }
    }
    if cursor < outer.end {
        out.push(cursor..outer.end);
    }
    out
}

/// Returns the byte range inside `s` after trimming leading and trailing
/// Unicode whitespace, or `None` when `s` is whitespace-only.
fn trim_whitespace_range(s: &str) -> Option<(usize, usize)> {
    let start = s
        .char_indices()
        .find(|&(_, ch)| !ch.is_whitespace())
        .map(|(idx, _)| idx)?;
    let end = s
        .char_indices()
        .rev()
        .find(|&(_, ch)| !ch.is_whitespace())
        .map(|(idx, ch)| idx + ch.len_utf8())?;
    (start < end).then_some((start, end))
}

fn floor_char_boundary(s: &str, index: usize) -> usize {
    let mut idx = index.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, index: usize) -> usize {
    let mut idx = index.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}
