//! Format Document: CST-driven, cautious, idempotent (#100).
//!
//! The formatter reads the one lossless concrete syntax tree and proposes
//! plain [`TextEdit`]s; it never scans Markdown text and never rewrites
//! content. The rules are:
//!
//! - trailing spaces and tabs go from paragraph, heading, table and blank
//!   lines; a hard break (two or more spaces, or a backslash) stays;
//! - a run of blank lines between blocks becomes one; leading and trailing
//!   blank lines of the file are left in number;
//! - an ATX heading has one space after its opening and before its closing
//!   `#` run (`#Title` is a paragraph in CommonMark and stays one);
//! - a list marker and a task checkbox are followed by one space;
//! - a regular pipe table gets cells padded to the column's display width and
//!   a delimiter row written out to the same width.
//!
//! Lists are not renumbered, quote markers and list indentation are not
//! normalised, and fenced and indented code, math, HTML, frontmatter, code
//! spans, link destinations and reference definitions keep every byte. Line
//! endings are never touched.
//!
//! Every proposal is checked: the edits are applied to a copy, reparsed, and
//! kept only while a structural fingerprint of the tree is unchanged
//! ([`verify`]). Applying the result twice therefore changes nothing the
//! second time.

mod blank;
mod plan;
mod sink;
mod spacing;
mod table;
mod verify;

use pica_buffer::{TextEdit, Transaction, UndoPolicy};

use crate::{DocumentSession, PaneState};

/// The edits that format the whole document, ordered and non-overlapping;
/// empty when the document is already formatted.
#[must_use]
pub fn format_edits(session: &DocumentSession) -> Vec<TextEdit> {
    let groups = plan::plan(session.text(), session.syntax());
    verify::accept(session.text(), session.syntax(), &groups)
}

/// Formats the whole document as one transaction (one Undo step), with the
/// selections of `pane` carried through the edits. `None` when nothing
/// changes or an IME composition is active.
#[must_use]
pub fn format_document(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let edits = format_edits(session);
    if edits.is_empty() {
        return None;
    }
    let selections = pane.selections().transform(&edits);
    Some(
        Transaction::new(edits)
            .with_selection(selections)
            .with_undo_policy(UndoPolicy::Boundary),
    )
}
