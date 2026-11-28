//! Locating and running `pandoc`.
//!
//! Pandoc only ever receives the JSON AST (`--from=json`); it never parses
//! Markdown. It is started from an argument array, never through a shell.

mod feed;
mod format;
mod locate;
mod probe;
mod process;
mod run;

pub use format::{ExportFormat, PdfEngine};
pub use locate::{
    ExecutableProblem, InvalidExecutable, PandocLocation, PandocLocator, PandocSource,
    fallback_dirs, fallback_dirs_for_home, validate_executable,
};
pub use probe::{PandocInfo, PandocVersion, probe};
pub use run::{CancelToken, ExportRequest, StagedExport, run_export, stage_export};
