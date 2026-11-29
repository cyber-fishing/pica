//! Which documents the published website leaves out: the `hidden` list of
//! `.pica-site.toml` and the `publish` / `draft` front matter flags. Pure data
//! and text; reading and writing the file is
//! [`crate::WorkspaceSession::site_config`].
//!
//! The rules lean towards privacy: an entry hides a folder whether or not it
//! ends in `/`; paths are compared in Unicode NFC, and ignoring letter case on
//! macOS and Windows, whose file systems do; front matter that is unclear or
//! unreadable hides the page.

use std::collections::{BTreeSet, HashSet};

use pica_buffer::Rope;
use pica_markdown::SyntaxTree;
use serde::Deserialize;
use serde_json::{Map, Value};
use toml_edit::{Array, DocumentMut, Value as EditValue};
use unicode_normalization::UnicodeNormalization as _;

/// Whether the file systems Pica runs on treat `A` and `a` as one name here.
const CASE_INSENSITIVE: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Why a `.pica-site.toml` is refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SiteConfigError {
    /// The text is not TOML of the expected shape (`hidden = [..]` only).
    #[error("{0}")]
    Syntax(String),
    /// A `hidden` entry is not a plain workspace-relative path.
    #[error("{entry:?} is not a workspace-relative path")]
    BadEntry {
        /// The entry as written.
        entry: String,
    },
}

/// How a path comes to be hidden by the configuration file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenBy {
    /// The path itself is listed.
    Listed,
    /// A folder above it is listed; the folder path has no trailing `/`.
    Folder(String),
}

/// What a page's front matter says about publishing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageVisibility {
    /// No flag asks for it to be kept off the site.
    Published,
    /// `publish` is off or `draft` is on.
    Hidden,
    /// A flag has a value that is not a clear yes or no, or the front matter
    /// cannot be read. The page stays off the site, and this is reported.
    Unclear,
}

impl PageVisibility {
    /// Whether the page is kept off the site.
    #[must_use]
    pub fn is_hidden(self) -> bool {
        self != Self::Published
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    hidden: Vec<String>,
}

/// The documents and folders the website does not show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SiteVisibility {
    /// The entries as written, a trailing `/` included.
    entries: BTreeSet<String>,
    /// Their comparison keys, without the trailing `/`.
    keys: HashSet<String>,
}

fn key(path: &str) -> String {
    let normal: String = path.nfc().collect();
    if CASE_INSENSITIVE {
        normal.to_lowercase()
    } else {
        normal
    }
}

fn entry_key(entry: &str) -> String {
    key(entry.strip_suffix('/').unwrap_or(entry))
}

fn is_plain(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

impl SiteVisibility {
    fn from_entries(entries: BTreeSet<String>) -> Self {
        let keys = entries.iter().map(|entry| entry_key(entry)).collect();
        Self { entries, keys }
    }

    /// Reads the text of a `.pica-site.toml`. An empty text hides nothing.
    ///
    /// # Errors
    ///
    /// [`SiteConfigError::Syntax`] for invalid TOML, an unknown key or a
    /// `hidden` that is not a list of strings; [`SiteConfigError::BadEntry`]
    /// for an entry that is empty, absolute, or holds `..`, `.`, an empty
    /// component, a backslash or a control character.
    pub fn parse(input: &str) -> Result<Self, SiteConfigError> {
        let raw: RawConfig =
            toml::from_str(input).map_err(|error| SiteConfigError::Syntax(error.to_string()))?;
        let mut entries = BTreeSet::new();
        for entry in raw.hidden {
            if !is_plain(entry.strip_suffix('/').unwrap_or(&entry)) {
                return Err(SiteConfigError::BadEntry { entry });
            }
            entries.insert(entry);
        }
        Ok(Self::from_entries(entries))
    }

    /// The entries as written, sorted.
    pub fn entries(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    /// A new file's text, with the entries sorted so that the same set always
    /// writes the same bytes.
    #[must_use]
    pub fn to_toml(&self) -> String {
        let mut text = String::from("hidden = [\n");
        for entry in &self.entries {
            text.push_str(&format!("  {},\n", toml::Value::String(entry.clone())));
        }
        text.push_str("]\n");
        text
    }

    /// `existing`, the text of a `.pica-site.toml`, changed so that its
    /// `hidden` list holds exactly these entries. Comments, other formatting
    /// and the order of the entries that stay are kept; only the `hidden`
    /// array is touched.
    ///
    /// # Errors
    ///
    /// [`SiteConfigError::Syntax`] when `existing` is not TOML or `hidden` is
    /// not a list.
    pub fn edit_toml(&self, existing: &str) -> Result<String, SiteConfigError> {
        let syntax = |error: &dyn std::fmt::Display| SiteConfigError::Syntax(error.to_string());
        let mut document: DocumentMut = existing.parse().map_err(|error| syntax(&error))?;
        let Some(item) = document.get_mut("hidden") else {
            // The file holds no other key (they are refused), so the list can
            // simply follow whatever comments it has.
            let mut text = existing.to_owned();
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&self.to_toml());
            return Ok(text);
        };
        let array = item
            .as_array_mut()
            .ok_or_else(|| SiteConfigError::Syntax("`hidden` must be a list".to_owned()))?;
        array.retain(|value| {
            value
                .as_str()
                .is_some_and(|entry| self.entries.contains(entry))
        });
        self.push_missing(array);
        Ok(document.to_string())
    }

    /// Appends the entries `array` lacks, one per line.
    fn push_missing(&self, array: &mut Array) {
        let present: HashSet<String> = array
            .iter()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect();
        let before = array.len();
        for entry in self
            .entries
            .iter()
            .filter(|entry| !present.contains(*entry))
        {
            let mut value = EditValue::from(entry.as_str());
            value.decor_mut().set_prefix("\n  ");
            array.push_formatted(value);
        }
        if array.len() > before {
            if !array
                .trailing()
                .as_str()
                .is_some_and(|text| text.contains('\n'))
            {
                array.set_trailing("\n");
            }
            array.set_trailing_comma(true);
        }
    }

    /// Why the configuration hides the document or folder `path` (workspace
    /// relative, `/`-separated), `None` when it does not. A folder above the
    /// path wins over the path's own entry, because showing the path alone
    /// would not help.
    #[must_use]
    pub fn hidden_by(&self, path: &str) -> Option<HiddenBy> {
        let parts: Vec<&str> = path.split('/').collect();
        for end in 1..parts.len() {
            let ancestor = parts[..end].join("/");
            if self.keys.contains(&key(&ancestor)) {
                return Some(HiddenBy::Folder(ancestor));
            }
        }
        self.keys.contains(&key(path)).then_some(HiddenBy::Listed)
    }

    /// Whether the configuration hides `path` itself or through a folder.
    #[must_use]
    pub fn is_hidden(&self, path: &str) -> bool {
        self.hidden_by(path).is_some()
    }

    /// Lists the document `path`, or removes it from the list in every
    /// spelling (`x` and `x/`).
    pub fn set_file_hidden(&mut self, path: &str, hidden: bool) {
        self.set(path.to_owned(), path, hidden);
    }

    /// Lists the folder `path` and everything below it, or removes it from
    /// the list in every spelling.
    pub fn set_folder_hidden(&mut self, path: &str, hidden: bool) {
        self.set(format!("{path}/"), path, hidden);
    }

    fn set(&mut self, entry: String, path: &str, hidden: bool) {
        if hidden {
            self.entries.insert(entry);
        } else {
            let target = key(path);
            self.entries.retain(|listed| entry_key(listed) != target);
        }
        *self = Self::from_entries(std::mem::take(&mut self.entries));
    }

    /// Unlists the folder `folder` and every document and folder listed
    /// below it, so that everything under it is shown again.
    pub fn show_all_under(&mut self, folder: &str) {
        let folder = key(folder);
        let below = format!("{folder}/");
        self.entries.retain(|listed| {
            let listed = entry_key(listed);
            listed != folder && !listed.starts_with(&below)
        });
        *self = Self::from_entries(std::mem::take(&mut self.entries));
    }

    /// The entries that name none of `files` or the folders above them: a
    /// misspelling, or a document that was renamed or deleted.
    #[must_use]
    pub fn unmatched<'a>(&self, files: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut known = HashSet::new();
        for file in files {
            let parts: Vec<&str> = file.split('/').collect();
            for end in 1..=parts.len() {
                known.insert(key(&parts[..end].join("/")));
            }
        }
        self.entries
            .iter()
            .filter(|entry| !known.contains(&entry_key(entry)))
            .cloned()
            .collect()
    }

    /// These entries after `from` moved to `to`: those at or below `from` now
    /// name the new path.
    #[must_use]
    pub fn rebased(&self, from: &str, to: &str) -> Self {
        let depth = from.split('/').count();
        let from_key = key(from);
        let entries = self
            .entries
            .iter()
            .map(|entry| {
                let folder = entry.ends_with('/');
                let parts: Vec<&str> = entry.trim_end_matches('/').split('/').collect();
                if parts.len() < depth || key(&parts[..depth].join("/")) != from_key {
                    return entry.clone();
                }
                let mut moved = to.to_owned();
                for part in &parts[depth..] {
                    moved.push('/');
                    moved.push_str(part);
                }
                if folder {
                    moved.push('/');
                }
                moved
            })
            .collect();
        Self::from_entries(entries)
    }

    /// Every entry of both.
    #[must_use]
    pub fn merged(&self, other: &Self) -> Self {
        Self::from_entries(self.entries.union(&other.entries).cloned().collect())
    }

    /// Whether nothing is listed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A flag's value: a boolean or one of the plain words.
fn flag(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::String(text) => match text.trim().to_lowercase().as_str() {
            "true" | "yes" | "on" => Some(true),
            "false" | "no" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// What front matter metadata says about publishing. Keys are matched
/// ignoring case; a `publish` or `draft` whose value is not a clear yes or no
/// is [`PageVisibility::Unclear`].
#[must_use]
pub fn front_matter_visibility(meta: &Map<String, Value>) -> PageVisibility {
    let mut unclear = false;
    for (name, value) in meta {
        let hides_on = match name.to_lowercase().as_str() {
            "publish" => false,
            "draft" => true,
            _ => continue,
        };
        match flag(value) {
            Some(set) if set == hides_on => return PageVisibility::Hidden,
            Some(_) => {}
            None => unclear = true,
        }
    }
    if unclear {
        PageVisibility::Unclear
    } else {
        PageVisibility::Published
    }
}

/// What the leading front matter of a parsed page says. Front matter that is
/// there but cannot be read (broken YAML or TOML, not a map, never closed) is
/// [`PageVisibility::Unclear`]; a page without any is published.
#[must_use]
pub fn page_front_matter_visibility(tree: &SyntaxTree, source: &Rope) -> PageVisibility {
    if !pica_editor::has_frontmatter(tree) {
        return PageVisibility::Published;
    }
    match pica_editor::frontmatter_metadata(tree, source) {
        Some(meta) => front_matter_visibility(&meta),
        None => PageVisibility::Unclear,
    }
}

/// Whether the front matter of a parsed page keeps it off the site, clearly or
/// not.
#[must_use]
pub fn page_hidden_by_front_matter(tree: &SyntaxTree, source: &Rope) -> bool {
    page_front_matter_visibility(tree, source).is_hidden()
}

#[cfg(test)]
mod tests {
    use pica_markdown::DialectFlags;

    use super::*;

    fn parse(text: &str) -> SiteVisibility {
        SiteVisibility::parse(text).expect("valid")
    }

    fn visibility(text: &str) -> PageVisibility {
        let source = Rope::from(text);
        let tree = SyntaxTree::parse(&source, DialectFlags::pica());
        page_front_matter_visibility(&tree, &source)
    }

    #[test]
    fn files_and_folders_match_by_path_with_cjk_emoji_and_spaces() {
        let config = parse(r#"hidden = ["笔记/草稿 🙂.md", "私人 文件夹/", "top.md"]"#);
        assert!(config.is_hidden("笔记/草稿 🙂.md"));
        assert!(config.is_hidden("top.md"));
        assert!(config.is_hidden("私人 文件夹"));
        assert!(config.is_hidden("私人 文件夹/子/深.md"));
        assert!(!config.is_hidden("笔记/草稿 🙂.md.bak"));
        assert!(!config.is_hidden("私人 文件夹2/a.md"));
        assert!(!config.is_hidden("笔记/周报.md"));
    }

    #[test]
    fn the_reason_says_which_rule_applies() {
        let config = parse(r#"hidden = ["a/", "b.md"]"#);
        assert_eq!(config.hidden_by("b.md"), Some(HiddenBy::Listed));
        assert_eq!(config.hidden_by("a"), Some(HiddenBy::Listed));
        assert_eq!(
            config.hidden_by("a/b/c.md"),
            Some(HiddenBy::Folder("a".into()))
        );
        assert_eq!(config.hidden_by("c.md"), None);
    }

    #[test]
    fn empty_or_missing_list_hides_nothing() {
        assert!(parse("").is_empty());
        assert!(parse("hidden = []").is_empty());
    }

    #[test]
    fn unknown_keys_wrong_types_and_bad_entries_are_refused() {
        for text in [
            "hidden = [",
            "hidden = \"a.md\"",
            "hide = [\"a.md\"]",
            "hidden = [1]",
        ] {
            assert!(
                matches!(SiteVisibility::parse(text), Err(SiteConfigError::Syntax(_))),
                "{text}"
            );
        }
        for entry in [
            "", "/", "/a.md", "../a.md", "a//b.md", "a\\b.md", "./a.md", "a/./b/",
        ] {
            let text = format!("hidden = [{}]", toml::Value::String(entry.to_owned()));
            assert_eq!(
                SiteVisibility::parse(&text),
                Err(SiteConfigError::BadEntry {
                    entry: entry.to_owned()
                }),
                "{entry:?}"
            );
        }
    }

    #[test]
    fn toggling_and_writing_is_sorted_and_round_trips() {
        let mut config = SiteVisibility::default();
        config.set_file_hidden("z 🙂.md", true);
        config.set_folder_hidden("笔记", true);
        config.set_file_hidden("a.md", true);
        config.set_file_hidden("gone.md", true);
        config.set_file_hidden("gone.md", false);
        let text = config.to_toml();
        assert_eq!(
            text,
            "hidden = [\n  \"a.md\",\n  \"z 🙂.md\",\n  \"笔记/\",\n]\n"
        );
        assert_eq!(parse(&text), config);
        config.set_folder_hidden("笔记", false);
        assert!(!config.is_hidden("笔记/x.md"));
        assert_eq!(SiteVisibility::default().to_toml(), "hidden = [\n]\n");
    }

    #[test]
    fn editing_keeps_comments_and_formatting_and_changes_only_the_list() {
        let text = "# my site\n\nhidden = [\n  # private\n  \"a.md\",\n  \"b.md\",\n]\n# end\n";
        let mut config = parse(text);
        config.set_file_hidden("b.md", false);
        config.set_file_hidden("c 🙂.md", true);
        let edited = config.edit_toml(text).expect("edit");
        for kept in ["# my site", "# private", "# end", "\"a.md\"", "\"c 🙂.md\""] {
            assert!(edited.contains(kept), "{kept} in {edited}");
        }
        assert!(!edited.contains("b.md"), "{edited}");
        assert_eq!(parse(&edited), config);
        assert_eq!(
            config.edit_toml(&edited).expect("again"),
            edited,
            "idempotent"
        );
    }

    #[test]
    fn editing_a_missing_or_empty_list_writes_one() {
        let mut config = SiteVisibility::default();
        config.set_file_hidden("a.md", true);
        let created = config.edit_toml("# only a comment\n").expect("edit");
        assert_eq!(parse(&created), config);
        assert!(created.starts_with("# only a comment"));
        assert_eq!(
            parse(&config.edit_toml("hidden = []\n").expect("edit")),
            config
        );
        assert!(config.edit_toml("hidden = \"x\"\n").is_err());
    }

    #[test]
    fn unmatched_entries_name_nothing_that_exists() {
        let config = parse(r#"hidden = ["笔记/", "笔记/gone.md", "typo.md", "笔记/a.pdf"]"#);
        let files = ["笔记/a.pdf", "笔记/周报.md", "top.md"];
        assert_eq!(config.unmatched(files), ["typo.md", "笔记/gone.md"]);
    }

    #[test]
    fn moving_rewrites_the_entries_at_and_below_the_path() {
        let config = parse(r#"hidden = ["笔记/", "笔记/子 🙂/x.md", "其他.md", "笔记.md"]"#);
        let moved = config.rebased("笔记", "归档/笔记");
        assert_eq!(
            moved.entries().collect::<Vec<_>>(),
            ["其他.md", "归档/笔记/", "归档/笔记/子 🙂/x.md", "笔记.md"]
        );
        let file = parse(r#"hidden = ["a/b.md"]"#).rebased("a/b.md", "c/d e.md");
        assert_eq!(file.entries().collect::<Vec<_>>(), ["c/d e.md"]);
        assert_eq!(
            config.merged(&moved).entries().count(),
            config.entries().count() + 2
        );
    }

    #[test]
    fn showing_a_folder_again_clears_everything_listed_below_it() {
        let mut config =
            parse(r#"hidden = ["笔记/", "笔记/子 🙂/", "笔记/a.md", "笔记二/b.md", "笔记.md"]"#);
        config.show_all_under("笔记");
        assert_eq!(
            config.to_toml(),
            "hidden = [\n  \"笔记.md\",\n  \"笔记二/b.md\",\n]\n"
        );
    }

    #[test]
    fn quotes_in_a_name_survive_the_round_trip() {
        let mut config = SiteVisibility::default();
        config.set_file_hidden("a\"b'c.md", true);
        assert_eq!(parse(&config.to_toml()), config);
    }

    #[test]
    fn front_matter_is_clear_unclear_or_absent() {
        for (text, expected) in [
            ("---\npublish: false\n---\n正文\n", PageVisibility::Hidden),
            ("---\ndraft: true\n---\n正文\n", PageVisibility::Hidden),
            ("+++\npublish = false\n+++\n正文\n", PageVisibility::Hidden),
            ("---\nPublish: No\n---\n", PageVisibility::Hidden),
            ("---\nDRAFT: \"On\"\n---\n", PageVisibility::Hidden),
            ("---\npublish: maybe\n---\n", PageVisibility::Unclear),
            ("---\npublish: 0\n---\n", PageVisibility::Unclear),
            ("---\npublish: [\n---\n", PageVisibility::Unclear),
            ("---\n- list\n---\n", PageVisibility::Unclear),
            ("---\npublish: false\n", PageVisibility::Unclear),
            (
                "---\npublish: maybe\ndraft: true\n---\n",
                PageVisibility::Hidden,
            ),
            (
                "---\npublish: true\ndraft: false\n---\n",
                PageVisibility::Published,
            ),
            ("---\ntitle: 🙂\n---\n正文\n", PageVisibility::Published),
            ("publish: false\n正文\n", PageVisibility::Published),
        ] {
            assert_eq!(visibility(text), expected, "{text:?}");
        }
    }
}
