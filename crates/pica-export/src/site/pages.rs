//! Writing the pages of a site into its staging folder.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use pica_markdown::outline;
use serde_json::Value;

use super::base::BaseUrl;
use super::generated::{self, IndexEntry};
use super::links::LinkRewriter;
use super::paths::{PageMap, parent_dir, root_prefix};
use super::{SiteIssue, SiteIssueKind, SiteJob, SitePage, SiteProgress};
use crate::ast::PandocDocument;
use crate::budget::Budget;
use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::pandoc::{CancelToken, ExportFormat, ExportRequest};
use crate::portable::{PortableInput, PreparedPortable, place_theme, prepare_portable};
use crate::runtime::ReadyRuntime;

/// What other pages need to know about one page: its anchors and a title.
struct Facts {
    anchors: HashSet<String>,
    heading: Option<String>,
}

/// Everything one site build works with.
pub(super) struct Build<'a> {
    pub job: &'a SiteJob,
    pub map: &'a PageMap,
    pub base: Option<&'a BaseUrl>,
    pub environment: &'a dyn ExportEnvironment,
    pub runtime: &'a ReadyRuntime,
    pub cancel: &'a CancelToken,
    pub budget: &'a Budget,
    pub stage: &'a Path,
    /// Do every step except running Pandoc: links, resources and the output
    /// folder are judged, no HTML is written.
    pub dry_run: bool,
}

impl Build<'_> {
    /// Writes every file of the site into the stage and returns the problems
    /// found.
    pub(super) fn write_site(
        &self,
        progress: &mut dyn FnMut(SiteProgress),
    ) -> Result<Vec<SiteIssue>, ExportError> {
        let by_path = self.job.by_path();
        let pages: Vec<&SitePage> = self
            .map
            .entries()
            .iter()
            .filter_map(|entry| by_path.get(entry.source.as_str()).copied())
            .collect();
        let facts: Vec<Facts> = pages.iter().map(|page| facts_of(page)).collect();
        let anchors: Vec<HashSet<String>> = facts.iter().map(|fact| fact.anchors.clone()).collect();
        let total = pages.len();
        let mut issues = Vec::new();
        let mut titles = Vec::with_capacity(total);
        for (index, page) in pages.iter().enumerate() {
            self.budget.check()?;
            progress(SiteProgress { done: index, total });
            let (title, found) = self.write_page(index, page, &anchors, &facts[index])?;
            titles.push(title);
            issues.extend(found);
        }
        progress(SiteProgress { done: total, total });
        self.write_generated(&titles)?;
        Ok(issues)
    }

    fn write_page(
        &self,
        index: usize,
        page: &SitePage,
        anchors: &[HashSet<String>],
        facts: &Facts,
    ) -> Result<(String, Vec<SiteIssue>), ExportError> {
        let entry = &self.map.entries()[index];
        let prefix = root_prefix(&entry.output);
        let PreparedPortable {
            mut document,
            stylesheets,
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
            },
            self.budget,
            self.stage,
        )?;
        let mut rewriter = LinkRewriter {
            pages: self.map,
            anchors,
            current: index,
            images: &mut images,
            listed: &self.job.listed_files,
            root: &self.job.root,
            issues: Vec::new(),
        };
        rewriter.rewrite(document.as_value_mut())?;
        let mut issues = rewriter.issues;
        issues.extend(images.skipped().iter().map(|target| SiteIssue {
            page: entry.source.clone(),
            kind: SiteIssueKind::SkippedResource,
            target: target.clone(),
        }));
        if let Some(Value::Array(blocks)) = document.as_value_mut().get_mut("blocks") {
            blocks.insert(0, generated::nav_block(&self.job.title, &prefix));
        }
        let title = document
            .title()
            .map(str::to_owned)
            .filter(|title| !title.is_empty())
            .or_else(|| facts.heading.clone())
            .unwrap_or_else(|| file_stem(&entry.source));
        self.convert(&mut document, &entry.output, &stylesheets, &title)?;
        Ok((title, issues))
    }

    /// The index, the 404 page, the sitemap and the small marker files.
    fn write_generated(&self, titles: &[String]) -> Result<(), ExportError> {
        let entries: Vec<IndexEntry<'_>> = self
            .map
            .entries()
            .iter()
            .zip(titles)
            .map(|(entry, title)| IndexEntry {
                title,
                output: &entry.output,
            })
            .collect();
        let site_title = &self.job.title;
        let css = place_theme(self.stage, self.budget, self.job.theme, "")?;
        let mut index = generated::index_document(site_title, &entries);
        self.convert(&mut index, "index.html", &[css], site_title)?;
        let base_path = self.base.map_or("/", BaseUrl::path);
        let css = place_theme(self.stage, self.budget, self.job.theme, base_path)?;
        let mut missing = generated::not_found_document(site_title, base_path);
        self.convert(&mut missing, "404.html", &[css], site_title)?;
        if let Some(base) = self.base {
            let outputs: Vec<&str> = entries.iter().map(|entry| entry.output).collect();
            self.write("sitemap.xml", &generated::sitemap(base, &outputs))?;
        }
        if self.job.nojekyll {
            self.write(".nojekyll", "")?;
        }
        Ok(())
    }

    fn write(&self, relative: &str, content: &str) -> Result<(), ExportError> {
        let path = self.stage.join(relative);
        std::fs::write(&path, content)
            .map_err(|error| ExportError::io(format!("writing {relative}"), error))
    }

    /// Runs the bundled Pandoc HTML writer over `document`, into
    /// `<stage>/<output>`.
    fn convert(
        &self,
        document: &mut PandocDocument,
        output: &str,
        stylesheets: &[PathBuf],
        title: &str,
    ) -> Result<(), ExportError> {
        document.set_pagetitle(title);
        if self.dry_run {
            return Ok(());
        }
        let path = self.stage.join(output);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)
                .map_err(|error| ExportError::io("creating a site folder", error))?;
        }
        self.environment.run(
            self.runtime,
            &ExportRequest {
                document: &*document,
                format: ExportFormat::Html,
                output: &path,
                standalone: true,
                resource_paths: &[self.stage.to_path_buf()],
                stylesheets,
                embed_resources: false,
                staging_root: None,
                metadata: &[],
                timeout: self.budget.remaining()?,
                cancel: Some(self.cancel),
            },
        )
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
