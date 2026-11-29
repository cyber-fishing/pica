//! Diagnostics read from resolved inline content: `VMD101` dangling
//! reference links, the undefined half of `VMD102`, and the inline HTML
//! hand-off for `VMD204`.
//!
//! The parser leaves a reference whose label is not defined as literal
//! bracket tokens, so a dangling reference is found by looking for bracket
//! groups in the resolved tree. Only the direct children of one inline node
//! are paired, which is what keeps code spans, math, autolinks, inline HTML
//! and escapes out of it: their brackets are never siblings of ours.

use std::ops::Range;

use pica_buffer::{BufferOffset, TextEdit, TextSource};

use super::facts::{Ctx, Facts, key_of};
use super::{CodeAction, CodeActionKind, Diagnostic, DiagnosticCode, html};
use crate::cst::{footnote_id, text_without_prefixes};
use crate::red::{RedElement, RedNode};
use crate::refs::normalize_label;
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// The longest label CommonMark accepts, in characters.
const MAX_LABEL_CHARS: usize = 999;

/// Analyses one `InlineContent` node: resolves it and reports what it finds
/// at every nesting depth.
pub(super) fn analyse<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    content: &RedNode,
    out: &mut Vec<Diagnostic>,
    facts: &mut Facts,
) {
    let mut stack = vec![ctx.tree.inline(ctx.source, content)];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), SyntaxKind::Link | SyntaxKind::Image) {
            // Only the bracketed text can hold more inline content; the
            // destination, title and label are not prose.
            stack.extend(
                node.child_nodes()
                    .filter(|c| c.kind() == SyntaxKind::LinkText),
            );
            continue;
        }
        let elements: Vec<RedElement> = node.children().collect();
        scan_brackets(ctx, &elements, out);
        scan_unmatched_delimiters(ctx, &elements, out);
        for element in elements {
            let RedElement::Node(child) = element else {
                continue;
            };
            match child.kind() {
                SyntaxKind::FootnoteRef => {
                    if let Some(key) = footnote_id(ctx.source, &child).as_deref().and_then(key_of) {
                        facts.referenced_footnotes.insert(key);
                    }
                }
                SyntaxKind::InlineHtml => out.extend(html::analyse_node(ctx, &child)),
                SyntaxKind::Emphasis
                | SyntaxKind::Strong
                | SyntaxKind::Strikethrough
                | SyntaxKind::Superscript
                | SyntaxKind::Subscript
                | SyntaxKind::Link
                | SyntaxKind::Image
                | SyntaxKind::LinkText => stack.push(child),
                _ => {}
            }
        }
    }
}

/// Reports only unmatched runs which can actually open inline code/math.
/// Runs inside matched code, math, links' destinations and raw HTML are nodes
/// or tokens below nodes this walk deliberately does not enter. A `$` directly
/// followed by a digit is treated as currency, matching the inline parser's
/// closing-delimiter rule and keeping amounts such as `$100` literal.
fn scan_unmatched_delimiters<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    out: &mut Vec<Diagnostic>,
) {
    for element in elements {
        let RedElement::Token(token) = element else {
            continue;
        };
        let code = match token.kind() {
            TokenKind::BacktickRun => DiagnosticCode::Vmd003,
            TokenKind::DollarRun if ctx.tree.dialect().math => DiagnosticCode::Vmd004,
            _ => continue,
        };
        let range = token.range();
        let run_len = BufferOffset::range_len(&range);
        if code == DiagnosticCode::Vmd004 && run_len > 2 {
            continue;
        }
        let next = ctx.source.chunk_at(range.end).chars().next();
        if next.is_none_or(char::is_whitespace)
            || (code == DiagnosticCode::Vmd004 && next.is_some_and(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let delimiter = ctx.source.slice(range.clone()).into_owned();
        let (noun, message) = match code {
            DiagnosticCode::Vmd003 => (
                "code",
                format!("Unmatched inline-code delimiter `{delimiter}`"),
            ),
            _ => (
                "math",
                format!("Unmatched inline-math delimiter `{delimiter}`"),
            ),
        };
        let mut diagnostic = Diagnostic::new(
            code,
            range.clone(),
            ctx.owning.clone(),
            vec![("delimiter".to_owned(), delimiter)],
            message,
        );
        diagnostic.fixes.push(CodeAction {
            kind: CodeActionKind::EscapeInlineDelimiter,
            fallback_title: format!("Escape the unmatched inline-{noun} delimiter"),
            is_preferred: true,
            edits: vec![TextEdit::insert(range.start, "\\")],
        });
        out.push(diagnostic);
    }
}

/// A matched `[` ... `]` pair among the siblings: indices of the brackets.
struct Group {
    open: usize,
    close: usize,
}

fn token_kind(element: Option<&RedElement>) -> Option<TokenKind> {
    match element? {
        RedElement::Token(token) => Some(token.kind()),
        RedElement::Node(_) => None,
    }
}

/// Pairs the bracket tokens among `elements` and reports the groups that are
/// dangling references or undefined footnotes.
fn scan_brackets<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    out: &mut Vec<Diagnostic>,
) {
    let mut open: Vec<usize> = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        match token_kind(Some(element)) {
            Some(TokenKind::OpenBracket) => open.push(index),
            Some(TokenKind::CloseBracket) => {
                if let Some(start) = open.pop() {
                    groups.push(Group {
                        open: start,
                        close: index,
                    });
                }
            }
            _ => {}
        }
    }
    groups.sort_by_key(|group| group.open);
    let mut used_as_label: Option<usize> = None;
    for group in &groups {
        if ctx.tree.dialect().footnotes
            && token_kind(elements.get(group.open + 1)) == Some(TokenKind::Caret)
        {
            undefined_footnote(ctx, elements, group, out);
            continue;
        }
        if used_as_label == Some(group.open) {
            continue;
        }
        // The groups are sorted by their opening bracket, so the group that
        // starts right after this one's closing bracket is found by search.
        let wanted = group.close + 1;
        let first = groups.partition_point(|candidate| candidate.open < wanted);
        let Some(label_group) = groups
            .get(first)
            .filter(|candidate| candidate.open == wanted)
        else {
            continue;
        };
        used_as_label = Some(label_group.open);
        dangling_reference(ctx, elements, group, label_group, out);
    }
}

/// The text between a group's brackets.
fn inner_text<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    group: &Group,
) -> String {
    let mut text = String::new();
    for element in elements
        .get(group.open + 1..group.close)
        .unwrap_or_default()
    {
        match element {
            RedElement::Token(token) => text.push_str(&ctx.source.slice(token.range())),
            RedElement::Node(node) => text.push_str(&text_without_prefixes(ctx.source, node)),
        }
    }
    text
}

fn span_of(elements: &[RedElement], first: usize, last: usize) -> Option<Range<BufferOffset>> {
    Some(elements.get(first)?.range().start..elements.get(last)?.range().end)
}

/// Reports `[text][label]` and `[label][]` whose label has no definition.
fn dangling_reference<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    text_group: &Group,
    label_group: &Group,
    out: &mut Vec<Diagnostic>,
) {
    let label_is_plain = elements
        .get(label_group.open + 1..label_group.close)
        .unwrap_or_default()
        .iter()
        .all(|element| {
            !matches!(
                token_kind(Some(element)),
                Some(TokenKind::OpenBracket | TokenKind::CloseBracket)
            )
        });
    if !label_is_plain {
        // A label cannot contain brackets, so this is not a reference
        // (`[[a]][[b]]` is two wiki-style links, for instance).
        return;
    }
    let written = inner_text(ctx, elements, label_group);
    let collapsed =
        normalize_label(&written).is_empty() && label_group.close == label_group.open + 1;
    let label = if collapsed {
        inner_text(ctx, elements, text_group)
    } else {
        written
    };
    if normalize_label(&label).is_empty()
        || label.chars().count() > MAX_LABEL_CHARS
        || ctx.tree.references().link(&label).is_some()
    {
        return;
    }
    let Some(span) = span_of(elements, text_group.open, label_group.close) else {
        return;
    };
    let shown = label.split_whitespace().collect::<Vec<_>>().join(" ");
    out.push(Diagnostic::new(
        DiagnosticCode::Vmd101,
        span,
        ctx.owning.clone(),
        vec![("label".to_owned(), shown.clone())],
        format!("No link definition for `{shown}`"),
    ));
}

/// Reports a literal `[^id]`. The parser makes a `FootnoteRef` of every
/// reference to a defined footnote, so one left over is undefined.
fn undefined_footnote<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    group: &Group,
    out: &mut Vec<Diagnostic>,
) {
    let inside = elements
        .get(group.open + 2..group.close)
        .unwrap_or_default();
    let plain = inside.iter().all(|element| {
        !matches!(
            token_kind(Some(element)),
            None | Some(
                TokenKind::Whitespace
                    | TokenKind::LineEnding
                    | TokenKind::OpenBracket
                    | TokenKind::CloseBracket
            )
        )
    });
    if inside.is_empty() || !plain {
        return;
    }
    let id: String = inside
        .iter()
        .filter_map(|element| match element {
            RedElement::Token(token) => Some(ctx.source.slice(token.range()).into_owned()),
            RedElement::Node(_) => None,
        })
        .collect();
    if ctx.tree.references().footnote(&id).is_some() {
        return;
    }
    let Some(span) = span_of(elements, group.open, group.close) else {
        return;
    };
    out.push(Diagnostic::new(
        DiagnosticCode::Vmd102,
        span,
        ctx.owning.clone(),
        vec![
            ("kind".to_owned(), "undefined".to_owned()),
            ("id".to_owned(), id.clone()),
        ],
        format!("Footnote `{id}` is not defined"),
    ));
}
