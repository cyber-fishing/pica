//! The site build every publish and export starts from.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use pica_export::{
    CancelToken, ExportEnvironment, ExportError, ExportTheme, GlossaryExportMode,
    SiteBuildProgress, SiteJob, SitePreview, SiteReport, collect_listed_files,
    collect_pages_cancellable, collect_visibility, load_workspace_custom_syntax, require_ready,
};
use pica_settings::CustomSyntaxSettings;
use pica_workspace::{GlossaryVault, WorkspaceConfig, WorkspaceSession};

/// The longest a site export may run before its converters are killed.
const DEADLINE: Duration = Duration::from_secs(600);

/// Everything the background jobs need, owned.
pub struct SiteRequest {
    /// The workspace folder the site is built from.
    pub root: PathBuf,
    /// The workspace settings the folder was opened with.
    pub config: WorkspaceConfig,
    /// The folder the site is written to.
    pub output: PathBuf,
    /// The name shown on the site's contents page.
    pub title: String,
    /// The export runtime.
    pub environment: Arc<dyn ExportEnvironment>,
    /// The public address of the site, when it has one (GitHub Pages).
    pub base_url: Option<String>,
    /// The output site's theme.
    pub theme: ExportTheme,
    /// Refuse to build a site with broken links.
    pub strict: bool,
    /// CSS of the styles the user chose in Pica; empty when there is none.
    pub note_css: String,
    /// The user's global custom syntax rules; the workspace's own rules are
    /// merged over them.
    pub custom_syntax: CustomSyntaxSettings,
}

impl SiteRequest {
    fn session(&self) -> Result<WorkspaceSession, ExportError> {
        WorkspaceSession::open(&self.root, self.config).map_err(|error| ExportError::Io {
            context: "opening the workspace".to_owned(),
            source: std::io::Error::other(error),
        })
    }

    /// Collects the current saved pages for either preview or export.
    pub(crate) fn job(&self, cancel: &CancelToken) -> Result<SiteJob, ExportError> {
        let session = self.session()?;
        let custom_syntax = load_workspace_custom_syntax(session.root(), &self.custom_syntax)
            .unwrap_or_else(|_| self.custom_syntax.active_safe_subset());
        let workspace_glossary = GlossaryVault::load(session.root(), None).to_entries();
        Ok(SiteJob {
            root: session.root().to_path_buf(),
            pages: collect_pages_cancellable(&session, cancel)?,
            visibility: collect_visibility(&session)?,
            listed_files: collect_listed_files(&session)?,
            output: self.output.clone(),
            title: self.title.clone(),
            theme: self.theme,
            base_url: self.base_url.clone(),
            nojekyll: true,
            strict: self.strict,
            timeout: DEADLINE,
            note_css: self.note_css.clone(),
            custom_syntax,
            workspace_glossary,
            glossary_mode: GlossaryExportMode::default(),
        })
    }

    /// The fingerprint of what decides which pages the site leaves out, to
    /// compare before a push.
    ///
    /// # Errors
    ///
    /// A corrupt visibility list or a workspace that cannot be read.
    pub fn visibility_digest(&self) -> Result<String, ExportError> {
        pica_export::visibility_digest(&self.session()?)
    }

    /// The dry run: what the site would hold, with the runtime checked.
    ///
    /// # Errors
    ///
    /// A missing export runtime and the errors of [`SiteJob::preview`].
    pub fn preview(&self, cancel: &CancelToken) -> Result<SitePreview, ExportError> {
        let status = self.environment.status();
        require_ready(&status)?;
        self.job(cancel)?.preview(cancel)
    }

    /// The dry run that reads content only: no runtime, no output.
    ///
    /// # Errors
    ///
    /// The errors of [`SiteJob::preview_content`].
    pub fn preview_content(&self, cancel: &CancelToken) -> Result<SitePreview, ExportError> {
        self.job(cancel)?.preview_content(cancel)
    }

    /// Builds the site into `output`.
    ///
    /// # Errors
    ///
    /// A missing export runtime and the errors of [`SiteJob::run`].
    pub fn run(&self, cancel: &CancelToken) -> Result<SiteReport, ExportError> {
        self.run_with_progress(cancel, &mut |_| {})
    }

    /// Builds the local site and reports progress as pages are written.
    ///
    /// # Errors
    ///
    /// A missing export runtime and the errors of [`SiteJob::run_with_progress`].
    pub fn run_with_progress(
        &self,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<SiteReport, ExportError> {
        let status = self.environment.status();
        let runtime = require_ready(&status)?;
        self.job(cancel)?.run_with_workspace_cache(
            self.environment.as_ref(),
            runtime,
            cancel,
            &pica_settings::site_render_cache_dir(),
            progress,
        )
    }

    /// Builds the site into `output` for a publish, reusing cached pages and
    /// reporting progress.
    ///
    /// # Errors
    ///
    /// A missing export runtime and the errors of [`SiteJob::run_with_workspace_cache`].
    pub fn run_for_publish(
        &self,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<SiteReport, ExportError> {
        self.run_with_progress(cancel, progress)
    }
}
