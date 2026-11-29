//! Workspace-relative paths that have passed the sandbox check.

use std::fmt;

/// A normalised path relative to the workspace root: forward slashes, no
/// leading slash, no `.` or `..` components, never empty.
///
/// It can only be obtained from `WorkspaceSession::resolve`, so holding one
/// proves the path was inside the sandbox *when it was resolved*. The file
/// system may change afterwards (for example a directory replaced by a
/// symbolic link), so every operation re-validates the path at use time.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspacePath {
    normalized: String,
}

impl WorkspacePath {
    /// Wraps an already normalised string. Only the sandbox may call this.
    pub(crate) fn from_normalized(normalized: String) -> Self {
        Self { normalized }
    }

    /// Returns the path with forward slashes.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    /// Returns the last component.
    #[must_use]
    pub fn file_name(&self) -> &str {
        self.normalized
            .rsplit('/')
            .next()
            .unwrap_or(&self.normalized)
    }

    /// Whether the file name ends in `.md` or `.markdown` (ASCII case-insensitive).
    #[must_use]
    pub fn is_markdown(&self) -> bool {
        is_markdown_name(self.file_name())
    }

    /// Whether the file name ends in `.pdf` (ASCII case-insensitive).
    #[must_use]
    pub fn is_pdf(&self) -> bool {
        is_pdf_name(self.file_name())
    }

    /// Returns the parent path, or `None` for a top-level entry.
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        self.normalized
            .rsplit_once('/')
            .map(|(parent, _)| Self::from_normalized(parent.to_owned()))
    }

    /// Builds a slash-separated path from this file's directory to `target`.
    /// `None` means the workspace root. The result is unescaped and empty
    /// when the target is the file's own directory.
    #[must_use]
    pub fn relative_path_to(&self, target: Option<&Self>) -> String {
        let mut source = self.components().peekable();
        let mut target = target.into_iter().flat_map(Self::components).peekable();
        // The last source component is the file, so only its parent folders
        // can be removed as a common prefix or turned into `..`.
        let source_dirs = self.normalized.matches('/').count();
        let mut shared = 0;
        while shared < source_dirs && source.peek() == target.peek() {
            source.next();
            target.next();
            shared += 1;
        }
        std::iter::repeat_n("..", source_dirs - shared)
            .chain(target)
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Appends one already validated child name.
    pub(crate) fn join(&self, name: &str) -> Self {
        Self {
            normalized: format!("{}/{name}", self.normalized),
        }
    }

    /// Returns the components, outermost first.
    pub(crate) fn components(&self) -> impl Iterator<Item = &str> {
        self.normalized.split('/')
    }

    /// Replaces the leading `from` prefix with `to`; `None` if `self` is not
    /// `from` or inside it. This is lexical and performs no file-system access.
    #[must_use]
    pub fn rebase(&self, from: &Self, to: &Self) -> Option<Self> {
        if self == from {
            return Some(to.clone());
        }
        let rest = self
            .normalized
            .strip_prefix(from.as_str())?
            .strip_prefix('/')?;
        Some(Self {
            normalized: format!("{}/{rest}", to.as_str()),
        })
    }
}

/// Splits one file name into its stem and a `.md` or `.markdown` extension.
/// Matching is ASCII case-insensitive. An empty stem is returned so entry
/// forms can report a missing file name separately.
#[must_use]
pub fn markdown_name_parts(name: &str) -> Option<(&str, &str)> {
    let (stem, extension) = name.rsplit_once('.')?;
    (extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown"))
        .then_some((stem, extension))
}

pub(crate) fn is_markdown_name(name: &str) -> bool {
    markdown_name_parts(name).is_some_and(|(stem, _)| !stem.is_empty())
}

/// Whether `name` has a PDF extension.
pub(crate) fn is_pdf_name(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(stem, extension)| !stem.is_empty() && extension.eq_ignore_ascii_case("pdf"))
}

impl fmt::Display for WorkspacePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.normalized)
    }
}

#[cfg(test)]
mod tests {
    use super::{WorkspacePath, markdown_name_parts};

    fn path(path: &str) -> WorkspacePath {
        WorkspacePath::from_normalized(path.to_owned())
    }

    #[test]
    fn parent_and_rebase_preserve_utf8_names_and_component_boundaries() {
        assert_eq!(path("笔记/a b.md").parent(), Some(path("笔记")));
        assert_eq!(path("a.md").parent(), None);
        assert_eq!(
            path("目录/子 dir/🙂.md").rebase(&path("目录"), &path("新 目录")),
            Some(path("新 目录/子 dir/🙂.md"))
        );
        assert_eq!(
            path("目录-other/a.md").rebase(&path("目录"), &path("new")),
            None
        );
    }

    #[test]
    fn link_paths_start_in_the_source_directory() {
        let source = path("目录/一层/🙂.md");
        for (target, expected) in [
            ("目录/一层/x.pdf", "x.pdf"),
            ("目录/外层/文档.md", "../外层/文档.md"),
            ("目录/一层", ""),
            ("目录", ".."),
            ("目录-备份/a.md", "../../目录-备份/a.md"),
            ("目录/一层/🙂.md", "🙂.md"),
        ] {
            assert_eq!(source.relative_path_to(Some(&path(target))), expected);
        }
        assert_eq!(source.relative_path_to(None), "../..");
        assert_eq!(path("a.md").relative_path_to(None), "");
    }

    #[test]
    fn resource_extensions_require_a_stem_and_ignore_ascii_case() {
        assert_eq!(
            markdown_name_parts("笔记 🙂.MARKDOWN"),
            Some(("笔记 🙂", "MARKDOWN"))
        );
        assert_eq!(markdown_name_parts(".mD"), Some(("", "mD")));
        assert_eq!(markdown_name_parts("deck.md.pdf"), None);
        assert!(!path(".markDOWN").is_markdown());
        assert!(path("笔记/你好.MD").is_markdown());
        assert!(path("slides/课件 🙂.PDF").is_pdf());
        assert!(path("deck.pdf").is_pdf());
        assert!(!path(".pdf").is_pdf());
        assert!(!path("deck.pdf.md").is_pdf());
        assert!(!path("deck").is_pdf());
    }
}
