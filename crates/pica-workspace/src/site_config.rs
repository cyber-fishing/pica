//! Reading and atomically rewriting the workspace's `.pica-site.toml`.
//!
//! A write checks that the file still holds what the caller read, so an edit
//! made elsewhere in between is never overwritten silently. Edits keep the
//! user's comments: only the `hidden` list is rewritten.

use std::io::Read as _;
use std::path::Path;

use pica_buffer::Rope;
use pica_markdown::SyntaxTree;

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::WorkspaceSession;
use crate::site_visibility::{PageVisibility, SiteVisibility, page_front_matter_visibility};

/// The workspace file that lists the documents the website leaves out.
pub const SITE_CONFIG_FILE: &str = ".pica-site.toml";

/// How much of a page is read to find its front matter, which must open the
/// file.
const FRONT_MATTER_PROBE: u64 = 16 * 1024;

/// The list as read, with the text it came from, so that a later write can
/// tell whether the file changed in between.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SiteConfigSnapshot {
    text: Option<String>,
    /// The parsed list; empty when the file is absent.
    pub visibility: SiteVisibility,
}

impl WorkspaceSession {
    fn site_config_path(&self) -> Result<std::path::PathBuf, WorkspaceError> {
        self.checked_real(&self.resolve(SITE_CONFIG_FILE)?)
    }

    /// The visibility list of the workspace and the text it was read from.
    ///
    /// # Errors
    ///
    /// [`WorkspaceError::InvalidSiteConfig`] when the file is corrupt or has a
    /// shape Pica does not know, so that a site is never published as if
    /// nothing were hidden; sandbox and I/O errors otherwise.
    pub fn site_config(&self) -> Result<SiteConfigSnapshot, WorkspaceError> {
        let shown = Path::new(SITE_CONFIG_FILE);
        let text = match std::fs::read_to_string(self.site_config_path()?) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(WorkspaceError::from_io(shown, error)),
        };
        let visibility = match &text {
            Some(text) => {
                SiteVisibility::parse(text).map_err(|error| WorkspaceError::InvalidSiteConfig {
                    path: shown.to_path_buf(),
                    reason: error.to_string(),
                })?
            }
            None => SiteVisibility::default(),
        };
        Ok(SiteConfigSnapshot { text, visibility })
    }

    /// The visibility list of the workspace: empty when `.pica-site.toml` is
    /// absent.
    ///
    /// # Errors
    ///
    /// As [`site_config`](Self::site_config).
    pub fn site_visibility(&self) -> Result<SiteVisibility, WorkspaceError> {
        Ok(self.site_config()?.visibility)
    }

    /// Replaces the list with `visibility`, atomically, if the file still
    /// holds what `base` was read from. Comments and formatting around the
    /// `hidden` list are kept. Documents are not touched.
    ///
    /// # Errors
    ///
    /// [`WorkspaceError::SiteConfigChanged`] when the file changed since
    /// `base`; the old file stays. Sandbox, read-only and I/O errors.
    pub fn save_site_visibility(
        &self,
        base: &SiteConfigSnapshot,
        visibility: &SiteVisibility,
    ) -> Result<(), WorkspaceError> {
        let shown = Path::new(SITE_CONFIG_FILE);
        let real = self.site_config_path()?;
        let current = match std::fs::read_to_string(&real) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(WorkspaceError::from_io(shown, error)),
        };
        if current != base.text {
            return Err(WorkspaceError::SiteConfigChanged {
                path: shown.to_path_buf(),
            });
        }
        let text = match &base.text {
            Some(existing) => visibility.edit_toml(existing).map_err(|error| {
                WorkspaceError::InvalidSiteConfig {
                    path: shown.to_path_buf(),
                    reason: error.to_string(),
                }
            })?,
            None => visibility.to_toml(),
        };
        write_atomic(&real, text.as_bytes())
    }

    /// Whether the front matter of the page `path` on disk keeps it off the
    /// site, clearly or not: `false` for a page that cannot be read. Only the
    /// start of the file is read.
    #[must_use]
    pub fn front_matter_visibility(&self, path: &WorkspacePath) -> PageVisibility {
        let Ok(real) = self.checked_real(path) else {
            return PageVisibility::Published;
        };
        let mut head = Vec::new();
        let read = std::fs::File::open(real)
            .and_then(|file| file.take(FRONT_MATTER_PROBE).read_to_end(&mut head));
        if read.is_err() {
            return PageVisibility::Published;
        }
        let body = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&head);
        if !body.starts_with(b"---") && !body.starts_with(b"+++") {
            return PageVisibility::Published;
        }
        let source = Rope::from(String::from_utf8_lossy(body).as_ref());
        let tree = SyntaxTree::parse(&source, self.config().dialect);
        page_front_matter_visibility(&tree, &source)
    }

    /// Whether the front matter of the page `path` keeps it off the site.
    #[must_use]
    pub fn front_matter_hides(&self, path: &WorkspacePath) -> bool {
        self.front_matter_visibility(path).is_hidden()
    }

    /// Hides or shows one document or folder and writes the result. A change
    /// made to the file meanwhile is picked up and the edit applied to it once
    /// more.
    ///
    /// # Errors
    ///
    /// The errors of [`site_config`](Self::site_config) (a corrupt file is
    /// never overwritten) and of
    /// [`save_site_visibility`](Self::save_site_visibility); a second
    /// conflict is reported as [`WorkspaceError::SiteConfigChanged`].
    pub fn set_site_hidden(
        &self,
        path: &WorkspacePath,
        is_folder: bool,
        hidden: bool,
    ) -> Result<SiteVisibility, WorkspaceError> {
        let mut attempt = 0;
        loop {
            let base = self.site_config()?;
            let mut visibility = base.visibility.clone();
            if is_folder {
                visibility.set_folder_hidden(path.as_str(), hidden);
            } else {
                visibility.set_file_hidden(path.as_str(), hidden);
            }
            match self.save_site_visibility(&base, &visibility) {
                Err(WorkspaceError::SiteConfigChanged { .. }) if attempt == 0 => attempt += 1,
                other => return other.map(|()| visibility),
            }
        }
    }

    /// Before `from` moves to `to`: lists the new path next to the old one, so
    /// that a hidden document or folder is never public, not even between the
    /// move and the cleanup. A document moved out of a hidden folder is listed
    /// under its new path. Returns `true` when the list was changed; a corrupt
    /// or absent file has nothing to protect.
    pub(crate) fn protect_site_move(
        &self,
        from: &WorkspacePath,
        to: &WorkspacePath,
        is_dir: bool,
    ) -> Result<bool, WorkspaceError> {
        let base = match self.site_config() {
            Ok(base) if base.text.is_some() => base,
            Ok(_) | Err(WorkspaceError::InvalidSiteConfig { .. }) => return Ok(false),
            Err(error) => return Err(error),
        };
        let moved = moved_list(&base.visibility, from, to, is_dir);
        let both = base.visibility.merged(&moved);
        if both == base.visibility {
            return Ok(false);
        }
        self.save_site_visibility(&base, &both)?;
        Ok(true)
    }

    /// After the move: drops the entries of the old path. Best effort; a stale
    /// entry only names nothing and is reported as unmatched.
    pub(crate) fn finish_site_move(&self, from: &WorkspacePath, to: &WorkspacePath, is_dir: bool) {
        let Ok(base) = self.site_config() else {
            return;
        };
        let moved = moved_list(&base.visibility, from, to, is_dir);
        if moved != base.visibility {
            let _ = self.save_site_visibility(&base, &moved);
        }
    }
}

/// The list once `from` moved to `to`.
fn moved_list(
    list: &SiteVisibility,
    from: &WorkspacePath,
    to: &WorkspacePath,
    is_dir: bool,
) -> SiteVisibility {
    let mut moved = list.rebased(from.as_str(), to.as_str());
    if list.is_hidden(from.as_str()) && !moved.is_hidden(to.as_str()) {
        if is_dir {
            moved.set_folder_hidden(to.as_str(), true);
        } else {
            moved.set_file_hidden(to.as_str(), true);
        }
    }
    moved
}

#[cfg(test)]
#[path = "site_config_tests.rs"]
mod tests;
