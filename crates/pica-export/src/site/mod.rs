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
//! ├─ index.html            contents of the whole folder tree
//! ├─ 404.html  sitemap.xml  .nojekyll  .pica-site
//! ├─ <folder>/<page>.html  one per Markdown file
//! └─ assets/pica-<hash>.*  images, media, diagrams, linked files, theme
//! ```
//!
//! Pages and resources link to each other relatively, so the site works at
//! the root of a domain and under a project sub-path alike. The output is
//! built in a staging folder and renamed into place; two runs over the same
//! input write byte-identical files.

mod base;
mod cards;
mod docs_index;
mod generated;
mod layout;
mod links;
mod notes;
mod output;
mod pages;
mod paths;
mod preview;
mod summary;
mod tree;
mod workspace;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use pica_buffer::Rope;
use pica_markdown::SyntaxTree;
use pica_media::{mark_process_start, sweep_stale_staging};
use pica_workspace::{SiteVisibility, page_hidden_by_front_matter};

use self::base::BaseUrl;
use self::paths::PageMap;
use crate::assets::ExportTheme;
use crate::budget::Budget;
use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::pandoc::CancelToken;
use crate::portable::{STAGING_PREFIX, directory_size, is_export_staging};
use crate::runtime::ReadyRuntime;

pub use self::docs_index::{DocsIndexJob, DocsSite};
pub use self::summary::SITE_SUMMARY;
pub use self::workspace::{collect_listed_files, collect_pages, collect_visibility};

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
}

/// What kind of problem a page has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteIssueKind {
    /// A link to a page or file that does not exist, leaves the workspace or
    /// is hidden. The link stays as written.
    BrokenLink,
    /// A link to a page that is not published (hidden by `.pica-site.toml` or
    /// by its front matter). The link becomes plain text.
    HiddenTarget,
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
    pub hidden: Vec<String>,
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
    /// Files its `assets/` folder would hold.
    pub assets: usize,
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
    hidden_set: HashSet<String>,
}

impl SiteJob {
    fn model(&self) -> Result<Model, ExportError> {
        let base = self.base_url.as_deref().map(BaseUrl::parse).transpose()?;
        let (shown, mut hidden): (Vec<&SitePage>, Vec<&SitePage>) =
            self.pages.iter().partition(|page| !self.is_hidden(page));
        let map = PageMap::new(shown.iter().map(|page| page.path.as_str()))?;
        hidden.sort_by(|a, b| a.path.cmp(&b.path));
        let hidden: Vec<String> = hidden.iter().map(|page| page.path.clone()).collect();
        Ok(Model {
            map,
            base,
            hidden_set: hidden.iter().cloned().collect(),
            hidden,
        })
    }

    /// Whether the configuration or the page's front matter keeps it off the
    /// site.
    fn is_hidden(&self, page: &SitePage) -> bool {
        self.visibility.is_hidden(&page.path)
            || page_hidden_by_front_matter(&page.tree, &page.source)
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
        })
    }

    /// Everything [`run`](Self::run) decides short of writing the site: the
    /// output folder is judged, links are resolved and resources are staged in
    /// a temporary folder that is removed again. Pandoc is not run.
    ///
    /// # Errors
    ///
    /// The same refusals as [`run`](Self::run), [`ExportError::Cancelled`] and
    /// [`ExportError::Timeout`]; nothing is written at `output`.
    pub fn preview(
        &self,
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
    ) -> Result<SitePreview, ExportError> {
        let budget = Budget::starting_now(self.timeout, cancel);
        let model = self.model()?;
        let existing = output::check(&self.root, &self.output)?;
        let stage = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempdir()
            .map_err(|error| ExportError::io("creating the staging directory", error))?;
        let build = pages::Build {
            job: self,
            map: &model.map,
            hidden: &model.hidden_set,
            base: model.base.as_ref(),
            environment,
            runtime,
            cancel,
            budget: &budget,
            stage: stage.path(),
            dry_run: true,
        };
        let issues = build.write_site(&mut |_| {})?;
        let assets = list_files(stage.path())?
            .iter()
            .filter(|file| file.path.starts_with("assets/"))
            .count();
        Ok(SitePreview {
            pages: model.map.entries().len(),
            hidden: model.hidden,
            assets,
            issues,
            replaces_previous: existing == output::Existing::Marked,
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
        let budget = Budget::starting_now(self.timeout, cancel);
        let model = self.model()?;
        let existing = output::check(&self.root, &self.output)?;
        let parent = self
            .output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|error| ExportError::io("creating the output's parent folder", error))?;
        mark_process_start();
        sweep_stale_staging(parent, &is_export_staging);
        let stage = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempdir_in(parent)
            .map_err(|error| ExportError::io("creating the staging directory", error))?;
        let build = pages::Build {
            job: self,
            map: &model.map,
            hidden: &model.hidden_set,
            base: model.base.as_ref(),
            environment,
            runtime,
            cancel,
            budget: &budget,
            stage: stage.path(),
            dry_run: false,
        };
        let issues = build.write_site(progress)?;
        let broken: Vec<&SiteIssue> = issues
            .iter()
            .filter(|issue| issue.kind != SiteIssueKind::HiddenTarget)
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

/// Every file below `root`, sorted by `/`-separated relative path.
/// The folder pages of a site: the root `index.html`, then every folder's, in
/// the order the site writes them.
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
