//! Where every page lands in the site, and how URLs between pages are written.
//!
//! Pure functions over strings: no file system and no Markdown. Page paths are
//! workspace-relative with `/` separators; output paths are site-relative.

use std::collections::{HashMap, HashSet};

use crate::error::ExportError;

/// Output paths a page may never take: the generated files of the site.
/// Every folder's `index.html` is reserved as well ([`folder_index`]).
const RESERVED: [&str; 6] = [
    "index.html",
    "404.html",
    "sitemap.xml",
    ".nojekyll",
    super::output::MARKER,
    super::summary::SITE_SUMMARY,
];

/// One page's source and where it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PageEntry {
    /// The workspace-relative source path.
    pub source: String,
    /// The site-relative output path, always ending in `.html`.
    pub output: String,
}

/// The mapping of every page of a site. Built once, so the preview and the
/// files written use the same paths and links.
#[derive(Debug)]
pub(super) struct PageMap {
    entries: Vec<PageEntry>,
    exact: HashMap<String, usize>,
    folded: HashMap<String, Vec<usize>>,
}

impl PageMap {
    /// Maps `sources` in sorted order. A path whose output collides with an
    /// earlier one (another extension, another letter case, a reserved name)
    /// gets `-2`, `-3`, … before `.html`. Pages with a hidden component (a
    /// dot-file, a file below a dot-directory such as `.pica-notes`) are left
    /// out.
    ///
    /// # Errors
    ///
    /// A path that is empty, absolute, or holds `..`, an empty component, a
    /// backslash or a control character.
    pub(super) fn new<'a>(sources: impl IntoIterator<Item = &'a str>) -> Result<Self, ExportError> {
        let mut sources: Vec<&str> = sources.into_iter().collect();
        sources.sort_unstable();
        sources.dedup();
        let mut taken: HashSet<String> = RESERVED.iter().map(|name| (*name).to_owned()).collect();
        for source in &sources {
            validate(source)?;
        }
        let visible: Vec<&str> = sources
            .into_iter()
            .filter(|source| !source.split('/').any(|part| part.starts_with('.')))
            .collect();
        for folder in folders_of(visible.iter().copied()) {
            taken.insert(folder_index(&folder).to_lowercase());
        }
        let mut entries = Vec::new();
        for source in visible {
            let output = free_output(source, &mut taken);
            entries.push(PageEntry {
                source: source.to_owned(),
                output,
            });
        }
        let mut exact = HashMap::new();
        let mut folded: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            exact.insert(entry.source.clone(), index);
            folded
                .entry(entry.source.to_lowercase())
                .or_default()
                .push(index);
        }
        Ok(Self {
            entries,
            exact,
            folded,
        })
    }

    pub(super) fn entries(&self) -> &[PageEntry] {
        &self.entries
    }

    /// The page at the normalised workspace path `source`; failing an exact
    /// match, the only page that differs by letter case.
    pub(super) fn find(&self, source: &str) -> Option<usize> {
        if let Some(&index) = self.exact.get(source) {
            return Some(index);
        }
        match self.folded.get(&source.to_lowercase())?.as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }
}

fn validate(source: &str) -> Result<(), ExportError> {
    let plain = !source.is_empty()
        && !source.contains('\\')
        && !source.chars().any(char::is_control)
        && source
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if plain {
        Ok(())
    } else {
        Err(ExportError::invalid_argument(format!(
            "{source:?} is not a workspace-relative page path"
        )))
    }
}

/// `notes/a.md` as `notes/a.html`, or the first free `notes/a-2.html`.
fn free_output(source: &str, taken: &mut HashSet<String>) -> String {
    let stem = match source.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.contains('/') => stem,
        _ => source,
    };
    let mut candidate = format!("{stem}.html");
    let mut number = 2;
    while !taken.insert(candidate.to_lowercase()) {
        candidate = format!("{stem}-{number}.html");
        number += 1;
    }
    candidate
}

/// The folders `paths` are in, with every ancestor and the root `""`.
fn folders_of<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut folders = std::collections::BTreeSet::from([String::new()]);
    for path in paths {
        let mut parts: Vec<&str> = path.split('/').collect();
        parts.pop();
        for depth in 1..=parts.len() {
            folders.insert(parts[..depth].join("/"));
        }
    }
    folders.into_iter().collect()
}

/// The generated contents page of `folder` (`""` for the root).
pub(super) fn folder_index(folder: &str) -> String {
    if folder.is_empty() {
        "index.html".to_owned()
    } else {
        format!("{folder}/index.html")
    }
}

/// `../` once per folder `output` is below the site root.
pub(super) fn root_prefix(output: &str) -> String {
    "../".repeat(output.matches('/').count())
}

/// The URL of `to` as written in the page at `from`: both are site-relative
/// output paths. Percent-encoded, relative, never empty.
pub(super) fn href(from: &str, to: &str) -> String {
    let from_dirs: Vec<&str> = from.split('/').collect();
    let from_dirs = &from_dirs[..from_dirs.len() - 1];
    let to_parts: Vec<&str> = to.split('/').collect();
    let common = from_dirs
        .iter()
        .zip(&to_parts[..to_parts.len() - 1])
        .take_while(|(a, b)| a == b)
        .count();
    let mut url = "../".repeat(from_dirs.len() - common);
    url.push_str(&encode_path(&to_parts[common..].join("/")));
    url
}

/// The normalised workspace path `destination` names from a page in
/// `page_dir` (`""` for the root): `.` and `..` are resolved, and `None`
/// comes back for one that leaves the workspace or is absolute.
pub(super) fn resolve_destination(page_dir: &str, destination: &str) -> Option<String> {
    let mut parts: Vec<&str> = page_dir
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    if destination.starts_with('/') {
        return None;
    }
    for part in destination.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The directory of a workspace-relative file path (`""` at the root).
pub(super) fn parent_dir(source: &str) -> &str {
    source.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Percent-encodes every path segment, keeping `/`. Only RFC 3986 unreserved
/// characters stay literal, so CJK, emoji and spaces are all escaped.
pub(super) fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outputs(sources: &[&str]) -> Vec<String> {
        PageMap::new(sources.iter().copied())
            .expect("valid paths")
            .entries()
            .iter()
            .map(|entry| entry.output.clone())
            .collect()
    }

    #[test]
    fn extensions_become_html_and_names_stay_unicode() {
        assert_eq!(
            outputs(&["笔记/我的 笔记 🙂.md", "a.markdown"]),
            ["a.html", "笔记/我的 笔记 🙂.html"]
        );
    }

    #[test]
    fn collisions_by_extension_case_and_reserved_names_get_a_number() {
        assert_eq!(
            outputs(&["a.md", "a.markdown", "A.md", "index.md", "404.md"]),
            [
                "404-2.html",
                "A.html",
                "a-2.html",
                "a-3.html",
                "index-2.html"
            ]
        );
    }

    #[test]
    fn hidden_components_are_left_out_and_bad_paths_refused() {
        assert_eq!(outputs(&[".pica-x/a.md", "b/.c.md", "ok.md"]), ["ok.html"]);
        for bad in ["", "/a.md", "a/../b.md", "a//b.md", "a\\b.md"] {
            assert!(PageMap::new([bad]).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn find_falls_back_to_a_unique_case_variant() {
        let map = PageMap::new(["Notes.md", "x.md", "X.md"]).expect("map");
        assert!(map.find("notes.md").is_some());
        assert!(map.find("x.md").is_some(), "exact match wins");
        assert_eq!(map.find("Nope.md"), None);
        let both = PageMap::new(["x.md", "X.md"]).expect("map");
        assert_eq!(both.find("x.MD"), None, "ambiguous variants do not match");
    }

    #[test]
    fn hrefs_are_relative_and_encoded() {
        assert_eq!(href("a.html", "b/c d.html"), "b/c%20d.html");
        assert_eq!(href("b/c.html", "a.html"), "../a.html");
        assert_eq!(href("b/c.html", "b/d.html"), "d.html");
        assert_eq!(
            href("b/c.html", "e/笔记.html"),
            "../e/%E7%AC%94%E8%AE%B0.html"
        );
        assert_eq!(root_prefix("x/y/z.html"), "../../");
        assert_eq!(root_prefix("z.html"), "");
    }

    #[test]
    fn destinations_resolve_lexically_inside_the_workspace() {
        assert_eq!(
            resolve_destination("a/b", "../c.md").as_deref(),
            Some("a/c.md")
        );
        assert_eq!(
            resolve_destination("", "./x/./y.md").as_deref(),
            Some("x/y.md")
        );
        assert_eq!(resolve_destination("a", "../../x.md"), None);
        assert_eq!(resolve_destination("", "/etc/passwd"), None);
        assert_eq!(parent_dir("a/b/c.md"), "a/b");
        assert_eq!(parent_dir("c.md"), "");
    }
}
