//! Writing the pages of a site into its staging folder.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pica_markdown::outline;
use pica_workspace::SiteVisibility;
use serde_json::Value;

use super::appearance::{DEFAULT_STYLE, SITE_STYLE_PATH};
use super::base::BaseUrl;
use super::layout::{self, Here};
use super::links::LinkRewriter;
use super::paths::{HOME_OUTPUT, PageMap, parent_dir, root_prefix};
use super::render_cache::{self, RenderCache};
use super::summary::{SITE_SUMMARY, SUMMARY_PAPERS, SiteSummary};
use super::tree::{Folder, PageInfo, SiteTree};
use super::{
    SiteBuildProgress, SiteIssue, SiteIssueKind, SiteJob, SitePage, SiteProgress, cards, generated,
    notes, preview,
};
use crate::ast::{PandocDocument, node};
use crate::budget::Budget;
use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::pandoc::{CancelToken, ExportFormat, ExportRequest};
use crate::portable::{
    ASSETS_DIRECTORY, PortableInput, PortableStore, PreparedPortable, SharedAssets,
    place_stylesheet_text, place_theme, prepare_portable,
};
use crate::runtime::ReadyRuntime;

/// The URL of the theme stylesheet in a page `prefix` below the root.
pub(super) fn style_url(prefix: &str) -> PathBuf {
    PathBuf::from(format!("{prefix}{SITE_STYLE_PATH}"))
}

/// The layout, card and typography stylesheet of every site page.
pub(super) const SITE_CSS: &str = include_str!("site.css");

/// What other pages need to know about one page: its anchors and a title.
struct Facts {
    anchors: HashSet<String>,
    heading: Option<String>,
}

/// Everything one site build works with.
pub(super) struct Build<'a> {
    pub job: &'a SiteJob,
    pub map: &'a PageMap,
    /// What the site leaves out: listed paths and hidden pages.
    pub hidden: &'a Arc<SiteVisibility>,
    pub base: Option<&'a BaseUrl>,
    pub budget: &'a Budget,
    pub writer: Option<Writer<'a>>,
}

pub(super) struct Writer<'a> {
    pub environment: &'a dyn ExportEnvironment,
    pub runtime: &'a ReadyRuntime,
    pub cancel: &'a CancelToken,
    pub directory: &'a Path,
    pub cache: Option<&'a RenderCache<'a>>,
}

/// A page after its links and resources were rewritten, before it is framed.
struct Prepared {
    document: PandocDocument,
    stylesheets: Vec<PathBuf>,
    /// Whether the page's metadata had a title, now taken out of the
    /// metadata so the frame can place it.
    had_title: bool,
}

impl Build<'_> {
    /// Writes every file of the site into the stage and returns the problems
    /// found. Every page is prepared first, so the sidebar and the folder
    /// cards know every title and preview before the first page is written.
    pub(super) fn write_site(
        &self,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<Vec<SiteIssue>, ExportError> {
        let mut prepared = Vec::new();
        let mut infos = Vec::new();
        let (issues, _) = self.prepare_pages(
            |page, info| {
                prepared.push(page);
                infos.push(info);
            },
            |pages| progress(SiteBuildProgress::Preparing(pages)),
        )?;
        let tree = SiteTree::new(infos);
        let navigation = self.writer()?.cache.and_then(|_| {
            let pages: Vec<_> = tree
                .pages
                .iter()
                .map(|page| (&page.output, &page.paper.title))
                .collect();
            render_cache::fingerprint(&(self.job.title.as_str(), pages))
        });
        let total = prepared.len();
        for (index, page) in prepared.into_iter().enumerate() {
            self.budget.check()?;
            progress(SiteBuildProgress::Writing(SiteProgress {
                done: index,
                total,
            }));
            self.write_page(index, page, &tree, navigation.as_ref())?;
        }
        progress(SiteBuildProgress::Writing(SiteProgress {
            done: total,
            total,
        }));
        progress(SiteBuildProgress::Finishing);
        self.write_generated(&tree)?;
        Ok(issues)
    }

    pub(super) fn preview(&self) -> Result<(Vec<SiteIssue>, Vec<String>), ExportError> {
        let (issues, mut assets) = self.prepare_pages(|_, _| {}, |_| {})?;
        assets.insert(PortableStore::asset_name(
            "pica-site.css",
            self.stylesheet().as_bytes(),
        ));
        assets.insert(PortableStore::asset_name(
            "pica-theme.css",
            self.job.theme.css().as_bytes(),
        ));
        let mut paths: Vec<_> = assets
            .into_iter()
            .map(|name| format!("{ASSETS_DIRECTORY}/{name}"))
            .chain([SITE_STYLE_PATH.to_owned()])
            .collect();
        paths.sort_unstable();
        Ok((issues, paths))
    }

    fn prepare_pages(
        &self,
        mut visit: impl FnMut(Prepared, PageInfo),
        mut progress: impl FnMut(SiteProgress),
    ) -> Result<(Vec<SiteIssue>, HashSet<String>), ExportError> {
        let by_path = self.job.by_path();
        let pages: Vec<&SitePage> = self
            .map
            .entries()
            .iter()
            .filter_map(|entry| by_path.get(entry.source.as_str()).copied())
            .collect();
        let total = pages.len();
        progress(SiteProgress { done: 0, total });
        let mut facts = Vec::with_capacity(total);
        for page in &pages {
            self.budget.check()?;
            facts.push(facts_of(page));
        }
        let anchors: Vec<HashSet<String>> = facts.iter().map(|fact| fact.anchors.clone()).collect();
        let mut issues = Vec::new();
        let mut assets = HashSet::new();
        let shared_assets = SharedAssets::new(&self.job.root);
        for (index, page) in pages.iter().enumerate() {
            self.budget.check()?;
            let (page, info, found) = self.prepare_page(
                index,
                page,
                &anchors,
                &facts[index],
                &mut assets,
                &shared_assets,
            )?;
            visit(page, info);
            issues.extend(found);
            progress(SiteProgress {
                done: index + 1,
                total,
            });
        }
        Ok((issues, assets))
    }

    fn prepare_page(
        &self,
        index: usize,
        page: &SitePage,
        anchors: &[HashSet<String>],
        facts: &Facts,
        assets: &mut HashSet<String>,
        shared_assets: &SharedAssets,
    ) -> Result<(Prepared, PageInfo, Vec<SiteIssue>), ExportError> {
        let entry = &self.map.entries()[index];
        let prefix = root_prefix(&entry.output);
        let hidden = Arc::clone(self.hidden);
        let PreparedPortable {
            mut document,
            mut stylesheets,
            mut images,
        } = prepare_portable(
            &PortableInput {
                tree: &page.tree,
                source: &page.source,
                format: ExportFormat::Html,
                theme: self.job.theme,
                document_dir: &self.job.root.join(parent_dir(&entry.source)),
                resource_root: &self.job.root,
                asset_prefix: &prefix,
                assets_dir: ASSETS_DIRECTORY,
                deny: Some(Arc::new(move |relative| hidden.is_hidden(relative))),
                listed: Some(Arc::new(self.job.listed_files.clone())),
                shared_assets: Some(shared_assets),
                custom_syntax: Some(&self.job.custom_syntax),
                workspace_glossary: &self.job.workspace_glossary,
                glossary_mode: self.job.glossary_mode,
            },
            self.budget,
            self.writer.as_ref().map(|writer| writer.directory),
        )?;
        let mut rewriter = LinkRewriter {
            pages: self.map,
            hidden: self.hidden.as_ref(),
            anchors,
            current: index,
            images: &mut images,
            listed: &self.job.listed_files,
            root: &self.job.root,
            issues: Vec::new(),
        };
        rewriter.rewrite(document.as_value_mut())?;
        let mut issues = rewriter.issues;
        let issue = |kind, target: &String| SiteIssue {
            page: entry.source.clone(),
            kind,
            target: target.clone(),
        };
        issues.extend(
            images
                .skipped()
                .iter()
                .filter(|target| !images.withheld().contains(target))
                .map(|target| issue(SiteIssueKind::SkippedResource, target)),
        );
        issues.extend(
            images
                .withheld()
                .iter()
                .map(|target| issue(SiteIssueKind::HiddenTarget, target)),
        );
        let title = document
            .title()
            .map(str::to_owned)
            .filter(|title| !title.is_empty())
            .or_else(|| facts.heading.clone())
            .unwrap_or_else(|| file_stem(&entry.source));
        let had_title = document.remove_title();
        if self.writer.is_some() {
            stylesheets.push(self.site_css(&prefix)?);
            stylesheets.push(style_url(&prefix));
        } else {
            assets.extend(images.asset_names().map(str::to_owned));
        }
        let paper = preview::paper_of(document.as_value(), &title, &entry.output);
        let info = PageInfo {
            output: entry.output.clone(),
            paper,
        };
        let prepared = Prepared {
            document,
            stylesheets,
            had_title,
        };
        Ok((prepared, info, issues))
    }

    /// Frames a prepared page — sidebar, breadcrumbs, article, previous and
    /// next — and converts it.
    fn write_page(
        &self,
        index: usize,
        page: Prepared,
        tree: &SiteTree,
        navigation: Option<&[u8; 32]>,
    ) -> Result<(), ExportError> {
        let Prepared {
            mut document,
            stylesheets,
            had_title,
        } = page;
        let info = &tree.pages[index];
        let title = &info.paper.title;
        let writer = self.writer()?;
        let output = writer.directory.join(&info.output);
        // The shared navigation is derived from ordered output paths and
        // titles. This page's path selects the current item, crumbs and pager.
        // Bump the recipe when article framing changes.
        let entry = navigation.and_then(|navigation| {
            render_cache::entry(
                writer.cache,
                writer.environment,
                writer.runtime,
                &(
                    "article-shell-v2",
                    navigation,
                    &info.output,
                    title,
                    had_title,
                    self.job.theme == crate::assets::ExportTheme::Dark,
                    &stylesheets,
                    document.as_value(),
                ),
            )
        });
        render_cache::render_entry(entry, &output, || {
            let here = Here {
                site_title: &self.job.title,
                output: &info.output,
            };
            let mut article = notes::inline_footnotes(take_blocks(&mut document));
            if had_title {
                article.insert(
                    0,
                    node::header(1, node::attr("", &["title"], &[]), vec![node::str_(title)]),
                );
            }
            let mut main = vec![
                layout::crumbs(tree, &here, parent_dir(&info.output), Some(title)),
                node::div(node::attr("", &["pica-article"], &[]), article),
            ];
            main.extend(layout::pager(tree, &here, index));
            set_blocks(
                &mut document,
                layout::shell(tree, &here, self.job.theme, main),
            );
            self.convert(&mut document, &output, &stylesheets, title, None)
        })
    }

    /// The folder pages, the 404 page, the sitemap, the summary and the small
    /// marker files.
    fn write_generated(&self, tree: &SiteTree) -> Result<(), ExportError> {
        let site_title = &self.job.title;
        for folder in tree
            .folders()
            .into_iter()
            .skip(usize::from(self.map.has_home_note()))
        {
            self.write_folder(tree, folder)?;
        }
        let base_path = self.base.map_or("/", BaseUrl::path);
        let stylesheets = vec![
            place_theme(
                self.writer()?.directory,
                self.budget,
                self.job.theme,
                base_path,
            )?,
            self.site_css(base_path)?,
            style_url(base_path),
        ];
        let mut missing = generated::not_found_document(site_title, base_path, self.job.theme);
        let writer = self.writer()?;
        self.convert(
            &mut missing,
            &writer.directory.join("404.html"),
            &stylesheets,
            site_title,
            writer.cache,
        )?;
        if let Some(base) = self.base {
            let mut outputs: Vec<String> = tree
                .folders()
                .iter()
                .skip(1)
                .map(|folder| folder.index())
                .collect();
            outputs.extend(
                tree.pages
                    .iter()
                    .filter(|page| page.output != HOME_OUTPUT)
                    .map(|page| page.output.clone()),
            );
            let outputs: Vec<&str> = outputs.iter().map(String::as_str).collect();
            self.write("sitemap.xml", &generated::sitemap(base, &outputs))?;
        }
        let papers = tree
            .papers_in(&tree.root, SUMMARY_PAPERS)
            .into_iter()
            .map(|page| page.paper.clone())
            .collect();
        let folders = tree.folders().len() - 1;
        let summary = SiteSummary::new(site_title, tree.pages.len(), folders, papers);
        self.write(SITE_SUMMARY, &summary.to_json())?;
        self.write(SITE_STYLE_PATH, DEFAULT_STYLE)?;
        if self.job.nojekyll {
            self.write(".nojekyll", "")?;
        }
        Ok(())
    }

    /// One folder's page: breadcrumbs, its name and count, and a card for
    /// every folder and page inside.
    fn write_folder(&self, tree: &SiteTree, folder: &Folder) -> Result<(), ExportError> {
        let output = folder.index();
        let prefix = root_prefix(&output);
        let here = Here {
            site_title: &self.job.title,
            output: &output,
        };
        let name = if folder.path.is_empty() {
            self.job.title.as_str()
        } else {
            folder.name.as_str()
        };
        let main = vec![
            layout::crumbs(tree, &here, &folder.path, None),
            generated::folder_head(name, &cards::count_label(folder.items(), "item", "items")),
            cards::grid(generated::folder_cards(tree, folder, &output)),
        ];
        let mut document = generated::document(layout::shell(tree, &here, self.job.theme, main));
        let stylesheets = vec![
            place_theme(
                self.writer()?.directory,
                self.budget,
                self.job.theme,
                &prefix,
            )?,
            self.site_css(&prefix)?,
            style_url(&prefix),
        ];
        let writer = self.writer()?;
        self.convert(
            &mut document,
            &writer.directory.join(output),
            &stylesheets,
            name,
            writer.cache,
        )
    }

    /// The site stylesheet in `assets/`, as linked from a page `prefix` below
    /// the root.
    fn site_css(&self, prefix: &str) -> Result<PathBuf, ExportError> {
        place_stylesheet_text(
            self.writer()?.directory,
            self.budget,
            "pica-site.css",
            &self.stylesheet(),
            prefix,
        )
    }

    /// The text of the site stylesheet. Its asset name is a hash of this, so
    /// the preview and the written file must both read it from here.
    fn stylesheet(&self) -> Cow<'static, str> {
        if self.job.note_css.is_empty() {
            Cow::Borrowed(SITE_CSS)
        } else {
            Cow::Owned(format!("{SITE_CSS}\n{}", self.job.note_css))
        }
    }

    fn writer(&self) -> Result<&Writer<'_>, ExportError> {
        self.writer
            .as_ref()
            .ok_or_else(|| ExportError::invalid_argument("a site preview cannot write files"))
    }

    fn write(&self, relative: &str, content: &str) -> Result<(), ExportError> {
        let path = self.writer()?.directory.join(relative);
        std::fs::write(&path, content)
            .map_err(|error| ExportError::io(format!("writing {relative}"), error))
    }

    /// Runs the bundled Pandoc HTML writer over `document`, into
    /// `<stage>/<output>`.
    fn convert(
        &self,
        document: &mut PandocDocument,
        output: &Path,
        stylesheets: &[PathBuf],
        title: &str,
        cache: Option<&RenderCache<'_>>,
    ) -> Result<(), ExportError> {
        document.set_pagetitle(title);
        let writer = self.writer()?;
        if let Some(folder) = output.parent() {
            std::fs::create_dir_all(folder)
                .map_err(|error| ExportError::io("creating a site folder", error))?;
        }
        render_cache::render(
            cache,
            writer.environment,
            writer.runtime,
            &ExportRequest {
                document: &*document,
                format: ExportFormat::Html,
                output,
                standalone: true,
                resource_paths: &[writer.directory.to_path_buf()],
                stylesheets,
                embed_resources: false,
                staging_root: None,
                metadata: &[],
                timeout: self.budget.remaining()?,
                cancel: Some(writer.cancel),
            },
        )
    }
}

/// The blocks of `document`, leaving it empty.
fn take_blocks(document: &mut PandocDocument) -> Vec<Value> {
    match document.as_value_mut().get_mut("blocks") {
        Some(Value::Array(blocks)) => std::mem::take(blocks),
        _ => Vec::new(),
    }
}

fn set_blocks(document: &mut PandocDocument, blocks: Vec<Value>) {
    if let Some(slot) = document.as_value_mut().get_mut("blocks") {
        *slot = Value::Array(blocks);
    }
}

fn facts_of(page: &SitePage) -> Facts {
    let headings = outline(&page.tree, &page.source);
    Facts {
        heading: headings.first().map(|item| item.title.clone()),
        anchors: headings.into_iter().map(|item| item.slug).collect(),
    }
}

/// `笔记/周报.md` as `周报`.
fn file_stem(source: &str) -> String {
    let name = source.rsplit('/').next().unwrap_or(source);
    name.rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or(name, |(stem, _)| stem)
        .to_owned()
}
