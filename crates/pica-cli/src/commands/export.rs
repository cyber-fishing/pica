//! `pica export`: Markdown to the Pandoc JSON AST, and on through pandoc.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use pica_buffer::BufferMetadata;
use pica_export::{
    AstOptions, ExportFormat, ExportRequest, PandocDocument, PandocLocator, PdfEngine, probe,
    run_export, to_pandoc,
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
    let document = load(&args.input)?;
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
            pdf_engine: args.pdf_engine.map(PdfEngine::from),
            metadata: &[],
            timeout: Duration::from_secs(args.timeout),
            cancel: None,
        },
    )?;
    Ok(Outcome::Success)
}

/// Reads and parses `input` into a Pandoc document.
fn load(input: &Path) -> Result<PandocDocument, CliError> {
    let bytes = std::fs::read(input)
        .map_err(|source| CliError::io(format!("cannot read {}", input.display()), source))?;
    let (text, _) = BufferMetadata::decode(&bytes).map_err(|source| CliError::Decode {
        path: input.to_path_buf(),
        source,
    })?;
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    Ok(to_pandoc(&tree, &text, &AstOptions::default()))
}

/// Writes the JSON AST to `output`, or to stdout.
fn write_json_ast(
    document: &PandocDocument,
    output: Option<&Path>,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let json = document.to_json();
    match output {
        Some(path) => std::fs::write(path, json.as_bytes())
            .map_err(|source| CliError::io(format!("cannot write {}", path.display()), source))?,
        None => write_line(out, &json)?,
    }
    Ok(Outcome::Success)
}
