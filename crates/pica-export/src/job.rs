//! One export of one document revision: CST → Pandoc JSON AST → output file.

use std::path::PathBuf;
use std::time::Duration;

use pica_buffer::{Revision, Rope};
use pica_markdown::SyntaxTree;

use crate::assets::{ExportTheme, prepare_export};
use crate::environment::PandocEnvironment;
use crate::error::ExportError;
use crate::pandoc::{CancelToken, ExportFormat, ExportRequest, PandocInfo, PdfEngine};
use crate::portable::{OutputLayout, PortableTarget};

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
    /// The output format.
    pub format: ExportFormat,
    /// The colours of generated assets and HTML.
    pub theme: ExportTheme,
    /// Produce a complete document (`--standalone`).
    pub standalone: bool,
    /// Embed resources into a standalone HTML file.
    pub embed_resources: bool,
    /// The PDF engine; required for [`ExportFormat::Pdf`].
    pub pdf_engine: Option<PdfEngine>,
    /// The file to write; it only changes when the export succeeds. For
    /// [`OutputLayout::PortableDirectory`] it is the directory.
    pub output: PathBuf,
    /// One file, or a directory with the document and its resources.
    pub layout: OutputLayout,
    /// How long pandoc may run before it is killed.
    pub timeout: Duration,
}

/// Where a running [`ExportJob`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportStage {
    /// Building the AST and rendering diagrams and images.
    Preparing,
    /// Pandoc is converting.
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
    /// Runs the export, reporting each stage through `progress`.
    ///
    /// # Errors
    ///
    /// [`ExportError::NoPdfEngine`] for PDF output without an engine,
    /// [`ExportError::Cancelled`] once `cancel` is set, and everything
    /// [`prepare_export`] and the environment's `run` report.
    pub fn run(
        &self,
        environment: &dyn PandocEnvironment,
        pandoc: &PandocInfo,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(ExportStage),
    ) -> Result<ExportReport, ExportError> {
        if self.format == ExportFormat::Pdf && self.pdf_engine.is_none() {
            return Err(ExportError::NoPdfEngine);
        }
        if let OutputLayout::PortableDirectory {
            file_name,
            resource_root,
        } = &self.layout
        {
            return self.run_portable(
                &PortableTarget {
                    file_name,
                    resource_root,
                },
                environment,
                pandoc,
                cancel,
                progress,
            );
        }
        progress(ExportStage::Preparing);
        let prepared = prepare_export(
            &self.tree,
            &self.source,
            &self.document_dir,
            self.format,
            self.theme,
        )?;
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        progress(ExportStage::Converting);
        environment.run(
            pandoc,
            &ExportRequest {
                document: prepared.document(),
                format: self.format,
                output: &self.output,
                standalone: self.standalone,
                resource_paths: &self.resource_paths(&prepared),
                stylesheets: prepared.stylesheets(),
                embed_resources: self.embed_resources,
                pdf_engine: self.pdf_engine,
                metadata: &[],
                timeout: self.timeout,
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
            skipped: Vec::new(),
        })
    }

    /// The source directory followed by the generated asset directories.
    fn resource_paths(&self, prepared: &crate::assets::PreparedExport) -> Vec<PathBuf> {
        let mut paths = vec![self.document_dir.clone()];
        paths.extend_from_slice(prepared.resource_paths());
        paths
    }
}
