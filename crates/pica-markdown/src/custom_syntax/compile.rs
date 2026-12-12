//! Linear-time custom syntax rule compiler, CST scope protection, and
//! inline/block match scanners.

use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};
use regex::Regex;

use super::schema::{
    BlockAttributeOverrides, CUSTOM_BLOCK_MARGIN_Y_MAX, CUSTOM_BLOCK_MAX_WIDTH_MAX,
    CUSTOM_BLOCK_MAX_WIDTH_MIN, CUSTOM_BLOCK_PADDING_X_MAX, CUSTOM_BLOCK_PADDING_Y_MAX,
    CUSTOM_BLOCK_RADIUS_MAX, CustomBlockKind, CustomBlockMatch, CustomBlockRule, CustomInlineRule,
    CustomSyntaxRuleSet, InlineRuleMatch, is_valid_color_token,
};
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// Compiled inline matcher representation.
#[derive(Clone, Debug)]
pub(super) enum CompiledInlineMatcher {
    Delimiter { start: String, end: String },
    Regex(Regex),
}

#[derive(Clone, Debug)]
struct CompiledInlineEntry {
    rule: CustomInlineRule,
    matcher: CompiledInlineMatcher,
}

/// Precompiled, linear-time matcher for a [`CustomSyntaxRuleSet`].
#[derive(Clone, Debug, Default)]
pub struct CompiledSyntaxRules {
    inline: Vec<CompiledInlineEntry>,
    block: Vec<CustomBlockRule>,
}

impl CompiledSyntaxRules {
    /// Compiles all enabled, syntactically valid rules from `ruleset`.
    ///
    /// Invalid regexes or empty delimiters are skipped here (they are flagged
    /// explicitly by [`super::check_syntax_rules`]).
    #[must_use]
    pub fn compile(ruleset: &CustomSyntaxRuleSet) -> Self {
        let mut inline = Vec::new();
        for rule in &ruleset.inline {
            if !rule.enabled {
                continue;
            }
            if let Some(matcher) = compile_inline_matcher(rule) {
                inline.push(CompiledInlineEntry {
                    rule: rule.clone(),
                    matcher,
                });
            }
        }
        let mut block = Vec::new();
        for rule in &ruleset.block {
            if !rule.enabled {
                continue;
            }
            if !rule.fence_type.trim().is_empty() {
                block.push(rule.clone());
            }
        }
        Self { inline, block }
    }

    /// Returns compiled inline rules.
    #[must_use]
    pub fn inline_rules(&self) -> Vec<&CustomInlineRule> {
        self.inline.iter().map(|e| &e.rule).collect()
    }

    /// Returns compiled block rules.
    #[must_use]
    pub fn block_rules(&self) -> &[CustomBlockRule] {
        &self.block
    }

    /// Looks up a compiled inline rule by index.
    #[must_use]
    pub fn inline_rule(&self, index: usize) -> Option<&CustomInlineRule> {
        self.inline.get(index).map(|e| &e.rule)
    }

    /// Returns `true` when no inline or block rules are compiled.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inline.is_empty() && self.block.is_empty()
    }

    pub(super) fn has_inline(&self) -> bool {
        !self.inline.is_empty()
    }

    /// Scans `text` (whose document byte offset starts at `base_offset`) for
    /// non-overlapping custom inline matches while skipping any byte range in
    /// `protected` (sorted, non-overlapping document byte intervals).
    #[must_use]
    pub fn scan_inline(
        &self,
        text: &str,
        base_offset: usize,
        protected: &[Range<usize>],
    ) -> Vec<InlineRuleMatch> {
        if self.inline.is_empty() || text.is_empty() {
            return Vec::new();
        }
        let mut candidates: Vec<InlineRuleMatch> = Vec::new();
        for (rule_index, entry) in self.inline.iter().enumerate() {
            find_rule_matches_in_slice(
                text,
                base_offset,
                protected,
                rule_index,
                &entry.rule.id,
                &entry.matcher,
                &mut candidates,
            );
        }
        if candidates.is_empty() {
            return candidates;
        }
        // Sort by start offset ascending, then rule priority ascending, then longer match first.
        candidates.sort_by(|a, b| {
            a.full_range
                .start
                .cmp(&b.full_range.start)
                .then_with(|| a.rule_index.cmp(&b.rule_index))
                .then_with(|| b.full_range.end.cmp(&a.full_range.end))
        });
        let mut resolved = Vec::with_capacity(candidates.len());
        let mut cursor = 0_usize;
        for m in candidates {
            if m.full_range.start >= cursor && m.full_range.end > m.full_range.start {
                cursor = m.full_range.end;
                resolved.push(m);
            }
        }
        resolved
    }

    /// Scans top-level CST blocks for matching custom block rules (`:::type ... :::`
    /// or single-line directives), skipping all code blocks, math blocks, HTML
    /// blocks, and frontmatter automatically.
    #[must_use]
    pub fn scan_blocks(
        &self,
        tree: &SyntaxTree,
        source: &(impl TextSource + ?Sized),
    ) -> Vec<CustomBlockMatch> {
        if self.block.is_empty() || !may_have_fence(source) {
            return Vec::new();
        }
        let mut matches = Vec::new();
        let mut blocks = tree.top_level_spans_from(0).enumerate();
        let mut no_more_closes = false;
        while let Some((i, (kind, range))) = blocks.next() {
            if !matches!(kind, SyntaxKind::Paragraph | SyntaxKind::Heading) {
                continue;
            }
            let raw = source.slice(range.clone());
            let Some((first_line, rest_after_first)) = split_first_line(&raw) else {
                continue;
            };
            let Some(header) = parse_fence_open(first_line) else {
                continue;
            };
            let Some((rule_index, rule)) = self
                .block
                .iter()
                .enumerate()
                .find(|(_, r)| r.fence_type.eq_ignore_ascii_case(header.fence_type))
            else {
                continue;
            };
            let effective_rule = header.overrides.apply_to(rule);

            // Case 1: Single-line directive (`:::banner 提示`) or Case 2: single-paragraph fence.
            let single_body = if effective_rule.kind == CustomBlockKind::Directive {
                Some(rest_after_first.trim().to_owned())
            } else {
                extract_single_paragraph_fenced_body(rest_after_first)
            };
            if let Some(body) = single_body {
                matches.push(build_block_match(
                    rule_index,
                    &rule.id,
                    effective_rule,
                    i,
                    i,
                    range.start.get()..range.end.get(),
                    header.title,
                    body,
                ));
                continue;
            }

            // Preserve the first closing paragraph, even across nested openers.
            // After one unsuccessful search only directives and single-block
            // matches can remain. Never rescan the tail for each unmatched opener.
            if no_more_closes {
                continue;
            }
            let Some((offset, (_, close))) =
                tree.top_level_spans_from(i + 1)
                    .enumerate()
                    .find(|(_, (kind, span))| {
                        *kind == SyntaxKind::Paragraph
                            && is_closing_fence_paragraph(&source.slice(span.clone()))
                    })
            else {
                no_more_closes = true;
                continue;
            };
            let end_idx = i + 1 + offset;
            let mut body = rest_after_first.trim().to_owned();
            for (j, (kind, span)) in blocks.by_ref().take(offset + 1) {
                if kind == SyntaxKind::BlankLines {
                    continue;
                }
                let part = source.slice(span);
                if j == end_idx {
                    if let Some(tail) = strip_closing_fence_line(&part) {
                        append_part(&mut body, tail.trim());
                    }
                } else {
                    append_part(&mut body, part.trim_end_matches(['\r', '\n']));
                }
            }
            matches.push(build_block_match(
                rule_index,
                &rule.id,
                effective_rule,
                i,
                end_idx,
                range.start.get()..close.end.get(),
                header.title,
                body,
            ));
        }
        matches
    }
}

#[allow(clippy::too_many_arguments)]
fn build_block_match(
    rule_index: usize,
    rule_id: &str,
    effective_rule: CustomBlockRule,
    start_block_index: usize,
    end_block_index: usize,
    byte_range: Range<usize>,
    title: String,
    body: String,
) -> CustomBlockMatch {
    let column_slices = split_columns(&body, effective_rule.columns.unwrap_or(1));
    CustomBlockMatch {
        rule_index,
        rule_id: rule_id.to_owned(),
        effective_rule,
        start_block_index,
        end_block_index,
        byte_range,
        title,
        body,
        column_slices,
    }
}

fn overlaps_protected(protected: &[Range<usize>], start: usize, end: usize) -> bool {
    if protected.is_empty() || start >= end {
        return false;
    }
    let idx = protected.partition_point(|r| r.end <= start);
    protected.get(idx).is_some_and(|r| r.start < end)
}

fn compile_inline_matcher(rule: &CustomInlineRule) -> Option<CompiledInlineMatcher> {
    let has_delims = rule.start.as_deref().is_some_and(|s| !s.is_empty())
        || rule.end.as_deref().is_some_and(|s| !s.is_empty());
    let has_pattern = rule.pattern.as_deref().is_some_and(|p| !p.is_empty());
    if has_delims && has_pattern {
        return None;
    }
    if has_delims {
        let start = rule.start.as_deref()?.to_owned();
        let end = rule.end.as_deref()?.to_owned();
        if start.is_empty() || end.is_empty() {
            return None;
        }
        return Some(CompiledInlineMatcher::Delimiter { start, end });
    }
    if has_pattern {
        let pat = rule.pattern.as_deref()?;
        let re = Regex::new(pat).ok()?;
        if re.is_match("") {
            return None;
        }
        return Some(CompiledInlineMatcher::Regex(re));
    }
    None
}

pub(super) fn find_rule_matches_in_slice(
    text: &str,
    base_offset: usize,
    protected: &[Range<usize>],
    rule_index: usize,
    rule_id: &str,
    matcher: &CompiledInlineMatcher,
    out: &mut Vec<InlineRuleMatch>,
) {
    match matcher {
        CompiledInlineMatcher::Delimiter { start, end } => {
            let mut pos = 0_usize;
            while pos < text.len() {
                let Some(rel_open) = text[pos..].find(start.as_str()) else {
                    break;
                };
                let open_start = pos + rel_open;
                // Skip backslash-escaped opening delimiter.
                if is_escaped(text, open_start) {
                    pos = next_char_boundary(text, open_start + start.len());
                    continue;
                }
                let content_start = open_start + start.len();
                if content_start >= text.len() {
                    break;
                }
                // Constrain delimiter match to the same line so unclosed delimiters never
                // swallow the entire document.
                let line_limit = text[content_start..]
                    .find('\n')
                    .map_or(text.len(), |nl| content_start + nl);
                let search_window = &text[content_start..line_limit];
                let mut search_pos = 0_usize;
                let mut found_close = None;
                while search_pos < search_window.len() {
                    let Some(rel_close) = search_window[search_pos..].find(end.as_str()) else {
                        break;
                    };
                    let cand_close = content_start + search_pos + rel_close;
                    if cand_close > content_start && !is_escaped(text, cand_close) {
                        found_close = Some(cand_close);
                        break;
                    }
                    search_pos += rel_close + end.len().max(1);
                }
                let Some(content_end) = found_close else {
                    pos = next_char_boundary(text, content_start);
                    continue;
                };
                let full_end = content_end + end.len();
                let doc_start = base_offset + open_start;
                let doc_end = base_offset + full_end;
                if !overlaps_protected(protected, doc_start, doc_end) {
                    let inner = &text[content_start..content_end];
                    if !inner.trim().is_empty() {
                        out.push(InlineRuleMatch {
                            rule_index,
                            rule_id: rule_id.to_owned(),
                            full_range: open_start..full_end,
                            content_range: content_start..content_end,
                            inner_text: inner.to_owned(),
                        });
                    }
                }
                pos = full_end;
            }
        }
        CompiledInlineMatcher::Regex(re) => {
            for caps in re.captures_iter(text) {
                let Some(full) = caps.get(0) else {
                    continue;
                };
                if full.start() >= full.end() {
                    continue;
                }
                let doc_start = base_offset + full.start();
                let doc_end = base_offset + full.end();
                if overlaps_protected(protected, doc_start, doc_end) {
                    continue;
                }
                let inner_match = caps.get(1).unwrap_or(full);
                out.push(InlineRuleMatch {
                    rule_index,
                    rule_id: rule_id.to_owned(),
                    full_range: full.start()..full.end(),
                    content_range: inner_match.start()..inner_match.end(),
                    inner_text: inner_match.as_str().to_owned(),
                });
            }
        }
    }
}

fn is_escaped(text: &str, byte_idx: usize) -> bool {
    let bytes = text.as_bytes();
    let mut count = 0_usize;
    let mut i = byte_idx;
    while i > 0 && bytes[i - 1] == b'\\' {
        count += 1;
        i -= 1;
    }
    count % 2 == 1
}

fn next_char_boundary(text: &str, mut idx: usize) -> usize {
    if idx >= text.len() {
        return text.len();
    }
    while idx < text.len() && !text.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn append_part(body: &mut String, part: &str) {
    if !part.is_empty() {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(part);
    }
}

// Cheap negative check for ordinary documents. The marker can straddle
// three different UTF-8 chunks, including after an incremental edit.
fn may_have_fence(source: &(impl TextSource + ?Sized)) -> bool {
    let mut at = BufferOffset::ZERO;
    let mut trailing = 0;
    while at < source.end() {
        let chunk = source.chunk_at(at);
        if chunk.is_empty() {
            break;
        }
        if !chunk.as_bytes().contains(&b':') {
            trailing = 0;
        } else {
            if chunk.contains(":::") {
                return true;
            }
            let prefix = chunk.bytes().take_while(|&b| b == b':').count();
            if trailing + prefix >= 3 {
                return true;
            }
            if prefix == chunk.len() {
                trailing += prefix;
            } else {
                trailing = chunk.bytes().rev().take_while(|&b| b == b':').count();
            }
        }
        at += chunk.len();
    }
    false
}

struct ParsedFenceHeader<'a> {
    fence_type: &'a str,
    title: String,
    overrides: BlockAttributeOverrides,
}

fn split_first_line(raw: &str) -> Option<(&str, &str)> {
    if raw.is_empty() {
        return None;
    }
    match raw.find('\n') {
        Some(nl) => Some((raw[..nl].trim_end_matches('\r'), &raw[nl + 1..])),
        None => Some((raw.trim_end_matches('\r'), "")),
    }
}

fn parse_fence_open(line: &str) -> Option<ParsedFenceHeader<'_>> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix(":::")?;
    // Closing fence `:::` (or `::::`) has no type keyword.
    if rest.is_empty() || rest.chars().all(|c| c == ':') {
        return None;
    }
    let after_colon = rest.trim_start_matches(':').trim_start();
    if after_colon.is_empty() {
        return None;
    }
    let type_end = after_colon
        .find(|c: char| c.is_whitespace() || c == '{')
        .unwrap_or(after_colon.len());
    let fence_type = &after_colon[..type_end];
    if fence_type.is_empty()
        || !fence_type
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return None;
    }
    let remainder = after_colon[type_end..].trim();
    let (title, overrides) = parse_title_and_attrs(remainder);
    Some(ParsedFenceHeader {
        fence_type,
        title,
        overrides,
    })
}

fn parse_title_and_attrs(remainder: &str) -> (String, BlockAttributeOverrides) {
    if let Some(brace_start) = remainder.rfind('{')
        && remainder.ends_with('}')
    {
        let title = remainder[..brace_start].trim().to_owned();
        let attr_str = &remainder[brace_start + 1..remainder.len() - 1];
        let overrides = parse_kv_overrides(attr_str);
        return (title, overrides);
    }
    (
        remainder.trim().to_owned(),
        BlockAttributeOverrides::default(),
    )
}

fn parse_clamped_f32(val: &str, min: f32, max: f32) -> Option<f32> {
    let v = val.parse::<f32>().ok()?;
    v.is_finite().then(|| v.clamp(min, max))
}

fn parse_kv_overrides(raw: &str) -> BlockAttributeOverrides {
    let mut ov = BlockAttributeOverrides::default();
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let Some(eq_idx) = rest.find('=') else {
            break;
        };
        let key = rest[..eq_idx].trim();
        rest = rest[eq_idx + 1..].trim_start();
        let (val, next_rest) = if let Some(after_quote) = rest.strip_prefix('"') {
            if let Some(end_q) = after_quote.find('"') {
                (&after_quote[..end_q], after_quote[end_q + 1..].trim_start())
            } else {
                (after_quote, "")
            }
        } else {
            let end_tok = rest.find(char::is_whitespace).unwrap_or(rest.len());
            (&rest[..end_tok], rest[end_tok..].trim_start())
        };
        rest = next_rest;
        let color = || is_valid_color_token(val).then(|| val.to_owned());
        let flag = || val.parse::<bool>().ok();
        let num = |lo, hi| parse_clamped_f32(val, lo, hi);
        match key {
            "background" => ov.background = color().or(ov.background),
            "border_color" => ov.border_color = color().or(ov.border_color),
            "accent_bar_color" => ov.accent_bar_color = color().or(ov.accent_bar_color),
            "border_radius" => {
                ov.border_radius = num(0.0, CUSTOM_BLOCK_RADIUS_MAX).or(ov.border_radius)
            }
            "top_bar" => ov.top_bar = flag().or(ov.top_bar),
            "margin_y" => ov.margin_y = num(0.0, CUSTOM_BLOCK_MARGIN_Y_MAX).or(ov.margin_y),
            "padding_x" => ov.padding_x = num(0.0, CUSTOM_BLOCK_PADDING_X_MAX).or(ov.padding_x),
            "padding_y" => ov.padding_y = num(0.0, CUSTOM_BLOCK_PADDING_Y_MAX).or(ov.padding_y),
            "collapsible" => ov.collapsible = flag().or(ov.collapsible),
            "default_collapsed" => ov.default_collapsed = flag().or(ov.default_collapsed),
            "max_width" => {
                ov.max_width =
                    num(CUSTOM_BLOCK_MAX_WIDTH_MIN, CUSTOM_BLOCK_MAX_WIDTH_MAX).or(ov.max_width)
            }
            "columns" => ov.columns = val.parse::<u8>().ok().map(|v| v.clamp(1, 4)).or(ov.columns),
            _ => {}
        }
    }
    ov
}

fn is_closing_fence_line(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 3 && t.bytes().all(|b| b == b':')
}

fn extract_single_paragraph_fenced_body(rest: &str) -> Option<String> {
    let body = strip_closing_fence_line(rest)?;
    Some(body.trim().to_owned())
}

fn is_closing_fence_paragraph(raw: &str) -> bool {
    raw.lines()
        .rfind(|line| !line.trim().is_empty())
        .is_some_and(is_closing_fence_line)
}

fn strip_closing_fence_line(raw: &str) -> Option<String> {
    let mut lines = raw.lines();
    let last = lines.rfind(|line| !line.trim().is_empty())?;
    if !is_closing_fence_line(last) {
        return None;
    }
    let mut body = String::new();
    for (index, line) in lines.enumerate() {
        if index != 0 {
            body.push('\n');
        }
        body.push_str(line.trim_end_matches('\r'));
    }
    Some(body)
}

fn split_columns(body: &str, columns: u8) -> Vec<String> {
    let cols = usize::from(columns.clamp(1, 4));
    if cols <= 1 {
        return vec![body.to_owned()];
    }
    // First check for explicit column separator lines (`---` or `|||`).
    let mut explicit_parts: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut saw_separator = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "|||" {
            saw_separator = true;
            explicit_parts.push(current.join("\n").trim().to_owned());
            current.clear();
        } else {
            current.push(line);
        }
    }
    if saw_separator {
        explicit_parts.push(current.join("\n").trim().to_owned());
        let non_empty: Vec<String> = explicit_parts
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        if !non_empty.is_empty() {
            return non_empty;
        }
    }

    // Fallback: distribute paragraphs evenly across requested column count.
    let paras: Vec<&str> = body
        .split("\n\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if paras.len() <= 1 {
        return vec![body.to_owned()];
    }
    let chunk_size = paras.len().div_ceil(cols);
    paras
        .chunks(chunk_size)
        .map(|chunk| chunk.join("\n\n"))
        .collect()
}
