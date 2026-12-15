//! One export of one document revision: CST → Pandoc JSON AST → output file.

use std::path::PathBuf;
use std::time::Duration;

use pica_buffer::{Revision, Rope};
use pica_markdown::{CustomSyntaxRuleSet, GlossaryEntry, SyntaxTree};

use crate::assets::{ExportTheme, PrepareOptions, prepare_export_within};
use crate::ast::GlossaryExportMode;
use crate::budget::Budget;
use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::pandoc::{CancelToken, ExportFormat, ExportRequest};
use crate::portable::{OutputLayout, PortableTarget};
use crate::runtime::ReadyRuntime;

/// A document revision frozen for export. Holding it is cheap (the rope and
/// the syntax tree are copy-on-write), and later edits of the document never
/// reach it.
#[derive(Clone, Debug)]
pub struct ExportJob {
    /// The syntax tree of `source`.
    pub tree: SyntaxTree,
    /// The text that is exported.
    pub source: Rope,
    /// The revision `source` was captured at.
    pub revision: Revision,
    /// The directory relative image paths resolve against.
    pub document_dir: PathBuf,
    /// Optional workspace root sandboxing local media reads (for example
    /// `../.pica-assets/` referenced from subfolder notes). When `None`, reads
    /// stay strictly inside `document_dir`.
    pub resource_root: Option<PathBuf>,
    /// The output format.
    pub format: ExportFormat,
    /// The colours of generated assets and HTML.
    pub theme: ExportTheme,
    /// Produce a complete document (`--standalone`).
    pub standalone: bool,
    /// Embed resources into a standalone HTML file.
    pub embed_resources: bool,
    /// The file to write; it only changes when the export succeeds. For
    /// [`OutputLayout::PortableDirectory`] it is the directory.
    pub output: PathBuf,
    /// One file, or a directory with the document and its resources.
    pub layout: OutputLayout,
    /// The deadline of the whole export, preparation and conversion together,
    /// counted from the start of [`ExportJob::run`]. The converters get what the
    /// preparation left over and are killed at the deadline.
    pub timeout: Duration,
    /// Active custom syntax rules whose matches are degraded into readable
    /// standard Markdown / HTML / PDF output during export.
    pub custom_syntax: CustomSyntaxRuleSet,
    /// Optional workspace/global glossary vault entries merged with document
    /// `*[Term]:` definitions during export.
    pub workspace_glossary: Vec<GlossaryEntry>,
    /// How glossary references are rendered in the exported document.
    pub glossary_mode: GlossaryExportMode,
}

/// Where a running [`ExportJob`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportStage {
    /// Building the AST and rendering diagrams and images.
    Preparing,
    /// The bundled converters are running.
    Converting,
}

/// What a finished export produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportReport {
    /// The file that was written.
    pub output: PathBuf,
    /// The revision of the document that was exported.
    pub revision: Revision,
    /// The size of the output in bytes (the whole directory for a portable
    /// export).
    pub bytes: u64,
    /// Whether `output` is a portable directory rather than a file.
    pub portable: bool,
    /// Files written to the `assets` directory of a portable export.
    pub assets: usize,
    /// Local targets of a portable export that were left out (missing, outside
    /// the workspace or too large), as written in the document.
    pub skipped: Vec<String>,
}

impl ExportJob {
    /// Runs a pure-Rust [`OutputLayout::PortableMarkdownBundle`] export without
    /// requiring a Pandoc runtime; returns `None` for layouts that need Pandoc.
    pub fn run_markdown_bundle(
        &self,
        progress: &mut dyn FnMut(ExportStage),
    ) -> Option<Result<ExportReport, ExportError>> {
        let OutputLayout::PortableMarkdownBundle {
            file_name,
            resource_root,
            assets_dir,
            split_by_kind,
            media_base_url,
            public_url_profile,
        } = &self.layout
        else {
            return None;
        };
        progress(ExportStage::Preparing);
        Some(crate::markdown_bundle::export_markdown_bundle(
            &crate::markdown_bundle::MarkdownBundleRequest {
                tree: &self.tree,
                source: &self.source,
                revision: self.revision,
                document_dir: &self.document_dir,
                resource_root,
                output_dir: &self.output,
                file_name,
                assets_dir,
                split_by_kind: *split_by_kind,
                media_base_url: media_base_url.as_deref(),
                public_url_profile: public_url_profile.as_deref(),
                custom_syntax: Some(&self.custom_syntax),
            },
        ))
    }

    /// Runs the export, reporting each stage through `progress`.
    ///
    /// # Errors
    ///
    /// [`ExportError::Cancelled`] once `cancel` is set,
    /// [`ExportError::Timeout`] once `timeout` has passed, and everything
    /// preparation and the environment's `run` report. Both stops are polled
    /// between the preparation stages, between Mermaid diagrams and before
    /// each image; the AST conversion is a single call that cannot be
    /// interrupted, and a diagram that is rendering is abandoned rather than
    /// stopped (see the `mermaid` module).
    pub fn run(
        &self,
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(ExportStage),
    ) -> Result<ExportReport, ExportError> {
        let budget = Budget::starting_now(self.timeout, cancel);
        match &self.layout {
            OutputLayout::PortableDirectory {
                file_name,
                resource_root,
            } => {
                return self.run_portable(
                    &PortableTarget {
                        file_name,
                        resource_root,
                    },
                    environment,
                    runtime,
                    cancel,
                    &budget,
                    progress,
                );
            }
            OutputLayout::PortableMarkdownBundle { .. } => {
                if let Some(result) = self.run_markdown_bundle(progress) {
                    return result;
                }
            }
            OutputLayout::SingleFile => {}
        }
        progress(ExportStage::Preparing);
        let embed_html =
            self.format == ExportFormat::Html && self.standalone && self.embed_resources;
        let prepared = prepare_export_within(
            &self.tree,
            &self.source,
            &self.document_dir,
            self.format,
            self.theme,
            &PrepareOptions {
                custom_syntax: Some(&self.custom_syntax),
                workspace_glossary: &self.workspace_glossary,
                glossary_mode: self.glossary_mode,
                resource_root: self.resource_root.as_deref(),
                link_only_html: self.format == ExportFormat::Html && !embed_html,
            },
            &budget,
        )?;
        let timeout = budget.remaining()?;
        progress(ExportStage::Converting);
        environment.run(
            runtime,
            &ExportRequest {
                document: prepared.document(),
                format: self.format,
                output: &self.output,
                standalone: self.standalone,
                resource_paths: &self.resource_paths(&prepared),
                stylesheets: prepared.stylesheets(),
                embed_resources: embed_html,
                staging_root: (self.format == ExportFormat::Pdf).then(|| prepared.root()),
                metadata: &[],
                timeout,
                cancel: Some(cancel),
            },
        )?;
        let bytes = std::fs::metadata(&self.output)
            .map_err(|error| ExportError::io("inspecting the finished export", error))?
            .len();
        Ok(ExportReport {
            output: self.output.clone(),
            revision: self.revision,
            bytes,
            portable: false,
            assets: 0,
            skipped: prepared.skipped().to_vec(),
        })
    }

    /// The source directory, optional workspace root, and generated asset directories.
    fn resource_paths(&self, prepared: &crate::assets::PreparedExport) -> Vec<PathBuf> {
        let mut paths = vec![self.document_dir.clone()];
        if let Some(root) = &self.resource_root
            && root != &self.document_dir
        {
            paths.push(root.clone());
        }
        paths.extend_from_slice(prepared.resource_paths());
        paths
    }
}
