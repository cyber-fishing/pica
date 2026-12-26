//! Incremental CST metadata reuse and single-block in-place byte-range rebasing
//! for [`CachedDocMetadata`].

use std::rc::Rc;

use pica_buffer::TextSource as _;
use pica_markdown::SyntaxKind;

/// Returns `Some(meta)` when incremental CST diff guarantees that position-bearing
/// metadata cached in [`crate::state::CachedDocMetadata`] can either be reused
/// verbatim or cheaply rebased in `O(headings)` without rescanning the document.
///
/// Covers two fast paths:
/// 1. **Untouched suffix/prefix**: no heading section, `<details>`, math block,
///    footnote, glossary block/term ref, or custom block is affected.
/// 2. **Single-block in-place typing**: editing inside one safe leaf block
///    (`Paragraph`, `FencedCodeBlock`, `IndentedCodeBlock`, `Table`) whose
///    `top_level_kind` did not change, preserving `math_block_numbers` (keyed by
///    `block_index`) and shifting affected `heading_sections` byte ranges by `delta`.
pub(in crate::view) fn try_reuse_doc_meta(
    prev_syntax: &pica_markdown::SyntaxTree,
    new_syntax: &pica_markdown::SyntaxTree,
    new_text: &pica_buffer::Rope,
    meta: &crate::state::CachedDocMetadata,
) -> Option<crate::state::CachedDocMetadata> {
    if prev_syntax.reference_epoch() != new_syntax.reference_epoch() {
        return None;
    }
    if !meta.glossary.footnotes.is_empty()
        || !meta.glossary.blocks.is_empty()
        || !meta.glossary.term_refs.is_empty()
        || !meta.custom_blocks.is_empty()
        || !meta.protected_ranges.is_empty()
    {
        return None;
    }
    let change = new_syntax.changed_blocks_since(prev_syntax.id())?;
    // A paste, replace-all or history jump can invalidate most blocks.
    // Proving reuse with a tree seek per block then costs more than the
    // normal marker scans. Keep this check local, including on long lines.
    if change.old.len() > 64 || change.new.len() > 64 {
        return None;
    }
    let has_custom_block_rules = !meta.compiled_custom_syntax.block_rules().is_empty();
    let has_custom_inline_rules = !meta.compiled_custom_syntax.inline_rules().is_empty();

    let is_safe_leaf = |kind: Option<SyntaxKind>| {
        matches!(
            kind,
            Some(
                SyntaxKind::Paragraph
                    | SyntaxKind::BlankLines
                    | SyntaxKind::Heading
                    | SyntaxKind::ThematicBreak
                    | SyntaxKind::FencedCodeBlock
                    | SyntaxKind::IndentedCodeBlock
                    | SyntaxKind::Table
            )
        )
    };

    let block_is_clean = |idx: usize, inspected: &mut usize| -> bool {
        let kind = new_syntax.top_level_kind(idx);
        if !is_safe_leaf(kind) {
            return false;
        }
        if has_custom_inline_rules
            && matches!(
                kind,
                Some(SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock)
            )
        {
            return false;
        }
        if matches!(
            kind,
            Some(SyntaxKind::Paragraph | SyntaxKind::Heading | SyntaxKind::Table)
        ) && let Some(range) = new_syntax.top_level_range(idx)
        {
            *inspected += range.end.bytes_since(range.start);
            if *inspected > 128 * 1024 {
                return false;
            }
            let raw = new_text.slice(range);
            if kind == Some(SyntaxKind::Paragraph) && raw.contains("*[") {
                return false;
            }
            if raw.contains("[[") {
                return false;
            }
            if has_custom_block_rules
                && matches!(kind, Some(SyntaxKind::Paragraph | SyntaxKind::Heading))
                && raw.contains(":::")
            {
                return false;
            }
            if has_custom_inline_rules
                && raw
                    .bytes()
                    .any(|b| matches!(b, b'`' | b'$' | b'<' | b'\\' | b'@' | b':' | b'.'))
            {
                return false;
            }
        }
        true
    };

    // Fast path 1: neither <details> nor heading sections nor math block numbers overlap.
    let no_heading_or_details_overlap = meta
        .html_details_blocks
        .last()
        .is_none_or(|last| change.old.start > last.end_block_index)
        && meta
            .heading_sections
            .last()
            .is_none_or(|last| change.old.start > last.end_block_index)
        && meta.math_block_numbers.is_empty();
    if no_heading_or_details_overlap {
        if change
            .old
            .clone()
            .any(|idx| !is_safe_leaf(prev_syntax.top_level_kind(idx)))
        {
            return None;
        }
        let mut inspected = 0;
        if change
            .new
            .clone()
            .any(|idx| !block_is_clean(idx, &mut inspected))
        {
            return None;
        }
        return Some(meta.clone());
    }

    // Fast path 2: same-length in-place typing window across non-heading, non-math
    // leaf blocks (including adjacent `BlankLines` pulled in by `SyntaxTree::reparse`).
    // Rebase heading section byte ranges in O(headings) while preserving block-index-keyed
    // math numbering tables and `content_block_count` verbatim.
    if change.old.is_empty() || change.old != change.new || !meta.html_details_blocks.is_empty() {
        return None;
    }
    let mut inspected = 0;
    for idx in change.old.clone() {
        let prev_kind = prev_syntax.top_level_kind(idx);
        let new_kind = new_syntax.top_level_kind(idx);
        if prev_kind != new_kind
            || !matches!(
                new_kind,
                Some(
                    SyntaxKind::BlankLines
                        | SyntaxKind::Paragraph
                        | SyntaxKind::FencedCodeBlock
                        | SyntaxKind::IndentedCodeBlock
                        | SyntaxKind::Table
                )
            )
        {
            return None;
        }
        if new_kind != Some(SyntaxKind::BlankLines) {
            if let Some(range) = new_syntax.top_level_range(idx) {
                if range.end.bytes_since(range.start) > 128 * 1024 {
                    return None;
                }
                let raw = new_text.slice(range);
                if raw.contains("$$") || raw.contains("\\[") {
                    return None;
                }
            }
            if !block_is_clean(idx, &mut inspected) {
                return None;
            }
        }
    }

    let edit_lo = change.old.start;
    let edit_hi = change.old.end - 1;
    let prev_len = prev_syntax.root().range().end.get();
    let new_len = new_syntax.root().range().end.get();
    let delta = new_len as isize - prev_len as isize;
    if delta == 0 || meta.heading_sections.is_empty() {
        return Some(meta.clone());
    }
    let shift = |v: usize| -> usize { (v as isize + delta).max(0) as usize };
    let mut rebased = (*meta.heading_sections).clone();
    for sec in &mut rebased {
        if sec.heading_block_index > edit_hi {
            sec.heading_byte_range =
                shift(sec.heading_byte_range.start)..shift(sec.heading_byte_range.end);
            sec.body_byte_range = shift(sec.body_byte_range.start)..shift(sec.body_byte_range.end);
        } else if sec.end_block_index >= edit_lo {
            sec.body_byte_range.end = shift(sec.body_byte_range.end).max(sec.body_byte_range.start);
        }
    }
    let mut next_meta = meta.clone();
    next_meta.heading_sections = Rc::new(rebased);
    Some(next_meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_buffer::{BufferOffset, InputEdit, Rope};
    use pica_markdown::{
        CompiledSyntaxRules, CustomSyntaxRuleSet, DialectFlags, GlossaryIndex, SyntaxTree,
    };
    use std::collections::BTreeMap;

    #[test]
    fn heading_and_math_doc_reuses_doc_meta_on_paragraph_typing() {
        let src =
            "# Heading 1\n\nAlpha paragraph.\n\n$$\nx^2\n$$\n\n## Heading 2\n\nBeta paragraph.\n";
        let prev_rope = Rope::from(src);
        let prev_tree = SyntaxTree::parse(&prev_rope, DialectFlags::pica());
        let mut math_nums = BTreeMap::new();
        math_nums.insert(4usize, "(1)".to_owned());
        let meta = crate::state::CachedDocMetadata {
            ws_glossary_len: 0,
            glossary: Rc::new(GlossaryIndex::default()),
            glossary_base_sig: 0,
            math_block_numbers: Rc::new(math_nums),
            math_num_sig: 1,
            custom_syntax_sig: 0,
            compiled_custom_syntax: Rc::new(CompiledSyntaxRules::compile(
                &CustomSyntaxRuleSet::default(),
            )),
            custom_blocks: Rc::new(Vec::new()),
            protected_ranges: Rc::new(Vec::new()),
            html_details_blocks: Rc::new(Vec::new()),
            heading_sections: Rc::new(crate::section_fold::scan_heading_sections(
                &prev_tree, &prev_rope,
            )),
        };

        let insert_at = src.find("paragraph.").unwrap();
        let inserted = "extended ";
        let mut new_rope = prev_rope.clone();
        new_rope
            .replace(
                BufferOffset::new(insert_at)..BufferOffset::new(insert_at),
                inserted,
            )
            .unwrap();
        let new_tree = prev_tree.reparse(
            &new_rope,
            InputEdit {
                start: BufferOffset::new(insert_at),
                old_end: BufferOffset::new(insert_at),
                new_end: BufferOffset::new(insert_at + inserted.len()),
            },
        );
        let reused = try_reuse_doc_meta(&prev_tree, &new_tree, &new_rope, &meta)
            .expect("in-place paragraph typing in heading+math doc must reuse doc_meta");
        let fresh = crate::section_fold::scan_heading_sections(&new_tree, &new_rope);
        assert_eq!(*reused.heading_sections, fresh);
        assert_eq!(*reused.math_block_numbers, *meta.math_block_numbers);
    }
}
