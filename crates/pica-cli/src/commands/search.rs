//! `pica search`: cross-file search.

use std::io::Write;

use pica_editor::FindOptions;
use pica_workspace::{SearchQuery, WorkspaceConfig, WorkspaceSession};
use serde::Serialize;

use super::Outcome;
use crate::cli::{OutputFormat, SearchArgs};
use crate::error::CliError;
use crate::output::{escape_control, write_json, write_line};

/// One hit as printed.
#[derive(Serialize)]
struct HitOut {
    path: String,
    line: u32,
    range: RangeOut,
    preview: String,
}

/// A byte range.
#[derive(Serialize)]
struct RangeOut {
    start: usize,
    end: usize,
}

/// The JSON document.
#[derive(Serialize)]
struct SearchOut {
    hits: Vec<HitOut>,
    truncated: bool,
    skipped: Vec<String>,
}

/// Searches the workspace and prints the hits. The outcome is
/// [`Outcome::Incomplete`] when the hits were truncated or files were skipped.
///
/// # Errors
///
/// Returns the workspace-open failure, an invalid pattern, or an output error.
pub fn run(args: &SearchArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    super::plugins::ensure_plugin_allowed("workspace_tools")?;
    let session = WorkspaceSession::open_unwatched(&args.workspace, WorkspaceConfig::default())?;
    let results = session.search(&SearchQuery {
        pattern: args.pattern.clone(),
        options: FindOptions {
            case_sensitive: args.case_sensitive,
            whole_word: args.whole_word,
            regex: args.regex,
        },
        limit: args.limit,
    })?;
    let document = SearchOut {
        hits: results
            .hits
            .iter()
            .map(|hit| HitOut {
                path: hit.path.as_str().to_owned(),
                line: hit.line.saturating_add(1),
                range: RangeOut {
                    start: hit.range.start.get(),
                    end: hit.range.end.get(),
                },
                preview: hit.preview.clone(),
            })
            .collect(),
        truncated: results.truncated,
        skipped: results
            .skipped
            .iter()
            .map(|path| path.as_str().to_owned())
            .collect(),
    };
    match args.format {
        OutputFormat::Json => write_json(out, &document)?,
        OutputFormat::Text => {
            for hit in &document.hits {
                write_line(
                    out,
                    &format!(
                        "{}:{}: {}",
                        escape_control(&hit.path),
                        hit.line,
                        escape_control(&hit.preview)
                    ),
                )?;
            }
            if document.truncated {
                eprintln!("pica: results truncated at {} hits", args.limit);
            }
            if !document.skipped.is_empty() {
                eprintln!(
                    "pica: skipped {} unreadable file(s): {}",
                    document.skipped.len(),
                    escape_control(&document.skipped.join(", "))
                );
            }
        }
    }
    Ok(if document.truncated || !document.skipped.is_empty() {
        Outcome::Incomplete
    } else {
        Outcome::Success
    })
}
