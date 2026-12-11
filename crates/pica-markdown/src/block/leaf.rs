//! Single-line leaf blocks and indented code (CommonMark §4.1–§4.4).

use pica_buffer::TextSource;

use super::build::{node, push_role, push_tokens, skip_spaces, trim_end_spaces};
use super::open::OpenKind;
use super::{Parser, Step};
use crate::syntax_kind::SyntaxKind;
use crate::text::{Cursor, sub};

/// The deepest ATX heading level.
const MAX_HEADING_LEVEL: usize = 6;

/// Returns the length of the setext underline run at the start of `rest`, if
/// the whole line is one.
pub(super) fn setext_underline(rest: &str) -> Option<usize> {
    let first = *rest.as_bytes().first()?;
    if first != b'=' && first != b'-' {
        return None;
    }
    let run = rest.bytes().take_while(|&b| b == first).count();
    let tail = rest.get(run..)?;
    tail.bytes().all(|b| b == b' ' || b == b'\t').then_some(run)
}

/// Returns `true` when `rest` is a thematic break line.
fn is_thematic_break(rest: &str) -> bool {
    let Some(&first) = rest.as_bytes().first() else {
        return false;
    };
    if !matches!(first, b'*' | b'-' | b'_') {
        return false;
    }
    let mut count = 0;
    for byte in rest.bytes() {
        if byte == first {
            count += 1;
        } else if byte != b' ' && byte != b'\t' {
            return false;
        }
    }
    count >= 3
}

impl<S: TextSource + ?Sized> Parser<'_, S> {
    pub(super) fn start_atx_heading(&mut self, _container: usize, cur: &mut Cursor<'_>) -> Step {
        if cur.indented {
            return Step::No;
        }
        let rest = cur.rest_from(cur.next_nonspace);
        let level = rest.bytes().take_while(|&b| b == b'#').count();
        if level == 0
            || level > MAX_HEADING_LEVEL
            || !matches!(rest.as_bytes().get(level), None | Some(b' ' | b'\t'))
        {
            return Step::No;
        }
        self.close_unmatched();
        let mut children = self.take_lead();
        push_tokens(&mut children, sub(cur.text, self.mark, cur.next_nonspace));
        push_role(
            &mut children,
            SyntaxKind::HeadingMarker,
            sub(rest, 0, level),
        );
        let content_start = skip_spaces(rest, level);
        push_tokens(&mut children, sub(rest, level, content_start));

        // An optional closing sequence: a `#` run preceded by a space or tab
        // (or making up the whole content) and followed only by spaces/tabs.
        let end = trim_end_spaces(rest, content_start, rest.len());
        let mut hashes = end;
        while hashes > content_start && rest.as_bytes().get(hashes - 1) == Some(&b'#') {
            hashes -= 1;
        }
        let closed = hashes < end
            && (hashes == content_start
                || matches!(rest.as_bytes().get(hashes - 1), Some(b' ' | b'\t')));
        let content_end = if closed {
            trim_end_spaces(rest, content_start, hashes)
        } else {
            end
        };
        push_role(
            &mut children,
            SyntaxKind::InlineContent,
            sub(rest, content_start, content_end),
        );
        if closed {
            push_tokens(&mut children, sub(rest, content_end, hashes));
            push_role(
                &mut children,
                SyntaxKind::HeadingMarker,
                sub(rest, hashes, end),
            );
        }
        push_tokens(&mut children, sub(rest, end, rest.len()));
        push_tokens(&mut children, cur.eol);
        cur.advance_to_end();
        self.push_leaf(node(SyntaxKind::Heading, children));
        Step::LineDone
    }

    pub(super) fn start_thematic_break(&mut self, _container: usize, cur: &mut Cursor<'_>) -> Step {
        if cur.indented || !is_thematic_break(cur.rest_from(cur.next_nonspace)) {
            return Step::No;
        }
        self.close_unmatched();
        let children = self.rest_of_line(cur);
        cur.advance_to_end();
        self.push_leaf(node(SyntaxKind::ThematicBreak, children));
        Step::LineDone
    }

    pub(super) fn start_setext_heading(&mut self, container: usize, cur: &mut Cursor<'_>) -> Step {
        let rest = cur.rest_from(cur.next_nonspace);
        if self.dialect.empty_nested_list_items
            && self.stack[..container]
                .iter()
                .any(|block| matches!(block.kind, OpenKind::Item(_)))
            && rest.starts_with('-')
            && matches!(rest.as_bytes().get(1), Some(b' ' | b'\t'))
            && rest.as_bytes()[1..]
                .iter()
                .all(|&b| b == b' ' || b == b'\t')
        {
            return Step::No;
        }
        if cur.indented
            || !matches!(self.kind_at(container), Some(OpenKind::Paragraph(_)))
            || setext_underline(rest).is_none()
        {
            return Step::No;
        }
        self.close_unmatched();
        self.try_setext(cur)
    }

    pub(super) fn start_indented_code(&mut self, _container: usize, cur: &mut Cursor<'_>) -> Step {
        let tip_is_paragraph = matches!(
            self.stack.last().map(|tip| &tip.kind),
            Some(OpenKind::Paragraph(_))
        );
        if !cur.indented || cur.blank || tip_is_paragraph {
            return Step::No;
        }
        cur.advance_offset(4, true);
        self.close_unmatched();
        self.add_child(OpenKind::IndentedCode(Vec::new()));
        let line = self.rest_of_line(cur);
        if let Some(tip) = self.stack.last_mut() {
            tip.children.extend(line);
        }
        Step::LineDone
    }

    /// Adds a matched line to the open indented code block. Blank lines are
    /// held back until a later non-blank line shows they are interior; when
    /// the block closes they become a sibling `BlankLines` instead.
    pub(super) fn add_indented_code_line(&mut self, cur: &Cursor<'_>, blank: bool) {
        let line = self.rest_of_line(cur);
        let Some(tip) = self.stack.last_mut() else {
            return;
        };
        let OpenKind::IndentedCode(trailing) = &mut tip.kind else {
            return;
        };
        if blank {
            trailing.extend(line);
        } else {
            tip.children.append(trailing);
            tip.children.extend(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_classifiers() {
        assert_eq!(setext_underline("=== \t"), Some(3));
        assert_eq!(setext_underline("- -"), None);
        assert!(is_thematic_break("- - -"));
        assert!(is_thematic_break("_____"));
        assert!(!is_thematic_break("--"));
        assert!(!is_thematic_break("**a"));
    }
}
