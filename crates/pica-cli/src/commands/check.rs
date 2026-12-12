//! `pica check`: Markdown diagnostics.

use std::io::Write;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::{CodeActionKind, DiagnosticSeverity};
use pica_workspace::{WorkspaceConfig, WorkspaceError, WorkspacePath, WorkspaceSession};
use serde::Serialize;

use super::Outcome;
use crate::cli::{CheckArgs, OutputFormat};
use crate::error::CliError;
use crate::output::{escape_control, write_json, write_line};

/// A byte range.
#[derive(Serialize)]
struct RangeOut {
    start: usize,
    end: usize,
}

/// One diagnostic as printed.
#[derive(Serialize)]
struct Finding {
    path: String,
    code: &'static str,
    severity: DiagnosticSeverity,
    message: String,
    range: RangeOut,
    line: u32,
    column: usize,
    fixes: Vec<CodeActionKind>,
}

/// Checks the given files, or the whole workspace, and prints the findings.
///
/// # Errors
///
/// Returns the workspace failure (sandbox, missing file) or an output error.
/// A file that cannot be read or decoded is reported on standard error and
/// skipped; the run then ends with [`Outcome::Skipped`].
pub fn run(args: &CheckArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    super::plugins::ensure_plugin_allowed("markdown_checks")?;
    let mut session =
        WorkspaceSession::open_unwatched(&args.workspace, WorkspaceConfig::default())?;
    let mut paths = if args.paths.is_empty() {
        session.markdown_files()?
    } else {
        args.paths
            .iter()
            .map(|path| session.resolve(&path.to_string_lossy()))
            .collect::<Result<Vec<_>, _>>()?
    };
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    paths.dedup();

    let mut findings = Vec::new();
    let mut skipped = false;
    for path in &paths {
        match check_file(&mut session, path, &mut findings) {
            Ok(()) => {}
            Err(error @ (WorkspaceError::Io { .. } | WorkspaceError::Decode { .. })) => {
                skipped = true;
                eprintln!(
                    "pica: skipped {}: {}",
                    escape_control(path.as_str()),
                    escape_control(&CliError::from(error).one_line())
                );
            }
            Err(error) => return Err(error.into()),
        }
    }

    match args.format {
        OutputFormat::Json => write_json(out, &findings)?,
        OutputFormat::Text => {
            for finding in &findings {
                write_line(
                    out,
                    &format!(
                        "{}:{}:{}: {}[{}]: {}",
                        escape_control(&finding.path),
                        finding.line,
                        finding.column,
                        severity_name(finding.severity),
                        finding.code,
                        finding.message
                    ),
                )?;
            }
        }
    }
    let failed = findings
        .iter()
        .any(|finding| finding.severity == DiagnosticSeverity::Error);
    Ok(if skipped {
        Outcome::Skipped
    } else if failed {
        Outcome::Problems
    } else {
        Outcome::Success
    })
}

/// Appends the diagnostics of one file, in document order.
fn check_file(
    session: &mut WorkspaceSession,
    path: &WorkspacePath,
    findings: &mut Vec<Finding>,
) -> Result<(), WorkspaceError> {
    let id = session.open_document(path)?;
    if let Some(document) = session.document(id) {
        let text = document.text();
        let set = session.diagnostics_with_resources(id);
        for diagnostic in &set {
            let (line, column) = position(text, diagnostic.span.start);
            findings.push(Finding {
                path: path.as_str().to_owned(),
                code: diagnostic.code.as_str(),
                severity: diagnostic.severity,
                message: diagnostic.fallback_message.clone(),
                range: RangeOut {
                    start: diagnostic.span.start.get(),
                    end: diagnostic.span.end.get(),
                },
                line,
                column,
                fixes: diagnostic.fixes.iter().map(|fix| fix.kind).collect(),
            });
        }
    }
    session.close_document(id);
    Ok(())
}

/// The 1-based line and the 1-based column, in Unicode scalar values, of
/// `offset`. An offset inside a CRLF terminator reports the end of its line.
fn position(text: &Rope, offset: BufferOffset) -> (u32, usize) {
    let point = text.offset_to_point(offset);
    let line = point.row.saturating_add(1);
    let column = text.line_range(point.row).map_or(1, |row| {
        let upto = offset.min(row.end);
        text.slice(row.start..upto).chars().count() + 1
    });
    (line, column)
}

/// The severity as written in text output.
fn severity_name(severity: DiagnosticSeverity) -> &'static str {
    match severity {
        DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
        DiagnosticSeverity::Info => "info",
    }
}
