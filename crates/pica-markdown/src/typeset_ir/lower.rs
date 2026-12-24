//! Lossless CST -> Pica Unified Typesetting IR lowering pass (`#594 Phase 3`).

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::TextSource;

use super::{
    AdornmentPlacement, CrossRefTarget, SynthesizedAdornment, TypesetBlock, TypesetBlockKind,
    TypesetDocument, TypesetInline,
};
use crate::cst::{child_of_kind, text_without_prefixes};
use crate::custom_syntax::{CompiledSyntaxRules, CustomSyntaxRuleSet};
use crate::{RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};

/// Tracks hierarchical heading counters and named Layer 2 environment counters.
#[derive(Default)]
struct CounterEvaluator {
    heading_counts: [usize; 6],
    named_counts: BTreeMap<String, usize>,
    equation_count: usize,
}

impl CounterEvaluator {
    fn on_heading(&mut self, level: u8) {
        let idx = usize::from(level.clamp(1, 6) - 1);
        self.heading_counts[idx] += 1;
        for lower in &mut self.heading_counts[idx + 1..] {
            *lower = 0;
        }
    }

    fn reset_counters_for_heading(&mut self, level: u8, rules: &CustomSyntaxRuleSet) {
        for rule in &rules.block {
            if let (Some(counter), Some(reset_lvl)) =
                (rule.counter.as_deref(), rule.counter_reset_on)
                && reset_lvl >= level
            {
                self.named_counts.insert(counter.to_ascii_lowercase(), 0);
            }
        }
    }

    fn next_named(&mut self, counter: &str, display_name: &str, reset_on: Option<u8>) -> String {
        let key = counter.to_ascii_lowercase();
        let val = self.named_counts.entry(key).or_insert(0);
        *val += 1;
        if let Some(lvl) = reset_on
            && (1..=6).contains(&lvl)
        {
            let prefix = self.heading_counts[usize::from(lvl - 1)];
            if prefix > 0 {
                return format!("{display_name} {prefix}.{val}");
            }
        }
        format!("{display_name} {val}")
    }

    fn next_equation(&mut self) -> String {
        self.equation_count += 1;
        format!("({})", self.equation_count)
    }
}

/// Lowers `(tree, source, rules)` into Pica's platform-agnostic Unified
/// Document & Typesetting IR in two fast linear passes:
/// 1. Block extraction + forward counter evaluation + `{#label}` indexing;
/// 2. `@label` cross-reference resolution across inline runs.
#[must_use]
pub fn lower_to_typeset_ir(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    rules: &CustomSyntaxRuleSet,
) -> TypesetDocument {
    let compiled = CompiledSyntaxRules::compile(rules);
    let custom_blocks = compiled.scan_blocks(tree, source);
    let mut custom_by_start: BTreeMap<usize, &crate::CustomBlockMatch> = BTreeMap::new();
    for cb in &custom_blocks {
        custom_by_start.insert(cb.start_block_index, cb);
    }

    let mut counters = CounterEvaluator::default();
    let mut blocks = Vec::new();
    let mut cross_refs = BTreeMap::new();

    let count = tree.top_level_count();
    let mut idx = 0usize;
    while idx < count {
        if let Some(cb) = custom_by_start.get(&idx) {
            let rule = &compiled.block_rules()[cb.rule_index];
            let span = cb.byte_range.clone();
            let start_line = line_number_at_byte(source, span.start);
            let (clean_title, label) = split_trailing_label(&cb.title);
            let counter_label = rule.counter.as_deref().map(|c| {
                let prefix = if rule.name.trim().is_empty() {
                    c
                } else {
                    rule.name.trim()
                };
                counters.next_named(c, prefix, rule.counter_reset_on)
            });
            let mut adornments = Vec::new();
            if let Some(ref cl) = counter_label {
                adornments.push(SynthesizedAdornment {
                    text: cl.clone(),
                    placement: AdornmentPlacement::Leading,
                });
            }
            if let Some(ref qed) = rule.qed_symbol
                && !qed.is_empty()
            {
                adornments.push(SynthesizedAdornment {
                    text: qed.clone(),
                    placement: AdornmentPlacement::Trailing,
                });
            }
            if let Some(ref lbl) = label {
                let display = counter_label
                    .clone()
                    .or_else(|| (!clean_title.is_empty()).then(|| clean_title.clone()))
                    .unwrap_or_else(|| lbl.clone());
                cross_refs.insert(
                    lbl.clone(),
                    CrossRefTarget {
                        label: lbl.clone(),
                        display,
                        source_span: span.clone(),
                    },
                );
            }
            blocks.push(TypesetBlock {
                source_span: span,
                start_line,
                label,
                adornments,
                kind: TypesetBlockKind::Environment {
                    rule_id: rule.id.clone(),
                    fence_type: rule.fence_type.clone(),
                    title: clean_title,
                    counter_label,
                    qed_symbol: rule.qed_symbol.clone(),
                    body: cb.body.clone(),
                },
            });
            idx = cb.end_block_index + 1;
            continue;
        }

        let Some(node) = tree.top_level_block(idx) else {
            idx += 1;
            continue;
        };
        lower_standard_block(
            tree,
            source,
            &node,
            rules,
            &mut counters,
            &mut blocks,
            &mut cross_refs,
        );
        idx += 1;
    }

    if !cross_refs.is_empty() {
        for block in &mut blocks {
            match &mut block.kind {
                TypesetBlockKind::Heading { inlines, .. }
                | TypesetBlockKind::Paragraph { inlines } => {
                    resolve_cross_refs_in_inlines(inlines, &cross_refs);
                }
                _ => {}
            }
        }
    }

    TypesetDocument { blocks, cross_refs }
}

fn lower_standard_block(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    node: &RedNode,
    rules: &CustomSyntaxRuleSet,
    counters: &mut CounterEvaluator,
    blocks: &mut Vec<TypesetBlock>,
    cross_refs: &mut BTreeMap<String, CrossRefTarget>,
) {
    let range = node.range();
    let span = range.start.get()..range.end.get();
    let start_line = line_number_at_byte(source, span.start);

    match node.kind() {
        SyntaxKind::BlankLines | SyntaxKind::Frontmatter | SyntaxKind::LinkReferenceDefinition => {}
        SyntaxKind::Heading => {
            let level = heading_level(node, source);
            counters.on_heading(level);
            counters.reset_counters_for_heading(level, rules);
            let raw_inline = child_of_kind(node, SyntaxKind::InlineContent);
            let raw_text = raw_inline
                .as_ref()
                .map(|ic| text_without_prefixes(source, ic))
                .unwrap_or_default();
            let (clean_text, label) = split_trailing_label(raw_text.trim());
            let slug = crate::slugify(&clean_text);
            if let Some(ref lbl) = label {
                cross_refs.insert(
                    lbl.clone(),
                    CrossRefTarget {
                        label: lbl.clone(),
                        display: clean_text,
                        source_span: span.clone(),
                    },
                );
            }
            let inlines = raw_inline
                .as_ref()
                .map(|ic| lower_inline_content(tree, source, ic))
                .unwrap_or_default();
            blocks.push(TypesetBlock {
                source_span: span,
                start_line,
                label,
                adornments: Vec::new(),
                kind: TypesetBlockKind::Heading {
                    level,
                    slug,
                    inlines,
                },
            });
        }
        SyntaxKind::Paragraph => {
            let inlines = child_of_kind(node, SyntaxKind::InlineContent)
                .as_ref()
                .map(|ic| lower_inline_content(tree, source, ic))
                .unwrap_or_default();
            blocks.push(TypesetBlock {
                source_span: span,
                start_line,
                label: None,
                adornments: Vec::new(),
                kind: TypesetBlockKind::Paragraph { inlines },
            });
        }
        SyntaxKind::MathBlock => {
            let body = child_of_kind(node, SyntaxKind::MathBody)
                .map(|b| text_without_prefixes(source, &b))
                .unwrap_or_default();
            let (clean_latex, label) = extract_latex_label(body.trim());
            let number = label.as_ref().map(|_| counters.next_equation());
            let mut adornments = Vec::new();
            if let Some(ref num) = number {
                adornments.push(SynthesizedAdornment {
                    text: num.clone(),
                    placement: AdornmentPlacement::Trailing,
                });
            }
            if let Some(ref lbl) = label {
                cross_refs.insert(
                    lbl.clone(),
                    CrossRefTarget {
                        label: lbl.clone(),
                        display: number.clone().unwrap_or_else(|| lbl.clone()),
                        source_span: span.clone(),
                    },
                );
            }
            blocks.push(TypesetBlock {
                source_span: span,
                start_line,
                label,
                adornments,
                kind: TypesetBlockKind::MathBlock {
                    latex: clean_latex,
                    number,
                },
            });
        }
        SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock => {
            let language = child_of_kind(node, SyntaxKind::InfoString)
                .map(|info| {
                    text_without_prefixes(source, &info)
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_owned()
                })
                .unwrap_or_default();
            let code = child_of_kind(node, SyntaxKind::CodeBody)
                .map(|b| text_without_prefixes(source, &b))
                .unwrap_or_else(|| source.slice(range.clone()).into_owned());
            blocks.push(TypesetBlock {
                source_span: span,
                start_line,
                label: None,
                adornments: Vec::new(),
                kind: TypesetBlockKind::CodeBlock { language, code },
            });
        }
        SyntaxKind::BlockQuote | SyntaxKind::Callout => {
            let body = text_without_prefixes(source, node).trim().to_owned();
            blocks.push(TypesetBlock {
                source_span: span,
                start_line,
                label: None,
                adornments: Vec::new(),
                kind: TypesetBlockKind::BlockQuote { body },
            });
        }
        SyntaxKind::List => {
            let raw = source.slice(range.clone());
            let ordered = raw
                .trim_start()
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_digit());
            let items: Vec<String> = node
                .child_nodes()
                .filter(|c| c.kind() == SyntaxKind::ListItem)
                .map(|item| text_without_prefixes(source, &item).trim().to_owned())
                .collect();
            blocks.push(TypesetBlock {
                source_span: span,
                start_line,
                label: None,
                adornments: Vec::new(),
                kind: TypesetBlockKind::List { ordered, items },
            });
        }
        SyntaxKind::Table => {
            let (headers, rows) = extract_table_cells(node, source);
            blocks.push(TypesetBlock {
                source_span: span,
                start_line,
                label: None,
                adornments: Vec::new(),
                kind: TypesetBlockKind::Table { headers, rows },
            });
        }
        SyntaxKind::ThematicBreak => {
            blocks.push(TypesetBlock {
                source_span: span,
                start_line,
                label: None,
                adornments: Vec::new(),
                kind: TypesetBlockKind::ThematicBreak,
            });
        }
        _ => {
            let raw = source.slice(range).trim().to_owned();
            if !raw.is_empty() {
                blocks.push(TypesetBlock {
                    source_span: span.clone(),
                    start_line,
                    label: None,
                    adornments: Vec::new(),
                    kind: TypesetBlockKind::Paragraph {
                        inlines: vec![TypesetInline::Text {
                            text: raw,
                            source_span: span,
                        }],
                    },
                });
            }
        }
    }
}

fn line_number_at_byte(source: &(impl TextSource + ?Sized), byte: usize) -> usize {
    let clamped = byte.min(source.len());
    let prefix =
        source.slice(pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::new(clamped));
    prefix.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1
}

fn heading_level(node: &RedNode, source: &(impl TextSource + ?Sized)) -> u8 {
    let raw = source.slice(node.range());
    let hashes = raw.trim_start().bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        return hashes as u8;
    }
    if raw
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| l.trim_start().starts_with('-'))
    {
        return 2;
    }
    1
}

fn split_trailing_label(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if let Some(open) = trimmed.rfind("{#")
        && trimmed.ends_with('}')
    {
        let label = trimmed[open + 2..trimmed.len() - 1].trim();
        if !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_'))
        {
            return (trimmed[..open].trim().to_owned(), Some(label.to_owned()));
        }
    }
    (trimmed.to_owned(), None)
}

fn extract_latex_label(latex: &str) -> (String, Option<String>) {
    if let Some(pos) = latex.find("\\label{")
        && let Some(rel_end) = latex[pos + 7..].find('}')
    {
        let lbl = latex[pos + 7..pos + 7 + rel_end].trim().to_owned();
        let mut cleaned = String::with_capacity(latex.len());
        cleaned.push_str(&latex[..pos]);
        cleaned.push_str(&latex[pos + 8 + rel_end..]);
        return (cleaned.trim().to_owned(), (!lbl.is_empty()).then_some(lbl));
    }
    (latex.to_owned(), None)
}

fn extract_table_cells(
    table: &RedNode,
    source: &(impl TextSource + ?Sized),
) -> (Vec<String>, Vec<Vec<String>>) {
    let mut headers = Vec::new();
    let mut rows = Vec::new();
    for child in table.child_nodes() {
        match child.kind() {
            SyntaxKind::TableHeaderRow => {
                headers = child
                    .child_nodes()
                    .filter(|c| c.kind() == SyntaxKind::TableCell)
                    .map(|c| text_without_prefixes(source, &c).trim().to_owned())
                    .collect();
            }
            SyntaxKind::TableBodyRow => {
                let cells: Vec<String> = child
                    .child_nodes()
                    .filter(|c| c.kind() == SyntaxKind::TableCell)
                    .map(|c| text_without_prefixes(source, &c).trim().to_owned())
                    .collect();
                if !cells.is_empty() {
                    rows.push(cells);
                }
            }
            _ => {}
        }
    }
    (headers, rows)
}

fn lower_inline_content(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    inline_node: &RedNode,
) -> Vec<TypesetInline> {
    let resolved = tree.inline(source, inline_node);
    lower_inline_children(&resolved, source)
}

fn lower_inline_children(
    node: &RedNode,
    source: &(impl TextSource + ?Sized),
) -> Vec<TypesetInline> {
    let mut out = Vec::new();
    for elem in node.children() {
        match elem {
            RedElement::Token(tok) => {
                let r = tok.range();
                let span = r.start.get()..r.end.get();
                if tok.kind() == TokenKind::LineEnding {
                    out.push(TypesetInline::SoftBreak);
                } else {
                    let s = source.slice(r).into_owned();
                    if !s.is_empty() {
                        push_text_inline(&mut out, s, span);
                    }
                }
            }
            RedElement::Node(child) => {
                let r = child.range();
                let span = r.start.get()..r.end.get();
                match child.kind() {
                    SyntaxKind::OpenDelim
                    | SyntaxKind::CloseDelim
                    | SyntaxKind::OpenMathDelim
                    | SyntaxKind::CloseMathDelim
                    | SyntaxKind::ContainerPrefix => {}
                    SyntaxKind::Strong => out.push(TypesetInline::Strong {
                        children: lower_inline_children(&child, source),
                        source_span: span,
                    }),
                    SyntaxKind::Emphasis => out.push(TypesetInline::Emphasis {
                        children: lower_inline_children(&child, source),
                        source_span: span,
                    }),
                    SyntaxKind::Strikethrough => out.push(TypesetInline::Strikethrough {
                        children: lower_inline_children(&child, source),
                        source_span: span,
                    }),
                    SyntaxKind::CodeSpan => {
                        let raw = source.slice(r);
                        let trimmed = raw.trim_matches('`').trim().to_owned();
                        out.push(TypesetInline::Code {
                            code: trimmed,
                            source_span: span,
                        });
                    }
                    SyntaxKind::InlineMath => {
                        let latex = child_of_kind(&child, SyntaxKind::MathBody)
                            .map(|b| text_without_prefixes(source, &b))
                            .unwrap_or_default();
                        out.push(TypesetInline::Math {
                            latex,
                            source_span: span,
                        });
                    }
                    SyntaxKind::Link => {
                        let dest = child_of_kind(&child, SyntaxKind::Destination)
                            .map(|d| text_without_prefixes(source, &d))
                            .unwrap_or_default();
                        let children = child_of_kind(&child, SyntaxKind::LinkText)
                            .map(|l| lower_inline_children(&l, source))
                            .unwrap_or_default();
                        out.push(TypesetInline::Link {
                            children,
                            destination: dest,
                            source_span: span,
                        });
                    }
                    SyntaxKind::Image => {
                        let dest = child_of_kind(&child, SyntaxKind::Destination)
                            .map(|d| text_without_prefixes(source, &d))
                            .unwrap_or_default();
                        let alt = child_of_kind(&child, SyntaxKind::LinkText)
                            .map(|l| text_without_prefixes(source, &l))
                            .unwrap_or_default();
                        out.push(TypesetInline::Image {
                            alt,
                            destination: dest,
                            source_span: span,
                        });
                    }
                    _ => out.extend(lower_inline_children(&child, source)),
                }
            }
        }
    }
    out
}

fn push_text_inline(out: &mut Vec<TypesetInline>, s: String, span: Range<usize>) {
    if let Some(TypesetInline::Text { text, source_span }) = out.last_mut()
        && source_span.end == span.start
    {
        text.push_str(&s);
        source_span.end = span.end;
        return;
    }
    out.push(TypesetInline::Text {
        text: s,
        source_span: span,
    });
}

fn resolve_cross_refs_in_inlines(
    inlines: &mut Vec<TypesetInline>,
    cross_refs: &BTreeMap<String, CrossRefTarget>,
) {
    let old = std::mem::take(inlines);
    for item in old {
        match item {
            TypesetInline::Text { text, source_span } => {
                split_at_refs(&text, source_span.start, cross_refs, inlines);
            }
            TypesetInline::Strong {
                mut children,
                source_span,
            } => {
                resolve_cross_refs_in_inlines(&mut children, cross_refs);
                inlines.push(TypesetInline::Strong {
                    children,
                    source_span,
                });
            }
            TypesetInline::Emphasis {
                mut children,
                source_span,
            } => {
                resolve_cross_refs_in_inlines(&mut children, cross_refs);
                inlines.push(TypesetInline::Emphasis {
                    children,
                    source_span,
                });
            }
            TypesetInline::Strikethrough {
                mut children,
                source_span,
            } => {
                resolve_cross_refs_in_inlines(&mut children, cross_refs);
                inlines.push(TypesetInline::Strikethrough {
                    children,
                    source_span,
                });
            }
            TypesetInline::Link {
                mut children,
                destination,
                source_span,
            } => {
                resolve_cross_refs_in_inlines(&mut children, cross_refs);
                inlines.push(TypesetInline::Link {
                    children,
                    destination,
                    source_span,
                });
            }
            other => inlines.push(other),
        }
    }
}

fn split_at_refs(
    text: &str,
    base_offset: usize,
    cross_refs: &BTreeMap<String, CrossRefTarget>,
    out: &mut Vec<TypesetInline>,
) {
    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'@' && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let mut end = i + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b':' | b'-' | b'_'))
            {
                end += 1;
            }
            let candidate = &text[i + 1..end];
            if let Some(target) = cross_refs.get(candidate) {
                if i > cursor {
                    out.push(TypesetInline::Text {
                        text: text[cursor..i].to_owned(),
                        source_span: (base_offset + cursor)..(base_offset + i),
                    });
                }
                out.push(TypesetInline::CrossRef {
                    label: target.label.clone(),
                    resolved_text: target.display.clone(),
                    source_span: (base_offset + i)..(base_offset + end),
                });
                cursor = end;
                i = end;
                continue;
            }
        }
        i += 1;
    }
    if cursor < text.len() {
        out.push(TypesetInline::Text {
            text: text[cursor..].to_owned(),
            source_span: (base_offset + cursor)..(base_offset + text.len()),
        });
    }
}
