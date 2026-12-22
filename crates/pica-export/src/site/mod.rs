//! Exporting a workspace as a deployable static site.
//!
//! Every Markdown page goes CST → Pandoc JSON AST → the bundled Pandoc HTML
//! writer, through the same [`ExportEnvironment`] and sandboxed child
//! environment as a single export; nothing parses Markdown a second time and
//! no Pandoc outside the bundled runtime is used. The site model is computed
//! once ([`SiteJob::plan`] shows it, [`SiteJob::run`] writes it), so a preview
//! and the files on disk cannot disagree.
//!
//! ```text
//! site/
//! ├─ index.html            authored home page or contents of the folder tree
//! ├─ 404.html  sitemap.xml  .nojekyll  .pica-site
//! ├─ <folder>/<page>.html  one per Markdown file
//! └─ assets/pica-<hash>.*  images, media, diagrams, linked files, theme
//! ```
//!
//! Pages and resources link to each other relatively, so the site works at
//! the root of a domain and under a project sub-path alike. The output is
//! built in a staging folder and renamed into place; two runs over the same
//! input write byte-identical files.

mod appearance;
mod base;
mod cards;
mod docs_index;
mod dress;
mod generated;
mod layout;
mod links;
mod notes;
mod output;
mod pages;
mod paths;
mod preview;
mod render_cache;
mod summary;
mod tree;
mod workspace;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use pica_buffer::Rope;
use pica_markdown::{CustomSyntaxRuleSet, GlossaryEntry, SyntaxTree};
use pica_workspace::{PageVisibility, SiteVisibility, page_front_matter_visibility};
use std::sync::Arc;

use self::base::BaseUrl;
use self::paths::PageMap;
use crate::assets::ExportTheme;
use crate::ast::GlossaryExportMode;
use crate::budget::Budget;
use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::pandoc::CancelToken;
use crate::portable::{create_staging_dir, directory_size};
use crate::runtime::ReadyRuntime;

pub use self::appearance::{
    AppearanceError, CUSTOM_CSS_MAX_BYTES, CUSTOM_THEMES_MAX, CustomTheme, DocsAppearance,
    SITE_STYLE_PATH, SITE_THEMES, SiteLook, SiteTheme, is_hex_color,
};
pub use self::docs_index::{DocsIndexJob, DocsSite};
pub use self::dress::{dress_file, link_style};
pub use self::summary::SITE_SUMMARY;
pub use self::workspace::{
    collect_listed_files, collect_pages, collect_pages_cancellable, collect_visibility,
    visibility_digest,
};

/// One Markdown file of the site.
#[derive(Clone, Debug)]
pub struct SitePage {
    /// The workspace-relative path with `/` separators, `笔记/周报.md`.
    pub path: String,
    /// The text that is exported.
    pub source: Rope,
    /// The syntax tree of `source`.
    pub tree: SyntaxTree,
}

/// One site export.
#[derive(Clone, Debug)]
pub struct SiteJob {
    /// The workspace root: local images and linked files must be inside it.
    pub root: PathBuf,
    /// The pages. Those with a hidden path component are left out.
    pub pages: Vec<SitePage>,
    /// The documents the site leaves out besides those whose front matter
    /// says `publish: false` or `draft: true`.
    pub visibility: SiteVisibility,
    /// The workspace-relative files the workspace tree lists (`/`-separated).
    /// A page may link to a file only when it is listed here, so `.gitignore`d
    /// and hidden files are never copied into the site.
    pub listed_files: HashSet<String>,
    /// The folder to write. It must be outside the workspace and absent,
    /// empty, or the unchanged output of an earlier site export.
    pub output: PathBuf,
    /// The name shown on the contents page and in the navigation strip.
    pub title: String,
    /// The colours of the pages.
    pub theme: ExportTheme,
    /// The public address, such as `https://user.github.io/repository/`.
    /// Needed for the sitemap; the 404 page is rooted at its path.
    pub base_url: Option<String>,
    /// Write a `.nojekyll` file so GitHub Pages serves the files as they are.
    pub nojekyll: bool,
    /// Fail instead of writing a site that has broken links or missing
    /// resources. A link to an unpublished page is not broken.
    pub strict: bool,
    /// The deadline of the whole export, counted from the start of
    /// [`SiteJob::run`].
    pub timeout: Duration,
    /// CSS of the styles the user chose in Pica, appended to the site
    /// stylesheet so it wins over the theme; empty when nothing was changed.
    pub note_css: String,
    /// Optional custom syntax rules degraded into standard Markdown before export.
    pub custom_syntax: CustomSyntaxRuleSet,
    /// Optional workspace/global glossary vault entries merged with document terms.
    pub workspace_glossary: Vec<GlossaryEntry>,
    /// How glossary references are rendered on exported site pages.
    pub glossary_mode: GlossaryExportMode,
}

/// What kind of problem a page has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteIssueKind {
    /// A link to a page or file that does not exist, leaves the workspace or
    /// is hidden. The link stays as written.
    BrokenLink,
    /// A link, image or file that is not published (hidden by
    /// `.pica-site.toml` or by its front matter). A link becomes plain text,
    /// an image its description, and the file is not copied.
    HiddenTarget,
    /// A page whose front matter has a `publish` or `draft` that is not a clear
    /// yes or no, or cannot be read. The page is left out; the target names the
    /// reason.
    UnclearVisibility,
    /// A link to a heading the target page does not have.
    MissingAnchor,
    /// A local image or media file that was left out (missing, outside the
    /// workspace, or too large).
    SkippedResource,
}

/// One problem found while building the site. Never fatal unless
/// [`SiteJob::strict`] is set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteIssue {
    /// The workspace-relative path of the page.
    pub page: String,
    /// What is wrong.
    pub kind: SiteIssueKind,
    /// The destination as written in the page.
    pub target: String,
}

/// Where a page of the plan lands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedPage {
    /// The workspace-relative source path.
    pub source: String,
    /// The site-relative output path.
    pub output: String,
}

/// The files a site export will write, before any is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SitePlan {
    /// The pages, in output order.
    pub pages: Vec<PlannedPage>,
    /// The generated files besides the pages and `assets/`.
    pub generated: Vec<String>,
    /// The workspace-relative sources of the pages left out as hidden, sorted.
    /// Pages whose front matter is unclear are among them.
    pub hidden: Vec<String>,
    /// The hidden pages whose front matter is unclear, sorted.
    pub unclear: Vec<String>,
    /// Entries of the visibility list that name nothing in the workspace.
    pub unmatched: Vec<String>,
}

/// One file of a finished site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteFile {
    /// The site-relative path.
    pub path: String,
    /// The size in bytes.
    pub bytes: u64,
}

/// How far a site export has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SiteProgress {
    /// Pages written so far.
    pub done: usize,
    /// Pages in the site.
    pub total: usize,
}

/// Progress of a site build. Counts refer to the current pass over the pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteBuildProgress {
    /// Preparing page content, links and assets.
    Preparing(SiteProgress),
    /// Writing pages through the export runtime.
    Writing(SiteProgress),
    /// Writing site-wide files and placing the completed output.
    Finishing,
}

/// What a finished site export produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteReport {
    /// The folder that was written.
    pub output: PathBuf,
    /// Every file, sorted by path.
    pub files: Vec<SiteFile>,
    /// Pages written.
    pub pages: usize,
    /// Pages left out as hidden.
    pub hidden: usize,
    /// Entries of the visibility list that name nothing in the workspace.
    pub unmatched: Vec<String>,
    /// Files in `assets/`.
    pub assets: usize,
    /// The size of the whole site in bytes.
    pub bytes: u64,
    /// Broken links and left-out resources, in page order.
    pub issues: Vec<SiteIssue>,
}

/// What a site export would do, found without writing the site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SitePreview {
    /// Pages the site would have.
    pub pages: usize,
    /// The sources of the pages left out as hidden, sorted.
    pub hidden: Vec<String>,
    /// Entries of the visibility list that name nothing in the workspace.
    pub unmatched: Vec<String>,
    /// Files its `assets/` folder would hold.
    pub assets: usize,
    /// The sorted, site-relative paths of distinct output resources.
    pub asset_paths: Vec<String>,
    /// Broken links and left-out resources, in page order.
    pub issues: Vec<SiteIssue>,
    /// The output folder holds an earlier site export that would be replaced.
    pub replaces_previous: bool,
}

/// The decisions every step shares.
struct Model {
    map: PageMap,
    base: Option<BaseUrl>,
    /// The sources of the hidden pages, sorted.
    hidden: Vec<String>,
    /// The hidden pages whose front matter is unclear, sorted.
    unclear: Vec<String>,
    /// The list plus every hidden page: everything the site must not copy.
    effective: Arc<SiteVisibility>,
    unmatched: Vec<String>,
}

impl SiteJob {
    fn model(&self) -> Result<Model, ExportError> {
        let base = self.base_url.as_deref().map(BaseUrl::parse).transpose()?;
        let mut shown = Vec::new();
        let mut hidden = Vec::new();
        let mut unclear = Vec::new();
        for page in &self.pages {
            let verdict = page_front_matter_visibility(&page.tree, &page.source);
            if self.visibility.is_hidden(&page.path) || verdict.is_hidden() {
                hidden.push(page.path.clone());
                if verdict == PageVisibility::Unclear {
                    unclear.push(page.path.clone());
                }
            } else {
                shown.push(page.path.as_str());
            }
        }
        let map = PageMap::new(shown)?;
        hidden.sort();
        unclear.sort();
        let mut effective = self.visibility.clone();
        for path in &hidden {
            effective.set_file_hidden(path, true);
        }
        let known = self
            .listed_files
            .iter()
            .map(String::as_str)
            .chain(self.pages.iter().map(|page| page.path.as_str()));
        Ok(Model {
            map,
            base,
            hidden,
            unclear,
            unmatched: self.visibility.unmatched(known),
            effective: Arc::new(effective),
        })
    }

    /// The issues of the pages left out because their front matter is unclear.
    fn unclear_issues(unclear: &[String]) -> Vec<SiteIssue> {
        unclear
            .iter()
            .map(|page| SiteIssue {
                page: page.clone(),
                kind: SiteIssueKind::UnclearVisibility,
                target: "publish / draft".to_owned(),
            })
            .collect()
    }

    /// The files [`run`](Self::run) would write, without writing any.
    ///
    /// # Errors
    ///
    /// A page path that is not a plain workspace-relative path, or a bad
    /// `base_url`.
    pub fn plan(&self) -> Result<SitePlan, ExportError> {
        let model = self.model()?;
        let mut generated: Vec<String> = folder_pages(&model.map);
        generated.push("404.html".to_owned());
        generated.push(summary::SITE_SUMMARY.to_owned());
        if model.base.is_some() {
            generated.push("sitemap.xml".to_owned());
        }
        if self.nojekyll {
            generated.push(".nojekyll".to_owned());
        }
        generated.push(output::MARKER.to_owned());
        Ok(SitePlan {
            pages: model
                .map
                .entries()
                .iter()
                .map(|entry| PlannedPage {
                    source: entry.source.clone(),
                    output: entry.output.clone(),
                })
                .collect(),
            generated,
            hidden: model.hidden,
            unclear: model.unclear,
            unmatched: model.unmatched,
        })
    }

    /// Everything [`run`](Self::run) decides short of writing the site: the
    /// output folder is checked, links are resolved and resources are counted
    /// by content. The preview does not write files or launch Pandoc.
    ///
    /// # Errors
    ///
    /// The same refusals as [`run`](Self::run), [`ExportError::Cancelled`] and
    /// [`ExportError::Timeout`]; nothing is written at `output`.
    pub fn preview(&self, cancel: &CancelToken) -> Result<SitePreview, ExportError> {
        let budget = Budget::starting_now(self.timeout, cancel);
        let model = self.model()?;
        let existing = output::check(&self.root, &self.output)?;
        let mut preview = self.preview_model(model, &budget)?;
        preview.replaces_previous = existing == output::Existing::Marked;
        Ok(preview)
    }

    /// Previews only the site content for a publication whose output does not
    /// have a local installation path yet.
    ///
    /// # Errors
    /// Returns the same content, source I/O and cancellation errors as
    /// [`Self::preview`].
    pub fn preview_content(&self, cancel: &CancelToken) -> Result<SitePreview, ExportError> {
        let budget = Budget::starting_now(self.timeout, cancel);
        self.preview_model(self.model()?, &budget)
    }

    fn preview_model(&self, model: Model, budget: &Budget) -> Result<SitePreview, ExportError> {
        let build = pages::Build {
            job: self,
            map: &model.map,
            hidden: &model.effective,
            base: model.base.as_ref(),
            budget,
            writer: None,
        };
        let (found, asset_paths) = build.preview()?;
        let mut issues = Self::unclear_issues(&model.unclear);
        issues.extend(found);
        Ok(SitePreview {
            pages: model.map.entries().len(),
            hidden: model.hidden,
            unmatched: model.unmatched,
            assets: asset_paths.len(),
            asset_paths,
            issues,
            replaces_previous: false,
        })
    }

    /// Builds the site in a staging folder and moves it to `output`.
    ///
    /// # Errors
    ///
    /// [`ExportError::Cancelled`] or [`ExportError::Timeout`]; the output
    /// refusals of [`ExportError::OutputExists`] and
    /// [`ExportError::SiteOutput`]; [`ExportError::SiteBroken`] when `strict`
    /// and something is broken; and whatever a page's export reports. Nothing
    /// is left at `output` on failure.
    pub fn run(
        &self,
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(SiteProgress),
    ) -> Result<SiteReport, ExportError> {
        self.run_with_progress(environment, runtime, cancel, &mut |event| {
            if let SiteBuildProgress::Writing(pages) = event {
                progress(pages);
            }
        })
    }

    /// Builds the site and reports preparation, writing and final placement.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [Self::run].
    pub fn run_with_progress(
        &self,
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<SiteReport, ExportError> {
        self.build(environment, runtime, cancel, CacheLocation::None, progress)
    }

    /// Builds the complete site, reusing HTML with identical converter inputs
    /// from the trusted application cache directory.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [Self::run].
    pub fn run_cached(
        &self,
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
        cache_directory: &Path,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<SiteReport, ExportError> {
        self.build(
            environment,
            runtime,
            cancel,
            CacheLocation::Application(cache_directory),
            progress,
        )
    }

    /// Builds a site with verified HTML cached under the workspace.
    ///
    /// The application directory stores the trusted output digests and can
    /// supply HTML from older builds. Loss of either cache has no effect on the
    /// correctness of the build.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [Self::run].
    pub fn run_with_workspace_cache(
        &self,
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
        application_cache: &Path,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<SiteReport, ExportError> {
        self.build(
            environment,
            runtime,
            cancel,
            CacheLocation::Workspace(application_cache),
            progress,
        )
    }

    fn build(
        &self,
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
        cache: CacheLocation<'_>,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<SiteReport, ExportError> {
        let budget = Budget::starting_now(self.timeout, cancel);
        let model = self.model()?;
        let existing = output::check(&self.root, &self.output)?;
        budget.check()?;
        let cache = match cache {
            CacheLocation::None => None,
            CacheLocation::Application(directory) => {
                Some(render_cache::RenderCache::new(directory))
            }
            CacheLocation::Workspace(directory) => {
                render_cache::RenderCache::for_workspace(&self.root, directory)
            }
        };
        let stage = create_staging_dir(&self.output, true)?;
        let build = pages::Build {
            job: self,
            map: &model.map,
            hidden: &model.effective,
            base: model.base.as_ref(),
            budget: &budget,
            writer: Some(pages::Writer {
                environment,
                runtime,
                cancel,
                directory: stage.path(),
                cache: cache.as_ref(),
            }),
        };
        let mut issues = Self::unclear_issues(&model.unclear);
        issues.extend(build.write_site(progress)?);
        let broken: Vec<&SiteIssue> = issues
            .iter()
            .filter(|issue| {
                !matches!(
                    issue.kind,
                    SiteIssueKind::HiddenTarget | SiteIssueKind::UnclearVisibility
                )
            })
            .collect();
        if self.strict
            && let Some(first) = broken.first()
        {
            return Err(ExportError::SiteBroken {
                count: broken.len(),
                first: format!("{}: {}", first.page, first.target),
            });
        }
        output::write_marker(stage.path(), &list_files(stage.path())?)?;
        let files = list_files(stage.path())?;
        let bytes = directory_size(stage.path())?;
        budget.check()?;
        output::place(stage.path(), &self.output, existing)?;
        Ok(SiteReport {
            output: self.output.clone(),
            pages: model.map.entries().len(),
            hidden: model.hidden.len(),
            unmatched: model.unmatched,
            assets: files
                .iter()
                .filter(|file| file.path.starts_with("assets/"))
                .count(),
            files,
            bytes,
            issues,
        })
    }

    /// The pages by workspace path.
    fn by_path(&self) -> HashMap<&str, &SitePage> {
        self.pages
            .iter()
            .map(|page| (page.path.as_str(), page))
            .collect()
    }
}

enum CacheLocation<'a> {
    None,
    Application(&'a Path),
    Workspace(&'a Path),
}

/// Generated folder pages in the order the site writes them.
fn folder_pages(map: &PageMap) -> Vec<String> {
    let pages = map
        .entries()
        .iter()
        .map(|entry| tree::PageInfo {
            output: entry.output.clone(),
            paper: summary::Paper::default(),
        })
        .collect();
    tree::SiteTree::new(pages)
        .folders()
        .iter()
        .skip(usize::from(map.has_home_note()))
        .map(|folder| folder.index())
        .collect()
}

pub(super) fn list_files(root: &Path) -> Result<Vec<SiteFile>, ExportError> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<SiteFile>) -> Result<(), ExportError> {
        let io = |error| ExportError::io("listing the site", error);
        for entry in std::fs::read_dir(dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let metadata = entry.metadata().map_err(io)?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if metadata.is_dir() {
                walk(&entry.path(), &format!("{name}/"), out)?;
            } else {
                out.push(SiteFile {
                    path: name,
                    bytes: metadata.len(),
                });
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(root, "", &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}
