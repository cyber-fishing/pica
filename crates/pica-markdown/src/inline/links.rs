//! Brackets: links, images, reference links and footnote references
//! (CommonMark §6.3, §6.4).
//!
//! Like the reference implementation, `[` and `![` are pushed on a bracket
//! stack and a `]` decides whether the innermost opener becomes a link.

use std::ops::Range;

use super::Parser;
use super::closers::Closer;
use super::link_syntax::{destination, label, skip_spnl, title, whitespace_before};
use super::span::Span;
use crate::refs::normalize_label;
use crate::syntax_kind::SyntaxKind;

/// An unmatched `[` or `![`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Bracket {
    /// The position of the `[`.
    start: usize,
    /// The position of the `!` for an image, else of the `[`.
    outer_start: usize,
    image: bool,
    /// Set when another bracket was opened after this one; a shortcut
    /// reference may not contain brackets.
    bracket_after: bool,
    /// The delimiter stack top when the bracket was opened.
    pub prev_delim: Option<usize>,
}

/// The part of a link after its text.
#[derive(Debug, Default)]
struct Tail {
    destination: Option<Range<usize>>,
    title: Option<Range<usize>>,
    label: Option<Range<usize>>,
    end: usize,
}

impl Parser<'_> {
    /// A `[`: a footnote reference or explicit `[[term:...]]` glossary
    /// reference when it is one, else a link opener.
    pub(super) fn open_bracket(&mut self) {
        if self.dialect.footnotes
            && let Some(end) = self.footnote_reference_end(self.pos)
        {
            self.footnote_reference(self.pos, end);
            return;
        }
        if self.dialect.glossary
            && let Some((open_end, close_start, end)) = self.term_ref_bounds(self.pos)
        {
            self.spans
                .push(Span::term_ref(self.pos, open_end, close_start, end));
            self.pos = end;
            return;
        }
        self.push_bracket(self.pos, self.pos, false);
        self.pos += 1;
    }

    /// A `!`: an image opener when a `[` follows, plain text otherwise.
    pub(super) fn bang(&mut self) {
        if self.bytes.get(self.pos + 1) == Some(&b'[') {
            self.push_bracket(self.pos, self.pos + 1, true);
            self.pos += 2;
        } else {
            self.pos += 1;
        }
    }

    fn push_bracket(&mut self, outer_start: usize, start: usize, image: bool) {
        if let Some(previous) = self.brackets.last_mut() {
            previous.bracket_after = true;
        }
        self.brackets.push(Bracket {
            start,
            outer_start,
            image,
            bracket_after: false,
            prev_delim: self.delims.top(),
        });
    }

    /// Pops the innermost bracket, keeping the deactivation floor valid.
    fn pop_bracket(&mut self) {
        self.brackets.pop();
        self.link_floor = self.link_floor.min(self.brackets.len());
    }

    /// A `]`: turns the innermost opener into a link or image when a
    /// destination or a known reference follows.
    pub(super) fn close_bracket(&mut self) {
        let close = self.pos;
        let after = close + 1;
        self.pos = after;
        let Some(opener) = self.brackets.last().copied() else {
            return;
        };
        // "No links inside links": openers below the floor are dead.
        let active = opener.image || self.brackets.len() > self.link_floor;
        if !active {
            self.pop_bracket();
            return;
        }
        let tail = self
            .inline_tail(after)
            .or_else(|| self.reference_tail(&opener, close));
        let Some(tail) = tail else {
            self.pop_bracket();
            return;
        };
        self.pos = tail.end;
        self.spans.push(Span::container(
            SyntaxKind::LinkText,
            opener.start,
            opener.start + 1,
            close,
            close + 1,
        ));
        let flat = |kind, range: &Option<Range<usize>>| {
            range
                .as_ref()
                .map(|range| Span::flat(kind, range.start, range.end))
        };
        self.spans
            .extend(flat(SyntaxKind::Destination, &tail.destination));
        self.spans.extend(flat(SyntaxKind::Title, &tail.title));
        self.spans.extend(flat(SyntaxKind::RefLabel, &tail.label));
        let (kind, open_end) = if opener.image {
            (SyntaxKind::Image, opener.outer_start + 1)
        } else {
            (SyntaxKind::Link, opener.outer_start)
        };
        self.spans.push(Span::container(
            kind,
            opener.outer_start,
            open_end,
            tail.end,
            tail.end,
        ));
        self.process_emphasis(opener.prev_delim);
        self.pop_bracket();
        if !opener.image {
            self.link_floor = self.brackets.len();
        }
    }

    /// `(destination "title")` after the closing bracket.
    fn inline_tail(&self, after: usize) -> Option<Tail> {
        if self.bytes.get(after) != Some(&b'(') {
            return None;
        }
        let dest_start = skip_spnl(self.text, after + 1);
        let dest_end = destination(self.text, dest_start)?;
        let mut at = skip_spnl(self.text, dest_end);
        let mut title_range = None;
        if whitespace_before(self.text, at)
            && let Some(end) = title(self.text, at)
        {
            title_range = Some(at..end);
            at = end;
        }
        at = skip_spnl(self.text, at);
        (self.bytes.get(at) == Some(&b')')).then(|| Tail {
            destination: (dest_end > dest_start).then_some(dest_start..dest_end),
            title: title_range,
            label: None,
            end: at + 1,
        })
    }

    /// A full (`[a][b]`), collapsed (`[a][]`) or shortcut (`[a]`) reference
    /// to a link reference definition.
    fn reference_tail(&mut self, opener: &Bracket, close: usize) -> Option<Tail> {
        let after = close + 1;
        let label_end = label(self.text, after);
        let name = match label_end {
            Some(end) if end - after > 2 => after + 1..end - 1,
            _ if !opener.bracket_after => opener.start + 1..close,
            _ => return None,
        };
        let name = self.text.get(name)?;
        self.dependencies.links.insert(normalize_label(name));
        self.references.link(name)?;
        Some(Tail {
            label: label_end.map(|end| after..end),
            end: label_end.unwrap_or(after),
            ..Tail::default()
        })
    }

    /// Returns the end of a `[^id]` footnote reference at `at` whose id is
    /// defined in the document.
    fn footnote_reference_end(&mut self, at: usize) -> Option<usize> {
        if !self.text.get(at..)?.starts_with("[^") {
            return None;
        }
        let close = self.closers.find(self.text, at + 2, Closer::Bracket)?;
        let id = self.text.get(at + 2..close)?;
        let syntactically_valid =
            !id.is_empty() && !id.contains([' ', '\t', '\n', '\r', '[', '\0']);
        if syntactically_valid {
            self.dependencies.footnotes.insert(normalize_label(id));
        }
        (syntactically_valid && self.references.footnote(id).is_some()).then_some(close + 1)
    }

    /// Records the footnote reference `[^id]` spanning `start..end`.
    fn footnote_reference(&mut self, start: usize, end: usize) {
        self.spans.push(Span::container(
            SyntaxKind::FootnoteRef,
            start,
            start,
            end,
            end,
        ));
        self.spans.push(Span::wrapped(
            SyntaxKind::FootnoteMarker,
            SyntaxKind::FootnoteId,
            start,
            start + 2,
            end - 1,
            end,
        ));
        self.pos = end;
    }

    /// Scans an explicit inline glossary reference `[[term:Term]]` or
    /// `[[term:Term|Display]]` starting at `at`.
    ///
    /// Returns `(open_end, close_start, end)` where `at..open_end` is the
    /// foldable opening syntax (`[[term:` or `[[term:Term|`), `open_end..close_start`
    /// is the visible display text, and `close_start..end` is `]]`.
    fn term_ref_bounds(&self, at: usize) -> Option<(usize, usize, usize)> {
        const PREFIX: &str = "[[term:";
        const MAX_TERM_REF_CHARS: usize = 256;

        let rest = self.text.get(at..)?.strip_prefix(PREFIX)?;
        let content_start = at + PREFIX.len();
        let bytes = rest.as_bytes();
        let mut i = 0_usize;
        let mut chars = 0_usize;
        let mut close_rel = None;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b']' && bytes.get(i + 1) == Some(&b']') {
                close_rel = Some(i);
                break;
            }
            if matches!(b, b'\n' | b'\r' | b'[' | b']' | b'\0') {
                return None;
            }
            if b & 0xc0 != 0x80 {
                chars += 1;
                if chars > MAX_TERM_REF_CHARS {
                    return None;
                }
            }
            i += 1;
        }
        let close_rel = close_rel?;
        let inner = rest.get(..close_rel)?;
        let close_start = content_start + close_rel;
        let end = close_start + 2;

        if let Some(pipe_rel) = inner.find('|') {
            let term = inner[..pipe_rel].trim();
            let display = &inner[pipe_rel + 1..];
            if term.is_empty() || display.trim().is_empty() {
                return None;
            }
            let open_end = content_start + pipe_rel + 1;
            Some((open_end, close_start, end))
        } else {
            if inner.trim().is_empty() {
                return None;
            }
            Some((content_start, close_start, end))
        }
    }
}
