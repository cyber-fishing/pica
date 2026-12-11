//! Block-level structural editing commands: list toggling, blockquote
//! toggling, block template insertion (tables, code blocks, math blocks,
//! horizontal rules), and fenced code block language updates.

use std::ops::Range;

use pica_buffer::{
    Bias, BufferOffset, Rope, Selection, SelectionSet, TextEdit, TextSource, Transaction,
    UndoPolicy, transform_offset,
};
use pica_markdown::cst::fenced_code_language;
use pica_markdown::{RedNode, SyntaxKind};

use super::context::{
    Context, SegmentKind, line_segments, prefix_end, row_of, single_selection, snapped_selections,
};
use super::edit::finish;
use super::verify::Preview;
use crate::syntax_query::{ItemParts, node_chain_at};
use crate::{DocumentSession, PaneState};

/// Maximum body rows accepted by [`insert_table`].
const MAX_TABLE_ROWS: usize = 50;
/// Maximum columns accepted by [`insert_table`].
const MAX_TABLE_COLS: usize = 20;

/// Target list style for [`toggle_list`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListKind {
    Unordered,
    Ordered,
    Task,
}

/// Toggles an unordered bullet list (`- `) on the line(s) covered by the
/// selection.
///
/// If every active line is already an unordered list item, removes the bullet
/// markers. Ordered or task list items are converted in place. Refuses
/// literal/structured blocks (code blocks, math blocks, tables, HTML blocks,
/// frontmatter, thematic breaks), multi-cursors, and active IME compositions.
#[must_use]
pub fn toggle_unordered_list(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    toggle_list(session, pane, ListKind::Unordered)
}

/// Toggles an ordered list (`1. `, `2. `, ...) on the line(s) covered by the
/// selection.
///
/// If every active line is already an ordered list item, removes the numeric
/// markers. Bullet or task list items are converted in place. Refuses
/// literal/structured blocks, multi-cursors, and active IME compositions.
#[must_use]
pub fn toggle_ordered_list(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    toggle_list(session, pane, ListKind::Ordered)
}

/// Toggles a GFM task list (`- [ ] `) on the line(s) covered by the selection.
///
/// If every active line is already a task list item, removes the list and
/// checkbox markers. Bullet or ordered list items are converted in place.
/// Refuses literal/structured blocks, multi-cursors, and active IME
/// compositions.
#[must_use]
pub fn toggle_task_list(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    toggle_list(session, pane, ListKind::Task)
}

/// Toggles a Markdown blockquote (`> `) on the line(s) covered by the
/// selection.
///
/// If every touched line already carries a quote marker, removes the innermost
/// quote marker from each line; otherwise prepends `> ` (or `>` on interior
/// blank lines) to each touched line. Refuses frontmatter, multi-cursors, and
/// active IME compositions.
#[must_use]
pub fn toggle_blockquote(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let text = session.text();
    let (first_row, last_row) = touched_rows(text, selection);

    let mut rows: Vec<(Range<BufferOffset>, Option<Range<BufferOffset>>)> = Vec::new();
    for row in first_row..=last_row {
        let line = text.line_range(row)?;
        let ctx = Context::new(session, line.start);
        if ctx
            .leaf()
            .is_some_and(|leaf| leaf.kind() == SyntaxKind::Frontmatter)
        {
            return None;
        }
        let segments = line_segments(session, &line);
        let quote_range = segments
            .iter()
            .rev()
            .find(|segment| segment.kind == SegmentKind::Quote)
            .map(|segment| segment.range.clone());
        rows.push((line, quote_range));
    }
    if rows.is_empty() {
        return None;
    }

    let all_quoted = rows.iter().all(|(_, quote)| quote.is_some());
    let mut edits = Vec::with_capacity(rows.len());
    if all_quoted {
        for (_, quote) in rows {
            if let Some(range) = quote {
                edits.push(TextEdit::delete(range));
            }
        }
    } else {
        let single_row = rows.len() == 1;
        for (line, _) in rows {
            let blank = text.slice(line.clone()).chars().all(char::is_whitespace);
            let marker = if blank && !single_row { ">" } else { "> " };
            edits.push(TextEdit::insert(line.start, marker));
        }
    }
    let after = map_single_selection(selection, &edits, Bias::Right);
    finish(edits, after, UndoPolicy::Boundary)
}

/// Inserts a GFM pipe table template with `rows` body rows (`1..=50`) and
/// `cols` columns (`1..=20`), placing the caret inside the first header cell.
///
/// Refuses literal or structured blocks (code blocks, math blocks, frontmatter,
/// HTML blocks, tables), multi-cursors, and active IME compositions.
#[must_use]
pub fn insert_table(
    session: &DocumentSession,
    pane: &PaneState,
    rows: usize,
    cols: usize,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let body_rows = rows.clamp(1, MAX_TABLE_ROWS);
    let col_count = cols.clamp(1, MAX_TABLE_COLS);
    let range = selection.range();
    if is_disallowed_block_insert(session, &range) {
        return None;
    }
    let ctx = Context::new(session, range.start);
    let eol = ctx.eol();
    let prefix = ctx.continuation_prefix();

    let mut header = String::from("|");
    let mut delim = String::from("|");
    let mut empty_row = String::from("|");
    for _ in 0..col_count {
        header.push_str("  |");
        delim.push_str(" --- |");
        empty_row.push_str("  |");
    }
    let mut body = String::new();
    body.push_str(&header);
    body.push_str(eol);
    body.push_str(&prefix);
    body.push_str(&delim);
    for _ in 0..body_rows {
        body.push_str(eol);
        body.push_str(&prefix);
        body.push_str(&empty_row);
    }
    // Caret lands inside the first header cell (`| | |` -> offset 2 from `|`).
    let caret_rel = 2;
    insert_block_template(
        session,
        &ctx,
        &range,
        &body,
        caret_rel,
        Some(SyntaxKind::Table),
    )
}

/// Inserts a fenced code block (optionally tagged with `language`), or wraps a
/// non-empty selection in a fenced code block.
///
/// Places the caret on the empty middle line for a collapsed caret, or at the
/// end of the wrapped code for a selection. Rejects `language` containing
/// newlines or backticks, literal/table blocks, multi-cursors, and active IME
/// compositions.
#[must_use]
pub fn insert_code_block(
    session: &DocumentSession,
    pane: &PaneState,
    language: &str,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let lang = language.trim();
    if lang.chars().any(|c| matches!(c, '\n' | '\r' | '`')) {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let range = selection.range();
    if is_disallowed_block_insert(session, &range) {
        return None;
    }
    let ctx = Context::new(session, range.start);
    let eol = ctx.eol();
    let prefix = ctx.continuation_prefix();

    if range.is_empty() {
        let open = format!("```{lang}");
        let body = format!("{open}{eol}{prefix}{eol}{prefix}```");
        let caret_rel = open.len() + eol.len() + prefix.len();
        return insert_block_template(
            session,
            &ctx,
            &range,
            &body,
            caret_rel,
            Some(SyntaxKind::FencedCodeBlock),
        );
    }

    let raw_selected = session.text().slice(range.clone()).into_owned();
    let normalized = ctx.line_ending().normalize(&raw_selected);
    let longest_ticks = normalized
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest_ticks.max(2) + 1);
    let prefixed_inner = prefix_multiline(&normalized, eol, &prefix);
    let open = format!("{fence}{lang}");
    let body = format!("{open}{eol}{prefix}{prefixed_inner}{eol}{prefix}{fence}");
    let caret_rel = open.len() + eol.len() + prefix.len() + prefixed_inner.len();
    insert_block_template(
        session,
        &ctx,
        &range,
        &body,
        caret_rel,
        Some(SyntaxKind::FencedCodeBlock),
    )
}

/// Inserts a display math block (`$$ ... $$`), or wraps a non-empty selection
/// in one.
///
/// Places the caret on the empty middle line for a collapsed caret, or at the
/// end of the wrapped formula for a selection. Refuses literal/table blocks,
/// multi-cursors, and active IME compositions.
#[must_use]
pub fn insert_math_block(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let range = selection.range();
    if is_disallowed_block_insert(session, &range) {
        return None;
    }
    let ctx = Context::new(session, range.start);
    let eol = ctx.eol();
    let prefix = ctx.continuation_prefix();

    if range.is_empty() {
        let body = format!("$${eol}{prefix}{eol}{prefix}$$");
        let caret_rel = 2 + eol.len() + prefix.len();
        return insert_block_template(
            session,
            &ctx,
            &range,
            &body,
            caret_rel,
            Some(SyntaxKind::MathBlock),
        );
    }

    let raw_selected = session.text().slice(range.clone()).into_owned();
    let normalized = ctx.line_ending().normalize(&raw_selected);
    let prefixed_inner = prefix_multiline(&normalized, eol, &prefix);
    let body = format!("$${eol}{prefix}{prefixed_inner}{eol}{prefix}$$");
    let caret_rel = 2 + eol.len() + prefix.len() + prefixed_inner.len();
    insert_block_template(
        session,
        &ctx,
        &range,
        &body,
        caret_rel,
        Some(SyntaxKind::MathBlock),
    )
}

/// Inserts a thematic break / horizontal rule (`---`) separated cleanly from
/// surrounding paragraphs so it never turns a preceding paragraph into a Setext
/// heading, placing the caret on the fresh line below it.
///
/// Refuses literal/table blocks, multi-cursors, and active IME compositions.
#[must_use]
pub fn insert_horizontal_rule(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let range = selection.range();
    if is_disallowed_block_insert(session, &range) {
        return None;
    }
    let ctx = Context::new(session, range.start);
    let eol = ctx.eol();
    let prefix = ctx.continuation_prefix();
    let blank_prefix = prefix.trim_end();

    // At byte 0 under Pica's frontmatter dialect, `---` opens YAML frontmatter
    // rather than a thematic break; use `***` at document start and `---`
    // everywhere else so the inserted rule always parses as `ThematicBreak`.
    let at_doc_start = range.start == BufferOffset::ZERO
        && ctx.row() == 0
        && session
            .text()
            .slice(ctx.line())
            .chars()
            .all(char::is_whitespace);
    let rule = if at_doc_start && session.syntax().dialect().frontmatter {
        "***"
    } else {
        "---"
    };
    // Always put a blank line + fresh cursor line after the rule so writing
    // continues seamlessly below the horizontal rule.
    let body = format!("{rule}{eol}{blank_prefix}{eol}{prefix}");
    let caret_rel = body.len();
    insert_block_template(
        session,
        &ctx,
        &range,
        &body,
        caret_rel,
        Some(SyntaxKind::ThematicBreak),
    )
}

/// Updates the info-string language of the fenced code block containing the
/// primary selection (or clears it when `language` is empty).
///
/// Preserves any trailing info-string metadata after the language word and
/// verifies by reparse that the block remains a [`SyntaxKind::FencedCodeBlock`]
/// with the requested language. Returns `None` outside fenced code blocks, when
/// the language is unchanged or invalid, with multiple selections, or during an
/// active IME composition.
#[must_use]
pub fn set_code_block_language(
    session: &DocumentSession,
    pane: &PaneState,
    language: &str,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let edits = code_block_language_edits(session, selection.start(), language)?;
    let after = selections.transform(&edits);
    finish(edits, after, UndoPolicy::Boundary)
}

/// Updates the info-string language of the fenced code block at `at` (for
/// clickable language badges in the UI), without moving pane selections.
///
/// Returns `None` when `at` is not inside a fenced code block, when the
/// language is unchanged or invalid, or during an active IME composition.
#[must_use]
pub fn set_code_block_language_at(
    session: &DocumentSession,
    pane: &PaneState,
    at: BufferOffset,
    language: &str,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let edits = code_block_language_edits(session, at, language)?;
    Some(Transaction::new(edits).with_undo_policy(UndoPolicy::Boundary))
}

fn code_block_language_edits(
    session: &DocumentSession,
    at: BufferOffset,
    language: &str,
) -> Option<Vec<TextEdit>> {
    let lang = language.trim();
    if lang.chars().any(char::is_whitespace) {
        return None;
    }
    let block = fenced_code_at(session, at).or_else(|| {
        let prev = BufferOffset::new(at.get().checked_sub(1)?);
        fenced_code_at(session, prev)
    })?;
    let open_fence = block
        .child_nodes()
        .find(|child| child.kind() == SyntaxKind::OpenFence)?;
    let text = session.text();
    let is_backtick = text.slice(open_fence.range()).starts_with('`');
    if is_backtick && lang.contains('`') {
        return None;
    }
    let edits = if let Some(info) = block
        .child_nodes()
        .find(|child| child.kind() == SyntaxKind::InfoString)
    {
        let info_range = info.range();
        let raw_info = text.slice(info_range.clone()).into_owned();
        let word_len = raw_info.find(char::is_whitespace).unwrap_or(raw_info.len());
        let word_range = info_range.start..(info_range.start + word_len);
        let current = &raw_info[..word_len];
        if current == lang {
            return None;
        }
        if lang.is_empty() {
            if word_range.end == info_range.end {
                vec![TextEdit::delete(open_fence.range().end..info_range.end)]
            } else {
                let tail = &raw_info[word_len..];
                let ws_len = tail.len() - tail.trim_start().len();
                vec![TextEdit::delete(
                    word_range.start..(word_range.end + ws_len),
                )]
            }
        } else {
            vec![TextEdit::replace(word_range, lang)]
        }
    } else {
        if lang.is_empty() {
            return None;
        }
        vec![TextEdit::insert(open_fence.range().end, lang)]
    };

    // Reparse-verify that the block remains a fenced code block with the
    // requested language.
    let preview = Preview::new(session, &edits)?;
    let mapped_open = preview.map(open_fence.range().start, Bias::Right);
    let updated = preview
        .chain_at(mapped_open)
        .into_iter()
        .rev()
        .find(|node| node.kind() == SyntaxKind::FencedCodeBlock)?;
    let expected = (!lang.is_empty()).then_some(lang);
    let actual = fenced_code_language(preview.text(), &updated);
    if actual.as_deref() != expected {
        return None;
    }
    Some(edits)
}

fn fenced_code_at(session: &DocumentSession, at: BufferOffset) -> Option<RedNode> {
    node_chain_at(session.syntax(), at)
        .into_iter()
        .rev()
        .find(|node| node.kind() == SyntaxKind::FencedCodeBlock)
}

fn toggle_list(
    session: &DocumentSession,
    pane: &PaneState,
    target: ListKind,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let text = session.text();
    let (mut first_row, mut last_row) = touched_rows(text, selection);

    // If a collapsed caret sits on a continuation line of a multi-line list
    // item, toggle that item's opening marker row.
    if first_row == last_row {
        let ctx = Context::new(session, selection.start());
        if let Some(item) = ctx
            .containers()
            .into_iter()
            .rev()
            .find(|node| node.kind() == SyntaxKind::ListItem)
            && let Some(parts) = ItemParts::of(item)
        {
            let marker_row = row_of(text, parts.marker.start);
            first_row = marker_row;
            last_row = marker_row;
        }
    }

    struct RowInfo {
        insert_at: BufferOffset,
        existing: Option<(ListKind, Range<BufferOffset>)>,
    }

    let mut active: Vec<RowInfo> = Vec::new();
    let single_row = first_row == last_row;
    for row in first_row..=last_row {
        let line = text.line_range(row)?;
        let segments = line_segments(session, &line);
        let content_at = prefix_end(&segments, line.start).min(line.end);
        let ctx = Context::new(session, content_at);
        if ctx
            .leaf()
            .is_some_and(|leaf| is_non_listable_leaf(leaf.kind()))
        {
            return None;
        }
        let item_on_row = ctx
            .containers()
            .into_iter()
            .rev()
            .find(|node| node.kind() == SyntaxKind::ListItem)
            .and_then(|item| {
                let parts = ItemParts::of(item)?;
                (parts.marker.start >= line.start && parts.marker.end <= line.end)
                    .then_some((classify_list_item(text, &parts), parts))
            });
        let blank_after_prefix = text
            .slice(content_at..line.end)
            .chars()
            .all(char::is_whitespace);
        if !single_row && blank_after_prefix && item_on_row.is_none() {
            continue;
        }
        if let Some((kind, parts)) = item_on_row {
            active.push(RowInfo {
                insert_at: parts.marker.start,
                existing: Some((kind, parts.marker.start..parts.content_start)),
            });
        } else {
            // Insert list marker after any enclosing blockquote markers.
            let after_quotes = segments
                .iter()
                .rev()
                .find(|segment| segment.kind == SegmentKind::Quote)
                .map_or(line.start, |segment| segment.range.end);
            active.push(RowInfo {
                insert_at: after_quotes,
                existing: None,
            });
        }
    }
    if active.is_empty() {
        return None;
    }

    let all_target = active
        .iter()
        .all(|row| matches!(row.existing, Some((kind, _)) if kind == target));
    let mut edits = Vec::with_capacity(active.len());
    if all_target {
        for row in active {
            if let Some((_, range)) = row.existing {
                edits.push(TextEdit::delete(range));
            }
        }
    } else {
        for (idx, row) in active.into_iter().enumerate() {
            let ordinal = idx + 1;
            let marker = match target {
                ListKind::Unordered => "- ".to_owned(),
                ListKind::Ordered => format!("{ordinal}. "),
                ListKind::Task => "- [ ] ".to_owned(),
            };
            match row.existing {
                Some((kind, _)) if kind == target && target != ListKind::Ordered => {}
                Some((_, range)) => edits.push(TextEdit::replace(range, marker)),
                None => edits.push(TextEdit::insert(row.insert_at, marker)),
            }
        }
    }
    let after = map_single_selection(selection, &edits, Bias::Right);
    finish(edits, after, UndoPolicy::Boundary)
}

fn classify_list_item(text: &Rope, parts: &ItemParts) -> ListKind {
    if parts.checkbox.is_some() {
        return ListKind::Task;
    }
    let marker = text.slice(parts.marker.clone());
    if marker.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        ListKind::Ordered
    } else {
        ListKind::Unordered
    }
}

fn is_non_listable_leaf(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::MathBlock
            | SyntaxKind::Frontmatter
            | SyntaxKind::HtmlBlock
            | SyntaxKind::Table
            | SyntaxKind::ThematicBreak
    )
}

fn is_disallowed_block_insert(session: &DocumentSession, range: &Range<BufferOffset>) -> bool {
    let check = |offset: BufferOffset| {
        Context::new(session, offset).leaf().is_some_and(|leaf| {
            matches!(
                leaf.kind(),
                SyntaxKind::FencedCodeBlock
                    | SyntaxKind::IndentedCodeBlock
                    | SyntaxKind::MathBlock
                    | SyntaxKind::Frontmatter
                    | SyntaxKind::HtmlBlock
                    | SyntaxKind::Table
            )
        })
    };
    check(range.start)
        || (!range.is_empty()
            && check(
                session
                    .text()
                    .prev_grapheme_boundary(range.end)
                    .max(range.start),
            ))
}

fn touched_rows(text: &Rope, selection: Selection) -> (u32, u32) {
    let range = selection.range();
    let first = row_of(text, range.start);
    let mut last = row_of(text, range.end);
    let ends_at_row_start = text
        .line_range(last)
        .is_some_and(|line| line.start == range.end);
    if !selection.is_empty() && last > first && ends_at_row_start {
        last -= 1;
    }
    (first, last)
}

fn map_single_selection(selection: Selection, edits: &[TextEdit], bias: Bias) -> SelectionSet {
    if selection.is_empty() {
        return SelectionSet::caret(transform_offset(selection.head, bias, edits));
    }
    let start = transform_offset(selection.start(), bias, edits);
    let end = transform_offset(selection.end(), Bias::Right, edits);
    let mapped = if selection.is_reversed() {
        Selection::new(end, start)
    } else {
        Selection::new(start, end)
    };
    SelectionSet::single(mapped)
}

fn prefix_multiline(text: &str, eol: &str, prefix: &str) -> String {
    if prefix.is_empty() {
        return text.to_owned();
    }
    let blank_prefix = prefix.trim_end();
    let mut out = String::with_capacity(text.len() + prefix.len());
    for (idx, line) in text.split(eol).enumerate() {
        if idx > 0 {
            out.push_str(eol);
            out.push_str(if line.is_empty() {
                blank_prefix
            } else {
                prefix
            });
        }
        out.push_str(line);
    }
    out
}

/// Inserts a block template `body` (whose lines after the first already include
/// `prefix`) at `range`, ensuring clean blank-line separation from adjacent
/// prose so Markdown parses the inserted construct as `expected_kind`.
fn insert_block_template(
    session: &DocumentSession,
    ctx: &Context<'_>,
    range: &Range<BufferOffset>,
    body: &str,
    caret_rel: usize,
    expected_kind: Option<SyntaxKind>,
) -> Option<Transaction> {
    let text = session.text();
    let eol = ctx.eol();
    let prefix = ctx.continuation_prefix();
    let blank_prefix = prefix.trim_end();
    let line = ctx.line();
    let segments = ctx.segments();
    let content_start = prefix_end(&segments, line.start).min(line.end);

    let line_is_blank = range.is_empty()
        && range.start >= content_start
        && text
            .slice(content_start..line.end)
            .chars()
            .all(char::is_whitespace);

    let prev_line_non_blank = ctx.row().checked_sub(1).and_then(|prev_row| {
        let prev = text.line_range(prev_row)?;
        let prev_segs = line_segments(session, &prev);
        let prev_content = prefix_end(&prev_segs, prev.start).min(prev.end);
        Some(
            !text
                .slice(prev_content..prev.end)
                .chars()
                .all(char::is_whitespace),
        )
    }) == Some(true);

    let (replace_range, lead, trail) = if line_is_blank {
        let lead = if prev_line_non_blank {
            format!("{blank_prefix}{eol}{prefix}")
        } else {
            String::new()
        };
        (content_start..line.end, lead, String::new())
    } else {
        let before_has_text = !text
            .slice(content_start..range.start.max(content_start))
            .chars()
            .all(char::is_whitespace);
        let after_end = text
            .line_range(row_of(text, range.end))
            .map_or(range.end, |l| l.end);
        let after_has_text = !text
            .slice(range.end..after_end.max(range.end))
            .chars()
            .all(char::is_whitespace);
        let lead = if before_has_text {
            format!("{eol}{blank_prefix}{eol}{prefix}")
        } else if prev_line_non_blank {
            format!("{blank_prefix}{eol}{prefix}")
        } else {
            String::new()
        };
        let trail = if after_has_text {
            format!("{eol}{blank_prefix}{eol}{prefix}")
        } else {
            String::new()
        };
        (range.clone(), lead, trail)
    };

    let inserted = format!("{lead}{body}{trail}");
    let block_start = replace_range.start + lead.len();
    let caret = block_start + caret_rel;
    let edits = vec![TextEdit::replace(replace_range, inserted)];

    if let Some(kind) = expected_kind {
        let preview = Preview::new(session, &edits)?;
        let probe = block_start.min(preview.text().end());
        let matched = preview
            .chain_at(probe)
            .into_iter()
            .any(|node| node.kind() == kind);
        if !matched {
            return None;
        }
    }
    finish(edits, SelectionSet::caret(caret), UndoPolicy::Boundary)
}
