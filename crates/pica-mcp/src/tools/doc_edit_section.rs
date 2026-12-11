//! `doc_edit_section`: replace, extend or follow a heading section.

use pica_buffer::{BufferOffset, LineEnding, Rope, TextSource};
use pica_editor::DocumentSession;
use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::revision::RevisionToken;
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

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |gate| {
            let opened =
                gate.open_expecting(&args.path, RevisionToken::new(args.expected_revision))?;
            let document = gate.session(opened.id)?;
            let section = locate(document, &args.section_slug)?;
            let edit = section_edit(document, &section, args.mode, &args.markdown)?;
            gate.edits_action(&opened, vec![edit])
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
