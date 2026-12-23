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
    AstOptions, GlossaryExportMode, MermaidPolicy, PandocDocument,
    to_pandoc_with_glossary_and_mermaids,
};
use crate::budget::Budget;
use crate::error::ExportError;
use crate::materialize::{Embedding, Materializer, rewrite_images};
use crate::mermaid::render_mermaid_bodies;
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
    skipped: Vec<String>,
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

    /// Local targets that were left out during resource materialization, as written.
    #[must_use]
    pub fn skipped(&self) -> &[String] {
        &self.skipped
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

/// Degrades active custom syntax rules (plus built-in endogenous `:::fold` /
/// `:::proof` rules when fenced custom directives appear in `source`) into a
/// fresh `(Rope, SyntaxTree)`, returning `None` when nothing changed so callers
/// avoid cloning on ordinary Markdown documents.
pub(crate) fn degrade_if_enabled(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    custom_syntax: Option<&CustomSyntaxRuleSet>,
    target: ExportDegradeTarget,
) -> Option<(pica_buffer::Rope, SyntaxTree)> {
    let has_user_rules = custom_syntax.is_some_and(CustomSyntaxRuleSet::has_enabled_rules);
    let raw = source.slice(tree.root().range());
    if !has_user_rules && !raw.contains(":::") {
        return None;
    }
    let effective = custom_syntax
        .cloned()
        .unwrap_or_default()
        .with_builtin_defaults()
        .active_safe_subset();
    if !effective.has_enabled_rules() {
        return None;
    }
    let degraded = degrade_markdown_for_export(tree, source, &effective, target);
    if degraded == raw.as_ref() {
        return None;
    }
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
    /// When `true` for [`ExportFormat::Html`], the caller will not pass
    /// `--embed-resources`, so images, Mermaid blocks, and CSS must NOT point
    /// into the ephemeral temporary directory that disappears after export.
    pub link_only_html: bool,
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
    let link_only =
        source_output || (format == ExportFormat::Html && prepare_options.link_only_html);
    let mermaid_policy = if link_only {
        // Non-embedded/source outputs must not link to assets deleted with this task.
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
    let (mut document, mermaid_bodies) = to_pandoc_with_glossary_and_mermaids(
        tree,
        source,
        &options,
        prepare_options.workspace_glossary,
    );
    // PDF always prints on light paper via template.typst; never paste dark Mermaid PNGs onto white paper.
    let mermaid_theme = if format == ExportFormat::Pdf {
        ExportTheme::Light.mermaid()
    } else {
        theme.mermaid()
    };
    render_mermaid_bodies(
        &mermaid_bodies,
        temporary.path(),
        mermaid_policy,
        &mermaid_theme,
        budget,
    )?;
    let embedding = if link_only {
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
    if format == ExportFormat::Pdf {
        lower_callouts_for_pdf(document.as_value_mut());
    }

    let mut stylesheets = Vec::new();
    if (format == ExportFormat::Html && !prepare_options.link_only_html)
        || format == ExportFormat::Epub
    {
        let path = temporary.path().join("pica-theme.css");
        std::fs::write(&path, theme.css())
            .map_err(|error| ExportError::io("writing the export theme", error))?;
        stylesheets.push(path);
    }
    let skipped = images.skipped().to_vec();
    Ok(PreparedExport {
        document,
        resource_paths: if link_only {
            Vec::new()
        } else {
            vec![temporary.path().to_path_buf()]
        },
        stylesheets,
        skipped,
        _temporary: temporary,
    })
}

/// Wraps Pandoc `.callout` `Div` inner blocks in a `BlockQuote` with a bold
/// `[KIND]` prefix so Pandoc's Typst writer emits `#quote(block: true)[...]`
/// (styled as semantic color-coded cards by `template.typst`) while preserving
/// the outer `Div(["callout", ...])` and emitting zero raw Typst.
fn lower_callouts_for_pdf(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            let is_callout = map.get("t").and_then(Value::as_str) == Some("Div")
                && map
                    .get("c")
                    .and_then(|c| c.pointer("/0/1"))
                    .and_then(Value::as_array)
                    .is_some_and(|classes| classes.iter().any(|c| c.as_str() == Some("callout")));
            if is_callout
                && let Some(content) = map.get_mut("c").and_then(Value::as_array_mut)
                && content.len() == 2
            {
                let kind_tag = content[0]
                    .pointer("/1")
                    .and_then(Value::as_array)
                    .and_then(|classes| {
                        classes
                            .iter()
                            .filter_map(Value::as_str)
                            .find_map(|c| c.strip_prefix("callout-"))
                    })
                    .unwrap_or("note")
                    .to_ascii_uppercase();
                if let Some(children) = content[1].as_array_mut() {
                    for child in children.iter_mut() {
                        lower_callouts_for_pdf(child);
                    }
                    let mut quote_blocks = Vec::with_capacity(children.len());
                    let taken = std::mem::take(children);
                    let mut iter = taken.into_iter();
                    if let Some(first) = iter.next() {
                        let is_title_div = first.get("t").and_then(Value::as_str) == Some("Div")
                            && first
                                .pointer("/c/0/1")
                                .and_then(Value::as_array)
                                .is_some_and(|cl| {
                                    cl.iter().any(|c| c.as_str() == Some("callout-title"))
                                });
                        if is_title_div {
                            let title_inlines = first
                                .pointer("/c/1/0/c")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            let plain_title: String = title_inlines
                                .iter()
                                .filter_map(|v| match v.get("t").and_then(Value::as_str) {
                                    Some("Str") => v.get("c").and_then(Value::as_str),
                                    Some("Space") => Some(" "),
                                    _ => None,
                                })
                                .collect();
                            let mut header_inlines =
                                vec![crate::ast::node::str_(&format!("[{kind_tag}]"))];
                            if !plain_title.trim().is_empty()
                                && !plain_title.trim().eq_ignore_ascii_case(&kind_tag)
                            {
                                header_inlines.push(crate::ast::node::space());
                                header_inlines.extend(title_inlines);
                            }
                            quote_blocks.push(crate::ast::node::para(vec![
                                crate::ast::node::strong(header_inlines),
                            ]));
                        } else {
                            quote_blocks.push(first);
                        }
                    }
                    quote_blocks.extend(iter);
                    *children = vec![crate::ast::node::block_quote(quote_blocks)];
                }
                return;
            }
            for child in map.values_mut() {
                lower_callouts_for_pdf(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                lower_callouts_for_pdf(item);
            }
        }
        _ => {}
    }
}

const LIGHT_CSS: &str = r#":root{color-scheme:light}html{background:#fbfaf7;color:#26231f;font-family:system-ui,-apple-system,"Segoe UI",sans-serif;line-height:1.6}body{max-width:820px;margin:0 auto;padding:32px}a{color:#2f6fd0}code,pre{font-family:ui-monospace,"SFMono-Regular",Consolas,monospace;background:#f0eee8}code{padding:.1em .32em;border-radius:4px}pre{padding:12px;overflow:auto;border-radius:8px}pre code{padding:0;background:none}mark,.mark{background:rgba(250,204,21,.42);color:inherit;padding:.06em .26em;border-radius:4px}blockquote{border-left:3px solid #d5d1c7;margin-left:0;padding-left:16px;color:#625e56}table{border-collapse:collapse;width:100%}th,td{border:1px solid #d5d1c7;padding:6px 10px}th{background:#f0eee8}ul.task-list{list-style:none;padding-left:0}.callout{border-left:4px solid #2f6fd0;background:#f0eee8;color:#26231f;padding:12px;margin:16px 0;border-radius:0 6px 6px 0}.callout-title{font-weight:600}.callout-tip,.callout-success{border-color:#2e8b57}.callout-warning,.callout-caution{border-color:#c98a12}.callout-danger,.callout-error{border-color:#c8453b}.pica-term{text-decoration:underline dotted #2f6fd0;text-underline-offset:3px;cursor:help}.pica-glossary{margin-top:2rem;padding-top:1rem;border-top:1px solid #d5d1c7;font-size:.92em;color:#625e56}.pica-glossary dt{font-weight:600;color:#26231f;margin-top:.6em}.pica-glossary dd{margin:.15em 0 0 1.2em}.footnotes{margin-top:2rem;font-size:.9em;color:#625e56}img,svg,video,audio{max-width:100%;height:auto}"#;

const DARK_CSS: &str = r#":root{color-scheme:dark}html{background:#1c1b19;color:#e6e2d9;font-family:system-ui,-apple-system,"Segoe UI",sans-serif;line-height:1.6}body{max-width:820px;margin:0 auto;padding:32px}a{color:#6aa1f0}code,pre{font-family:ui-monospace,"SFMono-Regular",Consolas,monospace;background:#262522}code{padding:.1em .32em;border-radius:4px}pre{padding:12px;overflow:auto;border-radius:8px}pre code{padding:0;background:none}mark,.mark{background:rgba(234,179,8,.3);color:inherit;padding:.06em .26em;border-radius:4px}blockquote{border-left:3px solid #45423c;margin-left:0;padding-left:16px;color:#aaa49a}table{border-collapse:collapse;width:100%}th,td{border:1px solid #45423c;padding:6px 10px}th{background:#262522}ul.task-list{list-style:none;padding-left:0}.callout{border-left:4px solid #6aa1f0;background:#262522;color:#e6e2d9;padding:12px;margin:16px 0;border-radius:0 6px 6px 0}.callout-title{font-weight:600}.callout-tip,.callout-success{border-color:#58b583}.callout-warning,.callout-caution{border-color:#e0aa3e}.callout-danger,.callout-error{border-color:#e56b60}.pica-term{text-decoration:underline dotted #6aa1f0;text-underline-offset:3px;cursor:help}.pica-glossary{margin-top:2rem;padding-top:1rem;border-top:1px solid #45423c;font-size:.92em;color:#aaa49a}.pica-glossary dt{font-weight:600;color:#e6e2d9;margin-top:.6em}.pica-glossary dd{margin:.15em 0 0 1.2em}.footnotes{margin-top:2rem;font-size:.9em;color:#aaa49a}img,svg,video,audio{max-width:100%;height:auto}@media print{:root{color-scheme:light}html,body{background:#fff;color:#1f2328}a{color:#2563eb}code,pre,th,.callout{background:#f4f4f5;color:#1f2328}blockquote,.pica-glossary,.footnotes{color:#57606a}th,td{border-color:#d0d7de}}"#;
