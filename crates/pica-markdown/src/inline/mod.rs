//! The inline parser: CommonMark §6 plus the GFM and Pica inline extensions.
//!
//! It resolves the flat lexer tokens of one `InlineContent` node into a tree
//! of inline nodes. The algorithm is the one of the CommonMark reference
//! implementation: a left-to-right scan, a delimiter stack for emphasis, a
//! bracket stack for links and images. Scanning works on the *virtual text*
//! of the content, which is the source text without the `ContainerPrefix`
//! nodes the block parser left between lines (they are invisible trivia that
//! belongs to the line break before them) and is put back when the green tree
//! is built. See `docs/markdown-frontend.zh-CN.md` §5.3 and §6.3.

mod autolink;
mod build;
mod cache;
mod chars;
mod cjk;
mod cjk_table;
mod closers;
mod code;
mod emphasis;
mod entities;
mod entities_table;
mod html_tag;
mod link_syntax;
mod links;
mod span;

use std::sync::Arc;

use pica_buffer::{BufferOffset, TextSource};

use self::build::{Builder, Gap};
use self::chars::next_boundary;
use self::closers::CloserMemo;
use self::emphasis::DelimStack;
use self::links::Bracket;
use self::span::Span;
pub(crate) use cache::InlineCache;
pub use cache::InlineCacheStats;
pub(crate) use emphasis::{cjk_adjacent, cjk_friendly_flanking, strict_flanking};
pub use entities::{decode_reference, unescape};
pub(crate) use link_syntax::normalize_uri;

use crate::dialect::DialectFlags;
use crate::green::{ChildRef, GreenNode};
use crate::refs::{ReferenceDependencies, ReferenceIndex, ReferenceSnapshot};
use crate::syntax_kind::SyntaxKind;

/// Resolves the inline structure of an unresolved `InlineContent` node.
///
/// `content` is a node of the block tree whose first byte is at `base` in
/// `source`. The result is an `InlineContent` node that covers exactly the
/// same bytes: leaf tokens may be split (a `***` run becomes `*` and `**`)
/// but are never dropped, duplicated or reordered. The function is pure;
/// [`crate::SyntaxTree::inline`] adds caching.
#[must_use]
pub fn parse_inline(
    source: &(impl TextSource + ?Sized),
    content: &GreenNode,
    base: BufferOffset,
    references: &ReferenceIndex,
    dialect: DialectFlags,
) -> Arc<GreenNode> {
    parse_inline_snapshot(source, content, base, references, dialect).0
}

pub(crate) fn parse_inline_snapshot(
    source: &(impl TextSource + ?Sized),
    content: &GreenNode,
    base: BufferOffset,
    references: &ReferenceIndex,
    dialect: DialectFlags,
) -> (Arc<GreenNode>, ReferenceSnapshot) {
    let unresolved = || Arc::new(content.clone());
    let Some((text, gaps)) = virtual_text(source, content, base) else {
        return (unresolved(), ReferenceSnapshot::default());
    };
    let mut parser = Parser::new(&text, references, dialect);
    parser.parse();
    let spans = std::mem::take(&mut parser.spans);
    let dependencies = std::mem::take(&mut parser.dependencies);
    let snapshot = dependencies.snapshot(references);
    let resolved = Builder::new(&text, gaps, dialect.gfm_autolinks).build(spans);
    // The builder is lossless by construction; this is the last line of
    // defence for the whole product's "one parser" invariant.
    if resolved.text_len() == content.text_len() {
        (resolved, snapshot)
    } else {
        debug_assert!(false, "inline resolution changed the length");
        (unresolved(), ReferenceSnapshot::default())
    }
}

/// Reads the content's text without its container prefixes and records where
/// each prefix belongs. Returns `None` when the source does not hold the
/// content.
fn virtual_text(
    source: &(impl TextSource + ?Sized),
    content: &GreenNode,
    base: BufferOffset,
) -> Option<(String, Vec<Gap>)> {
    let len = content.text_len() as usize;
    let raw = source.slice(base..base + len);
    if raw.len() != len {
        return None;
    }
    let mut text = String::with_capacity(len);
    let mut gaps = Vec::new();
    let mut offset = 0;
    for child in content.elements() {
        let end = offset + child.text_len() as usize;
        match child {
            ChildRef::Node(node) if node.kind() == SyntaxKind::ContainerPrefix => gaps.push(Gap {
                at: text.len(),
                node: Arc::clone(node),
            }),
            _ => text.push_str(raw.get(offset..end)?),
        }
        offset = end;
    }
    Some((text, gaps))
}

/// The state of one inline parse.
struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    references: &'a ReferenceIndex,
    dialect: DialectFlags,
    /// The scan position.
    pos: usize,
    spans: Vec<Span>,
    delims: DelimStack,
    brackets: Vec<Bracket>,
    /// Brackets below this stack height that are not images can no longer
    /// become links: a link was matched above them.
    link_floor: usize,
    /// Which bytes interrupt a run of plain text.
    special: [bool; 256],
    /// Maximal backtick runs by length, built on first use.
    ticks: Option<code::TickIndex>,
    /// Per `$` run length, the earliest offset from which a search for a
    /// closing run found none.
    dependencies: ReferenceDependencies,
    math_failed_from: [Option<usize>; 3],
    /// The same for `\(...\)`.
    paren_math_failed_from: Option<usize>,
    /// Closers (`>`, `?>`, `-->`, `]]>`, `]`) known not to occur from some
    /// offset on.
    closers: CloserMemo,
    /// Whitespace characters before each byte, built on first use.
    whitespace_counts: Option<Vec<u32>>,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, references: &'a ReferenceIndex, dialect: DialectFlags) -> Self {
        let mut special = [false; 256];
        let mut mark = |bytes: &[u8]| {
            for &byte in bytes {
                if let Some(slot) = special.get_mut(usize::from(byte)) {
                    *slot = true;
                }
            }
        };
        mark(b"\n\r\\`[]!<&*_");
        if dialect.strikethrough || dialect.superscript_subscript {
            mark(b"~");
        }
        if dialect.superscript_subscript {
            mark(b"^");
        }
        if dialect.highlight {
            mark(b"=");
        }
        if dialect.math {
            mark(b"$");
        }
        Self {
            text,
            bytes: text.as_bytes(),
            references,
            dialect,
            pos: 0,
            spans: Vec::new(),
            delims: DelimStack::default(),
            brackets: Vec::new(),
            link_floor: 0,
            special,
            ticks: None,
            math_failed_from: [None; 3],
            paren_math_failed_from: None,
            closers: CloserMemo::default(),
            dependencies: ReferenceDependencies::default(),
            whitespace_counts: None,
        }
    }

    /// Scans the whole text and resolves delimiters at the end.
    fn parse(&mut self) {
        while let Some(&byte) = self.bytes.get(self.pos) {
            match byte {
                b'\n' | b'\r' => self.line_break(),
                b'\\' => self.backslash(),
                b'`' => self.backticks(),
                b'*' | b'_' | b'~' | b'^' | b'=' => self.delimiter_run(byte),
                b'$' if self.dialect.math => self.dollar(),
                b'[' => self.open_bracket(),
                b'!' => self.bang(),
                b']' => self.close_bracket(),
                b'<' => self.angle(),
                b'&' => self.ampersand(),
                _ => self.skip_plain(),
            }
        }
        self.process_emphasis(None);
    }

    /// Skips to the next byte that may start a construct. A special byte that
    /// does not start one in this dialect is plain text.
    fn skip_plain(&mut self) {
        self.pos = next_boundary(self.text, self.pos);
        while let Some(&byte) = self.bytes.get(self.pos) {
            if self
                .special
                .get(usize::from(byte))
                .copied()
                .unwrap_or(false)
            {
                break;
            }
            self.pos += 1;
        }
    }

    /// The length of the line ending at `at`, or `0`.
    fn line_ending_len(&self, at: usize) -> usize {
        match self.bytes.get(at) {
            Some(b'\r') if self.bytes.get(at + 1) == Some(&b'\n') => 2,
            Some(b'\n' | b'\r') => 1,
            _ => 0,
        }
    }

    /// The end of the spaces and tabs starting at `at`.
    fn skip_blanks(&self, mut at: usize) -> usize {
        while matches!(self.bytes.get(at), Some(b' ' | b'\t')) {
            at += 1;
        }
        at
    }

    /// A line ending: a hard break after two or more spaces, a soft break
    /// otherwise. The leading blanks of the next line belong to the break.
    fn line_break(&mut self) {
        let newline = self.pos;
        let end = newline + self.line_ending_len(newline);
        let mut spaces = 0;
        while newline > spaces && self.bytes.get(newline - spaces - 1) == Some(&b' ') {
            spaces += 1;
        }
        let end = self.skip_blanks(end);
        if spaces >= 2 {
            self.spans
                .push(Span::flat(SyntaxKind::HardBreak, newline - spaces, end));
        } else {
            self.spans
                .push(Span::flat(SyntaxKind::SoftBreak, newline, end));
        }
        self.pos = end;
    }

    /// A backslash: a hard break before a line ending, an escape before ASCII
    /// punctuation, inline math `\(...\)` when enabled, a literal otherwise.
    fn backslash(&mut self) {
        let start = self.pos;
        let after = start + 1;
        let newline = self.line_ending_len(after);
        if newline > 0 {
            let end = self.skip_blanks(after + newline);
            self.spans
                .push(Span::flat(SyntaxKind::HardBreak, start, end));
            self.pos = end;
            return;
        }
        let next = self.bytes.get(after).copied();
        if next == Some(b'(') && self.dialect.math && self.paren_math(start) {
            return;
        }
        match next {
            Some(next) if chars::is_ascii_punctuation(next) => {
                self.spans
                    .push(Span::flat(SyntaxKind::Escape, start, after + 1));
                self.pos = after + 1;
            }
            _ => self.pos = after,
        }
    }

    /// An `&`: a character reference when well formed, plain text otherwise.
    fn ampersand(&mut self) {
        match entities::reference_at(self.text, self.pos) {
            Some((end, _)) => {
                self.spans
                    .push(Span::flat(SyntaxKind::CharacterReference, self.pos, end));
                self.pos = end;
            }
            None => self.pos += 1,
        }
    }

    /// A `<`: an autolink, raw HTML, or plain text.
    fn angle(&mut self) {
        let at = self.pos;
        if let Some(end) = autolink::angle_autolink(self.text, at, &mut self.closers) {
            self.spans.push(Span::flat(SyntaxKind::Autolink, at, end));
            self.pos = end;
        } else if let Some(end) = html_tag::inline_html(self.text, at, &mut self.closers) {
            self.spans.push(Span::flat(SyntaxKind::InlineHtml, at, end));
            self.pos = end;
        } else {
            self.pos += 1;
        }
    }
}
