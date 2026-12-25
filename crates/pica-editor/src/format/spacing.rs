//! Spacing after block markers, container prefixes, display-block isolation,
//! and before line ends.

use pica_buffer::{BufferOffset, TextSource};
use pica_markdown::{NodeFlags, RedElement, RedNode, SyntaxKind, TokenKind};

use super::sink::Sink;

/// Single space after an ATX opening marker and before its closing marker;
/// trailing whitespace of every heading line goes. A `#Title` without a
/// space is a paragraph (CommonMark) and never reaches this function.
pub(super) fn heading(sink: &mut Sink<'_>, heading: &RedNode) {
    let children: Vec<RedElement> = heading.children().collect();
    for (index, element) in children.iter().enumerate() {
        if let RedElement::Token(token) = element
            && token.kind() == TokenKind::Whitespace
            && ends_line(children.get(index + 1))
        {
            sink.trim_end(token.range());
        }
    }
    let Some(open) = children.iter().position(is_atx_marker) else {
        return;
    };
    let after_open = children.get(open + 1..).unwrap_or_default();
    if let [RedElement::Token(gap), RedElement::Node(content), rest @ ..] = after_open
        && content.kind() == SyntaxKind::InlineContent
    {
        single_space(sink, gap);
        if let [RedElement::Token(gap), RedElement::Node(closing), ..] = rest
            && is_atx_marker(&RedElement::Node(closing.clone()))
        {
            single_space(sink, gap);
        }
    }
}

/// A single space between a list marker and its content, and between a task
/// checkbox and its text. An empty item loses the whitespace after its
/// marker. A lone space, a tab or indented code (the item starts with a
/// block, not text) is left alone.
pub(super) fn list_item(sink: &mut Sink<'_>, item: &RedNode) {
    let children: Vec<RedElement> = item.children().collect();
    let marker = children.iter().position(
        |child| matches!(child, RedElement::Node(node) if node.kind() == SyntaxKind::ListMarker),
    );
    if let Some(after) = marker.and_then(|index| children.get(index + 1..))
        && let [RedElement::Token(gap), rest @ ..] = after
        && gap.kind() == TokenKind::Whitespace
    {
        let only_ws_or_eol = rest.iter().all(|el| {
            matches!(
                el,
                RedElement::Token(t) if matches!(t.kind(), TokenKind::Whitespace | TokenKind::LineEnding)
            )
        });
        if only_ws_or_eol {
            // Keep one space after an empty list marker so nested empty
            // items (`1. a\n   - `) never become Setext headings (#487, #620).
            single_space(sink, gap);
            for extra in rest {
                if let RedElement::Token(t) = extra
                    && t.kind() == TokenKind::Whitespace
                {
                    sink.trim_end(t.range());
                }
            }
        } else if let Some(RedElement::Node(node)) = rest.first()
            && node.kind() != SyntaxKind::IndentedCodeBlock
        {
            single_space(sink, gap);
        }
    }
    for pair in children.windows(2) {
        if let [RedElement::Node(checkbox), RedElement::Node(text)] = pair
            && checkbox.kind() == SyntaxKind::TaskCheckbox
            && let Some(RedElement::Token(gap)) = text.children().next()
            && gap.kind() == TokenKind::Whitespace
        {
            single_space(sink, &gap);
        }
    }
}

fn is_atx_marker(element: &RedElement) -> bool {
    matches!(element, RedElement::Node(node)
        if node.kind() == SyntaxKind::HeadingMarker
            && node.descendant_tokens().first().is_some_and(|t| t.kind() == TokenKind::HashRun))
}

/// Whether `next` is a line ending (a soft break counts) or the end of the
/// node.
pub(super) fn ends_line(next: Option<&RedElement>) -> bool {
    match next {
        None => true,
        Some(RedElement::Token(token)) => token.kind() == TokenKind::LineEnding,
        Some(RedElement::Node(node)) => node.kind() == SyntaxKind::SoftBreak,
    }
}

/// Normalizes blockquote `> ` prefixes inside `quote`:
/// - `>text` becomes `> text`;
/// - `>  text` or `>   text` (2–3 spaces) collapses to `> text` when not inside
///   literal blocks (structural ownership is proved by `verify::accept`).
pub(super) fn blockquote_prefixes(sink: &mut Sink<'_>, quote: &RedNode) {
    let mut stack = vec![quote.clone()];
    while let Some(node) = stack.pop() {
        if matches!(
            node.kind(),
            SyntaxKind::BlankLines
                | SyntaxKind::FencedCodeBlock
                | SyntaxKind::IndentedCodeBlock
                | SyntaxKind::MathBlock
                | SyntaxKind::Frontmatter
                | SyntaxKind::HtmlBlock
                | SyntaxKind::List
                | SyntaxKind::ListItem
        ) {
            continue;
        }
        for child in node.child_nodes() {
            if matches!(
                child.kind(),
                SyntaxKind::ContainerPrefix | SyntaxKind::QuoteMarker
            ) {
                normalize_quote_prefix_node(sink, &child);
            } else {
                stack.push(child);
            }
        }
    }
}

fn normalize_quote_prefix_node(sink: &mut Sink<'_>, prefix: &RedNode) {
    let range = prefix.range();
    // Include up to 3 spaces immediately following a `QuoteMarker` or `ContainerPrefix`
    // before prose text on the same line (e.g. `>   world` where `> ` is the prefix
    // and `  ` is leading whitespace on the paragraph).
    let mut full_end = range.end;
    let tail = sink
        .text()
        .slice(range.end..sink.text().end().min(range.end + 5));
    let extra_spaces = tail.bytes().take_while(|&b| b == b' ').count();
    if extra_spaces >= 4 {
        // Keep >= 4 spaces after `>` intact (indented code inside blockquote).
        return;
    }
    let after_extra = tail.as_bytes().get(extra_spaces).copied();
    let extra_is_line_end = after_extra.is_none() || matches!(after_extra, Some(b'\n' | b'\r'));
    let starts_fence_after_spaces = {
        let fence_start = range.end + extra_spaces;
        let probe = sink
            .text()
            .slice(fence_start..sink.text().end().min(fence_start + 3));
        probe.starts_with("```")
            || probe.starts_with("~~~")
            || probe.starts_with("$$")
            || probe.starts_with("\\[")
    };
    if extra_spaces > 0 && extra_spaces <= 3 && !extra_is_line_end && !starts_fence_after_spaces {
        full_end = range.end + extra_spaces;
    }
    let full_range = range.start..full_end;
    let raw = sink.text().slice(full_range.clone()).into_owned();
    if !raw.contains('>') || raw.contains('\t') {
        return;
    }
    // Preserve extra indentation spaces before a quoted fenced code/math opener
    // (`>  ```sh`) so its body lines keep the exact same stripped indent (#619).
    if starts_fence_after_spaces {
        return;
    }
    let after = sink
        .text()
        .slice(full_end..sink.text().end().min(full_end + 1));
    let followed_by_eol_or_eof = after.is_empty() || matches!(after.as_bytes()[0], b'\n' | b'\r');
    let mut normalized = String::with_capacity(raw.len() + 2);
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut saw_gt = false;
    while i < bytes.len() {
        if bytes[i] == b'>' {
            saw_gt = true;
            normalized.push('>');
            i += 1;
            let sp_start = i;
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            let spaces = i - sp_start;
            let at_end = i == bytes.len();
            if at_end && (followed_by_eol_or_eof || after.starts_with(' ')) {
                // Empty quoted blank line `>` stays free of trailing space, and
                // we never double a space that already sits past `full_range`.
            } else if spaces <= 3 {
                normalized.push(' ');
            } else {
                // Keep >= 4 spaces intact (potential indented code inside quote).
                for _ in 0..spaces {
                    normalized.push(' ');
                }
            }
        } else {
            normalized.push(char::from(bytes[i]));
            i += 1;
        }
    }
    if saw_gt && normalized != raw {
        sink.replace(full_range, &normalized);
    }
}

/// Normalizes irregular nested-list leading indentation inside `item` to the
/// parent item's canonical content column (keeping uniform 2- or 4-space
/// nested lists intact while fixing uneven sibling indents like 3 or 5 spaces).
pub(super) fn nested_list_indent(sink: &mut Sink<'_>, item: &RedNode) {
    let Some(marker) = item.children().find_map(|el| match el {
        RedElement::Node(n) if n.kind() == SyntaxKind::ListMarker => Some(n),
        _ => None,
    }) else {
        return;
    };
    let parent_indent = leading_spaces_before(sink.text(), marker.range().start);
    let marker_len = BufferOffset::range_len(&marker.range());
    let canonical_col = parent_indent + marker_len + 1;
    for child in item.child_nodes() {
        if child.kind() != SyntaxKind::List {
            continue;
        }
        let child_markers: Vec<BufferOffset> = child
            .child_nodes()
            .filter(|n| n.kind() == SyntaxKind::ListItem)
            .filter_map(|ci| {
                ci.children().find_map(|el| match el {
                    RedElement::Node(n) if n.kind() == SyntaxKind::ListMarker => {
                        Some(n.range().start)
                    }
                    _ => None,
                })
            })
            .collect();
        if child_markers.is_empty() {
            continue;
        }
        let mut indents: Vec<(BufferOffset, usize)> = Vec::with_capacity(child_markers.len());
        for m_start in child_markers {
            let line_start = line_start_of(sink.text(), m_start);
            let slice = sink.text().slice(line_start..m_start);
            if !slice.bytes().all(|b| b == b' ') {
                return;
            }
            indents.push((line_start, slice.len()));
        }
        // Preserve already-uniform standard 2-space or 4-space nested indents.
        let first = indents[0].1;
        let uniform = indents.iter().all(|&(_, n)| n == first);
        if uniform && (first == canonical_col || first == parent_indent + 4) {
            continue;
        }
        for (line_start, actual) in indents {
            if actual == canonical_col {
                continue;
            }
            let indent_range = line_start..(line_start + actual);
            sink.replace(indent_range, &" ".repeat(canonical_col));
        }
    }
}

/// Inserts a blank line separating a display block (`FencedCodeBlock`,
/// `MathBlock`, `Table`) from an immediately adjacent non-blank sibling block.
pub(super) fn isolate_display_block_pair(
    sink: &mut Sink<'_>,
    prev: &RedNode,
    next: &RedNode,
    eol: &str,
) {
    if prev.kind() == SyntaxKind::BlankLines || next.kind() == SyntaxKind::BlankLines {
        return;
    }
    let touches_display = is_display_block(prev) || is_display_block(next);
    if !touches_display {
        return;
    }
    if prev.flags().contains(NodeFlags::MISSING_CLOSE)
        || next.flags().contains(NodeFlags::MISSING_CLOSE)
    {
        return;
    }
    // Only insert when `prev` ends with a single line ending and does not
    // already carry a trailing blank line (e.g. a loose List ending in `\n\n`).
    let at = prev.range().end;
    if at != next.range().start || at == BufferOffset::ZERO {
        return;
    }
    let prev_text = sink.text().slice(prev.range());
    if !prev_text.ends_with('\n') && !prev_text.ends_with('\r') {
        return;
    }
    if ends_with_blank_line(&prev_text) {
        return;
    }
    sink.replace(at..at, eol);
}

fn ends_with_blank_line(text: &str) -> bool {
    let trimmed = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .or_else(|| text.strip_suffix('\r'));
    let Some(before_last_eol) = trimmed else {
        return false;
    };
    let last_line = before_last_eol
        .rsplit(['\n', '\r'])
        .next()
        .unwrap_or(before_last_eol);
    last_line.bytes().all(|b| b == b' ' || b == b'\t')
}

fn is_display_block(node: &RedNode) -> bool {
    matches!(
        node.kind(),
        SyntaxKind::FencedCodeBlock | SyntaxKind::MathBlock | SyntaxKind::Table
    )
}

fn line_start_of(text: &pica_buffer::Rope, offset: BufferOffset) -> BufferOffset {
    let point = text.offset_to_point(offset);
    text.line_range(point.row).map_or(offset, |line| line.start)
}

fn leading_spaces_before(text: &pica_buffer::Rope, offset: BufferOffset) -> usize {
    let start = line_start_of(text, offset);
    if start >= offset {
        return 0;
    }
    let prefix = text.slice(start..offset);
    prefix.bytes().take_while(|&b| b == b' ').count()
}

/// Collapses a run of two or more spaces to one; anything else (a tab, a
/// single space, other Unicode whitespace) stays.
fn single_space(sink: &mut Sink<'_>, gap: &pica_markdown::RedToken) {
    let range = gap.range();
    let text = sink.text().slice(range.clone());
    if text.len() > 1 && text.bytes().all(|byte| byte == b' ') {
        sink.replace(range, " ");
    }
}
