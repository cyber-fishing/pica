//! Experimental Rune host for Pica.
//!
//! Invoke the binary as `pica-rune-ui [FOLDER] [MARKDOWN_RELATIVE_PATH]`.
//! `FOLDER` defaults to the current directory; the optional Markdown path is
//! opened relative to that workspace. Host arguments are not forwarded to Rune.

mod state;
mod view;

use std::ffi::OsString;
use std::path::PathBuf;

use rune::{App, AppSpec};
use state::WorkbenchState;

const USAGE: &str = "Usage: pica-rune-ui [FOLDER] [MARKDOWN_RELATIVE_PATH]";

struct Launch {
    folder: PathBuf,
    markdown: Option<String>,
}

/// Open the requested workspace and run its Rune workbench.
///
/// Passing `--help` or `-h` as the only argument prints usage and returns
/// without opening a window. Workspace, document, and Rune startup failures
/// are returned as human-readable errors.
pub fn run_from(args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    let Some(launch) = parse_args(args)? else {
        eprintln!("{USAGE}");
        return Ok(());
    };

    let mut state = WorkbenchState::open(&launch.folder).map_err(|error| {
        format!(
            "could not open workspace {}: {error}",
            launch.folder.display()
        )
    })?;
    if let Some(relative) = launch.markdown {
        state
            .open_markdown(&relative)
            .map_err(|error| format!("could not open Markdown document {relative:?}: {error}"))?;
    }

    // `App::init` below always replaces this non-capturing AppSpec initializer
    // with the real workspace opened above.
    App::new(AppSpec::new(
        "Pica",
        (1200.0, 800.0),
        || unreachable!("App::init installs the opened workbench state"),
        view::view,
    ))
    .init(move || state)
    .args(Vec::<String>::new())
    .try_run()
    .map_err(|error| format!("Rune could not start or continue running: {error}"))
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<Launch>, String> {
    let args: Vec<OsString> = args.into_iter().collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(None);
    }
    if args.len() > 2 {
        return Err(format!("too many arguments\n{USAGE}"));
    }

    let folder = args
        .first()
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let markdown = args
        .get(1)
        .map(|path| {
            path.clone()
                .into_string()
                .map_err(|_| "the Markdown-relative path must be valid UTF-8".to_owned())
        })
        .transpose()?;
    Ok(Some(Launch { folder, markdown }))
}
