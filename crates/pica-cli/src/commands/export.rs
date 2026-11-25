//! `pica export`: Markdown to the Pandoc JSON AST, and on through pandoc.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use pica_buffer::BufferMetadata;
use pica_export::{
    AstOptions, ExportFormat, ExportRequest, ImagePolicy, PandocDocument, PandocLocator, PdfEngine,
    probe, run_export, to_pandoc,
};
use pica_markdown::{DialectFlags, SyntaxTree};

use super::Outcome;
use crate::cli::{EngineArg, ExportArgs, TargetFormat};
use crate::error::CliError;
use crate::output::write_line;

/// How long `pandoc --version` may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

impl From<EngineArg> for PdfEngine {
    fn from(engine: EngineArg) -> Self {
        match engine {
            EngineArg::Typst => Self::Typst,
            EngineArg::Xelatex => Self::Xelatex,
            EngineArg::Lualatex => Self::Lualatex,
            EngineArg::Weasyprint => Self::Weasyprint,
        }
    }
}

/// The pandoc format of a target, `None` for the JSON AST itself.
fn pandoc_format(target: TargetFormat) -> Option<ExportFormat> {
    Some(match target {
        TargetFormat::Json => return None,
        TargetFormat::Html => ExportFormat::Html,
        TargetFormat::Docx => ExportFormat::Docx,
        TargetFormat::Epub => ExportFormat::Epub,
        TargetFormat::Odt => ExportFormat::Odt,
        TargetFormat::Rtf => ExportFormat::Rtf,
        TargetFormat::Latex => ExportFormat::Latex,
        TargetFormat::Typst => ExportFormat::Typst,
        TargetFormat::Pptx => ExportFormat::Pptx,
        TargetFormat::Pdf => ExportFormat::Pdf,
        TargetFormat::Plain => ExportFormat::Plain,
        TargetFormat::Markdown => ExportFormat::Markdown,
    })
}

/// Exports `args.input`.
///
/// # Errors
///
/// Returns a read, decode, output or [`pica_export::ExportError`] failure.
pub fn run(args: &ExportArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    let document = load(&args.input, args.allow_remote_images)?;
    let Some(format) = pandoc_format(args.to) else {
        return write_json_ast(&document, args.output.as_deref(), out);
    };
    let Some(output) = args.output.as_deref() else {
        return Err(CliError::Usage(
            "--output <OUTPUT> is required for every format except json".to_owned(),
        ));
    };
    let locator = PandocLocator {
        configured: args.pandoc.clone(),
    };
    let pandoc = probe(&locator.locate()?, PROBE_TIMEOUT)?;
    let resource_paths: Vec<_> = args
        .input
        .parent()
        .map(|parent| vec![parent.to_path_buf()])
        .unwrap_or_default();
    run_export(
        &pandoc,
        &ExportRequest {
            document: &document,
            format,
            output,
            standalone: args.standalone,
            resource_paths: &resource_paths,
            stylesheets: &[],
            embed_resources: false,
            pdf_engine: pdf_engine(args),
            metadata: &[],
            timeout: Duration::from_secs(args.timeout),
            cancel: None,
        },
    )?;
    Ok(Outcome::Success)
}

/// The chosen PDF engine, or for `--to pdf` the first one found on `PATH`.
fn pdf_engine(args: &ExportArgs) -> Option<PdfEngine> {
    match args.pdf_engine {
        Some(engine) => Some(engine.into()),
        None if args.to == TargetFormat::Pdf => {
            std::env::var_os("PATH").and_then(|path| PdfEngine::detect(&path))
        }
        None => None,
    }
}

/// Reads and parses `input` into a Pandoc document.
fn load(input: &Path, allow_remote_images: bool) -> Result<PandocDocument, CliError> {
    let bytes = std::fs::read(input)
        .map_err(|source| CliError::io(format!("cannot read {}", input.display()), source))?;
    let (text, _) = BufferMetadata::decode(&bytes).map_err(|source| CliError::Decode {
        path: input.to_path_buf(),
        source,
    })?;
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    let options = AstOptions {
        images: if allow_remote_images {
            ImagePolicy::AllowRemote
        } else {
            ImagePolicy::LocalOnly
        },
        ..AstOptions::default()
    };
    Ok(to_pandoc(&tree, &text, &options))
}

/// Writes the JSON AST to `output` through a temporary file in the same
/// directory and a rename, or to stdout.
fn write_json_ast(
    document: &PandocDocument,
    output: Option<&Path>,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let json = document.to_json();
    match output {
        Some(path) => write_atomic(path, json.as_bytes())
            .map_err(|source| CliError::io(format!("cannot write {}", path.display()), source))?,
        None => write_line(out, &json)?,
    }
    Ok(Outcome::Success)
}

/// Replaces `path` with `bytes` through a temporary sibling, so a failure
/// never leaves a half-written file.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}
