//! Document-level Agent-pitfall diagnostic rules (`VMD007`, `VMD008`, `VMD105`).
//!
//! Per-block facts are collected during `walk_block` so `DiagnosticCache` can
//! rebase them cleanly, and judged once the document walk completes.

use std::collections::HashMap;

use pica_buffer::{BufferOffset, TextEdit, TextSource};

use super::facts::{Ctx, Facts, FenceFact, FoldMarkerFact, FoldMarkerKind, HeadingFact};
use super::prefix::continuation_prefix;
use super::{CodeAction, CodeActionKind, Diagnostic, DiagnosticCode};
use crate::cst::{child_of_kind, first_token, text_without_prefixes};
use crate::green::NodeFlags;
use crate::outline::slugify;
use crate::red::RedNode;
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// Collects `VMD007` fence metadata for one `FencedCodeBlock` node.
pub(super) fn record_fence<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    block: &RedNode,
    facts: &mut Facts,
) {
    let Some(opener) = child_of_kind(block, SyntaxKind::OpenFence) else {
        return;
    };
    let open_text = text_without_prefixes(ctx.source, &opener);
    let Some(fence_char) = open_text.as_bytes().first().copied() else {
        return;
    };
    if !matches!(fence_char, b'`' | b'~') {
        return;
    }
    let open_len = open_text
        .bytes()
        .take_while(|&byte| byte == fence_char)
        .count();
    if open_len < 3 {
        return;
    }
    let close_range = child_of_kind(block, SyntaxKind::CloseFence).map(|node| node.range());
    let has_info_string = child_of_kind(block, SyntaxKind::InfoString)
        .is_some_and(|info| !text_without_prefixes(ctx.source, &info).trim().is_empty());
    let missing_close = block.flags().contains(NodeFlags::MISSING_CLOSE);
    let max_inner_fence_len = child_of_kind(block, SyntaxKind::CodeBody)
        .map_or(0, |body| max_inner_fence_run(ctx.source, &body, fence_char));

    facts.fences.push(FenceFact {
        fence_char,
        open_len,
        open_range: opener.range(),
        close_range,
        owning: ctx.owning.clone(),
        has_info_string,
        missing_close,
        max_inner_fence_len,
        continuation_prefix: continuation_prefix(ctx.source, block),
    });
}

fn max_inner_fence_run<S: TextSource + ?Sized>(
    source: &S,
    body: &RedNode,
    fence_char: u8,
) -> usize {
    let text = text_without_prefixes(source, body);
    let mut best = 0usize;
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        if leading_spaces > 3 {
            continue;
        }
        let rest = &line[leading_spaces..];
        let run = rest.bytes().take_while(|&b| b == fence_char).count();
        if run < 3 {
            continue;
        }
        let tail = rest[run..].trim();
        if fence_char == b'`' && tail.contains('`') {
            continue;
        }
        best = best.max(run);
    }
    best
}

/// Collects `VMD008` HTML comment fold markers (`<!-- fold -->`, `<!-- /fold -->`).
pub(super) fn record_html_fold_markers<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    node: &RedNode,
    facts: &mut Facts,
) {
    let raw = ctx.source.slice(node.range());
    let trimmed = raw.trim();
    if !trimmed.starts_with("<!--") || !trimmed.ends_with("-->") {
        return;
    }
    let inner = trimmed
        .strip_prefix("<!--")
        .and_then(|s| s.strip_suffix("-->"))
        .unwrap_or("")
        .trim();
    let lower = inner.to_ascii_lowercase();
    let kind = if lower == "fold"
        || lower.starts_with("fold:")
        || lower.starts_with("fold ")
        || lower.starts_with("fold\t")
    {
        FoldMarkerKind::HtmlOpen
    } else if matches!(
        lower.as_str(),
        "/fold" | "endfold" | "end-fold" | "end fold"
    ) {
        FoldMarkerKind::HtmlClose
    } else {
        return;
    };
    facts.fold_markers.push(FoldMarkerFact {
        kind,
        span: node.range(),
        owning: ctx.owning.clone(),
    });
}

/// Collects `VMD008` directive fold markers (`:::fold ... :::`) from a non-literal block.
pub(super) fn record_directive_fold_markers<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    node: &RedNode,
    facts: &mut Facts,
) {
    let range = node.range();
    let raw = ctx.source.slice(range.clone());
    let base = range.start.get();
    let mut offset = 0usize;
    for segment in raw.split_inclusive('\n') {
        let line_no_lf = segment.strip_suffix('\n').unwrap_or(segment);
        let line = line_no_lf.strip_suffix('\r').unwrap_or(line_no_lf);
        if let Some((kind, local_start, local_end)) = parse_directive_line(line) {
            facts.fold_markers.push(FoldMarkerFact {
                kind,
                span: BufferOffset::new(base + offset + local_start)
                    ..BufferOffset::new(base + offset + local_end),
                owning: ctx.owning.clone(),
            });
        }
        offset += segment.len();
    }
}

fn parse_directive_line(line: &str) -> Option<(FoldMarkerKind, usize, usize)> {
    let mut idx = 0usize;
    let bytes = line.as_bytes();
    while idx < bytes.len() && bytes[idx] == b' ' {
        idx += 1;
    }
    while idx < bytes.len() && bytes[idx] == b'>' {
        idx += 1;
        if idx < bytes.len() && bytes[idx] == b' ' {
            idx += 1;
        }
        while idx < bytes.len() && bytes[idx] == b' ' {
            idx += 1;
        }
    }
    let rest = &line[idx..];
    if !rest.starts_with(":::") {
        return None;
    }
    let colons = rest.bytes().take_while(|&b| b == b':').count();
    let after = rest[colons..].trim();
    let end = idx + rest.trim_end().len();
    if after.is_empty() {
        return Some((FoldMarkerKind::DirectiveClose, idx, end));
    }
    let keyword = after.split_whitespace().next().unwrap_or("");
    let kw_lower = keyword.to_ascii_lowercase();
    if kw_lower == "fold" {
        Some((FoldMarkerKind::DirectiveFoldOpen, idx, end))
    } else if keyword
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    {
        Some((FoldMarkerKind::DirectiveOtherOpen, idx, end))
    } else {
        None
    }
}

/// Collects `VMD105` heading hierarchy & anchor slug facts for a top-level heading.
pub(super) fn record_heading<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    heading: &RedNode,
    facts: &mut Facts,
) {
    let Some(marker) = child_of_kind(heading, SyntaxKind::HeadingMarker) else {
        return;
    };
    let (level, is_atx) = match first_token(&marker) {
        Some(token) if token.kind() == TokenKind::HashRun => {
            let len = BufferOffset::range_len(&token.range());
            (u8::try_from(len).map_or(6, |n| n.min(6)), true)
        }
        Some(token) if token.kind() == TokenKind::EqualsRun => (1, false),
        _ => (2, false),
    };
    let content = child_of_kind(heading, SyntaxKind::InlineContent);
    let title = content
        .as_ref()
        .map(|node| text_without_prefixes(ctx.source, node).trim().to_owned())
        .unwrap_or_default();
    let slug = slugify(&title);
    let title_span = content
        .as_ref()
        .map_or_else(|| marker.range(), RedNode::range);
    facts.headings.push(HeadingFact {
        level,
        is_atx,
        marker_span: marker.range(),
        title_span,
        owning: ctx.owning.clone(),
        slug,
    });
}

/// Runs document-level Agent-pitfall checks (`VMD007`, `VMD008`, `VMD105`) over
/// the rebased per-block [`Facts`].
pub(super) fn analyse_document_facts<S: TextSource + ?Sized>(
    source: &S,
    first_line_ending: Option<&'static str>,
    ends_with_eol: bool,
    facts: &Facts,
    out: &mut Vec<Diagnostic>,
) {
    analyse_nested_fences(&facts.fences, out);
    analyse_fold_markers(
        source,
        first_line_ending,
        ends_with_eol,
        &facts.fold_markers,
        out,
    );
    analyse_headings(&facts.headings, out);
}

fn analyse_nested_fences(fences: &[FenceFact], out: &mut Vec<Diagnostic>) {
    let mut consumed = vec![false; fences.len()];
    for i in 0..fences.len() {
        if consumed[i] {
            continue;
        }
        let fence = &fences[i];
        if fence.max_inner_fence_len < fence.open_len {
            continue;
        }
        if !fence.missing_close
            && let Some(j) = ((i + 1)..fences.len()).find(|&idx| {
                !consumed[idx]
                    && fences[idx].fence_char == fence.fence_char
                    && fences[idx].continuation_prefix == fence.continuation_prefix
                    && !fences[idx].has_info_string
                    && fences[idx].missing_close
                    && fences[idx].open_len >= fence.open_len
            })
        {
            consumed[j] = true;
            let target_len = fence
                .open_len
                .max(fence.max_inner_fence_len)
                .max(fences[j].open_len)
                + 1;
            let escalated: String =
                std::iter::repeat_n(char::from(fence.fence_char), target_len).collect();
            let mut diag = Diagnostic::new(
                DiagnosticCode::Vmd007,
                fence.open_range.clone(),
                fence.owning.clone(),
                vec![
                    ("expected".to_owned(), escalated.clone()),
                    ("len".to_owned(), target_len.to_string()),
                ],
                format!(
                    "Nested code fence truncates outer block; escalate outer fence to `{escalated}`"
                ),
            );
            diag.fixes.push(CodeAction {
                kind: CodeActionKind::EscalateCodeFence,
                fallback_title: format!("Escalate outer fence to `{escalated}`"),
                is_preferred: true,
                edits: vec![
                    TextEdit::replace(fence.open_range.clone(), escalated.clone()),
                    TextEdit::replace(fences[j].open_range.clone(), escalated),
                ],
            });
            out.push(diag);
            continue;
        }

        if let Some(close_range) = &fence.close_range {
            let target_len = fence.open_len.max(fence.max_inner_fence_len) + 1;
            let escalated: String =
                std::iter::repeat_n(char::from(fence.fence_char), target_len).collect();
            let mut diag = Diagnostic::new(
                DiagnosticCode::Vmd007,
                fence.open_range.clone(),
                fence.owning.clone(),
                vec![
                    ("expected".to_owned(), escalated.clone()),
                    ("len".to_owned(), target_len.to_string()),
                ],
                format!(
                    "Code block contains an inner fence of the same or greater length; escalate outer fence to `{escalated}`"
                ),
            );
            diag.fixes.push(CodeAction {
                kind: CodeActionKind::EscalateCodeFence,
                fallback_title: format!("Escalate outer fence to `{escalated}`"),
                is_preferred: true,
                edits: vec![
                    TextEdit::replace(fence.open_range.clone(), escalated.clone()),
                    TextEdit::replace(close_range.clone(), escalated),
                ],
            });
            out.push(diag);
        }
    }
}

fn analyse_fold_markers<S: TextSource + ?Sized>(
    source: &S,
    first_line_ending: Option<&'static str>,
    ends_with_eol: bool,
    markers: &[FoldMarkerFact],
    out: &mut Vec<Diagnostic>,
) {
    #[derive(Clone)]
    enum OpenEntry {
        Html(FoldMarkerFact),
        DirectiveFold(FoldMarkerFact),
        DirectiveOther,
    }

    if markers.is_empty() {
        return;
    }
    let eol = first_line_ending.unwrap_or("\n");
    let doc_end = BufferOffset::new(source.len());
    let needs_leading_eol = !ends_with_eol;

    let mut stack: Vec<OpenEntry> = Vec::new();
    for marker in markers {
        match marker.kind {
            FoldMarkerKind::HtmlOpen => stack.push(OpenEntry::Html(marker.clone())),
            FoldMarkerKind::DirectiveFoldOpen => {
                stack.push(OpenEntry::DirectiveFold(marker.clone()));
            }
            FoldMarkerKind::DirectiveOtherOpen => stack.push(OpenEntry::DirectiveOther),
            FoldMarkerKind::HtmlClose => match stack.last() {
                Some(OpenEntry::Html(_)) => {
                    stack.pop();
                }
                Some(OpenEntry::DirectiveFold(_)) => {
                    out.push(Diagnostic::new(
                        DiagnosticCode::Vmd008,
                        marker.span.clone(),
                        marker.owning.clone(),
                        vec![("kind".to_owned(), "misplaced".to_owned())],
                        "Closing `<!-- /fold -->` appears before an inner `:::fold` is closed",
                    ));
                }
                _ => {
                    out.push(Diagnostic::new(
                        DiagnosticCode::Vmd008,
                        marker.span.clone(),
                        marker.owning.clone(),
                        vec![("kind".to_owned(), "unmatched_close".to_owned())],
                        "Closing fold comment `<!-- /fold -->` has no matching opening `<!-- fold -->`",
                    ));
                }
            },
            FoldMarkerKind::DirectiveClose => match stack.last() {
                Some(OpenEntry::DirectiveFold(_) | OpenEntry::DirectiveOther) => {
                    stack.pop();
                }
                Some(OpenEntry::Html(_)) => {
                    out.push(Diagnostic::new(
                        DiagnosticCode::Vmd008,
                        marker.span.clone(),
                        marker.owning.clone(),
                        vec![("kind".to_owned(), "misplaced".to_owned())],
                        "Closing `:::` appears inside an unclosed `<!-- fold -->` block",
                    ));
                }
                None => {
                    out.push(Diagnostic::new(
                        DiagnosticCode::Vmd008,
                        marker.span.clone(),
                        marker.owning.clone(),
                        vec![("kind".to_owned(), "unmatched_close".to_owned())],
                        "Closing directive marker `:::` has no matching opening marker",
                    ));
                }
            },
        }
    }

    for entry in stack {
        let (marker, closing_token, label) = match entry {
            OpenEntry::Html(m) => (m, "<!-- /fold -->", "<!-- fold -->"),
            OpenEntry::DirectiveFold(m) => (m, ":::", ":::fold"),
            OpenEntry::DirectiveOther => continue,
        };
        let mut insert_text = String::new();
        if needs_leading_eol {
            insert_text.push_str(eol);
        }
        insert_text.push_str(closing_token);
        insert_text.push_str(eol);
        let mut diag = Diagnostic::new(
            DiagnosticCode::Vmd008,
            marker.span,
            marker.owning,
            vec![
                ("kind".to_owned(), "unclosed".to_owned()),
                ("marker".to_owned(), label.to_owned()),
            ],
            format!("Fold marker `{label}` is not closed"),
        );
        diag.fixes.push(CodeAction {
            kind: CodeActionKind::CloseFoldMarker,
            fallback_title: format!("Insert closing `{closing_token}`"),
            is_preferred: true,
            edits: vec![TextEdit::insert(doc_end, insert_text)],
        });
        out.push(diag);
    }
}

fn analyse_headings(headings: &[HeadingFact], out: &mut Vec<Diagnostic>) {
    let mut prev_level: Option<u8> = None;
    let mut seen_slugs: HashMap<&str, usize> = HashMap::new();
    for heading in headings {
        if let Some(prev) = prev_level
            && heading.level > prev + 1
        {
            let expected = prev + 1;
            let mut diag = Diagnostic::new(
                DiagnosticCode::Vmd105,
                heading.marker_span.clone(),
                heading.owning.clone(),
                vec![
                    ("kind".to_owned(), "level_skip".to_owned()),
                    ("previous".to_owned(), prev.to_string()),
                    ("found".to_owned(), heading.level.to_string()),
                    ("expected".to_owned(), expected.to_string()),
                ],
                format!(
                    "Heading level skips from H{prev} to H{} (expected H{expected})",
                    heading.level
                ),
            );
            if heading.is_atx {
                diag.fixes.push(CodeAction {
                    kind: CodeActionKind::NormalizeHeadingLevel,
                    fallback_title: format!("Change heading to H{expected}"),
                    is_preferred: true,
                    edits: vec![TextEdit::replace(
                        heading.marker_span.clone(),
                        "#".repeat(usize::from(expected)),
                    )],
                });
            }
            out.push(diag);
        }
        prev_level = Some(heading.level);

        if !heading.slug.is_empty() {
            let count = seen_slugs.entry(heading.slug.as_str()).or_insert(0);
            *count += 1;
            if *count > 1 {
                out.push(Diagnostic::new(
                    DiagnosticCode::Vmd105,
                    heading.title_span.clone(),
                    heading.owning.clone(),
                    vec![
                        ("kind".to_owned(), "duplicate_slug".to_owned()),
                        ("slug".to_owned(), heading.slug.clone()),
                    ],
                    format!(
                        "Duplicate heading anchor slug `#{}` conflicts with an earlier heading",
                        heading.slug
                    ),
                ));
            }
        }
    }
}
