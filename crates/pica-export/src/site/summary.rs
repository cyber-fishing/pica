//! `site.json`: a small, public description of an exported site — its title,
//! how many pages and folders it has and the first papers of its home — that
//! a docs overview page reads to show every site of a branch as one card.
//!
//! Summaries written by Pica are trusted; summaries read back from a branch
//! are not: [`SiteSummary::parse`] bounds every field and keeps only plain
//! relative image paths below `assets/`.

use serde::{Deserialize, Serialize};

/// The file name of the summary at the root of every exported site.
pub const SITE_SUMMARY: &str = "site.json";

/// The summary format written today.
const SCHEMA: u32 = 1;
/// The most papers a summary carries.
pub(super) const SUMMARY_PAPERS: usize = 3;
/// Bounds on fields read back from a branch.
const TITLE_MAX: usize = 200;
const EXCERPT_MAX: usize = 400;
const PATH_MAX: usize = 512;
const SUMMARY_MAX_BYTES: usize = 64 * 1024;

/// What a card shows of one page: its title, a short excerpt and an image.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Paper {
    /// The page title.
    pub title: String,
    /// The first paragraph as plain text, shortened; may be empty.
    #[serde(default)]
    pub excerpt: String,
    /// The first image, as a site-relative path below `assets/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

/// The contents of `site.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SiteSummary {
    /// The format version.
    pub schema: u32,
    /// Always `"Pica"`: a branch folder is a Pica site only if it says so.
    pub generator: String,
    /// The site title.
    pub title: String,
    /// How many pages the site has.
    pub pages: usize,
    /// How many folders below the root hold pages.
    pub folders: usize,
    /// The first pages of the site, for a card.
    #[serde(default)]
    pub papers: Vec<Paper>,
}

impl SiteSummary {
    /// A summary for a site Pica just built.
    pub(super) fn new(title: &str, pages: usize, folders: usize, papers: Vec<Paper>) -> Self {
        Self {
            schema: SCHEMA,
            generator: "Pica".to_owned(),
            title: title.to_owned(),
            pages,
            folders,
            papers: papers.into_iter().take(SUMMARY_PAPERS).collect(),
        }
    }

    /// The JSON written to `site.json`: stable key order, one trailing newline,
    /// so two builds of the same site write the same bytes.
    pub(super) fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_owned());
        text.push('\n');
        text
    }

    /// Reads a summary found on a branch, or `None` when it is not a Pica
    /// summary this version understands. Every string is bounded and images
    /// that are not plain `assets/…` paths are dropped.
    pub(super) fn parse(text: &str) -> Option<Self> {
        if text.len() > SUMMARY_MAX_BYTES {
            return None;
        }
        let mut summary: Self = serde_json::from_str(text).ok()?;
        if summary.schema != SCHEMA || summary.generator != "Pica" {
            return None;
        }
        summary.title = bounded(&summary.title, TITLE_MAX);
        summary.papers.truncate(SUMMARY_PAPERS);
        for paper in &mut summary.papers {
            paper.title = bounded(&paper.title, TITLE_MAX);
            paper.excerpt = bounded(&paper.excerpt, EXCERPT_MAX);
            paper.image = paper.image.take().filter(|path| is_asset_path(path));
        }
        Some(summary)
    }
}

/// `text` without control characters, at most `max` characters.
fn bounded(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// A plain relative path below `assets/`: no scheme, no `..`, no empty part.
pub(super) fn is_asset_path(path: &str) -> bool {
    path.len() <= PATH_MAX
        && path.starts_with("assets/")
        && !path.contains(['\\', ':', '?', '#'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paper(title: &str, image: Option<&str>) -> Paper {
        Paper {
            title: title.to_owned(),
            excerpt: "第一段 🙂".to_owned(),
            image: image.map(str::to_owned),
        }
    }

    #[test]
    fn a_summary_round_trips_and_keeps_three_papers() {
        let papers = (0..5)
            .map(|n| paper(&format!("笔记 {n}"), Some("assets/a b.png")))
            .collect();
        let summary = SiteSummary::new("我的 笔记", 5, 2, papers);
        let text = summary.to_json();
        assert!(text.ends_with('\n'));
        let back = SiteSummary::parse(&text).expect("a Pica summary");
        assert_eq!(back, summary);
        assert_eq!(back.papers.len(), SUMMARY_PAPERS);
    }

    #[test]
    fn foreign_or_future_summaries_are_ignored() {
        assert!(SiteSummary::parse("{}").is_none());
        assert!(SiteSummary::parse("not json").is_none());
        let mut other = SiteSummary::new("x", 1, 0, Vec::new());
        other.generator = "Hugo".to_owned();
        assert!(SiteSummary::parse(&other.to_json()).is_none());
        let mut future = SiteSummary::new("x", 1, 0, Vec::new());
        future.schema = 2;
        assert!(SiteSummary::parse(&future.to_json()).is_none());
        assert!(SiteSummary::parse(&" ".repeat(SUMMARY_MAX_BYTES + 1)).is_none());
    }

    #[test]
    fn untrusted_images_and_long_text_are_cut_down() {
        let papers = vec![
            paper("a", Some("../secret.png")),
            paper("b", Some("https://evil.example/x.png")),
            paper("c", Some("assets/ok.png")),
        ];
        let mut summary = SiteSummary::new(&"长".repeat(500), 3, 0, papers);
        summary.papers[2].excerpt = "x\u{7}y".to_owned();
        let back = SiteSummary::parse(&summary.to_json()).expect("parsed");
        assert_eq!(back.title.chars().count(), TITLE_MAX);
        assert_eq!(back.papers[0].image, None);
        assert_eq!(back.papers[1].image, None);
        assert_eq!(back.papers[2].image.as_deref(), Some("assets/ok.png"));
        assert_eq!(back.papers[2].excerpt, "xy");
    }

    #[test]
    fn asset_paths_must_stay_below_assets() {
        assert!(is_asset_path("assets/pica-1.png"));
        assert!(is_asset_path("assets/图 片/a.png"));
        assert!(!is_asset_path("assets/../x"));
        assert!(!is_asset_path("/assets/x"));
        assert!(!is_asset_path("assets//x"));
        assert!(!is_asset_path("img/x.png"));
        assert!(!is_asset_path("assets/x?y"));
    }
}
