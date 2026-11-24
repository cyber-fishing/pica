//! `doc_edit_section`: replace, extend or follow a heading section.

use pica_buffer::{BufferOffset, LineEnding, Revision, Rope, TextSource};
use pica_editor::DocumentSession;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::proposal::ProposalAction;
use crate::sections::{Section, locate};
use crate::splice::splice;

pub(super) struct DocEditSection;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Replace,
    Append,
    Prepend,
    InsertAfter,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    expected_revision: u64,
    section_slug: String,
    mode: Mode,
    markdown: String,
}

impl Tool for DocEditSection {
    fn name(&self) -> &'static str {
        "doc_edit_section"
    }

    fn description(&self) -> &'static str {
        "Edit a heading section as one atomic, undoable transaction. The section is the heading \
         up to the next heading of the same or a higher level (see doc_outline). Modes: \
         replace swaps the section body (everything after the heading line, subsections \
         included) and keeps the heading; append inserts at the end of the section; prepend \
         inserts right after the heading line; insert_after inserts after the whole section as \
         a sibling, so markdown should bring its own heading. Normalisation, for every mode: \
         line endings in markdown become the document's style (that of the heading line, \
         otherwise the document's dominant one, \\n when it has none); leading and trailing \
         blank lines of markdown are dropped and the inserted text ends with exactly one line \
         ending; exactly one blank line separates it from non-blank neighbours before and \
         after, added only where missing. Blank markdown is allowed only for replace, which \
         then clears the body. Fails with SECTION_NOT_FOUND for an unknown slug and \
         REVISION_CONFLICT if the document changed."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": { "type": "string", "description": "Workspace-relative document path." },
                "expected_revision": { "type": "integer", "minimum": 0 },
                "section_slug": { "type": "string", "description": "A slug from doc_outline." },
                "mode": { "type": "string", "enum": ["replace", "append", "prepend", "insert_after"] },
                "markdown": { "type": "string" },
            }),
            &[
                "path",
                "expected_revision",
                "section_slug",
                "mode",
                "markdown",
            ],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |workspace| {
            let path = workspace.resolve(&args.path)?;
            let base_revision = Revision::new(args.expected_revision);
            let document = policy::document_at_revision(workspace, &path, base_revision)?;
            let section = locate(document, &args.section_slug)?;
            let edit = section_edit(document, &section, args.mode, &args.markdown)?;
            Ok(ProposalAction::Edits {
                path,
                base_revision,
                edits: vec![edit],
            })
        })
    }
}

fn section_edit(
    document: &DocumentSession,
    section: &Section,
    mode: Mode,
    markdown: &str,
) -> Result<pica_buffer::TextEdit, ToolFailure> {
    let region = match mode {
        Mode::Replace => section.heading_end..section.range.end,
        Mode::Append | Mode::InsertAfter => section.range.end..section.range.end,
        Mode::Prepend => section.heading_end..section.heading_end,
    };
    if !matches!(mode, Mode::Replace) && markdown.trim().is_empty() {
        return Err(ToolFailure::new(
            ErrorCode::InvalidArgument,
            "markdown is blank; only mode replace accepts blank markdown",
        ));
    }
    let eol = line_ending_of(document.text(), section.heading_end)
        .unwrap_or(document.metadata().line_ending);
    Ok(splice(document.text(), region, markdown, eol))
}

/// The line ending that terminates the heading ending at `heading_end`, or
/// `None` for a heading at the end of an unterminated document.
fn line_ending_of(text: &Rope, heading_end: BufferOffset) -> Option<LineEnding> {
    let tail = text.slice(heading_end.saturating_sub(2)..heading_end);
    if tail.ends_with("\r\n") {
        Some(LineEnding::Crlf)
    } else if tail.ends_with('\n') {
        Some(LineEnding::Lf)
    } else {
        None
    }
}
