//! Which documents the published website leaves out: the `hidden` list of
//! `.pica-site.toml` and the `publish: false` / `draft: true` front matter
//! flags. Pure data and text; reading and writing the file is
//! [`crate::WorkspaceSession::site_visibility`].

use std::collections::BTreeSet;

use pica_buffer::Rope;
use pica_markdown::SyntaxTree;
use serde::Deserialize;
use serde_json::{Map, Value};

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    hidden: Vec<String>,
}

/// The documents and folders the website does not show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SiteVisibility {
    files: BTreeSet<String>,
    folders: BTreeSet<String>,
}

impl SiteVisibility {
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
        let mut visibility = Self::default();
        for entry in raw.hidden {
            let bad = || SiteConfigError::BadEntry {
                entry: entry.clone(),
            };
            match entry.strip_suffix('/') {
                Some(folder) if is_plain(folder) => visibility.folders.insert(folder.to_owned()),
                None if is_plain(&entry) => visibility.files.insert(entry.clone()),
                _ => return Err(bad()),
            };
        }
        Ok(visibility)
    }

    /// The file text, with the entries sorted so that the same set always
    /// writes the same bytes.
    #[must_use]
    pub fn to_toml(&self) -> String {
        let mut entries: Vec<String> = self
            .files
            .iter()
            .cloned()
            .chain(self.folders.iter().map(|folder| format!("{folder}/")))
            .collect();
        entries.sort();
        let mut text = String::from("hidden = [\n");
        for entry in entries {
            text.push_str(&format!("  {},\n", toml::Value::String(entry)));
        }
        text.push_str("]\n");
        text
    }

    /// Why the configuration hides the document or folder `path` (workspace
    /// relative, `/`-separated), `None` when it does not. A folder above the
    /// path wins over the path's own entry, because showing the path alone
    /// would not help.
    #[must_use]
    pub fn hidden_by(&self, path: &str) -> Option<HiddenBy> {
        let above = path
            .match_indices('/')
            .map(|(at, _)| &path[..at])
            .find(|ancestor| self.folders.contains(*ancestor));
        if let Some(folder) = above {
            return Some(HiddenBy::Folder(folder.to_owned()));
        }
        (self.files.contains(path) || self.folders.contains(path)).then_some(HiddenBy::Listed)
    }

    /// Whether the configuration hides `path` itself or through a folder.
    #[must_use]
    pub fn is_hidden(&self, path: &str) -> bool {
        self.hidden_by(path).is_some()
    }

    /// Lists or unlists the document `path`.
    pub fn set_file_hidden(&mut self, path: &str, hidden: bool) {
        set_member(&mut self.files, path, hidden);
    }

    /// Lists or unlists the folder `path` and everything below it.
    pub fn set_folder_hidden(&mut self, path: &str, hidden: bool) {
        set_member(&mut self.folders, path, hidden);
    }

    /// Unlists the folder `folder` and every document and folder listed
    /// below it, so that everything under it is shown again.
    pub fn show_all_under(&mut self, folder: &str) {
        let below = format!("{folder}/");
        self.folders
            .retain(|listed| listed != folder && !listed.starts_with(&below));
        self.files.retain(|listed| !listed.starts_with(&below));
    }

    /// Whether nothing is listed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.folders.is_empty()
    }
}

fn set_member(set: &mut BTreeSet<String>, path: &str, hidden: bool) {
    if hidden {
        set.insert(path.to_owned());
    } else {
        set.remove(path);
    }
}

fn is_plain(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Whether front matter metadata marks the page as not for publishing:
/// `publish: false` or `draft: true`, as real booleans.
#[must_use]
pub fn front_matter_hides(meta: &Map<String, Value>) -> bool {
    meta.get("publish") == Some(&Value::Bool(false))
        || meta.get("draft") == Some(&Value::Bool(true))
}

/// Whether the leading front matter of a parsed page hides it. Missing or
/// malformed front matter hides nothing.
#[must_use]
pub fn page_hidden_by_front_matter(tree: &SyntaxTree, source: &Rope) -> bool {
    pica_editor::frontmatter_metadata(tree, source)
        .as_ref()
        .is_some_and(front_matter_hides)
}

#[cfg(test)]
mod tests {
    use pica_markdown::DialectFlags;

    use super::*;

    fn parse(text: &str) -> SiteVisibility {
        SiteVisibility::parse(text).expect("valid")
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
    fn publish_false_and_draft_true_hide_a_page() {
        for (text, hidden) in [
            ("---\npublish: false\n---\n正文\n", true),
            ("---\ndraft: true\n---\n正文\n", true),
            ("+++\npublish = false\n+++\n正文\n", true),
            ("---\npublish: true\ndraft: false\n---\n正文\n", false),
            ("---\npublish: \"false\"\n---\n正文\n", false),
            ("---\ntitle: 🙂\n---\n正文\n", false),
            ("publish: false\n正文\n", false),
            ("---\npublish: [\n---\n", false),
        ] {
            let source = Rope::from(text);
            let tree = SyntaxTree::parse(&source, DialectFlags::pica());
            assert_eq!(
                page_hidden_by_front_matter(&tree, &source),
                hidden,
                "{text}"
            );
        }
    }
}
