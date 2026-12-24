//! Diagnostics read from resolved inline content: `VMD101` dangling
//! reference links, the undefined half of `VMD102`, `VMD003`/`VMD004`
//! unmatched inline delimiters, `VMD006` CJK-adjacent emphasis delimiters,
//! and the inline HTML hand-off for `VMD204`.
//!
//! The parser leaves a reference whose label is not defined as literal
//! bracket tokens, so a dangling reference is found by looking for bracket
//! groups in the resolved tree. Only the direct children of one inline node
//! are paired, which is what keeps code spans, math, autolinks, inline HTML
//! and escapes out of it: their brackets are never siblings of ours.

mod cjk_emphasis_fix;

use std::ops::Range;

use pica_buffer::{BufferOffset, TextEdit, TextSource};

pub(super) use self::cjk_emphasis_fix::BLOCK_VERIFY_BUDGET;
use self::cjk_emphasis_fix::{Pair, choose_fixes, emphasis_of, resolves, run_containing};
use super::facts::{Ctx, Facts, key_of};
use super::{
    CodeAction, CodeActionKind, Diagnostic, DiagnosticCode, agent_doc_rules, agent_rules, html,
};
use crate::cst::{footnote_id, text_without_prefixes};
use crate::inline::{cjk_adjacent, cjk_friendly_flanking, strict_flanking};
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
    let resolved = ctx.tree.inline(ctx.source, content);
    scan_cjk_emphasis_delimiters(ctx, &resolved, out);
    let mut stack = vec![resolved];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), SyntaxKind::Link | SyntaxKind::Image) {
            agent_rules::analyse_link_or_image_destination(ctx, &node, out);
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
        let claimed_dollars = agent_rules::scan_spaced_inline_math(ctx, &elements, out);
        scan_unmatched_delimiters(ctx, &elements, &claimed_dollars, out);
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
                SyntaxKind::InlineHtml => {
                    out.extend(html::analyse_node(ctx, &child));
                    agent_doc_rules::record_html_fold_markers(ctx, &child, facts);
                }
                SyntaxKind::InlineMath => agent_rules::analyse_inline_math(ctx, &child, out),
                SyntaxKind::Emphasis
                | SyntaxKind::Strong
                | SyntaxKind::Strikethrough
                | SyntaxKind::Highlight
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
    claimed_dollars: &[usize],
    out: &mut Vec<Diagnostic>,
) {
    for (idx, element) in elements.iter().enumerate() {
        if claimed_dollars.contains(&idx) {
            continue;
        }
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

/// Reports emphasis that CommonMark's flanking rules leave literal next to CJK
/// text, which is what makes `**内容（括号）**后面` render as plain text and,
/// worse, lets two runs pair across the text between them.
///
/// A delimiter is reported when it is the reason an emphasis the CJK-friendly
/// amendments (`DialectFlags::cjk_friendly_emphasis`) resolve is missing from
/// the document: the amendments would let it open or close where strict
/// CommonMark does not, and it delimits an emphasis the document does not
/// read. Verified quick fixes are computed by [`cjk_emphasis_fix`].
fn scan_cjk_emphasis_delimiters<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    resolved: &RedNode,
    out: &mut Vec<Diagnostic>,
) {
    if ctx.tree.dialect().cjk_friendly_emphasis {
        return;
    }
    let content = read_content(ctx.source, resolved);
    // Flanking is judged against the virtual text of the whole inline
    // content, which is the text the inline parser judged it against, so a
    // run's verdict here is the parser's own.
    let mut gained: Vec<(bool, bool)> = Vec::with_capacity(content.runs.len());
    for run in &content.runs {
        let (start, end) = (run.virtual_range.start, run.virtual_range.end);
        let strict = strict_flanking(&content.text, run.ch, start, end);
        let friendly = cjk_friendly_flanking(&content.text, run.ch, start, end);
        // The amendments also redefine `_` around a non-CJK punctuation +
        // variation-selector sequence. That is a real parser difference, but
        // not the CJK-adjacent problem this diagnostic and its message name.
        let adjacent = cjk_adjacent(&content.text, start, end);
        gained.push((
            adjacent && friendly.0 && !strict.0,
            adjacent && friendly.1 && !strict.1,
        ));
    }
    if gained.iter().all(|&(open, close)| !open && !close) {
        return;
    }

    // The amended reading is what the author wrote; the strict one is what
    // the document shows.
    let references = ctx.tree.references();
    let dialect = ctx.tree.dialect();
    let mut friendly = dialect;
    friendly.cjk_friendly_emphasis = true;
    let amended = emphasis_of(&content, &resolves(&content.text, references, friendly));
    let strict = emphasis_of(&content, &resolves(&content.text, references, dialect));
    if amended.nodes == strict.nodes {
        return;
    }

    // For every run, the amended emphases it delimits and the document does
    // not read, when the run is what blocks them: it cannot open where the
    // amendments let it open, or cannot close where they let it close.
    let mut blocked: Vec<Vec<Pair>> = vec![Vec::new(); content.runs.len()];
    for &pair @ (open_start, open_end, close_start, close_end) in &amended.pairs {
        if strict.has_pair(&pair) {
            continue;
        }
        if let Some(opener) = run_containing(&content, open_start, open_end)
            && gained[opener].0
        {
            blocked[opener].push(pair);
        }
        if let Some(closer) = run_containing(&content, close_start, close_end)
            && gained[closer].1
        {
            blocked[closer].push(pair);
        }
    }
    let blockers: Vec<usize> = (0..content.runs.len())
        .filter(|&index| !blocked[index].is_empty())
        .collect();
    if blockers.is_empty() {
        return;
    }

    let fixes = choose_fixes(
        ctx, &content, &gained, &amended, &strict, &blocked, &blockers,
    );
    for (&index, chosen_edits) in blockers.iter().zip(fixes) {
        let run = &content.runs[index];
        let delimiter = ctx.source.slice(run.range.clone()).into_owned();
        let mut diagnostic = Diagnostic::new(
            DiagnosticCode::Vmd006,
            run.range.clone(),
            ctx.owning.clone(),
            vec![("delimiter".to_owned(), delimiter.clone())],
            format!("Emphasis delimiter `{delimiter}` is not recognised next to CJK text"),
        );
        if let Some(edits) = chosen_edits {
            diagnostic.fixes.push(CodeAction {
                kind: CodeActionKind::PadEmphasisDelimiter,
                fallback_title: format!("Add a space beside `{delimiter}`"),
                is_preferred: true,
                edits,
            });
        }
        out.push(diagnostic);
    }
}

/// The resolved kinds whose tokens the inline parser scanned as prose, so a
/// `*` or `_` run among them is a delimiter run it judged.
const PROSE: [SyntaxKind; 12] = [
    SyntaxKind::InlineContent,
    SyntaxKind::Emphasis,
    SyntaxKind::Strong,
    SyntaxKind::Strikethrough,
    SyntaxKind::Highlight,
    SyntaxKind::Superscript,
    SyntaxKind::Subscript,
    SyntaxKind::Link,
    SyntaxKind::Image,
    SyntaxKind::LinkText,
    SyntaxKind::OpenDelim,
    SyntaxKind::CloseDelim,
];

/// One delimiter run of an inline content, in both coordinate spaces.
pub(super) struct Run {
    /// The run in the document.
    pub(super) range: Range<BufferOffset>,
    /// The run in the content's virtual text, the text without the container
    /// prefixes the block parser left between its lines.
    pub(super) virtual_range: Range<usize>,
    /// `*` or `_`.
    pub(super) ch: u8,
}

/// The virtual text of one inline content and the delimiter runs in it.
pub(super) struct Content {
    pub(super) text: String,
    pub(super) runs: Vec<Run>,
}

/// Reads `resolved` in document order: its virtual text and its delimiter
/// runs. A run the parser split between an opener and a closer (`***` becomes
/// `*` and `**`) is put back together, because flanking is a property of the
/// whole run.
fn read_content<S: TextSource + ?Sized>(source: &S, resolved: &RedNode) -> Content {
    let mut text = String::new();
    let mut runs: Vec<Run> = Vec::new();
    // (element, whether the parser scanned it as prose)
    let mut stack: Vec<(RedElement, bool)> =
        resolved.children().map(|element| (element, true)).collect();
    stack.reverse();
    while let Some((element, prose)) = stack.pop() {
        match element {
            RedElement::Token(token) => {
                let range = token.range();
                let start = text.len();
                text.push_str(&source.slice(range.clone()));
                if !prose {
                    continue;
                }
                let ch = match token.kind() {
                    TokenKind::AsteriskRun => b'*',
                    TokenKind::UnderscoreRun => b'_',
                    _ => continue,
                };
                if let Some(last) = runs.last_mut().filter(|last| {
                    last.ch == ch
                        && last.range.end == range.start
                        && last.virtual_range.end == start
                }) {
                    last.range.end = range.end;
                    last.virtual_range.end = text.len();
                    continue;
                }
                runs.push(Run {
                    range,
                    virtual_range: start..text.len(),
                    ch,
                });
            }
            RedElement::Node(node) => {
                // A container prefix is not part of the virtual text the
                // inline parser judged the runs against.
                if node.kind() == SyntaxKind::ContainerPrefix {
                    continue;
                }
                let prose = prose && PROSE.contains(&node.kind());
                let mut children: Vec<RedElement> = node.children().collect();
                children.reverse();
                stack.extend(children.into_iter().map(|child| (child, prose)));
            }
        }
    }
    Content { text, runs }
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
