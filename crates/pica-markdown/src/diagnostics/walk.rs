//! The walk over the blocks of a document that dispatches to the analysers.

use std::cell::Cell;

use pica_buffer::{BufferOffset, TextSource};

use super::cache::{BlockAnalysis, NewlineStyle};
use super::facts::{Ctx, Definition, Facts, key_of};
use super::{Diagnostic, agent_doc_rules, agent_rules, duplicates, html, inline, table, unclosed};
use crate::cst::{child_of_kind, footnote_id, text_without_prefixes};
use crate::red::RedNode;
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// Runs every analyser over the document and returns the diagnostics in no
/// particular order.
pub(super) fn analyse_document<S: TextSource + ?Sized>(
    tree: &SyntaxTree,
    source: &S,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<Diagnostic>> {
    let mut out = Vec::new();
    let mut facts = Facts::default();
    let first_line_ending = tree.first_line_ending(source);
    let newline = NewlineStyle::of(first_line_ending);
    let block_count = tree.top_level_count();
    let cache = tree.diagnostic_cache();
    let reuse = cache.use_block_entries(block_count);
    let mut restart = 0;
    let mut restart_offset = BufferOffset::ZERO;
    for (index, block) in tree.root().child_nodes().enumerate() {
        if cancelled() {
            return None;
        }
        let owning = block.range();
        // Update this even for a cache hit: a reused non-clean block still
        // depends on the most recent clean block before it.
        if tree.top_level_clean(index).unwrap_or(false) {
            restart = index;
            restart_offset = owning.start;
        }
        let cached = reuse
            .then(|| cache.get(block.green(), tree.reference_epoch(), newline, owning.start))
            .flatten();
        let analysis = if let Some(cached) = cached {
            cached
        } else {
            let ctx = Ctx {
                tree,
                source,
                owning: owning.clone(),
                first_line_ending,
                inline_fix_restart: restart,
                inline_fix_restart_offset: restart_offset,
                inline_fix_block_budget: Cell::new(inline::BLOCK_VERIFY_BUDGET),
            };
            let mut analysis = BlockAnalysis::default();
            if !walk_block(
                &ctx,
                block.clone(),
                &mut analysis.diagnostics,
                &mut analysis.facts,
                cancelled,
            ) {
                return None;
            }
            if reuse {
                cache.insert(
                    block.green(),
                    tree.reference_epoch(),
                    newline,
                    owning.start,
                    &analysis,
                );
            }
            analysis
        };
        out.extend(analysis.diagnostics);
        facts.extend(analysis.facts);
    }
    if cancelled() {
        return None;
    }
    duplicates::analyse(&facts, &mut out);
    let ends_with_eol = document_ends_with_eol(tree);
    agent_doc_rules::analyse_document_facts(
        source,
        first_line_ending,
        ends_with_eol,
        &facts,
        &mut out,
    );
    (!cancelled()).then_some(out)
}

fn document_ends_with_eol(tree: &SyntaxTree) -> bool {
    let Some(mut node) = tree.root().child_nodes().last() else {
        return true;
    };
    loop {
        match node.children().last() {
            Some(crate::red::RedElement::Token(tok)) => {
                return tok.kind() == crate::syntax_kind::TokenKind::LineEnding;
            }
            Some(crate::red::RedElement::Node(child)) => node = child,
            None => return false,
        }
    }
}

/// Visits the nodes of one top-level block in document order. Literal
/// blocks (code, math, frontmatter, HTML) are analysed as a whole and never
/// entered, so nothing is derived from their bodies.
fn walk_block<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    block: RedNode,
    out: &mut Vec<Diagnostic>,
    facts: &mut Facts,
    cancelled: &dyn Fn() -> bool,
) -> bool {
    let mut stack = vec![block];
    while let Some(node) = stack.pop() {
        if cancelled() {
            return false;
        }
        match node.kind() {
            SyntaxKind::FencedCodeBlock => {
                out.extend(unclosed::analyse(ctx, &node));
                agent_doc_rules::record_fence(ctx, &node, facts);
                continue;
            }
            SyntaxKind::MathBlock | SyntaxKind::Frontmatter => {
                out.extend(unclosed::analyse(ctx, &node));
                continue;
            }
            SyntaxKind::HtmlBlock => {
                out.extend(html::analyse_node(ctx, &node));
                agent_doc_rules::record_html_fold_markers(ctx, &node, facts);
                continue;
            }
            SyntaxKind::Paragraph => {
                agent_doc_rules::record_directive_fold_markers(ctx, &node, facts);
            }
            SyntaxKind::Heading => {
                if node
                    .parent()
                    .is_some_and(|parent| parent.kind() == SyntaxKind::Document)
                {
                    agent_doc_rules::record_heading(ctx, &node, facts);
                }
            }
            SyntaxKind::InlineContent => {
                inline::analyse(ctx, &node, out, facts);
                continue;
            }
            SyntaxKind::LinkReferenceDefinition => {
                record_link_definition(ctx, &node, facts);
                agent_rules::analyse_link_def_destination(ctx, &node, out);
                continue;
            }
            SyntaxKind::FootnoteDefinition => record_footnote_definition(ctx, &node, facts),
            SyntaxKind::Table => out.extend(table::analyse(ctx, &node)),
            _ => {}
        }
        let children: Vec<RedNode> = node.child_nodes().collect();
        stack.extend(children.into_iter().rev());
    }
    !cancelled()
}

fn record_link_definition<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    node: &RedNode,
    facts: &mut Facts,
) {
    let Some(label_node) = child_of_kind(node, SyntaxKind::RefLabel) else {
        return;
    };
    let text = text_without_prefixes(ctx.source, &label_node);
    let label = text
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(&text);
    if let Some(key) = key_of(label) {
        facts.links.push(Definition {
            key,
            label: label.to_owned(),
            span: label_node.range(),
            owning: ctx.owning.clone(),
        });
    }
}

fn record_footnote_definition<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    node: &RedNode,
    facts: &mut Facts,
) {
    let Some(marker) = child_of_kind(node, SyntaxKind::FootnoteMarker) else {
        return;
    };
    let Some(id) = footnote_id(ctx.source, &marker) else {
        return;
    };
    if let Some(key) = key_of(&id) {
        facts.footnotes.push(Definition {
            key,
            label: id,
            span: marker.range(),
            owning: ctx.owning.clone(),
        });
    }
}
