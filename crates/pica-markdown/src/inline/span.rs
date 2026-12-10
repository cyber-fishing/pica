//! The intermediate result of inline parsing: a flat list of spans.
//!
//! The parser never builds nested nodes while it scans. It records, for every
//! construct it recognises, a [`Span`] over the virtual text; the spans of one
//! inline run form a laminar family (any two are disjoint or nested), and
//! [`super::build`] turns them into a green tree in one pass. Text that no
//! span covers is plain text and becomes bare lexer tokens.

use crate::syntax_kind::SyntaxKind;

/// What lies between the delimiters of a [`Shape::Delimited`] span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Inner {
    /// Child spans and plain text.
    Children,
    /// Verbatim text, wrapped in a node of the given kind when there is one.
    Raw(Option<SyntaxKind>),
}

/// How the bytes of a span are arranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    /// Every byte is a leaf token directly under the node.
    Flat,
    /// An opening part, an inner part and a closing part.
    Delimited {
        /// The end of the opening part (the start of the inner part).
        open_end: usize,
        /// The start of the closing part (the end of the inner part).
        close_start: usize,
        /// The node wrapping the opening tokens; bare tokens when `None`.
        open_kind: Option<SyntaxKind>,
        /// The node wrapping the closing tokens; bare tokens when `None`.
        close_kind: Option<SyntaxKind>,
        /// The content between the two parts.
        inner: Inner,
    },
}

/// One recognised inline construct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    /// The node kind.
    pub kind: SyntaxKind,
    /// The first byte of the node in the virtual text.
    pub start: usize,
    /// One past the last byte of the node.
    pub end: usize,
    /// The arrangement of the node's bytes.
    pub shape: Shape,
}

impl Span {
    /// A node made only of leaf tokens.
    pub fn flat(kind: SyntaxKind, start: usize, end: usize) -> Self {
        Self {
            kind,
            start,
            end,
            shape: Shape::Flat,
        }
    }

    /// A node with bare opening and closing tokens around child content.
    pub fn container(
        kind: SyntaxKind,
        start: usize,
        open_end: usize,
        close_start: usize,
        end: usize,
    ) -> Self {
        Self {
            kind,
            start,
            end,
            shape: Shape::Delimited {
                open_end,
                close_start,
                open_kind: None,
                close_kind: None,
                inner: Inner::Children,
            },
        }
    }

    /// A node with bare delimiter tokens around verbatim text that is wrapped
    /// in a node of kind `wrapper`.
    pub fn wrapped(
        kind: SyntaxKind,
        wrapper: SyntaxKind,
        start: usize,
        open_end: usize,
        close_start: usize,
        end: usize,
    ) -> Self {
        Self {
            kind,
            start,
            end,
            shape: Shape::Delimited {
                open_end,
                close_start,
                open_kind: None,
                close_kind: None,
                inner: Inner::Raw(Some(wrapper)),
            },
        }
    }

    /// A formatting node: `OpenDelim`, child content, `CloseDelim`.
    pub fn emphasis(
        kind: SyntaxKind,
        start: usize,
        open_end: usize,
        close_start: usize,
        end: usize,
    ) -> Self {
        Self {
            kind,
            start,
            end,
            shape: Shape::Delimited {
                open_end,
                close_start,
                open_kind: Some(SyntaxKind::OpenDelim),
                close_kind: Some(SyntaxKind::CloseDelim),
                inner: Inner::Children,
            },
        }
    }

    /// A code span: `OpenDelim`, verbatim tokens, `CloseDelim`.
    pub fn code(start: usize, open_end: usize, close_start: usize, end: usize) -> Self {
        Self {
            kind: SyntaxKind::CodeSpan,
            start,
            end,
            shape: Shape::Delimited {
                open_end,
                close_start,
                open_kind: Some(SyntaxKind::OpenDelim),
                close_kind: Some(SyntaxKind::CloseDelim),
                inner: Inner::Raw(None),
            },
        }
    }

    /// An explicit inline glossary term reference (`[[term:Term]]` or `[[term:Term|Display]]`):
    /// `OpenDelim` (`[[term:` or `[[term:Term|`), verbatim display tokens, `CloseDelim` (`]]`).
    pub fn term_ref(start: usize, open_end: usize, close_start: usize, end: usize) -> Self {
        Self {
            kind: SyntaxKind::TermRef,
            start,
            end,
            shape: Shape::Delimited {
                open_end,
                close_start,
                open_kind: Some(SyntaxKind::OpenDelim),
                close_kind: Some(SyntaxKind::CloseDelim),
                inner: Inner::Raw(None),
            },
        }
    }

    /// An inline math span: `OpenMathDelim`, `MathBody`, `CloseMathDelim`.
    pub fn math(start: usize, open_end: usize, close_start: usize, end: usize) -> Self {
        Self {
            kind: SyntaxKind::InlineMath,
            start,
            end,
            shape: Shape::Delimited {
                open_end,
                close_start,
                open_kind: Some(SyntaxKind::OpenMathDelim),
                close_kind: Some(SyntaxKind::CloseMathDelim),
                inner: Inner::Raw(Some(SyntaxKind::MathBody)),
            },
        }
    }

    /// The sort rank that orders nested spans over the same range, outer
    /// first.
    pub fn nesting_rank(&self) -> u8 {
        match self.kind {
            SyntaxKind::Link | SyntaxKind::Image | SyntaxKind::FootnoteRef => 0,
            SyntaxKind::LinkText | SyntaxKind::FootnoteMarker => 1,
            _ => 2,
        }
    }
}
