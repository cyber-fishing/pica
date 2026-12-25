//! Wrapping a selection in a link, and pasting.

use std::ops::Range;

use pica_buffer::{
    Bias, BufferOffset, Selection, SelectionSet, TextEdit, TextSource, Transaction, UndoPolicy,
};
use pica_markdown::{RedNode, SyntaxKind};

use super::context::{Context, single_selection, snap_selections, snapped_selections};
use super::edit::{finish, replace_each};
use super::url::{Target, classify, destination};
use super::verify::Preview;
use crate::syntax_query::inline_content_containing;
use crate::{DocumentSession, PaneState};

/// Turns the selection into a link to `url`: `[selection](url)` with the
/// selection (now the link text) still selected, or `[](url)` with the caret
/// between the brackets for an empty selection.
///
/// `url` is trimmed and written as a destination: wrapped in `<…>` when it
/// has spaces, angle brackets or unbalanced parentheses. Only `http`,
/// `https`, `mailto` and `tel` URLs and relative references (including
/// `#fragment`) are accepted. `url` is literal text: it is escaped so that
/// the parser reads back exactly that string (`&` is written `&amp;`).
/// Applies with exactly one selection inside one inline content that does
/// not cut through a link, an image, a code span, inline math or inline
/// HTML. The result is verified by reparsing: it must contain a link whose
/// text is exactly the former selection (so a trailing backslash or
/// unbalanced brackets make the command return `None`). Returns `None`
/// otherwise and while an IME composition is active.
#[must_use]
pub fn insert_link(session: &DocumentSession, pane: &PaneState, url: &str) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    link_selection(session, single_selection(&selections)?, url)
}

/// Inserts a Markdown link template (`[selected](|)` with caret inside `()`
/// when text is selected, or `[|]()` with caret inside `[]` when empty), using
/// the same CST safety guards as [`insert_link`].
///
/// Refuses fenced/indented code blocks, math blocks, HTML blocks, frontmatter,
/// link reference definitions, inline code spans, inline math, inline HTML,
/// existing links/autolinks, footnote/term references, multi-block selections,
/// multi-cursors, and active IME compositions. Unlike [`insert_link`], an empty
/// caret on an empty document, blank line, or empty container line is permitted
/// so `Cmd/Ctrl+K` works anywhere in prose.
#[must_use]
pub fn insert_link_template(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let range = selection.range();
    if let Some(content) = inline_content_containing(session.syntax(), session.text(), &range) {
        if has_conflict(&content, &range) {
            return None;
        }
    } else if range.is_empty() {
        let ctx = Context::new(session, range.start);
        let allowed_empty = matches!(
            ctx.leaf().map(RedNode::kind),
            None | Some(SyntaxKind::BlankLines)
        );
        if !allowed_empty {
            return None;
        }
    } else {
        return None;
    }
    let (edits, after) = if range.is_empty() {
        (
            vec![TextEdit::insert(range.start, "[]()")],
            SelectionSet::caret(range.start + 1),
        )
    } else {
        (
            vec![
                TextEdit::insert(range.start, "["),
                TextEdit::insert(range.end, "]()"),
            ],
            SelectionSet::caret(range.end + 3),
        )
    };
    has_link_node(session, &edits, &(range.start..range.end + 2), false)?;
    finish(edits, after, UndoPolicy::Boundary)
}

pub(crate) fn link_selection(
    session: &DocumentSession,
    selection: Selection,
    url: &str,
) -> Option<Transaction> {
    let url = url.trim();
    classify(url)?;
    let range = selection.range();
    let content = inline_content_containing(session.syntax(), session.text(), &range)?;
    if has_conflict(&content, &range) {
        return None;
    }
    let tail = format!("]({})", destination(url));
    let (edits, after) = if range.is_empty() {
        (
            vec![TextEdit::insert(range.start, format!("[{tail}"))],
            SelectionSet::caret(range.start + 1),
        )
    } else {
        let covering = if selection.is_reversed() {
            Selection::new(range.end + 1, range.start + 1)
        } else {
            Selection::new(range.start + 1, range.end + 1)
        };
        (
            vec![
                TextEdit::insert(range.start, "["),
                TextEdit::insert(range.end, tail),
            ],
            SelectionSet::single(covering),
        )
    };
    has_link_node(session, &edits, &(range.start..range.end + 2), true)?;
    finish(edits, after, UndoPolicy::Boundary)
}

/// Returns `Some` when, after `edits`, the inline content holds a link whose
/// bracketed text spans exactly `text` (and, when `require_destination` is
/// `true`, also carries a `Destination` node).
fn has_link_node(
    session: &DocumentSession,
    edits: &[TextEdit],
    text: &Range<BufferOffset>,
    require_destination: bool,
) -> Option<()> {
    let preview = Preview::new(session, edits)?;
    let link_text = preview.inline_node(SyntaxKind::LinkText, text)?;
    let link = link_text
        .parent()
        .filter(|parent| parent.kind() == SyntaxKind::Link)?;
    if require_destination {
        link.child_nodes()
            .any(|child| child.kind() == SyntaxKind::Destination)
            .then_some(())
    } else {
        Some(())
    }
}

/// Returns `true` when a link wrapped around `range` would be invalid
/// because of an existing inline node.
fn has_conflict(content: &RedNode, range: &Range<BufferOffset>) -> bool {
    let mut pending: Vec<RedNode> = content.child_nodes().collect();
    while let Some(node) = pending.pop() {
        let node_range = node.range();
        let intersects = if range.is_empty() {
            node_range.start < range.start && range.start < node_range.end
        } else {
            range.start < node_range.end && node_range.start < range.end
        };
        if !intersects {
            continue;
        }
        let contains_node = range.start <= node_range.start && node_range.end <= range.end;
        let conflict = match node.kind() {
            // A link cannot contain or sit inside another link.
            SyntaxKind::Link | SyntaxKind::Autolink => true,
            // Literal-content and atomic inline nodes may be wrapped whole, never cut.
            SyntaxKind::CodeSpan
            | SyntaxKind::InlineMath
            | SyntaxKind::InlineHtml
            | SyntaxKind::Image
            | SyntaxKind::FootnoteRef
            | SyntaxKind::TermRef => !contains_node,
            _ => false,
        };
        if conflict {
            return true;
        }
        pending.extend(node.child_nodes());
    }
    false
}

/// Pastes `clipboard` over the selections.
///
/// Line breaks in `clipboard` are rewritten to the current line's style, and
/// every pasted line after the first starts with the continuation prefix of
/// the caret's line (the one [`enter`](super::enter) uses: quote markers,
/// list indentation), so the text stays inside its containers. When there is
/// exactly one non-empty selection and the clipboard is a single allowlisted
/// absolute URL (surrounding whitespace ignored, none inside), the selection
/// becomes a link as with [`insert_link`], if that applies. Otherwise every
/// selection is replaced by the text and a caret is put after it. A paste
/// into a code or math block inside a container is verified by reparsing: it
/// must stay in that block, else the result is `None`. Returns `None` for an
/// empty clipboard and while an IME composition is active.
#[must_use]
pub fn paste(session: &DocumentSession, pane: &PaneState, clipboard: &str) -> Option<Transaction> {
    paste_at(session, pane, pane.selections(), clipboard)
}

/// Pastes `clipboard` verbatim as plain text (without HTML conversion or
/// plain-text LaTeX/TUI gutter normalization), used by `Paste as Plain Text`
/// (`Cmd/Ctrl+Shift+V`).
#[must_use]
pub fn paste_plain_raw(
    session: &DocumentSession,
    pane: &PaneState,
    clipboard: &str,
) -> Option<Transaction> {
    if pane.marked_range().is_some() || clipboard.is_empty() {
        return None;
    }
    let selections = snap_selections(session, pane.selections());
    if selections
        .iter()
        .all(|selection| super::typing::cell_containing(session, selection).is_some())
    {
        return super::typing::insert_text(session, pane, clipboard);
    }
    let primary = selections.primary();
    let line_ending = Context::new(session, primary.start()).line_ending();
    let text = line_ending.normalize(clipboard);
    let (edits, after) = replace_each(&selections, |_| text.clone());
    if let Some(selection) = single_selection(&selections)
        && stays_in_block(session, &edits, selection).is_none()
    {
        return paste_at_inner(session, pane, pane.selections(), clipboard, false);
    }
    finish(edits, after, UndoPolicy::Boundary)
}

/// Pastes over an explicit selection set captured by an asynchronous operation.
/// Grapheme snapping, container continuation, URL wrapping and the one-step undo
/// policy are identical to [`paste`]. The caller should additionally pin the
/// commit to the revision from which the selections were captured.
#[must_use]
pub fn paste_at(
    session: &DocumentSession,
    pane: &PaneState,
    selections: &SelectionSet,
    clipboard: &str,
) -> Option<Transaction> {
    paste_at_inner(session, pane, selections, clipboard, true)
}

fn paste_at_inner(
    session: &DocumentSession,
    pane: &PaneState,
    selections: &SelectionSet,
    clipboard: &str,
    normalize_prose: bool,
) -> Option<Transaction> {
    if pane.marked_range().is_some() || clipboard.is_empty() {
        return None;
    }
    let selections = snap_selections(session, selections);
    if normalize_prose
        && let Some(selection) = single_selection(&selections).filter(|s| !s.is_empty())
    {
        let candidate = clipboard.trim();
        let single_url = !candidate.chars().any(char::is_whitespace)
            && classify(candidate) == Some(Target::Absolute);
        if single_url && let Some(link) = link_selection(session, selection, candidate) {
            return Some(link);
        }
    }
    if selections
        .iter()
        .all(|selection| super::typing::cell_containing(session, selection).is_some())
    {
        return super::typing::insert_text(session, pane, clipboard);
    }
    let primary = selections.primary();
    let line_ending = Context::new(session, primary.start()).line_ending();
    let normalized_lf = if normalize_prose
        && !selections
            .iter()
            .any(|selection| literal_selection(session, selection))
    {
        crate::html_paste::normalize_plain_paste(clipboard)
    } else {
        clipboard.to_owned()
    };
    let text = line_ending.normalize(&normalized_lf);
    let (edits, after) = replace_each(&selections, |selection| {
        let ctx = Context::new(session, selection.start());
        let prefix = ctx.continuation_prefix_before_caret();
        let in_literal = literal_block_at(session, selection.start());
        let end_line_end = session
            .text()
            .line_range(super::context::row_of(session.text(), selection.end()))
            .map_or(selection.end(), |line| line.end);
        let after_sel = session.text().slice(selection.end()..end_line_end);
        prefix_lines(&text, line_ending.as_str(), &prefix, in_literal, &after_sel)
    });
    if let Some(selection) = single_selection(&selections) {
        stays_in_block(session, &edits, selection)?;
    }
    finish(edits, after, UndoPolicy::Boundary)
}

/// Normalizes an HTML clipboard fragment and pastes it as one transaction.
/// `Ok(None)` means HTML is not appropriate here—an IME composition, a literal
/// code/math/HTML context, empty converted content, or no applicable edit—and
/// the caller should use the unchanged plain-text clipboard instead.
///
/// # Errors
///
/// Returns [`crate::html_paste::HtmlPasteError`] when the HTML input, nesting
/// or generated Markdown exceeds its explicit budget.
pub fn paste_html(
    session: &DocumentSession,
    pane: &PaneState,
    html: &str,
) -> Result<Option<Transaction>, crate::html_paste::HtmlPasteError> {
    if pane.marked_range().is_some()
        || pane
            .selections()
            .iter()
            .any(|selection| literal_selection(session, selection))
    {
        return Ok(None);
    }
    let markdown = crate::html_paste::html_to_markdown(html)?;
    if markdown.is_empty() {
        return Ok(None);
    }
    // `html_to_markdown` already converted KaTeX/MathJax/GitHub math and `\(...\)`
    // and escaped literal `[` / `]` as `\[` / `\]`; skip plain-text LaTeX
    // normalization so escaped brackets never turn into `$$` blocks (#616).
    Ok(paste_at_inner(
        session,
        pane,
        pane.selections(),
        &markdown,
        false,
    ))
}

fn literal_selection(session: &DocumentSession, selection: &Selection) -> bool {
    [selection.start(), selection.end()]
        .into_iter()
        .any(|offset| {
            let context = Context::new(session, offset);
            context.leaf().is_some_and(|leaf| {
                matches!(
                    leaf.kind(),
                    SyntaxKind::FencedCodeBlock
                        | SyntaxKind::IndentedCodeBlock
                        | SyntaxKind::MathBlock
                        | SyntaxKind::HtmlBlock
                )
            }) || context
                .enclosing(&[
                    SyntaxKind::CodeSpan,
                    SyntaxKind::InlineMath,
                    SyntaxKind::InlineHtml,
                ])
                .is_some()
        })
}

fn literal_block_at(session: &DocumentSession, offset: pica_buffer::BufferOffset) -> bool {
    Context::new(session, offset).leaf().is_some_and(|leaf| {
        matches!(
            leaf.kind(),
            SyntaxKind::FencedCodeBlock
                | SyntaxKind::IndentedCodeBlock
                | SyntaxKind::MathBlock
                | SyntaxKind::HtmlBlock
        )
    })
}

/// Starts every line of `text` after the first with `prefix`. A blank line
/// that is not the last gets the prefix without trailing whitespace, so a
/// quote keeps its `>` without a dangling space. Outside literal blocks, lines
/// that already carry the matching container marker/indentation are left as-is
/// so cutting and pasting Markdown inside lists or blockquotes never nests or
/// doubles markers (#617).
fn prefix_lines(
    text: &str,
    eol: &str,
    prefix: &str,
    in_literal_block: bool,
    after_selection: &str,
) -> String {
    if prefix.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + prefix.len());
    let mut lines = text.split(eol).peekable();
    if let Some(first) = lines.next() {
        out.push_str(first);
    }
    while let Some(line) = lines.next() {
        out.push_str(eol);
        let is_last = lines.peek().is_none();
        let blank_inside = line.is_empty() && !is_last;
        if blank_inside {
            out.push_str(prefix.trim_end());
        } else if !in_literal_block && is_last && line.is_empty() {
            if after_selection.is_empty() || !already_has_container_prefix(after_selection, prefix)
            {
                out.push_str(prefix);
            }
        } else if in_literal_block || !already_has_container_prefix(line, prefix) {
            out.push_str(prefix);
        }
        out.push_str(line);
    }
    out
}

fn already_has_container_prefix(target: &str, prefix: &str) -> bool {
    let mut t = target;
    let mut p = prefix;
    while !p.is_empty() {
        let p_trim = p.trim_start_matches(' ');
        let p_lead_spaces = p.len() - p_trim.len();
        if let Some(after_p_gt) = p_trim.strip_prefix('>') {
            let t_trim = t.trim_start_matches(' ');
            let t_lead_spaces = t.len() - t_trim.len();
            if t_lead_spaces > p_lead_spaces + 3 {
                return false;
            }
            let Some(after_t_gt) = t_trim.strip_prefix('>') else {
                return false;
            };
            // Advance `p` past `>` and any single optional space (keeping extra
            // spaces that belong to a nested list column).
            p = after_p_gt.strip_prefix(' ').unwrap_or(after_p_gt);
            t = after_t_gt.strip_prefix(' ').unwrap_or(after_t_gt);
            continue;
        }
        // Remaining `p` is pure indentation spaces for list item continuation.
        if t.starts_with(p) {
            return true;
        }
        return starts_with_list_marker_within(t, p.len());
    }
    true
}

fn starts_with_list_marker_within(line: &str, max_indent: usize) -> bool {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent >= max_indent {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if let Some(&first) = bytes.first()
        && matches!(first, b'-' | b'*' | b'+')
    {
        return matches!(bytes.get(1), None | Some(b' ' | b'\t'));
    }
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits)
        && let Some(&delim) = bytes.get(digits)
        && matches!(delim, b'.' | b')')
    {
        return matches!(bytes.get(digits + 1), None | Some(b' ' | b'\t'));
    }
    false
}

/// Returns `Some` unless the caret was in a code or math block inside a
/// container and, after `edits`, the end of the pasted text is no longer in
/// that same block and container depth.
fn stays_in_block(
    session: &DocumentSession,
    edits: &[TextEdit],
    selection: Selection,
) -> Option<()> {
    let ctx = Context::new(session, selection.start());
    let block = ctx.leaf().filter(|leaf| {
        matches!(
            leaf.kind(),
            SyntaxKind::FencedCodeBlock | SyntaxKind::MathBlock
        )
    });
    let (Some(block), depth @ 1..) = (block, ctx.containers().len()) else {
        return Some(());
    };
    let preview = Preview::new(session, edits)?;
    let end = preview.map(selection.end(), Bias::Right);
    let leaf = preview.leaf_at(end)?;
    let same = leaf.kind() == block.kind()
        && leaf.range().start == preview.map(block.range().start, Bias::Left)
        && preview.container_depth(end) == depth;
    same.then_some(())
}
