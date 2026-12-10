//! `pica export`: Markdown to the Pandoc JSON AST, and on through the Pandoc
//! and Typst installed with Pica.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use pica_buffer::{BufferMetadata, Revision, Rope};
use pica_export::{
    AstOptions, BundledEnvironment, ExportEnvironment, ExportFormat, ExportRequest, ExportTheme,
    GlossaryExportMode, ImagePolicy, MarkdownBundleRequest, PandocDocument, export_markdown_bundle,
    export_markdown_with_glossary, prepare_export_with_glossary, require_ready,
    to_pandoc_with_glossary,
};
use pica_markdown::{DialectFlags, GlossaryEntry, SyntaxTree};
use pica_workspace::GlossaryVault;

use super::Outcome;
use super::glossary::configured_global_glossary_dir;
use crate::cli::{ExportArgs, TargetFormat};
use crate::error::CliError;
use crate::output::write_line;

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
    super::plugins::ensure_plugin_allowed("document_export")?;
    let (tree, text) = load(&args.input)?;
    let document_dir = match args.input.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let glossary_mode: GlossaryExportMode = args.glossary_mode.map(Into::into).unwrap_or_default();
    let workspace_glossary = load_export_glossary(args.workspace.as_deref(), document_dir);

    let Some(format) = pandoc_format(args.to) else {
        let options = AstOptions {
            images: if args.allow_remote_images {
                ImagePolicy::AllowRemote
            } else {
                ImagePolicy::LocalOnly
            },
            glossary_mode,
            ..AstOptions::default()
        };
        let document = to_pandoc_with_glossary(&tree, &text, &options, &workspace_glossary);
        return write_json_ast(&document, args.output.as_deref(), out);
    };
    if args.allow_remote_images {
        return Err(CliError::Usage(
            "--allow-remote-images only applies to --to json; converted formats never \
             fetch remote images"
                .to_owned(),
        ));
    }
    let Some(output) = args.output.as_deref() else {
        return Err(CliError::Usage(
            "--output <OUTPUT> is required for every format except json".to_owned(),
        ));
    };
    if args.portable && format == ExportFormat::Markdown {
        let resource_root = args.workspace.as_deref().unwrap_or(document_dir);
        let file_name = args
            .input
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("document.md");
        let rope = Rope::from(text.as_str());
        let report = export_markdown_bundle(&MarkdownBundleRequest {
            tree: &tree,
            source: &rope,
            revision: Revision::default(),
            document_dir,
            resource_root,
            output_dir: output,
            file_name,
            assets_dir: &args.assets_dir,
            split_by_kind: args.split_media_by_kind,
            media_base_url: args.media_base_url.as_deref(),
            public_url_profile: args.public_url_profile.as_deref(),
            custom_syntax: None,
        })?;
        write_line(
            out,
            &format!(
                "Exported {} ({} media assets copied, {} bytes).",
                report.output.display(),
                report.assets,
                report.bytes
            ),
        )?;
        return Ok(Outcome::Success);
    }
    if format == ExportFormat::Markdown && args.glossary_mode.is_some() {
        let rope = Rope::from(text.as_str());
        let rendered =
            export_markdown_with_glossary(&tree, &rope, &workspace_glossary, glossary_mode);
        write_atomic(output, rendered.as_bytes())
            .map_err(|source| CliError::io(format!("cannot write {}", output.display()), source))?;
        return Ok(Outcome::Success);
    }
    let environment = BundledEnvironment::installed();
    let status = environment.status();
    let runtime = require_ready(&status)?;
    // The same preparation as the desktop panel and MCP: diagrams rendered,
    // local images contained and copied into a private directory.
    let prepared = prepare_export_with_glossary(
        &tree,
        &text,
        document_dir,
        format,
        ExportTheme::Light,
        &workspace_glossary,
        glossary_mode,
    )?;
    let mut resource_paths = vec![document_dir.to_path_buf()];
    resource_paths.extend_from_slice(prepared.resource_paths());
    environment.run(
        runtime,
        &ExportRequest {
            document: prepared.document(),
            format,
            output,
            standalone: args.standalone,
            resource_paths: &resource_paths,
            stylesheets: prepared.stylesheets(),
            embed_resources: format == ExportFormat::Html && args.standalone,
            staging_root: (format == ExportFormat::Pdf).then(|| prepared.root()),
            metadata: &[],
            timeout: Duration::from_secs(args.timeout),
            cancel: None,
        },
    )?;
    Ok(Outcome::Success)
}

/// Reads and parses `input`.
fn load(input: &Path) -> Result<(SyntaxTree, String), CliError> {
    let bytes = std::fs::read(input)
        .map_err(|source| CliError::io(format!("cannot read {}", input.display()), source))?;
    let (text, _) = BufferMetadata::decode(&bytes).map_err(|source| CliError::Decode {
        path: input.to_path_buf(),
        source,
    })?;
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    Ok((tree, text.to_string()))
}

fn load_export_glossary(workspace: Option<&Path>, document_dir: &Path) -> Vec<GlossaryEntry> {
    let global_dir = configured_global_glossary_dir();
    let root = workspace.unwrap_or(document_dir);
    if workspace.is_some()
        || root.join(pica_workspace::GLOSSARY_VAULT_DIR).is_dir()
        || root.join(pica_workspace::LEGACY_GLOSSARY_FILE).is_file()
        || global_dir.as_deref().is_some_and(Path::is_dir)
    {
        GlossaryVault::load(root, global_dir.as_deref()).to_entries()
    } else {
        Vec::new()
    }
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

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)] // A missing command-line option is a test failure.

    use clap::ValueEnum;

    use super::*;

    #[test]
    fn cli_names_map_to_all_export_formats_and_the_json_ast() {
        let mut converted = Vec::new();
        for &target in TargetFormat::value_variants() {
            let Some(value) = target.to_possible_value() else {
                panic!("missing CLI value for {target:?}");
            };
            if let Some(format) = pandoc_format(target) {
                assert_eq!(value.get_name(), format.name());
                converted.push(format);
            } else {
                assert_eq!(target, TargetFormat::Json);
                assert_eq!(value.get_name(), "json");
            }
        }
        assert_eq!(converted.len(), ExportFormat::ALL.len());
        assert!(
            ExportFormat::ALL
                .iter()
                .all(|format| converted.contains(format))
        );
    }
}
