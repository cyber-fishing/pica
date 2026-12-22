//! The overview page at the root of a docs branch that holds several sites
//! (`<login>.github.io/docs/`): one folder card per site, from the
//! `site.json` each site wrote. The page goes through the bundled Pandoc like
//! every other page; summaries read from the branch are untrusted and are
//! checked by [`SiteSummary::parse`].

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::appearance::{DEFAULT_STYLE, SITE_STYLE_PATH};
use super::cards;
use super::generated::document;
use super::pages::{SITE_CSS, style_url};
use super::render_cache::{self, RenderCache};
use super::summary::{Paper, SiteSummary};
use crate::assets::ExportTheme;
use crate::ast::node;
use crate::budget::Budget;
use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::pandoc::{CancelToken, ExportFormat, ExportRequest};
use crate::portable::{place_stylesheet_text, place_theme};
use crate::runtime::ReadyRuntime;
use pica_workspace::uri::encode_path;

/// One site found on the branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocsSite {
    /// The site's top-level folder on the branch.
    pub folder: String,
    /// The raw text of the folder's `site.json`.
    pub summary: String,
}

/// Writing the overview page of a docs branch.
#[derive(Clone, Debug)]
pub struct DocsIndexJob {
    /// An empty directory to write `index.html` and its assets into.
    pub output: PathBuf,
    /// The heading of the page, such as "octocat 的文档".
    pub title: String,
    /// The sites of the branch. Ones whose folder or summary is not usable
    /// are left out.
    pub sites: Vec<DocsSite>,
    /// The colours of the page.
    pub theme: ExportTheme,
    /// The deadline of the whole page.
    pub timeout: Duration,
}

impl DocsIndexJob {
    /// Writes `index.html`, its stylesheets and a root `.nojekyll` into
    /// [`Self::output`] and returns the relative paths written, sorted.
    ///
    /// # Errors
    ///
    /// Writing a file, running Pandoc, the deadline or a cancellation.
    pub fn run(
        &self,
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
    ) -> Result<Vec<String>, ExportError> {
        self.build(environment, runtime, cancel, None)
    }

    /// Writes the complete overview and its assets using the application cache.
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
    ) -> Result<Vec<String>, ExportError> {
        let cache = RenderCache::new(cache_directory);
        self.build(environment, runtime, cancel, Some(&cache))
    }

    fn build(
        &self,
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
        cache: Option<&RenderCache<'_>>,
    ) -> Result<Vec<String>, ExportError> {
        let budget = Budget::starting_now(self.timeout, cancel);
        let cards = self.cards();
        let count = cards::count_label(cards.len(), "site", "sites");
        let mut blocks = vec![node::div(
            node::attr("", &["pica-docs-head"], &[]),
            vec![
                node::header(1, node::null_attr(), vec![node::str_(&self.title)]),
                node::div(
                    node::attr("", &["pica-folder-meta"], &[]),
                    vec![node::plain(vec![node::str_(&count)])],
                ),
            ],
        )];
        blocks.push(cards::grid(cards));
        let mut page = document(vec![node::div(
            node::attr("", &["pica-docs-home"], &[]),
            blocks,
        )]);
        page.set_pagetitle(&self.title);
        let stylesheets = vec![
            place_theme(&self.output, &budget, self.theme, "")?,
            place_stylesheet_text(&self.output, &budget, "pica-site.css", SITE_CSS, "")?,
            style_url(""),
        ];
        std::fs::write(self.output.join(SITE_STYLE_PATH), DEFAULT_STYLE)
            .map_err(|error| ExportError::io("writing the site theme", error))?;
        render_cache::render(
            cache,
            environment,
            runtime,
            &ExportRequest {
                document: &page,
                format: ExportFormat::Html,
                output: &self.output.join("index.html"),
                standalone: true,
                resource_paths: std::slice::from_ref(&self.output),
                stylesheets: &stylesheets,
                embed_resources: false,
                staging_root: None,
                metadata: &[],
                timeout: budget.remaining()?,
                cancel: Some(cancel),
            },
        )?;
        // GitHub Pages reads `.nojekyll` only at the root of the branch; the
        // copies inside each site folder do not stop Jekyll from dropping
        // `_`-prefixed pages.
        std::fs::write(self.output.join(".nojekyll"), "")
            .map_err(|error| ExportError::io("writing .nojekyll", error))?;
        let mut files: Vec<String> = super::list_files(&self.output)?
            .into_iter()
            .map(|file| file.path)
            .collect();
        files.sort();
        Ok(files)
    }

    /// One card per usable site, in folder order.
    fn cards(&self) -> Vec<serde_json::Value> {
        let mut sites: Vec<&DocsSite> = self
            .sites
            .iter()
            .filter(|site| is_site_folder(&site.folder))
            .collect();
        sites.sort_by(|a, b| a.folder.cmp(&b.folder));
        sites.dedup_by(|a, b| a.folder == b.folder);
        sites
            .into_iter()
            .filter_map(|site| SiteSummary::parse(&site.summary).map(|summary| (site, summary)))
            .map(|(site, summary)| site_card(&site.folder, &summary))
            .collect()
    }
}

/// A site's card: its title, page count and first papers, linked into its
/// folder.
fn site_card(folder: &str, summary: &SiteSummary) -> serde_json::Value {
    let papers: Vec<(Paper, Option<String>)> = summary
        .papers
        .iter()
        .map(|paper| {
            let image = paper
                .image
                .as_deref()
                .map(|path| encode_path(&format!("{folder}/{path}")));
            (paper.clone(), image)
        })
        .collect();
    let title = if summary.title.trim().is_empty() {
        folder
    } else {
        summary.title.as_str()
    };
    cards::folder(
        title,
        &cards::count_label(summary.pages, "page", "pages"),
        &encode_path(&format!("{folder}/index.html")),
        &papers,
    )
}

/// A single visible path component: no separators, no `.`/`..`, no control
/// characters, not hidden.
fn is_site_folder(folder: &str) -> bool {
    !folder.is_empty()
        && !folder.starts_with('.')
        && !folder.contains(['/', '\\'])
        && !folder.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(title: &str, pages: usize, image: Option<&str>) -> String {
        let papers = vec![Paper {
            title: format!("{title} 首页"),
            excerpt: "摘要".to_owned(),
            image: image.map(str::to_owned),
        }];
        SiteSummary::new(title, pages, 1, papers).to_json()
    }

    fn job(sites: Vec<DocsSite>) -> DocsIndexJob {
        DocsIndexJob {
            output: PathBuf::from("unused"),
            title: "octocat 的文档".to_owned(),
            sites,
            theme: ExportTheme::Light,
            timeout: Duration::from_secs(5),
        }
    }

    fn site(folder: &str, summary: String) -> DocsSite {
        DocsSite {
            folder: folder.to_owned(),
            summary,
        }
    }

    #[test]
    fn every_pica_site_gets_a_card_in_folder_order() {
        let cards = job(vec![
            site("文档 测试", summary("文档测试", 2, Some("assets/图.png"))),
            site("nav", summary("Nav", 1, None)),
        ])
        .cards();
        assert_eq!(cards.len(), 2);
        let first = cards[0].to_string();
        assert!(first.contains("\"nav/index.html\""), "{first}");
        assert!(first.contains("1 page"), "{first}");
        let second = cards[1].to_string();
        assert!(
            second.contains("%E6%96%87%E6%A1%A3%20%E6%B5%8B%E8%AF%95/index.html"),
            "{second}"
        );
        assert!(
            second.contains("%E6%96%87%E6%A1%A3%20%E6%B5%8B%E8%AF%95/assets/%E5%9B%BE.png"),
            "{second}"
        );
        assert!(second.contains("2 pages"), "{second}");
    }

    #[test]
    fn hidden_nested_or_foreign_folders_are_left_out() {
        let cards = job(vec![
            site(".git", summary("x", 1, None)),
            site("a/b", summary("x", 1, None)),
            site("hugo", "{\"title\":\"not pica\"}".to_owned()),
            site("ok", summary("Ok", 3, None)),
            site("ok", summary("Ok again", 3, None)),
        ])
        .cards();
        assert_eq!(cards.len(), 1);
        assert!(cards[0].to_string().contains("\"Ok\""));
    }

    #[test]
    fn a_site_without_a_title_shows_its_folder() {
        let cards = job(vec![site("笔记", summary("  ", 4, None))]).cards();
        assert!(cards[0].to_string().contains("\"笔记\""));
    }
}
