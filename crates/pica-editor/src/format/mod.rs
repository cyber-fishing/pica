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
mod cjk_spacing;
mod constructive;
mod plan;
mod sink;
mod spacing;
mod table;
mod verify;

use std::ops::Range;

use pica_buffer::{BufferOffset, TextEdit, Transaction, UndoPolicy};
use pica_markdown::LintConfig;

use crate::{DocumentSession, PaneState};

/// Formatting aggressiveness level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormatLevel {
    /// Level 1: strict structural equivalence (default save / keyboard shortcut).
    /// Every edit is proved structurally invariant by incremental [`verify`].
    #[default]
    Strict,
    /// Level 2: constructive safe repairs (`VMD104` table row padding, `VML002`
    /// bullet normalization, ordered-list renumbering, `VMD006` CJK emphasis
    /// spacing, `VMD007` nested fence escalation) composed with Level 1 alignment.
    Constructive,
}

/// Configurable options controlling CST-driven formatting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatOptions {
    /// Formatting tier (`Strict` = Level 1, `Constructive` = Level 2).
    pub level: FormatLevel,
    /// Optional CJK ↔ Latin / digit / inline-code spacing (skips code/math/URLs/frontmatter).
    pub cjk_spacing: bool,
    /// Normalize blockquote `> ` prefixes when block ownership stays unchanged.
    pub normalize_quote_prefix: bool,
    /// Normalize irregular nested-list indentation while preserving block ownership.
    pub normalize_list_indent: bool,
    /// Ensure blank lines isolate fenced code blocks, math blocks, and tables.
    pub isolate_display_blocks: bool,
    /// Renumber out-of-order ordered lists in Level 2 (`Constructive`).
    pub renumber_ordered_lists: bool,
    /// Workspace lint configuration used by Level 2 diagnostic fixes.
    pub lint: LintConfig,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self::strict()
    }
}

impl FormatOptions {
    /// Level 1 strict structural equivalence defaults.
    #[must_use]
    pub fn strict() -> Self {
        Self {
            level: FormatLevel::Strict,
            cjk_spacing: false,
            normalize_quote_prefix: true,
            normalize_list_indent: true,
            isolate_display_blocks: true,
            renumber_ordered_lists: false,
            lint: LintConfig::default(),
        }
    }

    /// Level 2 constructive safe repair defaults.
    #[must_use]
    pub fn constructive() -> Self {
        Self {
            level: FormatLevel::Constructive,
            cjk_spacing: false,
            normalize_quote_prefix: true,
            normalize_list_indent: true,
            isolate_display_blocks: true,
            renumber_ordered_lists: true,
            lint: LintConfig::default(),
        }
    }

    /// Enables or disables optional CJK ↔ Latin / digit / inline-code spacing.
    #[must_use]
    pub const fn with_cjk_spacing(mut self, enabled: bool) -> Self {
        self.cjk_spacing = enabled;
        self
    }

    /// Supplies a custom workspace [`LintConfig`] for Level 2 repairs.
    #[must_use]
    pub fn with_lint(mut self, lint: LintConfig) -> Self {
        self.lint = lint;
        self
    }
}

/// The Level 1 edits that format the whole document, ordered and non-overlapping;
/// empty when the document is already formatted.
#[must_use]
pub fn format_edits(session: &DocumentSession) -> Vec<TextEdit> {
    format_edits_with_options(session, &FormatOptions::strict())
}

/// Formats the whole document using explicit [`FormatOptions`] (Level 1 or 2).
#[must_use]
pub fn format_edits_with_options(
    session: &DocumentSession,
    options: &FormatOptions,
) -> Vec<TextEdit> {
    match options.level {
        FormatLevel::Strict => {
            let groups = plan::plan_with_options(session.text(), session.syntax(), options);
            verify::accept(
                session.text(),
                session.syntax(),
                &groups,
                options.cjk_spacing,
            )
        }
        FormatLevel::Constructive => {
            constructive::format_constructive(session.text(), session.syntax(), None, options)
        }
    }
}

/// Formats only the top-level block(s) overlapping `target_range` (e.g. a
/// resolved `block_ref`), verified incrementally with zero edits outside the
/// targeted block.
#[must_use]
pub fn format_block_edits(
    session: &DocumentSession,
    target_range: Range<BufferOffset>,
    options: &FormatOptions,
) -> Vec<TextEdit> {
    format_ranges_edits(session, &[target_range], options)
}

/// Formats only the top-level block(s) overlapping any range in `ranges`
/// (used by `pica doc apply --format-touched` and single-block `pica format --block-ref`).
#[must_use]
pub fn format_ranges_edits(
    session: &DocumentSession,
    ranges: &[Range<BufferOffset>],
    options: &FormatOptions,
) -> Vec<TextEdit> {
    if ranges.is_empty() {
        return Vec::new();
    }
    match options.level {
        FormatLevel::Strict => {
            let groups = plan::plan_for_ranges(session.text(), session.syntax(), ranges, options);
            verify::accept(
                session.text(),
                session.syntax(),
                &groups,
                options.cjk_spacing,
            )
        }
        FormatLevel::Constructive => constructive::format_constructive(
            session.text(),
            session.syntax(),
            Some(ranges),
            options,
        ),
    }
}

/// Applies `edits` to an in-memory CoW copy of `session`, formats **only** the
/// top-level blocks touched by those edits according to `options`, and returns
/// `(combined_edits, format_edit_count)` in `session`'s original coordinates.
///
/// If formatting makes no changes (or `edits` fails to apply), returns the
/// original `edits` with `format_edit_count == 0`.
#[must_use]
pub fn format_touched_after_edits(
    session: &DocumentSession,
    edits: &[TextEdit],
    options: &FormatOptions,
) -> (Vec<TextEdit>, usize) {
    if edits.is_empty() {
        return (Vec::new(), 0);
    }
    let mut trial_text = session.text().clone();
    if trial_text.apply_edits(edits).is_err() {
        return (edits.to_vec(), 0);
    }
    let touched = constructive::post_edit_ranges(edits);
    let trial_session = DocumentSession::new(
        trial_text.clone(),
        *session.metadata(),
        session.syntax().dialect(),
    );
    let fmt_edits = format_ranges_edits(&trial_session, &touched, options);
    if fmt_edits.is_empty() {
        return (edits.to_vec(), 0);
    }
    let fmt_count = fmt_edits.len();
    let mut final_text = trial_text;
    if final_text.apply_edits(&fmt_edits).is_err() {
        return (edits.to_vec(), 0);
    }
    let combined =
        constructive::compose_two_stage_edits(session.text(), &final_text, edits, &fmt_edits);
    (combined, fmt_count)
}

/// Formats the whole document as one transaction (one Undo step), with the
/// selections of `pane` carried through the edits. `None` when nothing
/// changes or an IME composition is active.
#[must_use]
pub fn format_document(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    format_document_with_options(session, pane, &FormatOptions::strict())
}

/// Formats the whole document with explicit [`FormatOptions`] as one undoable
/// transaction.
#[must_use]
pub fn format_document_with_options(
    session: &DocumentSession,
    pane: &PaneState,
    options: &FormatOptions,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let edits = format_edits_with_options(session, options);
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
