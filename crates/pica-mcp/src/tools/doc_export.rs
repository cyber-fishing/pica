//! `doc_export`: sandboxed CST → Pandoc JSON AST → output file.

use std::path::Path;
use std::time::Duration;

use pica_export::{
    ExportFormat, ExportRequest, ExportTheme, PandocLocator, PdfEngine, prepare_export, probe,
    run_export,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const EXPORT_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) struct DocExport;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    format: String,
    output_path: String,
    #[serde(default = "default_standalone")]
    standalone: bool,
    #[serde(default)]
    theme: ExportThemeArg,
}

const fn default_standalone() -> bool {
    true
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ExportThemeArg {
    #[default]
    Light,
    Dark,
}

impl Tool for DocExport {
    fn name(&self) -> &'static str {
        "doc_export"
    }

    fn description(&self) -> &'static str {
        "Export the current in-memory Markdown through the shared CST to a sandboxed output. \
         Pandoc receives only JSON AST. Raw HTML is sanitized; remote images are always omitted; \
         contained local images and themed Mermaid assets are materialized temporarily. HTML is \
         standalone and self-contained. PDF uses the first available configured engine."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": { "type": "string" },
                "format": { "type": "string", "enum": ["html", "pdf", "docx", "epub", "odt", "rtf", "latex", "typst", "pptx", "plain", "markdown"] },
                "output_path": { "type": "string" },
                "standalone": { "type": "boolean", "default": true },
                "theme": { "type": "string", "enum": ["light", "dark"], "default": "light" }
            }),
            &["path", "format", "output_path"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let format = ExportFormat::from_name(&args.format).ok_or_else(|| {
            ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!("unsupported export format: {}", args.format),
            )
        })?;
        let theme = match args.theme {
            ExportThemeArg::Light => ExportTheme::Light,
            ExportThemeArg::Dark => ExportTheme::Dark,
        };
        let opened = ctx.gate.open(&args.path)?;
        let output = ctx.gate.workspace.resolve(&args.output_path)?;
        if output == opened.path {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                "the export output cannot overwrite its source document",
            )
            .into());
        }
        let extension = Path::new(output.as_str())
            .extension()
            .and_then(|extension| extension.to_str())
            .and_then(ExportFormat::from_extension);
        if extension != Some(format) {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!(
                    "output_path must have the .{} extension for {}",
                    format.default_extension(),
                    args.format
                ),
            )
            .into());
        }
        if !args.standalone {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                "standalone=false is not supported: generated theme and diagram assets must be embedded",
            )
            .into());
        }
        let output_real = ctx.gate.workspace.sandboxed_real_path(&output)?;
        if output.is_markdown() && output_real.exists() {
            return Err(ToolFailure::new(
                ErrorCode::AlreadyExists,
                "refusing to overwrite an existing Markdown document",
            )
            .into());
        }
        if output_real.is_dir() {
            return Err(
                ToolFailure::new(ErrorCode::InvalidPath, "output_path is a directory").into(),
            );
        }
        let document = ctx.gate.session(opened.id)?;
        let document_dir = opened
            .path
            .parent()
            .map(|parent| ctx.gate.workspace.absolute(&parent))
            .unwrap_or_else(|| ctx.gate.workspace.root().to_path_buf());
        let prepared = prepare_export(
            document.syntax(),
            document.text(),
            &document_dir,
            format,
            theme,
        )?;
        let pandoc_path = PandocLocator::default().locate()?;
        let pandoc = probe(&pandoc_path, PROBE_TIMEOUT)?;
        let pdf_engine = if format == ExportFormat::Pdf {
            std::env::var_os("PATH").and_then(|path| PdfEngine::detect(&path))
        } else {
            None
        };
        if let Some(parent) = output_real.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                ToolFailure::new(
                    ErrorCode::IoError,
                    format!("cannot create the export output directory: {error}"),
                )
            })?;
        }
        run_export(
            &pandoc,
            &ExportRequest {
                document: prepared.document(),
                format,
                output: &output_real,
                standalone: args.standalone,
                resource_paths: prepared.resource_paths(),
                stylesheets: prepared.stylesheets(),
                embed_resources: format == ExportFormat::Html,
                pdf_engine,
                metadata: &[],
                timeout: EXPORT_TIMEOUT,
                cancel: None,
            },
        )?;
        let bytes = std::fs::metadata(&output_real)
            .map_err(|error| {
                ToolFailure::new(
                    ErrorCode::IoError,
                    format!("cannot inspect the completed export: {error}"),
                )
            })?
            .len();
        Ok(json!({
            "status": "exported",
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "output_path": output.as_str(),
            "format": format.as_pandoc_writer(),
            "theme": match theme { ExportTheme::Light => "light", ExportTheme::Dark => "dark" },
            "pandoc_version": pandoc.version.to_string(),
            "bytes": bytes,
        }))
    }
}
