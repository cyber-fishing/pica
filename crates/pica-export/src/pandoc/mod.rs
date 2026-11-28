//! Running the bundled Pandoc (and, for PDF, Typst).
//!
//! Pandoc only ever receives the JSON AST (`--from=json`); it never parses
//! Markdown. Both tools are started from argument arrays, never through a
//! shell, with an empty private environment.

mod args;
mod feed;
mod format;
mod run;

pub use format::ExportFormat;
pub use run::{CancelToken, ExportRequest, StagedExport, run_export, stage_export};
