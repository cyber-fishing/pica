//! Layered diagnostics (docs §8).
//!
//! [`diagnostics`] is a pure function of a syntax tree and its source: it
//! reads the lossless CST, the [`ReferenceIndex`](crate::ReferenceIndex) and
//! the resolved inline trees, and never parses anything itself. Because
//! the incremental tree is identical to a fresh parse, so is the result.
//!
//! Every code has its own analyser working on one block or one document
//! fact list, so a per-block cache can be added without touching them.

mod duplicates;
mod facts;
mod html;
mod inline;
mod prefix;
mod table;
mod unclosed;
mod walk;

use std::ops::Range;

use pica_buffer::{BufferOffset, TextEdit, TextSource};
use serde::Serialize;

use crate::tree::SyntaxTree;

/// The stable identifier of a diagnostic rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum DiagnosticCode {
    /// An unclosed fenced code block.
    #[serde(rename = "VMD001")]
    Vmd001,
    /// An unclosed math block.
    #[serde(rename = "VMD002")]
    Vmd002,
    /// An unclosed frontmatter block.
    #[serde(rename = "VMD005")]
    Vmd005,
    /// A reference link whose label has no definition.
    #[serde(rename = "VMD101")]
    Vmd101,
    /// An undefined footnote reference or an unused footnote definition.
    #[serde(rename = "VMD102")]
    Vmd102,
    /// A duplicate link or footnote definition.
    #[serde(rename = "VMD103")]
    Vmd103,
    /// A table row whose cell count differs from the header's.
    #[serde(rename = "VMD104")]
    Vmd104,
    /// Raw HTML that the safety policy does not allow.
    #[serde(rename = "VMD204")]
    Vmd204,
}

impl DiagnosticCode {
    /// The code as written, for example `"VMD001"`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vmd001 => "VMD001",
            Self::Vmd002 => "VMD002",
            Self::Vmd005 => "VMD005",
            Self::Vmd101 => "VMD101",
            Self::Vmd102 => "VMD102",
            Self::Vmd103 => "VMD103",
            Self::Vmd104 => "VMD104",
            Self::Vmd204 => "VMD204",
        }
    }
}

/// How serious a diagnostic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticSeverity {
    /// The document is malformed.
    Error,
    /// The document is valid but probably not what was meant.
    Warning,
    /// A hint.
    Info,
}

/// The kind of a suggested fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeActionKind {
    /// Insert a closing fence before the first blank line of the body.
    CloseFenceAtBreak,
    /// Insert a closing fence at the end of the block.
    CloseFenceAtEnd,
    /// Turn the opening fence back into text: delete its line when the fence
    /// stands alone, or escape the fence run when a container marker shares
    /// the line, so the marker survives.
    DisableOpeningFence,
    /// Append the missing empty cells to a table row.
    PadTableRow,
}

impl CodeActionKind {
    /// The `snake_case` name of the kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CloseFenceAtBreak => "close_fence_at_break",
            Self::CloseFenceAtEnd => "close_fence_at_end",
            Self::DisableOpeningFence => "disable_opening_fence",
            Self::PadTableRow => "pad_table_row",
        }
    }
}

/// A suggested fix: a set of edits and how to describe them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeAction {
    /// What the fix does; a UI localises by this.
    pub kind: CodeActionKind,
    /// A short English title, for UIs that do not localise.
    pub fallback_title: String,
    /// `true` for the fix a UI should offer first.
    pub is_preferred: bool,
    /// The edits, sorted and non-overlapping, in the coordinates of the
    /// text the diagnostic was computed from, on character boundaries.
    pub edits: Vec<TextEdit>,
}

/// One finding about a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    /// The rule that produced the finding.
    pub code: DiagnosticCode,
    /// How serious it is.
    pub severity: DiagnosticSeverity,
    /// The text the finding is about.
    pub span: Range<BufferOffset>,
    /// The top-level block that contains `span`.
    pub owning_block: Range<BufferOffset>,
    /// The variable parts of the message, so a UI can localise it.
    pub args: Vec<(String, String)>,
    /// A short English message, for UIs that do not localise.
    pub fallback_message: String,
    /// Suggested fixes, best first.
    pub fixes: Vec<CodeAction>,
}

impl Diagnostic {
    /// A diagnostic without fixes; the severity follows from the code.
    fn new(
        code: DiagnosticCode,
        span: Range<BufferOffset>,
        owning_block: Range<BufferOffset>,
        args: Vec<(String, String)>,
        fallback_message: impl Into<String>,
    ) -> Self {
        let severity = match code {
            DiagnosticCode::Vmd001 | DiagnosticCode::Vmd002 | DiagnosticCode::Vmd005 => {
                DiagnosticSeverity::Error
            }
            _ => DiagnosticSeverity::Warning,
        };
        Self {
            code,
            severity,
            span,
            owning_block,
            args,
            fallback_message: fallback_message.into(),
            fixes: Vec::new(),
        }
    }
}

/// The diagnostics of a document, sorted by `(span.start, span.end, code)`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct DiagnosticSet {
    items: Vec<Diagnostic>,
}

impl DiagnosticSet {
    /// The diagnostics in order.
    #[must_use]
    pub fn as_slice(&self) -> &[Diagnostic] {
        &self.items
    }

    /// Iterates over the diagnostics in order.
    pub fn iter(&self) -> std::slice::Iter<'_, Diagnostic> {
        self.items.iter()
    }

    /// The number of diagnostics.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when there are no diagnostics.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The diagnostics whose span intersects or touches `range`.
    pub fn in_range<'a>(
        &'a self,
        range: &'a Range<BufferOffset>,
    ) -> impl Iterator<Item = &'a Diagnostic> + 'a {
        let reachable = self
            .items
            .partition_point(|diagnostic| diagnostic.span.start <= range.end);
        self.items
            .iter()
            .take(reachable)
            .filter(|diagnostic| diagnostic.span.end >= range.start)
    }
}

impl<'a> IntoIterator for &'a DiagnosticSet {
    type Item = &'a Diagnostic;
    type IntoIter = std::slice::Iter<'a, Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Computes the diagnostics of the document `tree` was parsed from.
///
/// `source` must be that exact text. The result depends on nothing else, so
/// an incrementally reparsed tree gives the same set as a fresh parse.
#[must_use]
pub fn diagnostics(tree: &SyntaxTree, source: &(impl TextSource + ?Sized)) -> DiagnosticSet {
    let mut items = walk::analyse_document(tree, source);
    items.sort_by(|a, b| {
        (a.span.start, a.span.end, a.code).cmp(&(b.span.start, b.span.end, b.code))
    });
    DiagnosticSet { items }
}
