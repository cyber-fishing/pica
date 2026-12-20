//! Readable export degradation for custom inline and block syntax rules
//! (Markdown / HTML / PDF) plus plain-text CST helper.

use std::ops::Range;

use pica_buffer::TextSource;

use super::compile::CompiledSyntaxRules;
use super::schema::{
    BlockExportStrategy, CustomBlockMatch, CustomInlineRule, CustomSyntaxRuleSet,
    ExportDegradeTarget, InlineExportStrategy,
};
use crate::cst::{child_of_kind, text_without_prefixes};
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// Collects sorted, merged UTF-8 byte ranges of all protected CST regions where
/// custom inline syntax MUST NOT match: fenced/indented code blocks, code spans,
/// display/inline math, frontmatter, HTML blocks/inline HTML, autolinks, and
/// backslash escapes.
#[must_use]
pub fn collect_protected_ranges(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
) -> Vec<Range<usize>> {
    collect_protected_ranges_impl(tree, source, false)
}

fn collect_export_protected_ranges(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
) -> Vec<Range<usize>> {
    collect_protected_ranges_impl(tree, source, true)
}

fn collect_protected_ranges_impl(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    include_refs: bool,
) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let root = tree.root();
    let mut blocks = root.child_nodes();
    let mut stack = Vec::new();
    while let Some(node) = stack.pop().or_else(|| blocks.next()) {
        match node.kind() {
            SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::MathBlock
            | SyntaxKind::Frontmatter
            | SyntaxKind::HtmlBlock
            | SyntaxKind::LinkReferenceDefinition => {
                let r = node.range();
                ranges.push(r.start.get()..r.end.get());
            }
            SyntaxKind::InlineContent => {
                let resolved = tree.inline(source, &node);
                collect_inline_protected(&resolved, include_refs, &mut ranges);
            }
            _ => stack.extend(node.child_nodes()),
        }
    }
    merge_ranges(ranges)
}

fn collect_inline_protected(node: &RedNode, include_refs: bool, out: &mut Vec<Range<usize>>) {
    match node.kind() {
        SyntaxKind::CodeSpan
        | SyntaxKind::InlineMath
        | SyntaxKind::InlineHtml
        | SyntaxKind::Autolink
        | SyntaxKind::Escape
        | SyntaxKind::Destination
        | SyntaxKind::Title => {
            let r = node.range();
            out.push(r.start.get()..r.end.get());
            return;
        }
        SyntaxKind::FootnoteRef | SyntaxKind::TermRef if include_refs => {
            let r = node.range();
            out.push(r.start.get()..r.end.get());
            return;
        }
        _ => {}
    }
    for child in node.children() {
        if let RedElement::Node(child_node) = child {
            collect_inline_protected(&child_node, include_refs, out);
        }
    }
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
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

/// Degrades all active custom block and inline syntax in `source` (guided by
/// `tree`'s lossless CST so code blocks, inline code, math, and frontmatter are
/// never corrupted) into clean, readable standard Markdown suitable for
/// Markdown, HTML, or PDF export.
#[must_use]
pub fn degrade_markdown_for_export(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    rules: &CustomSyntaxRuleSet,
    target: ExportDegradeTarget,
) -> String {
    let raw_doc = source.slice(tree.root().range()).into_owned();
    if !rules.has_enabled_rules() {
        return raw_doc;
    }
    let compiled = CompiledSyntaxRules::compile(rules);
    if compiled.is_empty() {
        return raw_doc;
    }

    let protected = collect_export_protected_ranges(tree, source);
    let block_matches = compiled.scan_blocks(tree, source);

    // Collect non-overlapping byte replacements over the original source.
    let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
    let mut block_covered_ranges: Vec<Range<usize>> = Vec::with_capacity(block_matches.len());

    for bm in &block_matches {
        block_covered_ranges.push(bm.byte_range.clone());
        let mut degraded_block = degrade_custom_block(&compiled, bm, target);
        if raw_doc
            .get(bm.byte_range.clone())
            .is_some_and(|slice| slice.ends_with("\r\n"))
        {
            degraded_block.push_str("\r\n");
        } else if raw_doc
            .get(bm.byte_range.clone())
            .is_some_and(|slice| slice.ends_with('\n'))
        {
            degraded_block.push('\n');
        }
        replacements.push((bm.byte_range.clone(), degraded_block));
    }
    let block_covered = merge_ranges(block_covered_ranges);

    // Now scan top-level prose outside custom blocks & protected CST ranges for custom inline rules.
    if compiled.has_inline() {
        let mut combined_skip = protected;
        combined_skip.extend(block_covered);
        let combined_skip = merge_ranges(combined_skip);

        let inline_hits = compiled.scan_inline(&raw_doc, 0, &combined_skip);
        for hit in inline_hits {
            if let Some(rule) = compiled.inline_rule(hit.rule_index) {
                let degraded = degrade_custom_inline(rule, &hit.inner_text);
                replacements.push((hit.full_range, degraded));
            }
        }
    }

    if replacements.is_empty() {
        return raw_doc;
    }
    replacements.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = raw_doc;
    let mut last_start = usize::MAX;
    for (range, replacement) in replacements {
        if range.end <= last_start && range.end <= out.len() && range.start <= range.end {
            out.replace_range(range.clone(), &replacement);
            last_start = range.start;
        }
    }
    out
}

fn degrade_custom_inline(rule: &CustomInlineRule, inner_text: &str) -> String {
    let prefix = rule.icon_prefix.as_deref().unwrap_or("");
    let decorated = format!("{prefix}{inner_text}");
    match rule.export {
        InlineExportStrategy::PlainText => decorated,
        InlineExportStrategy::Bold => format!("**{decorated}**"),
        InlineExportStrategy::Italic => format!("*{decorated}*"),
        InlineExportStrategy::Code => format_code_span(inner_text),
        InlineExportStrategy::Brackets => format!("[{decorated}]"),
    }
}

fn format_code_span(code: &str) -> String {
    let mut run = 0_usize;
    let mut max_run = 0_usize;
    for ch in code.chars() {
        if ch == '`' {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(max_run + 1);
    let needs_pad = code.starts_with('`')
        || code.ends_with('`')
        || (code.starts_with(' ') && code.ends_with(' ') && code.chars().any(|c| c != ' '));
    if needs_pad {
        format!("{fence} {code} {fence}")
    } else {
        format!("{fence}{code}{fence}")
    }
}

fn degrade_custom_block(
    compiled: &CompiledSyntaxRules,
    bm: &CustomBlockMatch,
    target: ExportDegradeTarget,
) -> String {
    let title = degrade_inline_in_fragment(compiled, bm.title.trim());
    let body_raw = if bm.column_slices.len() > 1 {
        bm.column_slices.join("\n\n")
    } else {
        bm.body.clone()
    };
    let body = degrade_inline_in_fragment(compiled, body_raw.trim());

    match bm.effective_rule.export {
        BlockExportStrategy::PlainBody => {
            if title.is_empty() {
                body
            } else if body.is_empty() {
                title
            } else {
                format!("**{title}**\n\n{body}")
            }
        }
        BlockExportStrategy::TitledSection => {
            if title.is_empty() {
                body
            } else if body.is_empty() {
                format!("#### {title}")
            } else {
                format!("#### {title}\n\n{body}")
            }
        }
        BlockExportStrategy::Blockquote => format_blockquote(&title, &body),
        BlockExportStrategy::HtmlDetails => {
            if target == ExportDegradeTarget::Html {
                let summary = if title.is_empty() {
                    bm.effective_rule.name.clone()
                } else {
                    title
                };
                format!(
                    "<details>\n<summary>{}</summary>\n\n{body}\n\n</details>",
                    escape_html_summary(&summary)
                )
            } else {
                // PDF & portable Markdown degrade cleanly without raw HTML tags.
                format_blockquote(&title, &body)
            }
        }
    }
}

fn format_blockquote(title: &str, body: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    if !title.is_empty() {
        lines.push(format!("> **{title}**"));
        if !body.is_empty() {
            lines.push(">".to_owned());
        }
    }
    for line in body.lines() {
        if line.trim().is_empty() {
            lines.push(">".to_owned());
        } else {
            lines.push(format!("> {line}"));
        }
    }
    lines.join("\n")
}

fn escape_html_summary(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn degrade_inline_in_fragment(compiled: &CompiledSyntaxRules, text: &str) -> String {
    if text.is_empty() || !compiled.has_inline() {
        return text.to_owned();
    }
    let rope = pica_buffer::Rope::from(text);
    let tree = SyntaxTree::parse(&rope, crate::DialectFlags::pica());
    let protected = collect_export_protected_ranges(&tree, &rope);
    let hits = compiled.scan_inline(text, 0, &protected);
    if hits.is_empty() {
        return text.to_owned();
    }
    let mut out = text.to_owned();
    for hit in hits.into_iter().rev() {
        if let Some(rule) = compiled.inline_rule(hit.rule_index) {
            let replacement = degrade_custom_inline(rule, &hit.inner_text);
            out.replace_range(hit.full_range, &replacement);
        }
    }
    out
}

/// Extracts plain visible text for a CST paragraph/heading without container prefixes.
/// Used by UI helpers when rendering custom syntax previews.
#[must_use]
pub fn block_plain_text(source: &(impl TextSource + ?Sized), node: &RedNode) -> String {
    if let Some(content) = child_of_kind(node, SyntaxKind::InlineContent) {
        text_without_prefixes(source, &content)
    } else {
        text_without_prefixes(source, node)
    }
}
