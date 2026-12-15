//! Pure-Rust CST-driven glossary export transformations for Markdown and HTML
//! across all three [`GlossaryExportMode`] modes (`Plain`, `Footnotes`, `Appendix`).
//!
//! Never uses regex or a second Markdown parser: every edit range is derived
//! strictly from Pica's lossless `pica-markdown` CST so code blocks, inline
//! code, math spans, frontmatter, links, and formatting remain untouched.

use std::collections::HashSet;
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::cst::term_ref_parts;
use pica_markdown::{
    DialectFlags, GlossaryEntry, GlossaryIndex, GlossarySource, HtmlOptions, RedElement, RedNode,
    SyntaxKind, SyntaxTree, normalize_label, render_html,
};

use crate::ast::{GlossaryExportMode, contains_cjk};

/// Exports a Markdown document with glossary annotations (`[[term:...]]`,
/// `*[Term]: Definition`, and workspace/global vault terms) transformed
/// according to `mode`.
///
/// - [`GlossaryExportMode::Plain`]: strips `[[term:...]]` and `*[Term]:`
///   blocks cleanly, leaving natural prose.
/// - [`GlossaryExportMode::Footnotes`]: replaces referenced terms with standard
///   Markdown footnotes (`[^g1]` + `[^g1]: **Term** — Summary`) using
///   collision-free footnote labels.
/// - [`GlossaryExportMode::Appendix`]: strips explicit syntax to clean prose
///   and appends a `## 本篇名词解释` / `## Glossary` section for referenced terms.
#[must_use]
pub fn export_markdown_with_glossary(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    workspace_entries: &[GlossaryEntry],
    mode: GlossaryExportMode,
) -> String {
    let full = source
        .slice(BufferOffset::ZERO..BufferOffset::new(source.len()))
        .into_owned();
    let index = if tree.dialect().glossary {
        GlossaryIndex::extract(tree, source, workspace_entries)
    } else {
        GlossaryIndex::default()
    };

    let existing_footnotes: HashSet<String> = index.footnotes.keys().cloned().collect();

    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut referenced: Vec<usize> = Vec::new();
    let mut seen_ref: HashSet<usize> = HashSet::new();
    let mut footnote_ids: Vec<(String, usize)> = Vec::new();
    let mut next_fn_num = 1_usize;

    let mut alloc_footnote_id = |entry_index: usize| -> String {
        loop {
            let candidate = format!("g{next_fn_num}");
            next_fn_num += 1;
            if !existing_footnotes.contains(&normalize_label(&candidate)) {
                footnote_ids.push((candidate.clone(), entry_index));
                return candidate;
            }
        }
    };

    // 1. Remove pure `*[Term]: Definition` paragraph blocks cleanly.
    for block in &index.blocks {
        let start = block.range.start.get();
        let mut end = block.range.end.get().min(full.len());
        // Collapse one trailing blank line right after the removed glossary block.
        if let Some(rest) = full.get(end..) {
            if rest.starts_with("\r\n") {
                end += 2;
            } else if rest.starts_with('\n') {
                end += 1;
            }
        }
        edits.push((start..end, String::new()));
    }

    // 2. Walk inline content in document order to rewrite `[[term:...]]` and
    //    record / footnote matched prose terms (skipping code, math, HTML, frontmatter).
    let mut inline_roots: Vec<(RedNode, bool, bool)> = Vec::new();
    collect_inline_contents(&tree.root(), &index, false, false, &mut inline_roots);
    inline_roots.sort_by_key(|(node, _, _)| node.range().start);

    for (content_node, suppress_auto, in_footnote) in inline_roots {
        let resolved = tree.inline(source, &content_node);
        walk_inline_for_markdown(
            source,
            &resolved,
            &index,
            mode,
            suppress_auto,
            !in_footnote && !suppress_auto,
            &mut edits,
            &mut referenced,
            &mut seen_ref,
            &mut alloc_footnote_id,
        );
    }

    // 3. Apply non-overlapping edits in reverse byte order.
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = full;
    let mut last_start = usize::MAX;
    for (range, replacement) in edits {
        if range.end <= last_start && range.end <= out.len() && range.start <= range.end {
            out.replace_range(range.clone(), &replacement);
            last_start = range.start;
        }
    }

    // Trim excessive trailing blank lines left by removed `*[Term]:` blocks.
    let had_trailing_nl = out.ends_with('\n');
    while out.ends_with("\n\n\n") {
        out.pop();
    }
    let trimmed_end = out.trim_end_matches(['\n', '\r']).to_owned();
    out = trimmed_end;
    if had_trailing_nl && !out.is_empty() {
        out.push('\n');
    }

    // 4. Append footnotes or appendix section if requested.
    match mode {
        GlossaryExportMode::Plain => {}
        GlossaryExportMode::Footnotes => {
            if !footnote_ids.is_empty() {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                for (label, idx) in footnote_ids {
                    if let Some(entry) = index.entries.get(idx) {
                        out.push_str(&format!(
                            "[^{label}]: **{}** — {}\n",
                            entry.term, entry.definition
                        ));
                    }
                }
            }
        }
        GlossaryExportMode::Appendix => {
            let mut appendix_indices = referenced;
            for (idx, entry) in index.entries.iter().enumerate() {
                if entry.source == GlossarySource::Document && !seen_ref.contains(&idx) {
                    appendix_indices.push(idx);
                }
            }
            if !appendix_indices.is_empty() {
                let has_cjk = appendix_indices.iter().any(|&idx| {
                    index
                        .entries
                        .get(idx)
                        .is_some_and(|e| contains_cjk(&e.term) || contains_cjk(&e.definition))
                });
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                if has_cjk {
                    out.push_str("## 本篇名词解释\n\n");
                } else {
                    out.push_str("## Glossary\n\n");
                }
                for idx in appendix_indices {
                    if let Some(entry) = index.entries.get(idx) {
                        if has_cjk {
                            out.push_str(&format!("- **{}**：{}\n", entry.term, entry.definition));
                        } else {
                            out.push_str(&format!("- **{}**: {}\n", entry.term, entry.definition));
                        }
                    }
                }
            }
        }
    }

    out
}

/// Renders a standalone HTML fragment with glossary handling matching `mode`
/// (`Plain`, `Footnotes`, or `Appendix`), using only Pica's CST HTML renderer.
#[must_use]
pub fn export_html_with_glossary(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    workspace_entries: &[GlossaryEntry],
    mode: GlossaryExportMode,
) -> String {
    let transformed_md = export_markdown_with_glossary(tree, source, workspace_entries, mode);
    let rope = Rope::from(transformed_md.as_str());
    let mut dialect = DialectFlags::pica();
    // Glossary syntax has already been lowered according to `mode`.
    dialect.glossary = false;
    let transformed_tree = SyntaxTree::parse(&rope, dialect);
    render_html(&transformed_tree, &rope, HtmlOptions::default())
}

fn collect_inline_contents(
    node: &RedNode,
    index: &GlossaryIndex,
    in_heading: bool,
    in_footnote: bool,
    out: &mut Vec<(RedNode, bool, bool)>,
) {
    match node.kind() {
        SyntaxKind::Paragraph if index.is_glossary_block_range(&node.range()) => {}
        SyntaxKind::InlineContent => out.push((node.clone(), in_heading, in_footnote)),
        SyntaxKind::Heading => {
            for child in node.child_nodes() {
                collect_inline_contents(&child, index, true, in_footnote, out);
            }
        }
        SyntaxKind::FootnoteDefinition => {
            for child in node.child_nodes() {
                collect_inline_contents(&child, index, in_heading, true, out);
            }
        }
        SyntaxKind::FencedCodeBlock
        | SyntaxKind::IndentedCodeBlock
        | SyntaxKind::MathBlock
        | SyntaxKind::HtmlBlock
        | SyntaxKind::Frontmatter
        | SyntaxKind::LinkReferenceDefinition => {}
        _ => {
            for child in node.child_nodes() {
                collect_inline_contents(&child, index, in_heading, in_footnote, out);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_inline_for_markdown(
    source: &(impl TextSource + ?Sized),
    node: &RedNode,
    index: &GlossaryIndex,
    mode: GlossaryExportMode,
    suppress_auto: bool,
    allow_footnote: bool,
    edits: &mut Vec<(Range<usize>, String)>,
    referenced: &mut Vec<usize>,
    seen_ref: &mut HashSet<usize>,
    alloc_footnote_id: &mut impl FnMut(usize) -> String,
) {
    let children: Vec<RedElement> = node.children().collect();
    let mut text_run = String::new();
    let mut text_run_start: Option<usize> = None;
    let mut text_run_end = 0_usize;

    let flush_text_run =
        |text_run: &mut String,
         text_run_start: &mut Option<usize>,
         edits: &mut Vec<(Range<usize>, String)>,
         referenced: &mut Vec<usize>,
         seen_ref: &mut HashSet<usize>,
         alloc_footnote_id: &mut dyn FnMut(usize) -> String| {
            if let Some(base) = text_run_start.take() {
                let chunk = std::mem::take(text_run);
                if !suppress_auto && !index.entries.is_empty() && mode != GlossaryExportMode::Plain
                {
                    for m in index.find_term_matches(&chunk) {
                        if mode == GlossaryExportMode::Footnotes {
                            if allow_footnote && seen_ref.insert(m.entry_index) {
                                referenced.push(m.entry_index);
                                let label = alloc_footnote_id(m.entry_index);
                                let insert_at = base + m.end;
                                edits.push((insert_at..insert_at, format!("[^{label}]")));
                            }
                        } else if seen_ref.insert(m.entry_index) {
                            referenced.push(m.entry_index);
                        }
                    }
                }
            }
        };

    for child in children {
        match child {
            RedElement::Token(tok) => {
                let r = tok.range();
                let s = source.slice(r.clone());
                if let Some(end) = text_run_start.map(|_| text_run_end)
                    && r.start.get() != end
                {
                    flush_text_run(
                        &mut text_run,
                        &mut text_run_start,
                        edits,
                        referenced,
                        seen_ref,
                        alloc_footnote_id,
                    );
                }
                if text_run_start.is_none() {
                    text_run_start = Some(r.start.get());
                }
                text_run.push_str(&s);
                text_run_end = r.end.get();
            }
            RedElement::Node(inner) => {
                flush_text_run(
                    &mut text_run,
                    &mut text_run_start,
                    edits,
                    referenced,
                    seen_ref,
                    alloc_footnote_id,
                );
                match inner.kind() {
                    SyntaxKind::TermRef => {
                        let r = inner.range();
                        if let Some(parts) = term_ref_parts(source, &inner) {
                            let replacement = match (mode, index.lookup(&parts.term)) {
                                (GlossaryExportMode::Plain, _) => parts.display,
                                (GlossaryExportMode::Footnotes, Some((idx, _))) => {
                                    if allow_footnote && seen_ref.insert(idx) {
                                        referenced.push(idx);
                                        let label = alloc_footnote_id(idx);
                                        format!("{}[^{label}]", parts.display)
                                    } else {
                                        parts.display
                                    }
                                }
                                (GlossaryExportMode::Appendix, Some((idx, _))) => {
                                    if seen_ref.insert(idx) {
                                        referenced.push(idx);
                                    }
                                    parts.display
                                }
                                (_, None) => parts.display,
                            };
                            edits.push((r.start.get()..r.end.get(), replacement));
                        }
                    }
                    SyntaxKind::CodeSpan
                    | SyntaxKind::InlineMath
                    | SyntaxKind::InlineHtml
                    | SyntaxKind::Autolink
                    | SyntaxKind::FootnoteRef => {}
                    SyntaxKind::Link | SyntaxKind::Image => {
                        walk_inline_for_markdown(
                            source,
                            &inner,
                            index,
                            mode,
                            true,
                            false,
                            edits,
                            referenced,
                            seen_ref,
                            alloc_footnote_id,
                        );
                    }
                    _ => {
                        walk_inline_for_markdown(
                            source,
                            &inner,
                            index,
                            mode,
                            suppress_auto,
                            allow_footnote,
                            edits,
                            referenced,
                            seen_ref,
                            alloc_footnote_id,
                        );
                    }
                }
            }
        }
    }

    flush_text_run(
        &mut text_run,
        &mut text_run_start,
        edits,
        referenced,
        seen_ref,
        alloc_footnote_id,
    );
}
