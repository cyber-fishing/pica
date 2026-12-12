//! Toggling inline formats (strong, emphasis, code, strikethrough).

use std::ops::Range;

use pica_buffer::{
    BufferOffset, Rope, Selection, SelectionSet, TextEdit, TextSource, Transaction, UndoPolicy,
};
use pica_markdown::{RedNode, SyntaxKind};

use super::context::{single_selection, snapped_selections};
use super::edit::finish;
use super::verify::Preview;
use crate::syntax_query::inline_content_containing;
use crate::{DocumentSession, PaneState};

/// An inline format that can be toggled around a selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InlineFormat {
    /// Strong emphasis (`**x**`).
    Strong,
    /// Emphasis (`*x*`).
    Emphasis,
    /// A code span (`` `x` ``).
    Code,
    /// GFM strikethrough (`~~x~~`).
    Strikethrough,
    /// Highlighted mark (`==x==`).
    Highlight,
}

impl InlineFormat {
    fn node_kind(self) -> SyntaxKind {
        match self {
            Self::Strong => SyntaxKind::Strong,
            Self::Emphasis => SyntaxKind::Emphasis,
            Self::Code => SyntaxKind::CodeSpan,
            Self::Strikethrough => SyntaxKind::Strikethrough,
            Self::Highlight => SyntaxKind::Highlight,
        }
    }

    /// The delimiter used when no neighbouring node suggests another.
    fn default_delimiter(self) -> &'static str {
        match self {
            Self::Strong => "**",
            Self::Emphasis => "*",
            Self::Code => "`",
            Self::Strikethrough => "~~",
            Self::Highlight => "==",
        }
    }
}

/// Toggles `format` on the single selection.
///
/// If the selection (or caret) lies inside a node of that kind, or exactly
/// covers it, the node's delimiters are removed. Otherwise the selection is
/// wrapped; an empty selection gets an empty pair with the caret between
/// (and toggling inside a just-inserted empty pair removes it again). The
/// selection afterwards covers the same text.
///
/// Wrapping skips whitespace at the selection's edges, because a delimiter
/// next to whitespace does not open or close emphasis. It reuses the
/// delimiter character (`*` or `_`) of the nearest node of the same kind and
/// defaults to `*`, `**` and `~~`. A code span uses a backtick run longer
/// than any inside the text and pads with a space when the text starts or
/// ends with a backtick.
///
/// Applies only with exactly one selection that stays within one inline
/// content; otherwise, and while an IME composition is active, `None`. A
/// wrap is verified by reparsing: when the result does not contain a node of
/// the requested kind around exactly the selected text (a trailing
/// backslash, a delimiter that is not flanking, an adjacent emphasis run, a
/// selection inside a code span), the command returns `None`. An empty
/// selection is not wrapped inside a code span, inline math, inline HTML or
/// an autolink.
#[must_use]
pub fn toggle_inline(
    session: &DocumentSession,
    pane: &PaneState,
    format: InlineFormat,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let range = selection.range();
    let content = inline_content_containing(session.syntax(), session.text(), &range)?;
    match innermost_covering(&content, format.node_kind(), &range) {
        Some(node) => unwrap(session, &selections, &node),
        None => wrap(session, selection, &content, format),
    }
}

/// Returns `true` when `node` contains `range`; an empty range must be
/// strictly inside.
fn covers(node: &RedNode, range: &Range<BufferOffset>) -> bool {
    let node_range = node.range();
    if range.start == range.end {
        node_range.start < range.start && range.start < node_range.end
    } else {
        node_range.start <= range.start && range.end <= node_range.end
    }
}

/// Returns the child node of `node` that covers `range`.
fn covering_child(node: &RedNode, range: &Range<BufferOffset>) -> Option<RedNode> {
    node.child_nodes().find(|child| covers(child, range))
}

/// Returns the innermost descendant of `kind` that covers `range`.
fn innermost_covering(
    content: &RedNode,
    kind: SyntaxKind,
    range: &Range<BufferOffset>,
) -> Option<RedNode> {
    let mut found = None;
    let mut current = content.clone();
    while let Some(next) = covering_child(&current, range) {
        if next.kind() == kind {
            found = Some(next.clone());
        }
        current = next;
    }
    found
}

fn delimiter(node: &RedNode, kind: SyntaxKind) -> Option<Range<BufferOffset>> {
    node.child_nodes()
        .find(|child| child.kind() == kind)
        .map(|child| child.range())
}

fn unwrap(
    session: &DocumentSession,
    selections: &SelectionSet,
    node: &RedNode,
) -> Option<Transaction> {
    let text = session.text();
    let mut open = delimiter(node, SyntaxKind::OpenDelim)?;
    let mut close = delimiter(node, SyntaxKind::CloseDelim)?;
    if node.kind() == SyntaxKind::CodeSpan {
        // CommonMark strips one space on each side of code that has both and
        // is not all spaces; remove exactly that padding.
        let inner = text.slice(open.end..close.start);
        if inner.starts_with(' ') && inner.ends_with(' ') && inner.chars().any(|c| c != ' ') {
            open.end += 1;
            close.start = close.start.saturating_sub(1);
        }
    }
    let edits = vec![TextEdit::delete(open), TextEdit::delete(close)];
    let after = selections.transform(&edits);
    finish(edits, after, UndoPolicy::Boundary)
}

/// Returns the length of the longest run of backticks in `text`.
fn longest_backtick_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// Returns the delimiter pair to wrap `range` with.
fn wrap_delimiters(
    text: &Rope,
    content: &RedNode,
    range: &Range<BufferOffset>,
    format: InlineFormat,
) -> (String, String) {
    if format == InlineFormat::Code {
        let inner = text.slice(range.clone());
        let fence = "`".repeat(longest_backtick_run(&inner) + 1);
        let spaced =
            inner.starts_with(' ') && inner.ends_with(' ') && inner.chars().any(|c| c != ' ');
        let pad = if inner.starts_with('`') || inner.ends_with('`') || spaced {
            " "
        } else {
            ""
        };
        return (format!("{fence}{pad}"), format!("{pad}{fence}"));
    }
    let chosen = neighbour_delimiter(text, content, range, format.node_kind())
        .unwrap_or_else(|| format.default_delimiter().to_owned());
    (chosen.clone(), chosen)
}

/// Returns the delimiter of the nearest node of `kind` that is a sibling of
/// the range (or of one of its ancestors), adapted to the format's length.
fn neighbour_delimiter(
    text: &Rope,
    content: &RedNode,
    range: &Range<BufferOffset>,
    kind: SyntaxKind,
) -> Option<String> {
    let distance = |node: &RedNode| {
        let node_range = node.range();
        if node_range.end <= range.start {
            range.start.bytes_since(node_range.end)
        } else {
            node_range.start.bytes_since(range.end)
        }
    };
    let mut level = content.clone();
    loop {
        let nearest = level
            .child_nodes()
            .filter(|child| child.kind() == kind)
            .min_by_key(|child| distance(child));
        if let Some(node) = nearest {
            let open = delimiter(&node, SyntaxKind::OpenDelim)?;
            let raw = text.slice(open).into_owned();
            let character = raw.chars().next()?;
            let intraword = character == '_' && is_intraword(text, range);
            return Some(match kind {
                SyntaxKind::Strikethrough | SyntaxKind::Highlight => raw,
                _ if intraword => return None,
                SyntaxKind::Strong => character.to_string().repeat(2),
                _ => character.to_string(),
            });
        }
        level = covering_child(&level, range)?;
    }
}

/// Returns `true` when a letter or digit touches either side of `range`,
/// where `_` would not delimit emphasis.
fn is_intraword(text: &Rope, range: &Range<BufferOffset>) -> bool {
    let before = text
        .slice(text.prev_grapheme_boundary(range.start)..range.start)
        .chars()
        .next_back();
    let after = text
        .slice(range.end..text.next_grapheme_boundary(range.end))
        .chars()
        .next();
    before.is_some_and(char::is_alphanumeric) || after.is_some_and(char::is_alphanumeric)
}

/// Returns `true` when `range` lies inside a node whose content is literal
/// (a code span, inline math, inline HTML or an autolink) without being that
/// whole node, so delimiters inserted there would not be Markdown. Only an
/// empty range needs this check; a wrapped selection is verified by reparse.
fn inside_literal(content: &RedNode, range: &Range<BufferOffset>) -> bool {
    let mut current = content.clone();
    while let Some(next) = covering_child(&current, range) {
        let literal = matches!(
            next.kind(),
            SyntaxKind::CodeSpan
                | SyntaxKind::InlineMath
                | SyntaxKind::InlineHtml
                | SyntaxKind::Autolink
        );
        if literal && next.range() != *range {
            return true;
        }
        current = next;
    }
    false
}

fn wrap(
    session: &DocumentSession,
    selection: Selection,
    content: &RedNode,
    format: InlineFormat,
) -> Option<Transaction> {
    let text = session.text();
    let mut range = selection.range();
    if range.is_empty() && inside_literal(content, &range) {
        return None;
    }
    if format != InlineFormat::Code && !selection.is_empty() {
        let selected = text.slice(range.clone());
        let lead = selected.len() - selected.trim_start().len();
        let trail = selected.len() - selected.trim_end().len();
        if lead + trail >= selected.len() {
            return None;
        }
        range = range.start + lead..BufferOffset::new(range.end.get() - trail);
    }
    let (open, close) = wrap_delimiters(text, content, &range, format);
    if range.is_empty() {
        let before = range.start.saturating_sub(open.len());
        let surrounded = text.is_char_boundary(before)
            && text.slice(before..range.start) == open.as_str()
            && text.slice(range.start..(range.start + close.len()).min(text.end()))
                == close.as_str();
        if surrounded {
            let edits = vec![
                TextEdit::delete(before..range.start),
                TextEdit::delete(range.start..range.start + close.len()),
            ];
            let caret = SelectionSet::caret(before);
            return finish(edits, caret, UndoPolicy::Boundary);
        }
        let caret = SelectionSet::caret(range.start + open.len());
        let edits = vec![TextEdit::insert(range.start, format!("{open}{close}"))];
        return finish(edits, caret, UndoPolicy::Boundary);
    }
    let shifted = (range.start + open.len(), range.end + open.len());
    let after = if selection.is_reversed() {
        Selection::new(shifted.1, shifted.0)
    } else {
        Selection::new(shifted.0, shifted.1)
    };
    // With matching markers, Markdown parses ***text*** as emphasis around
    // strong. Wrap the whole strong node only when its entire body is selected.
    // Keep the selection on the text and verify both nodes after reparsing.
    let mut inner_strong = None;
    if format == InlineFormat::Emphasis
        && let Some(strong) = innermost_covering(content, SyntaxKind::Strong, &range)
        && let Some(left) = delimiter(&strong, SyntaxKind::OpenDelim)
        && let Some(right) = delimiter(&strong, SyntaxKind::CloseDelim)
        && left.end == range.start
        && right.start == range.end
        && text.slice(left) == open.repeat(2)
    {
        range = strong.range();
        inner_strong = Some(range.start + open.len()..range.end + open.len());
    }
    let wrapped = range.start..range.end + open.len() + close.len();
    let edits = vec![
        TextEdit::insert(range.start, open),
        TextEdit::insert(range.end, close),
    ];
    let preview = Preview::new(session, &edits)?;
    is_wrapped(&preview, format, &wrapped)?;
    if let Some(inner) = inner_strong {
        is_wrapped(&preview, InlineFormat::Strong, &inner)?;
    }
    finish(edits, SelectionSet::single(after), UndoPolicy::Boundary)
}

/// Returns `Some` when the preview holds an inline node of
/// `format`'s kind spanning exactly `wrapped` and delimited at both ends of
/// it.
fn is_wrapped(
    preview: &Preview,
    format: InlineFormat,
    wrapped: &Range<BufferOffset>,
) -> Option<()> {
    let node = preview.inline_node(format.node_kind(), wrapped)?;
    let open = delimiter(&node, SyntaxKind::OpenDelim)?;
    let close = delimiter(&node, SyntaxKind::CloseDelim)?;
    (open.start == wrapped.start && close.end == wrapped.end).then_some(())
}
