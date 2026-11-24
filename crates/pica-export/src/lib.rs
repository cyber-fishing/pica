//! Unified export pipeline for Pica.
//!
//! Serialises the `pica-markdown` CST into a Pandoc JSON AST ([`to_pandoc`])
//! and drives `pandoc --from=json` ([`run_export`]). Pandoc never parses
//! Markdown. See `docs/architecture.zh-CN.md` §11.2. This crate must never
//! depend on `gpui`.

mod assets;
mod ast;
mod error;
mod pandoc;

pub use assets::{ExportTheme, PreparedExport, prepare_export};
pub use ast::{AstOptions, ImagePolicy, MermaidPolicy, PandocDocument, RawHtmlPolicy, to_pandoc};
pub use error::ExportError;
pub use pandoc::{
    CancelToken, ExportFormat, ExportRequest, PandocInfo, PandocLocator, PandocVersion, PdfEngine,
    probe, run_export,
};
