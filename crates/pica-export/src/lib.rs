//! Unified export pipeline for Pica.
//!
//! Serialises the `pica-markdown` CST into a Pandoc JSON AST ([`to_pandoc`])
//! and drives `pandoc --from=json` ([`run_export`]). Pandoc never parses
//! Markdown. See `docs/architecture.zh-CN.md` §11.2. This crate must never
//! depend on `gpui`.

mod assets;
mod ast;
mod budget;
mod environment;
mod error;
mod job;
mod materialize;
mod media;
mod mermaid;
mod pandoc;
mod portable;

pub use assets::{ExportTheme, PreparedExport, prepare_export};
pub use ast::{AstOptions, ImagePolicy, MermaidPolicy, PandocDocument, RawHtmlPolicy, to_pandoc};
pub use environment::{
    PANDOC_INSTALL_URL, PandocCheck, PandocEnvironment, PandocReady, PandocStatus,
    SystemEnvironment,
};
pub use error::ExportError;
pub use job::{ExportJob, ExportReport, ExportStage};
pub use pandoc::{
    CancelToken, ExecutableProblem, ExportFormat, ExportRequest, InvalidExecutable, PandocInfo,
    PandocLocation, PandocLocator, PandocSource, PandocVersion, PdfEngine, StagedExport,
    fallback_dirs, fallback_dirs_for_home, probe, run_export, stage_export, validate_executable,
};
pub use portable::{ASSETS_DIRECTORY, OutputLayout, ensure_free, supports_portable_directory};
