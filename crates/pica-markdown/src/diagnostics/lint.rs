//! Style lints over the existing lossless CST, plus their explicit fix plan.

use std::cmp::Reverse;
use std::fmt;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextEdit, TextSource};

use super::config::{LintConfig, LintLevel};
use super::{CodeAction, CodeActionKind, Diagnostic, DiagnosticCode, DiagnosticSet};
use crate::red::{RedNode, RedToken};
use crate::syntax_kind::{SyntaxKind, TokenKind};
use crate::tree::SyntaxTree;

/// Runs enabled lint rules without changing the structural diagnostics.
pub(super) fn analyse<S: TextSource + ?Sized>(
    tree: &SyntaxTree,
    source: &S,
    config: &LintConfig,
    cancelled: &dyn Fn() -> bool,
) -> Vec<Diagnostic> {
    if config.rules.all_off() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let document_end = tree.root().range().end;
    visit(
        tree,
        source,
        config,
        tree.root(),
        document_end,
        &mut out,
        cancelled,
    );
    out
}

fn visit<S: TextSource + ?Sized>(
    tree: &SyntaxTree,
    source: &S,
    config: &LintConfig,
    node: RedNode,
    document_end: BufferOffset,
    out: &mut Vec<Diagnostic>,
    cancelled: &dyn Fn() -> bool,
) {
    if cancelled() {
        return;
    }
    let node = if node.kind() == SyntaxKind::InlineContent {
        // List and blank-line lints inspect blocks. In one inline line only
        // a trailing whitespace token can produce an inline lint.
        if config.rules.trailing_whitespace == LintLevel::Off
            || (node.green().first_line_ending().is_none()
                && node
                    .green()
                    .last_token()
                    .is_none_or(|token| token.kind != TokenKind::Whitespace))
        {
            return;
        }
        tree.inline(source, &node)
    } else {
        node
    };
    if is_literal(node.kind()) || node.kind() == SyntaxKind::HardBreak {
        return;
    }
    analyse_list_runs(tree, source, config, &node, out);
    if node.kind() == SyntaxKind::BlankLines {
        analyse_blank_lines(tree, config, &node, out);
    }
    for child in node.children() {
        if cancelled() {
            return;
        }
        match child {
            crate::red::RedElement::Token(token) => {
                analyse_whitespace(tree, source, config, &token, document_end, out);
            }
            crate::red::RedElement::Node(child) => {
                visit(tree, source, config, child, document_end, out, cancelled);
            }
        }
    }
}

fn is_literal(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::CodeSpan
            | SyntaxKind::MathBlock
            | SyntaxKind::InlineMath
            | SyntaxKind::Frontmatter
            | SyntaxKind::HtmlBlock
            | SyntaxKind::InlineHtml
    )
}

fn analyse_whitespace<S: TextSource + ?Sized>(
    tree: &SyntaxTree,
    source: &S,
    config: &LintConfig,
    token: &RedToken,
    document_end: BufferOffset,
    out: &mut Vec<Diagnostic>,
) {
    let level = config.rules.trailing_whitespace;
    if level == LintLevel::Off || token.kind() != TokenKind::Whitespace {
        return;
    }
    let range = token.range();
    let followed_by_ending = matches!(
        source.chunk_at(range.end).as_bytes().first(),
        Some(b'\r' | b'\n')
    );
    if !followed_by_ending && range.end != document_end {
        return;
    }
    // Preserve the mandatory single space after an empty list marker so nested
    // empty items (`1. a\n   - `) do not turn into Setext headings (#487, #620).
    let parent = token.parent();
    if parent.kind() == SyntaxKind::ListItem {
        let children: Vec<crate::red::RedElement> = parent.children().collect();
        if let Some(marker_idx) = children.iter().position(|el| {
            matches!(el, crate::red::RedElement::Node(node) if node.kind() == SyntaxKind::ListMarker)
        }) && let Some(tok_idx) = children.iter().position(|el| el.range() == range)
            && tok_idx == marker_idx + 1
            && children[marker_idx + 1..].iter().all(|el| {
                matches!(
                    el,
                    crate::red::RedElement::Token(t)
                        if matches!(t.kind(), TokenKind::Whitespace | TokenKind::LineEnding)
                )
            })
        {
            let ws_len = range.end.get() - range.start.get();
            if ws_len == 1 && source.slice(range.clone()).as_ref() == " " {
                return;
            }
            let mut diagnostic = finding(
                tree,
                DiagnosticCode::Vml001,
                level,
                range.clone(),
                "Trailing whitespace is not a hard line break",
            );
            diagnostic.fixes.push(CodeAction {
                kind: CodeActionKind::RemoveTrailingWhitespace,
                fallback_title: "Keep a single space after the list marker".to_owned(),
                is_preferred: true,
                edits: vec![TextEdit::replace(range, " ")],
            });
            out.push(diagnostic);
            return;
        }
    }
    let mut diagnostic = finding(
        tree,
        DiagnosticCode::Vml001,
        level,
        range.clone(),
        "Trailing whitespace is not a hard line break",
    );
    diagnostic.fixes.push(CodeAction {
        kind: CodeActionKind::RemoveTrailingWhitespace,
        fallback_title: "Remove trailing whitespace".to_owned(),
        is_preferred: true,
        edits: vec![TextEdit::delete(range)],
    });
    out.push(diagnostic);
}

fn analyse_list_runs<S: TextSource + ?Sized>(
    tree: &SyntaxTree,
    source: &S,
    config: &LintConfig,
    node: &RedNode,
    out: &mut Vec<Diagnostic>,
) {
    if config.rules.mixed_list_markers == LintLevel::Off {
        return;
    }
    let mut run = Vec::new();
    for child in node.child_nodes() {
        if child.kind() == SyntaxKind::List
            && let Some(markers) = unordered_markers(source, &child)
        {
            run.push(markers);
        } else {
            flush_list_run(tree, source, config.rules.mixed_list_markers, &mut run, out);
        }
    }
    flush_list_run(tree, source, config.rules.mixed_list_markers, &mut run, out);
}

/// The direct bullet markers of an unordered list; `None` for an ordered list.
fn unordered_markers<S: TextSource + ?Sized>(source: &S, list: &RedNode) -> Option<Vec<RedToken>> {
    let markers: Vec<RedToken> = list
        .child_nodes()
        .filter(|item| item.kind() == SyntaxKind::ListItem)
        .filter_map(|item| {
            item.children().find_map(|child| match child {
                crate::red::RedElement::Node(node) if node.kind() == SyntaxKind::ListMarker => {
                    node.children().find_map(|part| match part {
                        crate::red::RedElement::Token(token) => Some(token),
                        crate::red::RedElement::Node(_) => None,
                    })
                }
                _ => None,
            })
        })
        .collect();
    let first = markers.first()?;
    marker_text(source, first).is_some().then_some(markers)
}

fn marker_text<S: TextSource + ?Sized>(source: &S, marker: &RedToken) -> Option<&'static str> {
    match source.slice(marker.range()).as_ref() {
        "-" => Some("-"),
        "*" => Some("*"),
        "+" => Some("+"),
        _ => None,
    }
}

fn flush_list_run<S: TextSource + ?Sized>(
    tree: &SyntaxTree,
    source: &S,
    level: LintLevel,
    run: &mut Vec<Vec<RedToken>>,
    out: &mut Vec<Diagnostic>,
) {
    if run.len() < 2 {
        run.clear();
        return;
    }
    let Some(expected) = run
        .first()
        .and_then(|markers| markers.first())
        .and_then(|marker| marker_text(source, marker))
    else {
        run.clear();
        return;
    };
    for marker in run.iter().flatten().skip(1) {
        let Some(found) = marker_text(source, marker) else {
            continue;
        };
        if found == expected {
            continue;
        }
        let range = marker.range();
        let mut diagnostic = finding(
            tree,
            DiagnosticCode::Vml002,
            level,
            range.clone(),
            format!("List marker {found:?} differs from {expected:?}"),
        );
        diagnostic.args = vec![
            ("expected".to_owned(), expected.to_owned()),
            ("found".to_owned(), found.to_owned()),
        ];
        diagnostic.fixes.push(CodeAction {
            kind: CodeActionKind::NormalizeListMarker,
            fallback_title: format!("Use {expected:?} for this list"),
            is_preferred: true,
            edits: vec![TextEdit::replace(range, expected)],
        });
        out.push(diagnostic);
    }
    run.clear();
}

fn analyse_blank_lines(
    tree: &SyntaxTree,
    config: &LintConfig,
    node: &RedNode,
    out: &mut Vec<Diagnostic>,
) {
    let level = config.rules.consecutive_blank_lines;
    if level == LintLevel::Off {
        return;
    }
    let maximum = config.options.max_consecutive_blank_lines as usize;
    let mut lines = Vec::new();
    let mut start = node.range().start;
    for token in node.descendant_tokens() {
        if token.kind() == TokenKind::LineEnding {
            lines.push(start..token.range().end);
            start = token.range().end;
        }
    }
    if start < node.range().end {
        lines.push(start..node.range().end);
    }
    if lines.len() <= maximum {
        return;
    }
    let range = lines[maximum].start..node.range().end;
    let actual = lines.len();
    let mut diagnostic = finding(
        tree,
        DiagnosticCode::Vml003,
        level,
        range.clone(),
        format!("{actual} consecutive blank lines exceed the limit of {maximum}"),
    );
    diagnostic.args = vec![
        ("actual".to_owned(), actual.to_string()),
        ("maximum".to_owned(), maximum.to_string()),
    ];
    diagnostic.fixes.push(CodeAction {
        kind: CodeActionKind::CollapseBlankLines,
        fallback_title: format!("Keep at most {maximum} consecutive blank lines"),
        is_preferred: true,
        edits: vec![TextEdit::delete(range)],
    });
    out.push(diagnostic);
}

fn finding(
    tree: &SyntaxTree,
    code: DiagnosticCode,
    level: LintLevel,
    span: Range<BufferOffset>,
    message: impl Into<String>,
) -> Diagnostic {
    let owning = tree
        .top_level_index_at(span.start)
        .and_then(|index| tree.top_level_range(index))
        .unwrap_or_else(|| span.clone());
    let mut diagnostic = Diagnostic::new(code, span, owning, Vec::new(), message);
    diagnostic.severity = level.severity();
    diagnostic
}

/// The preferred edits for every diagnostic in `set`, as one sorted,
/// non-overlapping transaction. Callers can first filter the set to the action
/// kinds their interaction allows. A whole-line deletion subsumes whitespace
/// deletions inside it; any other overlap is rejected rather than hidden by a
/// fallback.
pub fn preferred_diagnostic_edits(set: &DiagnosticSet) -> Result<Vec<TextEdit>, LintFixError> {
    preferred_edits(set, |_| true)
}

/// The preferred edits for every lint in `set`, as one sorted, non-overlapping
/// transaction.
pub fn preferred_lint_edits(set: &DiagnosticSet) -> Result<Vec<TextEdit>, LintFixError> {
    preferred_edits(set, |diagnostic| diagnostic.code.is_lint())
}

fn preferred_edits(
    set: &DiagnosticSet,
    include: impl Fn(&Diagnostic) -> bool,
) -> Result<Vec<TextEdit>, LintFixError> {
    let mut edits: Vec<TextEdit> = set
        .iter()
        .filter(|diagnostic| include(diagnostic))
        .filter_map(|diagnostic| diagnostic.fixes.iter().find(|fix| fix.is_preferred))
        .flat_map(|fix| fix.edits.clone())
        .collect();
    edits.sort_by_key(|edit| (edit.range.start, Reverse(edit.range.end)));

    let mut out: Vec<TextEdit> = Vec::with_capacity(edits.len());
    for edit in edits {
        if let Some(previous) = out.last_mut() {
            if previous.range == edit.range && previous.replacement == edit.replacement {
                continue;
            }
            if edit.range.start == previous.range.start
                && edit.range.start == edit.range.end
                && previous.replacement.is_empty()
                && !edit.replacement.is_empty()
            {
                // Merge a zero-width insertion at the start of a pure deletion
                // (e.g. `VMD104` padding `" |"` before `VML001` trailing space).
                previous.replacement = edit.replacement;
                continue;
            }
            if edit.range.start < previous.range.end {
                let subsumed = previous.replacement.is_empty()
                    && edit.replacement.is_empty()
                    && edit.range.end <= previous.range.end;
                if subsumed {
                    continue;
                }
                return Err(LintFixError);
            }
        }
        out.push(edit);
    }
    Ok(out)
}

/// The preferred lint fixes cannot form one valid transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LintFixError;

impl fmt::Display for LintFixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("lint fixes overlap and cannot be applied as one transaction")
    }
}

impl std::error::Error for LintFixError {}
