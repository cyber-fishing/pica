//! Task-scoped export assets: Mermaid, theme CSS and contained local images.
//!
//! No Markdown parsing happens here. Diagram discovery uses the same CST as the
//! AST converter, and local images are copied into a private temporary directory
//! before Pandoc can read them.

use std::path::{Path, PathBuf};

use mermaid_rs_renderer::Theme as MermaidTheme;
use pica_buffer::TextSource;
use pica_markdown::{
    CustomSyntaxRuleSet, ExportDegradeTarget, GlossaryEntry, SyntaxTree,
    degrade_markdown_for_export,
};
use tempfile::TempDir;

use crate::ast::{
    AstOptions, GlossaryExportMode, MermaidPolicy, PandocDocument, to_pandoc_with_glossary,
};
use crate::budget::Budget;
use crate::error::ExportError;
use crate::materialize::{Embedding, Materializer, rewrite_images};
use crate::mermaid::render_mermaids;
use crate::pandoc::ExportFormat;

/// The built-in export palettes. Kept independent of GPUI so headless export
/// and MCP use exactly the same resource code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportTheme {
    /// Light paper and dark ink.
    #[default]
    Light,
    /// Dark paper and light ink.
    Dark,
}

impl ExportTheme {
    /// Parses `light` or `dark`, case-insensitively.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub(crate) fn css(self) -> &'static str {
        match self {
            Self::Light => LIGHT_CSS,
            Self::Dark => DARK_CSS,
        }
    }

    pub(crate) fn mermaid(self) -> MermaidTheme {
        match self {
            Self::Light => MermaidTheme::modern(),
            Self::Dark => MermaidTheme::dark(),
        }
    }
}

/// An AST and every generated resource it references. Dropping this value
/// recursively removes the temporary assets after the export has finished.
#[derive(Debug)]
pub struct PreparedExport {
    document: PandocDocument,
    _temporary: TempDir,
    resource_paths: Vec<PathBuf>,
    stylesheets: Vec<PathBuf>,
}

impl PreparedExport {
    /// The JSON AST to pass to [`crate::ExportRequest`].
    #[must_use]
    pub fn document(&self) -> &PandocDocument {
        &self.document
    }

    /// Mutable access to the prepared JSON AST for post-preparation AST passes
    /// such as batch cross-note link rewriting.
    pub(crate) fn document_mut(&mut self) -> &mut PandocDocument {
        &mut self.document
    }

    /// Append these to the source directory in `resource_paths`.
    #[must_use]
    pub fn resource_paths(&self) -> &[PathBuf] {
        &self.resource_paths
    }

    /// The private directory that holds every copied or generated resource
    /// the AST refers to; a PDF compiles inside it and reads nothing else.
    #[must_use]
    pub fn root(&self) -> &Path {
        self._temporary.path()
    }

    /// Theme CSS files for [`crate::ExportRequest::stylesheets`].
    #[must_use]
    pub fn stylesheets(&self) -> &[PathBuf] {
        &self.stylesheets
    }
}

/// Maps an [`ExportFormat`] to the corresponding custom-syntax export degradation target.
#[must_use]
pub(crate) fn degrade_target_for_format(format: ExportFormat) -> ExportDegradeTarget {
    match format {
        ExportFormat::Html | ExportFormat::Epub => ExportDegradeTarget::Html,
        ExportFormat::Markdown | ExportFormat::Plain => ExportDegradeTarget::Markdown,
        ExportFormat::Pdf
        | ExportFormat::Latex
        | ExportFormat::Typst
        | ExportFormat::Docx
        | ExportFormat::Odt
        | ExportFormat::Rtf
        | ExportFormat::Pptx => ExportDegradeTarget::Pdf,
    }
}

/// Degrades active custom syntax rules into a fresh `(Rope, SyntaxTree)` when
/// any rules are enabled, returning `None` otherwise so callers avoid cloning.
pub(crate) fn degrade_if_enabled(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    custom_syntax: Option<&CustomSyntaxRuleSet>,
    target: ExportDegradeTarget,
) -> Option<(pica_buffer::Rope, SyntaxTree)> {
    let rules = custom_syntax.filter(|r| r.has_enabled_rules())?;
    let degraded = degrade_markdown_for_export(tree, source, rules, target);
    let rope = pica_buffer::Rope::from(degraded.as_str());
    let parsed = SyntaxTree::parse(&rope, tree.dialect());
    Some((rope, parsed))
}

/// Optional parameters customizing [`prepare_export_with_options`].
#[derive(Clone, Debug, Default)]
pub struct PrepareOptions<'a> {
    /// Active custom syntax rules degraded into standard Markdown before AST
    /// conversion.
    pub custom_syntax: Option<&'a CustomSyntaxRuleSet>,
    /// Optional workspace/global glossary vault entries merged with document
    /// glossary definitions.
    pub workspace_glossary: &'a [GlossaryEntry],
    /// How glossary references are rendered in the exported AST.
    pub glossary_mode: GlossaryExportMode,
    /// Optional workspace root sandboxing local media reads (defaults to
    /// `document_dir` when `None`).
    pub resource_root: Option<&'a Path>,
}

/// Converts one CST and materializes all resources Pandoc may read.
///
/// Mermaid uses SVG for HTML and EPUB, and a 2× PNG for DOCX, ODT, RTF,
/// PPTX and PDF. Source-oriented LaTeX, Typst, plain and Markdown outputs retain
/// Mermaid code and safe original image paths rather than referencing temporary
/// files that are deleted when the task ends. For compiled/container outputs,
/// local images must resolve to a regular file inside `document_dir`, including
/// after following symlinks, and are capped at 64 MiB before being copied into
/// the temporary directory. Remote images never reach Pandoc through this
/// high-level API.
///
/// # Errors
///
/// Returns a structured Mermaid rendering error, or an I/O error for temporary
/// assets and readable local images.
pub fn prepare_export(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    document_dir: &Path,
    format: ExportFormat,
    theme: ExportTheme,
) -> Result<PreparedExport, ExportError> {
    prepare_export_with_options(
        tree,
        source,
        document_dir,
        format,
        theme,
        &PrepareOptions::default(),
    )
}

/// Like [`prepare_export`], applying readable degradation for any active
/// [`CustomSyntaxRuleSet`] rules before constructing the Pandoc JSON AST.
///
/// # Errors
///
/// Returns a structured Mermaid rendering error, or an I/O error for temporary
/// assets and readable local images.
pub fn prepare_export_with_custom_syntax(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    document_dir: &Path,
    format: ExportFormat,
    theme: ExportTheme,
    custom_syntax: &CustomSyntaxRuleSet,
) -> Result<PreparedExport, ExportError> {
    prepare_export_with_options(
        tree,
        source,
        document_dir,
        format,
        theme,
        &PrepareOptions {
            custom_syntax: Some(custom_syntax),
            ..PrepareOptions::default()
        },
    )
}

/// Like [`prepare_export`], supplying optional workspace/global glossary vault
/// entries and an explicit [`GlossaryExportMode`].
///
/// # Errors
///
/// Returns a structured Mermaid rendering error, or an I/O error for temporary
/// assets and readable local images.
pub fn prepare_export_with_glossary(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    document_dir: &Path,
    format: ExportFormat,
    theme: ExportTheme,
    workspace_glossary: &[GlossaryEntry],
    glossary_mode: GlossaryExportMode,
) -> Result<PreparedExport, ExportError> {
    prepare_export_with_options(
        tree,
        source,
        document_dir,
        format,
        theme,
        &PrepareOptions {
            workspace_glossary,
            glossary_mode,
            ..PrepareOptions::default()
        },
    )
}

/// Unified entry point for [`prepare_export`] accepting [`PrepareOptions`].
///
/// # Errors
///
/// Returns a structured Mermaid rendering error, or an I/O error for temporary
/// assets and readable local images.
pub fn prepare_export_with_options(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    document_dir: &Path,
    format: ExportFormat,
    theme: ExportTheme,
    options: &PrepareOptions<'_>,
) -> Result<PreparedExport, ExportError> {
    prepare_export_within(
        tree,
        source,
        document_dir,
        format,
        theme,
        options,
        &Budget::unbounded(),
    )
}

/// [`prepare_export_with_options`] that stops with [`ExportError::Cancelled`]
/// or [`ExportError::Timeout`] once `budget` says so: between the stages,
/// before and during each Mermaid diagram and before each image. The AST
/// conversion itself is one uninterruptible call.
pub(crate) fn prepare_export_within(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    document_dir: &Path,
    format: ExportFormat,
    theme: ExportTheme,
    options: &PrepareOptions<'_>,
    budget: &Budget,
) -> Result<PreparedExport, ExportError> {
    if let Some((degraded_rope, degraded_tree)) = degrade_if_enabled(
        tree,
        source,
        options.custom_syntax,
        degrade_target_for_format(format),
    ) {
        return prepare_export_core(
            &degraded_tree,
            &degraded_rope,
            document_dir,
            format,
            theme,
            options,
            budget,
        );
    }
    prepare_export_core(tree, source, document_dir, format, theme, options, budget)
}

fn prepare_export_core(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    document_dir: &Path,
    format: ExportFormat,
    theme: ExportTheme,
    prepare_options: &PrepareOptions<'_>,
    budget: &Budget,
) -> Result<PreparedExport, ExportError> {
    budget.check()?;
    let temporary = tempfile::tempdir()
        .map_err(|error| ExportError::io("creating the export asset directory", error))?;
    let generated = temporary.path().join(".pica-generated");
    std::fs::create_dir(&generated)
        .map_err(|error| ExportError::io("creating the generated asset directory", error))?;
    let source_output = matches!(
        format,
        ExportFormat::Latex | ExportFormat::Typst | ExportFormat::Plain | ExportFormat::Markdown
    );
    let mermaid_policy = if source_output {
        // Source-oriented output must not link to assets deleted with this task.
        MermaidPolicy::Code
    } else if matches!(
        format,
        ExportFormat::Docx
            | ExportFormat::Odt
            | ExportFormat::Rtf
            | ExportFormat::Pptx
            | ExportFormat::Pdf
    ) {
        MermaidPolicy::Png
    } else {
        MermaidPolicy::Svg
    };
    let options = AstOptions {
        mermaid: mermaid_policy,
        images: if prepare_options.resource_root.is_some() {
            crate::ast::ImagePolicy::WorkspaceRelative
        } else {
            crate::ast::ImagePolicy::LocalOnly
        },
        glossary_mode: prepare_options.glossary_mode,
        ..AstOptions::default()
    };
    let mut document =
        to_pandoc_with_glossary(tree, source, &options, prepare_options.workspace_glossary);
    render_mermaids(
        tree,
        source,
        temporary.path(),
        mermaid_policy,
        &theme.mermaid(),
        budget,
    )?;
    let embedding = if source_output {
        Embedding::LinksOnly
    } else if matches!(format, ExportFormat::Html | ExportFormat::Epub) {
        Embedding::Elements
    } else {
        Embedding::Copies
    };
    let mut images = match prepare_options.resource_root {
        Some(resource_root) => Materializer::temporary_in_workspace(
            document_dir,
            resource_root,
            temporary.path(),
            embedding,
            budget.clone(),
        )?,
        None => Materializer::temporary(document_dir, temporary.path(), embedding, budget.clone())?,
    };
    rewrite_images(document.as_value_mut(), &mut images)?;

    let mut stylesheets = Vec::new();
    if format == ExportFormat::Html {
        let path = temporary.path().join("pica-theme.css");
        std::fs::write(&path, theme.css())
            .map_err(|error| ExportError::io("writing the export theme", error))?;
        stylesheets.push(path);
    }
    Ok(PreparedExport {
        document,
        resource_paths: if source_output {
            Vec::new()
        } else {
            vec![temporary.path().to_path_buf()]
        },
        stylesheets,
        _temporary: temporary,
    })
}

const LIGHT_CSS: &str = r#":root{color-scheme:light}html{background:#fbfaf7;color:#26231f;font-family:system-ui,-apple-system,"Segoe UI",sans-serif;line-height:1.6}body{max-width:820px;margin:0 auto;padding:32px}a{color:#2f6fd0}code,pre{font-family:ui-monospace,"SFMono-Regular",Consolas,monospace;background:#f0eee8}pre{padding:12px;overflow:auto}blockquote{border-left:3px solid #d5d1c7;margin-left:0;padding-left:16px;color:#625e56}table{border-collapse:collapse;width:100%}th,td{border:1px solid #d5d1c7;padding:6px 10px}th{background:#f0eee8}.callout{border-left:4px solid #2f6fd0;background:#f0eee8;padding:12px;margin:16px 0}.callout-title{font-weight:600}.callout-tip,.callout-success{border-color:#2e8b57}.callout-warning,.callout-caution{border-color:#c98a12}.callout-danger,.callout-error{border-color:#c8453b}img,svg{max-width:100%;height:auto}"#;

const DARK_CSS: &str = r#":root{color-scheme:dark}html{background:#1c1b19;color:#e6e2d9;font-family:system-ui,-apple-system,"Segoe UI",sans-serif;line-height:1.6}body{max-width:820px;margin:0 auto;padding:32px}a{color:#6aa1f0}code,pre{font-family:ui-monospace,"SFMono-Regular",Consolas,monospace;background:#262522}pre{padding:12px;overflow:auto}blockquote{border-left:3px solid #45423c;margin-left:0;padding-left:16px;color:#aaa49a}table{border-collapse:collapse;width:100%}th,td{border:1px solid #45423c;padding:6px 10px}th{background:#262522}.callout{border-left:4px solid #6aa1f0;background:#262522;padding:12px;margin:16px 0}.callout-title{font-weight:600}.callout-tip,.callout-success{border-color:#58b583}.callout-warning,.callout-caution{border-color:#e0aa3e}.callout-danger,.callout-error{border-color:#e56b60}img,svg{max-width:100%;height:auto}"#;
