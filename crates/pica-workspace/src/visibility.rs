//! The workspace visibility rules: the one place that decides whether an entry
//! is listed. Interactive directory listings may additionally reveal ignored
//! entries without changing the default document set.
//!
//! The tree walker, directory listings and [`crate::WorkspaceSession::is_listed`]
//! all ask [`Visibility::admits`], so they cannot disagree. The rules mirror
//! the `ignore` crate with `require_git(false)`: for every directory from the
//! entry's parent up to the root, `.gitignore` and `.git/info/exclude` are
//! consulted (nearest directory first, `.gitignore` before the exclude file);
//! the first matching glob decides, and a `!negation` whitelists the entry.
//! Without a match, dot-files are hidden unless `show_hidden` is set. `.git`
//! is never listed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::session::WorkspaceConfig;

/// Name of the version-control directory that is never listed.
pub(crate) const GIT_DIR: &str = ".git";

/// Cache paths (`.pica-cache` at any depth) are outside the document set even
/// when hidden files are shown.
pub(crate) fn is_workspace_cache(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).ok().is_some_and(|rel| {
        rel.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|part| part.eq_ignore_ascii_case(crate::WORKSPACE_CACHE_DIR))
        })
    })
}

/// The unified managed media vault (`.pica-assets` at any depth) is hidden from
/// interactive note folders so note directories stay free of image/audio/video clutter.
pub(crate) fn is_managed_media_dir(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).ok().is_some_and(|rel| {
        rel.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|part| part.eq_ignore_ascii_case(crate::MANAGED_MEDIA_DIR))
        })
    })
}

/// Workspace sidecar directories (`.pica-meta`, `.pica-comments` at any depth)
/// are always excluded from document listings, search, and folder tree views,
/// even when hidden files are shown or whitelisted by `.gitignore`.
pub(crate) fn is_sidecar_dir(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).ok().is_some_and(|rel| {
        rel.components().any(|component| {
            component.as_os_str().to_str().is_some_and(|part| {
                part.eq_ignore_ascii_case(crate::SIDECAR_META_DIR)
                    || part.eq_ignore_ascii_case(crate::SIDECAR_COMMENTS_DIR)
            })
        })
    })
}

/// The ignore rules that live in one directory.
struct DirRules {
    ignore: Gitignore,
    exclude: Gitignore,
}

/// The visibility rules of one workspace, with the ignore files read so far.
pub(crate) struct Visibility {
    root: PathBuf,
    show_hidden: bool,
    respect_gitignore: bool,
    show_gitignored: bool,
    rules: Mutex<HashMap<PathBuf, Arc<DirRules>>>,
}

impl Visibility {
    /// The rules of the workspace at the canonical `root`.
    pub(crate) fn new(root: &Path, config: &WorkspaceConfig) -> Self {
        Self {
            root: root.to_path_buf(),
            show_hidden: config.show_hidden,
            respect_gitignore: config.respect_gitignore,
            show_gitignored: false,
            rules: Mutex::new(HashMap::new()),
        }
    }

    /// Allows ignored entries in the interactive tree without disabling the
    /// hidden-file rules or changing the access-oriented [`Visibility`]
    /// instances used elsewhere. Explicit ignore negations keep their meaning.
    pub(crate) fn with_gitignored(mut self, show: bool) -> Self {
        self.show_gitignored = show;
        self
    }

    /// Whether the entry at `path` (an absolute path inside the root) is
    /// listed, judged on its own: its ancestors are not examined.
    pub(crate) fn admits(&self, path: &Path, is_dir: bool) -> bool {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        if name == GIT_DIR
            || is_workspace_cache(&self.root, path)
            || is_managed_media_dir(&self.root, path)
            || is_sidecar_dir(&self.root, path)
        {
            return false;
        }
        if self.respect_gitignore {
            match self.verdict(path, is_dir) {
                Match::Ignore(()) if !self.show_gitignored => return false,
                Match::Ignore(()) => {}
                Match::Whitelist(()) => return true,
                Match::None => {}
            }
        }
        self.show_hidden || !name.starts_with('.')
    }

    /// Whether the directory `dir` (absolute, inside the root) and every
    /// directory above it up to the root are listed.
    pub(crate) fn admits_chain(&self, dir: &Path) -> bool {
        let Ok(relative) = dir.strip_prefix(&self.root) else {
            return false;
        };
        let mut current = self.root.clone();
        relative.components().all(|part| {
            current.push(part);
            self.admits(&current, true)
        })
    }

    /// What the ignore files say about `path`.
    fn verdict(&self, path: &Path, is_dir: bool) -> Match<()> {
        let mut ignore = Match::None;
        let mut exclude = Match::None;
        let mut directory = path.parent();
        while let Some(current) = directory.filter(|dir| dir.starts_with(&self.root)) {
            let rules = self.rules_of(current);
            if ignore.is_none() {
                ignore = rules.ignore.matched(path, is_dir).map(|_| ());
            }
            if exclude.is_none() {
                exclude = rules.exclude.matched(path, is_dir).map(|_| ());
            }
            directory = current.parent();
        }
        ignore.or(exclude)
    }

    /// The rules of `dir`, read on first use.
    fn rules_of(&self, dir: &Path) -> Arc<DirRules> {
        let mut cache = self.rules.lock().unwrap_or_else(PoisonError::into_inner);
        cache
            .entry(dir.to_path_buf())
            .or_insert_with(|| {
                Arc::new(DirRules {
                    ignore: read_rules(dir, &dir.join(".gitignore")),
                    exclude: read_rules(dir, &dir.join(GIT_DIR).join("info").join("exclude")),
                })
            })
            .clone()
    }
}

/// Compiles the ignore file `file`, whose patterns are relative to `dir`. A
/// missing file or an unusable pattern yields no rule, as in git itself.
fn read_rules(dir: &Path, file: &Path) -> Gitignore {
    let mut builder = GitignoreBuilder::new(dir);
    if file.is_file() {
        // Partial errors (a malformed glob) skip that line only.
        let _partial = builder.add(file);
    }
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}
