//! `pica format`: the same CST-verified edits as desktop Format Document.

use std::io::Write;

use pica_buffer::{Timestamp, Transaction};
use pica_editor::format::format_edits;
use pica_workspace::{WorkspaceConfig, WorkspaceError, WorkspaceSession};

use super::Outcome;
use crate::cli::FormatArgs;
use crate::error::CliError;
use crate::output::{escape_control, write_line};

/// Formats the selected Markdown files. By default one formatted file is
/// written to stdout, preserving its BOM and line endings.
///
/// # Errors
///
/// Returns a path, decode, concurrent modification or output error.
pub fn run(args: &FormatArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    if !args.write && !args.check && args.paths.len() != 1 {
        return Err(CliError::Usage(
            "formatting multiple files requires --check or --write".to_owned(),
        ));
    }
    let mut workspace = WorkspaceSession::open(&args.workspace, WorkspaceConfig::default())?;
    let mut paths = Vec::with_capacity(args.paths.len());
    for arg in &args.paths {
        let input = arg
            .to_str()
            .ok_or_else(|| CliError::Usage("format requires UTF-8 Markdown paths".to_owned()))?;
        let path = workspace.resolve(input)?;
        if !path.is_markdown() {
            return Err(CliError::Usage(format!(
                "{} is not a Markdown path (.md or .markdown)",
                escape_control(path.as_str())
            )));
        }
        paths.push(path);
    }
    paths.sort();
    paths.dedup();

    let mut changed = false;
    for path in paths {
        let id = workspace.open_document(&path)?;
        let document = workspace
            .document_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let edits = format_edits(document);
        let needs_formatting = !edits.is_empty();
        if args.check {
            if needs_formatting {
                changed = true;
                write_line(out, &escape_control(path.as_str()))?;
            }
        } else {
            if needs_formatting {
                document
                    .commit(None, &Transaction::new(edits), None, Timestamp::default())
                    .map_err(|source| WorkspaceError::Edit {
                        path: path.as_str().into(),
                        reason: source.to_string(),
                    })?;
            }
            if !args.write {
                out.write_all(&document.to_bytes())
                    .map_err(|source| CliError::io("writing formatted Markdown", source))?;
            } else if needs_formatting {
                workspace.save_document(id)?;
            }
        }
        workspace.close_document(id);
    }
    Ok(if changed {
        Outcome::Problems
    } else {
        Outcome::Success
    })
}
