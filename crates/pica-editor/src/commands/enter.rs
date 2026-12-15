//! The Enter key: fence pairing, list and quote continuation, plain breaks.

use pica_buffer::{
    Bias, BufferOffset, Rope, SelectionSet, TextEdit, TextSource, Transaction, UndoPolicy,
    transform_offset,
};
use pica_markdown::{RedNode, SyntaxKind, TokenKind};

use super::context::{
    Context, Segment, SegmentKind, continuation_text, line_ending_of, line_segments, prefix_end,
    row_of, single_caret, snapped_selections,
};
use super::edit::{finish, replace_each};
use super::fence;
use super::list::{Direction, item_shift_edits};
use crate::syntax_query::ItemParts;
use crate::{DocumentSession, PaneState};

/// Inserts a line break, continuing the structure around a lone caret.
///
/// With exactly one caret, in priority order:
///
/// 0. a caret before the content start of its own line (at the line start or
///    anywhere inside that line's quote markers, list markers and
///    indentation) gets a bare line ending and nothing else, so the markers
///    right of the caret are not duplicated;
/// 1. at the end of the opening line of an unclosed, empty fence block
///    (`` ``` ``, `~~~` or `$$`) the closing fence is inserted below and the
///    caret lands on the empty line between them; a block that already has a
///    body is not paired;
/// 2. in a list item's first paragraph a new sibling item starts, reusing the
///    bullet or delimiter (ordered items count up) and, for a task item, a
///    fresh `[ ] `; text right of the caret moves to the new item. On an
///    empty item the marker is removed: the item moves out one level when
///    nested, otherwise the list ends;
/// 3. in a quote or callout the new line repeats the quote prefix; on an empty
///    quoted line the innermost `>` is removed instead;
/// 4. otherwise a line ending is inserted, followed by the indentation that
///    keeps the caret inside its containers.
///
/// New line endings use the current line's style (`\r\n` or `\n`), falling
/// back to the document's. With a selection, or with several selections,
/// every selection is replaced by a line ending and no structure applies.
/// Returns `None` while an IME composition is active.
#[must_use]
pub fn enter(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    if selections
        .iter()
        .all(|selection| super::typing::cell_containing(session, selection).is_some())
    {
        return super::typing::insert_text(session, pane, "\n");
    }
    if let Some(caret) = single_caret(&selections) {
        let ctx = Context::new(session, caret);
        if let Some(transaction) = bare_break(&ctx)
            .or_else(|| fence::auto_pair(&ctx))
            .or_else(|| continue_list(&ctx))
            .or_else(|| continue_quote(&ctx))
            .or_else(|| break_line(&ctx))
        {
            return Some(transaction);
        }
    }
    let (edits, after) = replace_each(&selections, |selection| {
        let line = session
            .text()
            .line_range(row_of(session.text(), selection.start()))
            .unwrap_or(selection.start()..selection.start());
        line_ending_of(session, &line).as_str().to_owned()
    });
    finish(edits, after, UndoPolicy::Boundary)
}

/// Inserts a soft continuation line break (`Shift+Enter`): stays inside the
/// current list item or quote (repeating indentation/quote prefix) without
/// starting a new list marker or exiting the container. Inside a table cell,
/// delegates to [`super::typing::insert_text`] (`<br>`).
#[must_use]
pub fn soft_enter(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    if selections
        .iter()
        .all(|selection| super::typing::cell_containing(session, selection).is_some())
    {
        return super::typing::insert_text(session, pane, "\n");
    }
    if let Some(caret) = single_caret(&selections) {
        let ctx = Context::new(session, caret);
        if let Some(transaction) = bare_break(&ctx).or_else(|| break_line(&ctx)) {
            return Some(transaction);
        }
    }
    let (edits, after) = replace_each(&selections, |selection| {
        let line = session
            .text()
            .line_range(row_of(session.text(), selection.start()))
            .unwrap_or(selection.start()..selection.start());
        line_ending_of(session, &line).as_str().to_owned()
    });
    finish(edits, after, UndoPolicy::Boundary)
}

/// Inserts `text` at the caret and leaves the caret after it.
fn insert_at_caret(ctx: &Context<'_>, text: String) -> Option<Transaction> {
    let caret = ctx.caret() + text.len();
    finish(
        vec![TextEdit::insert(ctx.caret(), text)],
        SelectionSet::caret(caret),
        UndoPolicy::Boundary,
    )
}

/// Inserts a plain line ending when the caret is left of the content start
/// of its line: inside the line's container prefix (except inside trailing
/// spaces of an empty list item, which `continue_list` exits cleanly).
fn bare_break(ctx: &Context<'_>) -> Option<Transaction> {
    let content_start = prefix_end(&ctx.segments(), ctx.line().start);
    if ctx.caret() < content_start {
        if let Some(item) = ctx
            .containers()
            .last()
            .copied()
            .filter(|c| c.kind() == SyntaxKind::ListItem)
            && let Some(parts) = ItemParts::of(item)
            && parts.is_empty(item, ctx.text())
            && row_of(ctx.text(), parts.marker.start) == ctx.row()
            && ctx.caret() > parts.marker.end
            && ctx.is_blank_after(ctx.caret())
        {
            return None;
        }
        insert_at_caret(ctx, ctx.eol().to_owned())
    } else {
        None
    }
}

fn break_line(ctx: &Context<'_>) -> Option<Transaction> {
    insert_at_caret(ctx, format!("{}{}", ctx.eol(), ctx.continuation_prefix()))
}

fn continue_list(ctx: &Context<'_>) -> Option<Transaction> {
    let item = ctx
        .containers()
        .last()
        .copied()
        .filter(|c| c.kind() == SyntaxKind::ListItem)?;
    let parts = ItemParts::of(item)?;
    let text = ctx.text();
    let on_marker_line = row_of(text, parts.marker.start) == ctx.row();
    if parts.is_empty(item, text) {
        let trailing_only = ctx.caret() > parts.marker.end && ctx.is_blank_after(ctx.caret());
        return (on_marker_line && trailing_only)
            .then(|| exit_empty_item(ctx, item, &parts))
            .flatten();
    }
    if !on_marker_line {
        let segments = ctx.segments();
        let after_prefix = prefix_end(&segments, ctx.line().start);
        let blank_continuation = ctx.caret() >= after_prefix
            && ctx.is_blank_after(after_prefix)
            && ctx
                .leaf()
                .is_some_and(|l| l.kind() == SyntaxKind::BlankLines);
        if blank_continuation {
            let keep_end = segments
                .iter()
                .rfind(|segment| segment.kind == SegmentKind::Quote)
                .map_or(ctx.line().start, |segment| segment.range.end);
            if keep_end < ctx.line().end {
                return finish_list_exit(ctx, keep_end);
            }
        }
    }
    let leaf = ctx.leaf()?;
    let first = ItemParts::first_block(item)?;
    let in_text = matches!(leaf.kind(), SyntaxKind::Paragraph | SyntaxKind::Heading)
        && *leaf == first
        && ctx.caret() >= parts.content_start;
    if !in_text {
        return None;
    }
    let outer: Vec<Segment> = ctx
        .segments_at(parts.marker.start)
        .into_iter()
        .filter(|segment| segment.range.end <= parts.marker.start)
        .collect();
    let marker = next_marker(text, item)?;
    let gap = text.slice(parts.marker.end..parts.gap_end);
    let gap = if gap.is_empty() { " " } else { gap.as_ref() };
    let task = if parts.checkbox.is_some() { "[ ] " } else { "" };
    insert_at_caret(
        ctx,
        format!(
            "{}{}{marker}{gap}{task}",
            ctx.eol(),
            continuation_text(text, &outer)
        ),
    )
}

/// Returns the marker text of the item that follows `item`: the same bullet,
/// or the number plus one with the same delimiter.
fn next_marker(text: &Rope, item: &RedNode) -> Option<String> {
    let marker = item
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::ListMarker)?;
    let tokens = marker.descendant_tokens();
    match tokens.as_slice() {
        [digits, delimiter] if digits.kind() == TokenKind::Text => {
            let source = text.slice(digits.range());
            let number: u64 = source.parse().ok()?;
            let next = number.checked_add(1)?;
            let width = if source.starts_with('0') {
                source.len()
            } else {
                0
            };
            Some(format!("{next:0width$}{}", text.slice(delimiter.range())))
        }
        _ => Some(text.slice(marker.range()).into_owned()),
    }
}

/// Handles Enter on an item that has only a marker: out one level when
/// nested, else the list ends and the line becomes blank.
fn exit_empty_item(ctx: &Context<'_>, item: &RedNode, parts: &ItemParts) -> Option<Transaction> {
    let containers = ctx.containers();
    let nested = containers
        .len()
        .checked_sub(2)
        .and_then(|index| containers.get(index))
        .is_some_and(|parent| parent.kind() == SyntaxKind::ListItem);
    if nested && let Some(edits) = item_shift_edits(ctx.session(), item, Direction::Out) {
        let caret = transform_offset(ctx.caret(), Bias::Right, &edits);
        return finish(edits, SelectionSet::caret(caret), UndoPolicy::Boundary);
    }
    let before: Vec<Segment> = ctx
        .segments_at(parts.marker.start)
        .into_iter()
        .filter(|segment| segment.range.end <= parts.marker.start)
        .collect();
    let keep_end = before
        .iter()
        .rfind(|segment| segment.kind == SegmentKind::Quote)
        .map_or(ctx.line().start, |segment| segment.range.end);
    finish_list_exit(ctx, keep_end)
}

/// Completes exiting a top-level (or blockquote-direct) list item at `keep_end`.
///
/// When the immediately preceding line holds non-blank content inside the same
/// list, inserts a blank separator line (preserving any enclosing quote prefix)
/// so text typed immediately after exiting starts a fresh paragraph instead of
/// lazily continuing the preceding list item (CommonMark §5.2, #541).
fn finish_list_exit(ctx: &Context<'_>, keep_end: BufferOffset) -> Option<Transaction> {
    if let Some(eol) = list_exit_separator_eol(ctx) {
        let line = ctx.line();
        if keep_end > line.start {
            let quote_prefix = ctx.text().slice(line.start..keep_end).into_owned();
            let blank_quote = quote_prefix.trim_end();
            let replacement = format!("{blank_quote}{eol}{quote_prefix}");
            let caret = line.start + replacement.len();
            return finish(
                vec![TextEdit::replace(line, replacement)],
                SelectionSet::caret(caret),
                UndoPolicy::Boundary,
            );
        }
        let caret = keep_end + eol.len();
        return finish(
            vec![TextEdit::replace(keep_end..line.end, eol.to_owned())],
            SelectionSet::caret(caret),
            UndoPolicy::Boundary,
        );
    }
    finish(
        vec![TextEdit::delete(keep_end..ctx.line().end)],
        SelectionSet::caret(keep_end),
        UndoPolicy::Boundary,
    )
}

/// Returns the line ending to use for a blank separator line when exiting a
/// list immediately after a non-blank line inside the same list, or `None` when
/// no separator is needed (first item, or already preceded by a blank line).
fn list_exit_separator_eol(ctx: &Context<'_>) -> Option<&'static str> {
    let prev_row = ctx.row().checked_sub(1)?;
    let list = ctx.enclosing(&[SyntaxKind::List])?;
    let text = ctx.text();
    let prev_line = text.line_range(prev_row)?;
    if prev_line.end <= list.range().start {
        return None;
    }
    let prev_segments = line_segments(ctx.session(), &prev_line);
    let after_quotes = prev_segments
        .iter()
        .rfind(|segment| segment.kind == SegmentKind::Quote)
        .map_or(prev_line.start, |segment| segment.range.end);
    let prev_is_blank = text
        .slice(after_quotes..prev_line.end.max(after_quotes))
        .chars()
        .all(char::is_whitespace);
    if prev_is_blank {
        return None;
    }
    Some(line_ending_of(ctx.session(), &prev_line).as_str())
}

fn continue_quote(ctx: &Context<'_>) -> Option<Transaction> {
    let container = ctx.containers().last().copied()?;
    if !matches!(
        container.kind(),
        SyntaxKind::BlockQuote | SyntaxKind::Callout
    ) {
        return None;
    }
    let segments = ctx.segments();
    let empty_quoted_line = ctx
        .leaf()
        .is_some_and(|leaf| leaf.kind() == SyntaxKind::BlankLines)
        && ctx.caret() == ctx.line().end
        && ctx.is_blank_after(prefix_end(&segments, ctx.line().start));
    if empty_quoted_line {
        let quote = segments
            .iter()
            .rfind(|segment| segment.kind == SegmentKind::Quote)?;
        return finish(
            vec![TextEdit::delete(quote.range.clone())],
            SelectionSet::caret(quote.range.start),
            UndoPolicy::Boundary,
        );
    }
    break_line(ctx)
}

/// Which navigation trigger is attempting to escape a trailing enclosed block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrailingEscape {
    /// Unmodified `Right` arrow at the end of the trailing block.
    Right,
    /// Unmodified `Down` arrow at the end / last line of the trailing block.
    Down,
    /// Visual-line `Down` confirmed at the true bottom visual edge of the document
    /// (allowing soft-wrapped blockquotes/callouts to finish wrapping first).
    VisualBottomEdge,
}

/// Returns `true` when `last_range` is a custom `:::` fenced block parsed as a
/// top-level paragraph (opening line starts with `:::` and final non-empty line
/// closes with `:::`).
fn is_trailing_custom_block(text: &Rope, last_range: &std::ops::Range<BufferOffset>) -> bool {
    let raw = text.slice(last_range.clone());
    let mut lines = raw.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(first) = lines.next() else {
        return false;
    };
    let Some(last) = lines.next_back() else {
        return false;
    };
    first.starts_with(":::") && last == ":::"
}

/// Escapes a trailing enclosed/structural block at the end of a Live Preview
/// document by appending a clean blank-line separator so the caret lands in a
/// brand-new top-level paragraph outside the block in one undo step.
///
/// Mirrors Rune's `at_end_of_trailing_block` + `leave_trailing_block`:
/// - Never runs in Raw Source or Read-Only Reading mode.
/// - Never runs during IME composition, with multi-caret, or with a non-empty selection.
/// - Never runs after a plain paragraph or when the document already ends with
///   a trailing blank-line separator (`SyntaxKind::BlankLines`).
#[must_use]
pub fn leave_trailing_block(
    session: &DocumentSession,
    pane: &PaneState,
    trigger: TrailingEscape,
) -> Option<Transaction> {
    if pane.marked_range().is_some()
        || !pane.projection().is_rendered()
        || pane.projection().is_read_only()
    {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let caret = single_caret(&selections)?;
    let text = session.text();
    let end = text.end();
    if end.get() == 0 {
        return None;
    }
    let syntax = session.syntax();
    let last_idx = syntax.top_level_count().checked_sub(1)?;
    let last_kind = syntax.top_level_kind(last_idx)?;
    let last_range = syntax.top_level_range(last_idx)?;
    let is_enclosed = matches!(
        last_kind,
        SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::BlockQuote
            | SyntaxKind::Callout
            | SyntaxKind::MathBlock
            | SyntaxKind::Table
            | SyntaxKind::ThematicBreak
            | SyntaxKind::HtmlBlock
            | SyntaxKind::Frontmatter
    ) || (last_kind == SyntaxKind::Paragraph
        && is_trailing_custom_block(text, &last_range));
    if !is_enclosed || caret < last_range.start {
        return None;
    }

    let ends_crlf = end.get() >= 2 && text.slice(BufferOffset::new(end.get() - 2)..end) == "\r\n";
    let trailing_nl = if ends_crlf {
        2
    } else if text.slice(BufferOffset::new(end.get() - 1)..end) == "\n" {
        1
    } else {
        0
    };
    let content_end = BufferOffset::new(end.get() - trailing_nl);
    let tail_has_nl = caret < content_end && text.slice(caret..content_end).contains('\n');

    let at_boundary = match trigger {
        TrailingEscape::Right => {
            if caret == end {
                true
            } else if !tail_has_nl && last_kind == SyntaxKind::Table {
                // At the end of the last cell in a Live 2D table (right before optional ` |`).
                let rest = text.slice(caret..content_end);
                let mut pipes = 0usize;
                rest.chars().all(|ch| {
                    if ch == '|' {
                        pipes += 1;
                        pipes <= 1
                    } else {
                        ch == ' ' || ch == '\t'
                    }
                })
            } else {
                false
            }
        }
        TrailingEscape::Down => {
            if caret == end {
                true
            } else if tail_has_nl {
                false
            } else if matches!(last_kind, SyntaxKind::BlockQuote | SyntaxKind::Callout) {
                // Let soft-wrapped quotes step through wrapped lines first; if already at
                // content_end, escape directly; otherwise VisualBottomEdge catches it.
                caret >= content_end
            } else {
                true
            }
        }
        TrailingEscape::VisualBottomEdge => caret == end || !tail_has_nl,
    };
    if !at_boundary {
        return None;
    }

    let eol = line_ending_of(session, &last_range).as_str();
    let insert = if trailing_nl == 0 {
        format!("{eol}{eol}")
    } else {
        eol.to_owned()
    };
    let new_end = BufferOffset::new(end.get() + insert.len());
    finish(
        vec![TextEdit::replace(end..end, insert)],
        SelectionSet::caret(new_end),
        UndoPolicy::Boundary,
    )
}

#[cfg(test)]
mod trailing_escape_tests {
    use pica_buffer::{BufferMetadata, BufferOffset, Rope, Selection, SelectionSet, Timestamp};
    use pica_markdown::{DialectFlags, SyntaxKind};

    use super::{TrailingEscape, leave_trailing_block};
    use crate::{DocumentSession, PaneId, ProjectionPolicy, commands};

    fn make_session(source: &str) -> (DocumentSession, PaneId) {
        let mut doc = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            DialectFlags::pica(),
        );
        let pane_id = doc.attach_pane();
        (doc, pane_id)
    }

    fn assert_escapes_cleanly(source: &str, caret: usize, trigger: TrailingEscape) {
        let (mut doc, pane_id) = make_session(source);
        doc.pane_mut(pane_id)
            .unwrap()
            .set_projection(ProjectionPolicy::LiveWysiwyg);
        doc.pane_mut(pane_id)
            .unwrap()
            .set_selections(SelectionSet::caret(BufferOffset::new(caret)));

        let tx = leave_trailing_block(&doc, doc.pane(pane_id).unwrap(), trigger)
            .unwrap_or_else(|| panic!("expected escape for {source:?} at {caret} ({trigger:?})"));
        doc.commit(Some(pane_id), &tx, None, Timestamp::from_millis(10))
            .unwrap();

        let escaped_text = doc.text().to_string();
        assert!(
            escaped_text.ends_with("\n\n"),
            "escaped text must end with blank line separator: {escaped_text:?}"
        );
        let escaped_caret = doc.pane(pane_id).unwrap().selections().primary().head;
        assert_eq!(escaped_caret, doc.text().end());

        // Second escape press must be a no-op (trailing block is now BlankLines).
        assert!(
            leave_trailing_block(&doc, doc.pane(pane_id).unwrap(), trigger).is_none(),
            "second escape press must not insert duplicate blank lines"
        );

        // Typing into the escaped paragraph must produce a top-level Paragraph outside the block.
        let type_tx = commands::insert_text(&doc, doc.pane(pane_id).unwrap(), "after").unwrap();
        doc.commit(Some(pane_id), &type_tx, None, Timestamp::from_millis(20))
            .unwrap();
        let last_idx = doc.syntax().top_level_count() - 1;
        assert_eq!(
            doc.syntax().top_level_kind(last_idx),
            Some(SyntaxKind::Paragraph),
            "typed text after escape must be a top-level Paragraph, got {:?}",
            doc.text().to_string()
        );

        // Undo typing, then Undo escape in one step back to original source + caret.
        doc.undo(Some(pane_id)).unwrap();
        doc.undo(Some(pane_id)).unwrap();
        assert_eq!(doc.text().to_string(), source);
        assert_eq!(
            doc.pane(pane_id).unwrap().selections().primary().head.get(),
            caret
        );
    }

    #[test]
    fn escapes_every_trailing_enclosed_block_kind_and_undoes_in_one_step() {
        let cases: &[(&str, TrailingEscape)] = &[
            ("```rust\nlet x = 1;\n```", TrailingEscape::Down),
            ("```rust\nlet x = 1;\n```", TrailingEscape::Right),
            ("```rust\nlet x = 1;\n```\n", TrailingEscape::Down),
            ("    indented code", TrailingEscape::Down),
            ("> quoted line", TrailingEscape::Down),
            ("> quoted line", TrailingEscape::Right),
            ("> quoted line\n", TrailingEscape::Right),
            ("> [!NOTE]\n> callout body", TrailingEscape::Down),
            ("$$\nx^2 + y^2 = z^2\n$$", TrailingEscape::Down),
            ("$$\nx^2 + y^2 = z^2\n$$", TrailingEscape::Right),
            ("| A | B |\n| - | - |\n| 1 | 2 |", TrailingEscape::Down),
            ("| A | B |\n| - | - |\n| 1 | 2 |", TrailingEscape::Right),
            ("intro\n\n---", TrailingEscape::Down),
            ("intro\n\n---", TrailingEscape::Right),
            ("---\ntitle: hi\n---", TrailingEscape::Down),
            ("<div>raw html</div>", TrailingEscape::Down),
            ("::: note\ncustom body\n:::", TrailingEscape::Down),
        ];
        for &(src, trigger) in cases {
            assert_escapes_cleanly(src, src.len(), trigger);
        }
        // Table cell right before closing ` |` also escapes on Right and Down.
        let tbl = "| A | B |\n| - | - |\n| 1 | 2 |";
        let after_two = tbl.rfind('2').unwrap() + 1;
        assert_escapes_cleanly(tbl, after_two, TrailingEscape::Right);
        assert_escapes_cleanly(tbl, after_two, TrailingEscape::Down);
    }

    #[test]
    fn does_not_escape_plain_paragraphs_raw_source_reading_or_selections() {
        // Plain paragraph
        let (mut doc, p) = make_session("plain paragraph");
        let doc_end = doc.text().end();
        doc.pane_mut(p)
            .unwrap()
            .set_projection(ProjectionPolicy::LiveWysiwyg);
        doc.pane_mut(p)
            .unwrap()
            .set_selections(SelectionSet::caret(doc_end));
        assert!(leave_trailing_block(&doc, doc.pane(p).unwrap(), TrailingEscape::Down).is_none());

        // RawSource & Reading on fenced code block
        let (mut code, cp) = make_session("```rust\nx\n```");
        let code_end = code.text().end();
        code.pane_mut(cp)
            .unwrap()
            .set_selections(SelectionSet::caret(code_end));
        code.pane_mut(cp)
            .unwrap()
            .set_projection(ProjectionPolicy::RawSource);
        assert!(
            leave_trailing_block(&code, code.pane(cp).unwrap(), TrailingEscape::Down).is_none()
        );
        code.pane_mut(cp)
            .unwrap()
            .set_projection(ProjectionPolicy::Reading);
        assert!(
            leave_trailing_block(&code, code.pane(cp).unwrap(), TrailingEscape::Down).is_none()
        );

        // Non-empty selection in LiveWysiwyg
        code.pane_mut(cp)
            .unwrap()
            .set_projection(ProjectionPolicy::LiveWysiwyg);
        code.pane_mut(cp)
            .unwrap()
            .set_selections(SelectionSet::single(Selection::new(
                BufferOffset::new(8),
                code_end,
            )));
        assert!(
            leave_trailing_block(&code, code.pane(cp).unwrap(), TrailingEscape::Down).is_none()
        );
    }
}
