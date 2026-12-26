//! Unified export pipeline for Pica.
//!
//! Serialises the `pica-markdown` CST into a Pandoc JSON AST ([`to_pandoc`])
//! and drives the bundled, version-locked `pandoc --from=json` ([`run_export`]);
//! PDF is a second stage by the bundled Typst. Pandoc never parses Markdown,
//! and no converter is ever looked up outside the runtime installed with Pica
//! ([`ExportRuntime`]). See `docs/export-runtime.zh-CN.md` and
//! `docs/architecture.zh-CN.md` §6. This crate must never depend on UI frameworks.

mod assets;
mod ast;
pub mod batch;
mod budget;
mod emoji;
mod environment;
mod error;
mod glossary;
pub mod ir_lowering;
mod job;
mod markdown_bundle;
mod materialize;
mod media;
mod mermaid;
mod pandoc;
mod portable;
mod portable_fs;
mod process;
mod runtime;
mod site;
/// Sandboxed SVG rasterizer, single shared system `fontdb`, and RGBA/PNG helpers.
pub mod svg_raster;
#[cfg(all(unix, feature = "test-support"))]
pub mod testing;

/// Re-exported `tiny-skia` primitives so downstream crates share one copy via `pica-export`.
pub use resvg::tiny_skia;

pub use assets::{
    ExportTheme, PrepareOptions, PreparedExport, prepare_export, prepare_export_with_custom_syntax,
    prepare_export_with_glossary, prepare_export_with_options,
};
pub use ast::{
    AstOptions, GlossaryExportMode, ImagePolicy, MermaidPolicy, PandocDocument, RawHtmlPolicy,
    to_pandoc, to_pandoc_with_custom_syntax, to_pandoc_with_glossary,
};
pub use batch::{
    BATCH_MANIFEST_FILE, BATCH_MANIFEST_VERSION, BatchExportItem, BatchExportPlan,
    BatchExportProgress, BatchExportReport, BatchExportRequest, BatchExportSummary,
    BatchItemStatus, BatchManifest, BatchMediaLayout, BatchOutputLayout, BatchOutputMode,
    BatchRuntimeCheck, BatchStage, BatchTargetFormat, BatchVisibilityFilter, BatchWarning,
    BatchWarningKind, FailurePolicy, FlatCollisionPolicy, LinkPolicy, ManifestEntry,
    SinglePlanRequest, default_batch_jobs, load_workspace_custom_syntax, plan_batch_export,
    plan_single_export, run_batch_export,
};
pub use emoji::{contains_emoji, contains_emoji_chunks};
pub use environment::{BundledEnvironment, ExportEnvironment, require_ready};
pub use error::ExportError;
pub use glossary::{export_html_with_glossary, export_markdown_with_glossary};
pub use ir_lowering::{lower_ir_to_pandoc_json, lower_ir_to_typst};
pub use job::{ExportJob, ExportReport, ExportStage};
pub use markdown_bundle::{MarkdownBundleRequest, export_markdown_bundle, validate_assets_dir};
pub use pandoc::{
    CancelToken, ExportFormat, ExportRequest, StagedExport, run_export, stage_export,
};
pub use portable::{ASSETS_DIRECTORY, OutputLayout, ensure_free, supports_portable_directory};
pub use runtime::{
    ExportRuntime, PANDOC_VERSION, ReadyRuntime, RuntimeStatus, TYPST_VERSION, ToolInfo,
};
pub use site::{
    AppearanceError, CUSTOM_CSS_MAX_BYTES, CUSTOM_THEMES_MAX, CustomTheme, DocsAppearance,
    DocsIndexJob, DocsSite, PlannedPage, SITE_STYLE_PATH, SITE_SUMMARY, SITE_THEMES,
    SiteBuildProgress, SiteFile, SiteIssue, SiteIssueKind, SiteJob, SiteLook, SitePage, SitePlan,
    SitePreview, SiteProgress, SiteReport, SiteTheme, collect_listed_files, collect_pages,
    collect_pages_cancellable, collect_visibility, dress_file, is_hex_color, link_style,
    visibility_digest,
};
