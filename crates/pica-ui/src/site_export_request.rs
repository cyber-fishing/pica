//! What one static site export is built from.

use std::path::PathBuf;

use pica_export::{
    CancelToken, ExportError, ExportTheme, SiteJob, collect_listed_files,
    collect_pages_cancellable, collect_visibility,
};
use pica_markdown::CustomSyntaxRuleSet;
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

use super::SITE_EXPORT_TIMEOUT;

/// Owned inputs for one static site dry run and build.
#[derive(Clone)]
pub(crate) struct SiteExportRequest {
    /// Workspace root folder containing the Markdown files.
    pub root: PathBuf,
    /// Workspace configuration used to open the session.
    pub config: WorkspaceConfig,
    /// Destination directory where the static site will be placed.
    pub output: PathBuf,
    /// Site title shown in navigation and contents pages.
    pub title: String,
    /// Export theme (`Light` or `Dark`).
    pub theme: ExportTheme,
    /// Optional public base URL (used for sitemaps / 404 routing).
    pub base_url: Option<String>,
    /// Refuse to build if broken links or missing resources are found.
    pub strict: bool,
    /// CSS of the styles the user chose in Pica.
    pub note_css: String,
    /// The user's global custom syntax rules.
    pub custom_syntax: CustomSyntaxRuleSet,
}

impl SiteExportRequest {
    /// Builds a default request for `root` targeting `output`.
    #[must_use]
    pub(crate) fn for_workspace(root: PathBuf, config: WorkspaceConfig, output: PathBuf) -> Self {
        let title = root.file_name().map_or_else(
            || "Pica".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        Self {
            root,
            config,
            output,
            title,
            theme: ExportTheme::Light,
            base_url: None,
            strict: false,
            note_css: String::new(),
            custom_syntax: CustomSyntaxRuleSet::default(),
        }
    }

    pub(super) fn build_job(&self, cancel: &CancelToken) -> Result<SiteJob, ExportError> {
        let session =
            WorkspaceSession::open(&self.root, self.config).map_err(|error| ExportError::Io {
                context: "opening the workspace".to_owned(),
                source: std::io::Error::other(error),
            })?;
        let r = session.root();
        Ok(SiteJob {
            root: r.to_path_buf(),
            pages: collect_pages_cancellable(&session, cancel)?,
            visibility: collect_visibility(&session)?,
            listed_files: collect_listed_files(&session)?,
            output: self.output.clone(),
            title: self.title.clone(),
            theme: self.theme,
            base_url: self.base_url.clone(),
            nojekyll: true,
            strict: self.strict,
            timeout: SITE_EXPORT_TIMEOUT,
            note_css: self.note_css.clone(),
            custom_syntax: pica_export::load_workspace_custom_syntax(r, &self.custom_syntax)
                .unwrap_or_else(|_| {
                    self.custom_syntax
                        .with_builtin_defaults()
                        .active_safe_subset()
                }),
            workspace_glossary: pica_workspace::GlossaryVault::load(r, None).to_entries(),
            glossary_mode: pica_export::GlossaryExportMode::default(),
        })
    }
}
