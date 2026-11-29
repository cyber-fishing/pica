//! Reading and atomically rewriting the workspace's `.pica-site.toml`.
//!
//! A write checks that the file still holds what the caller read, so an edit
//! made elsewhere in between is never overwritten silently. Edits keep the
//! user's comments: only the `hidden` list is rewritten.

use std::io::Read as _;
use std::path::Path;

use pica_buffer::Rope;
use pica_markdown::{DialectFlags, SyntaxTree};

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
        let source = Rope::from(String::from_utf8_lossy(&head).as_ref());
        let tree = SyntaxTree::parse(&source, DialectFlags::pica());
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
mod tests {
    use super::*;
    use crate::session::WorkspaceConfig;

    fn open(dir: &Path) -> WorkspaceSession {
        WorkspaceSession::open(dir, WorkspaceConfig::default()).expect("open")
    }

    fn list(dir: &Path) -> String {
        std::fs::read_to_string(dir.join(SITE_CONFIG_FILE)).expect("list")
    }

    #[test]
    fn a_missing_file_hides_nothing_and_toggling_creates_it_atomically() {
        let dir = tempfile::tempdir().expect("dir");
        let session = open(dir.path());
        assert!(session.site_visibility().expect("read").is_empty());
        let page = session.resolve("笔记/草稿 🙂.md").expect("path");
        let after = session.set_site_hidden(&page, false, true).expect("hide");
        assert!(after.is_hidden("笔记/草稿 🙂.md"));
        assert_eq!(list(dir.path()), "hidden = [\n  \"笔记/草稿 🙂.md\",\n]\n");
        let leftovers = std::fs::read_dir(dir.path())
            .expect("list")
            .filter(|entry| {
                let name = entry.as_ref().expect("entry").file_name();
                name.to_string_lossy().starts_with(".pica-save-")
            })
            .count();
        assert_eq!(leftovers, 0);
        let shown = session.set_site_hidden(&page, false, false).expect("show");
        assert!(shown.is_empty());
    }

    #[test]
    fn toggling_keeps_the_users_comments() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(
            dir.path().join(SITE_CONFIG_FILE),
            "# what stays private\nhidden = [\n  \"a.md\", # draft\n]\n# footer\n",
        )
        .expect("seed");
        let session = open(dir.path());
        let page = session.resolve("笔记 🙂.md").expect("path");
        session.set_site_hidden(&page, false, true).expect("hide");
        let text = list(dir.path());
        for kept in [
            "# what stays private",
            "# draft",
            "# footer",
            "\"a.md\"",
            "\"笔记 🙂.md\"",
        ] {
            assert!(text.contains(kept), "{kept} in {text}");
        }
    }

    #[test]
    fn an_edit_made_elsewhere_is_detected_and_never_overwritten() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [\"a.md\"]\n").expect("seed");
        let session = open(dir.path());
        let base = session.site_config().expect("read");
        std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [\"b.md\"]\n").expect("other");
        let mut mine = base.visibility.clone();
        mine.set_file_hidden("c.md", true);
        assert!(matches!(
            session.save_site_visibility(&base, &mine),
            Err(WorkspaceError::SiteConfigChanged { .. })
        ));
        assert_eq!(list(dir.path()), "hidden = [\"b.md\"]\n");
        let page = session.resolve("c.md").expect("path");
        let merged = session
            .set_site_hidden(&page, false, true)
            .expect("retry reads again");
        assert!(merged.is_hidden("b.md") && merged.is_hidden("c.md"));
    }

    #[test]
    fn a_file_created_meanwhile_is_a_change_too() {
        let dir = tempfile::tempdir().expect("dir");
        let session = open(dir.path());
        let base = session.site_config().expect("read");
        std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [\"x.md\"]\n").expect("other");
        let mut mine = SiteVisibility::default();
        mine.set_file_hidden("c.md", true);
        assert!(session.save_site_visibility(&base, &mine).is_err());
    }

    #[test]
    fn folders_are_written_with_a_trailing_slash() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir(dir.path().join("私人 文件夹")).expect("folder");
        let session = open(dir.path());
        let folder = session.resolve("私人 文件夹").expect("path");
        session.set_site_hidden(&folder, true, true).expect("hide");
        assert!(list(dir.path()).contains("\"私人 文件夹/\""));
    }

    #[test]
    fn a_corrupt_file_is_an_error_and_is_never_overwritten() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join(SITE_CONFIG_FILE);
        std::fs::write(&file, "hidden = [").expect("seed");
        let session = open(dir.path());
        assert!(matches!(
            session.site_visibility(),
            Err(WorkspaceError::InvalidSiteConfig { .. })
        ));
        let page = session.resolve("a.md").expect("path");
        assert!(session.set_site_hidden(&page, false, true).is_err());
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "hidden = [");
    }

    #[test]
    fn an_unknown_shape_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join(SITE_CONFIG_FILE), "show = [\"a.md\"]\n").expect("seed");
        assert!(open(dir.path()).site_visibility().is_err());
    }

    #[test]
    fn the_front_matter_of_a_page_on_disk_is_read_from_its_start() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(
            dir.path().join("草稿 🙂.md"),
            "---\npublish: false\n---\n正文\n",
        )
        .expect("a");
        std::fs::write(dir.path().join("正文.md"), "---\ntitle: 🙂\n---\n正文\n").expect("b");
        std::fs::write(dir.path().join("不清.md"), "---\npublish: maybe\n---\n").expect("c");
        let long = format!("---\ndraft: true\n---\n{}", "字".repeat(40_000));
        std::fs::write(dir.path().join("长.md"), long).expect("d");
        let session = open(dir.path());
        let visibility =
            |name: &str| session.front_matter_visibility(&session.resolve(name).expect("path"));
        assert_eq!(visibility("草稿 🙂.md"), PageVisibility::Hidden);
        assert_eq!(visibility("正文.md"), PageVisibility::Published);
        assert_eq!(visibility("不清.md"), PageVisibility::Unclear);
        assert_eq!(visibility("长.md"), PageVisibility::Hidden);
        assert_eq!(visibility("不存在.md"), PageVisibility::Published);
        assert!(session.front_matter_hides(&session.resolve("不清.md").expect("path")));
    }

    #[test]
    fn moving_a_hidden_document_or_folder_keeps_it_hidden_and_cleans_up() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("私人 夹/深")).expect("dirs");
        std::fs::write(dir.path().join("草稿 🙂.md"), "x").expect("a");
        std::fs::write(dir.path().join("私人 夹/深/b.md"), "x").expect("b");
        std::fs::write(dir.path().join("私人 夹/c.md"), "x").expect("c");
        std::fs::write(
            dir.path().join(SITE_CONFIG_FILE),
            "# keep\nhidden = [\"草稿 🙂.md\", \"私人 夹/深/\"]\n",
        )
        .expect("seed");
        let mut session = open(dir.path());
        let from = session.resolve("草稿 🙂.md").expect("from");
        let to = session.resolve("档案/草稿 🙂 新.md").expect("to");
        session.rename(&from, &to).expect("move file");
        let folder = session.resolve("私人 夹").expect("folder");
        let renamed = session.resolve("归档 夹").expect("renamed");
        session.rename(&folder, &renamed).expect("move folder");
        let after = session.site_visibility().expect("list");
        assert_eq!(
            after.entries().collect::<Vec<_>>(),
            ["归档 夹/深/", "档案/草稿 🙂 新.md"]
        );
        assert!(list(dir.path()).contains("# keep"));
    }

    #[test]
    fn moving_a_document_out_of_a_hidden_folder_keeps_it_hidden() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("私人")).expect("dirs");
        std::fs::write(dir.path().join("私人/秘密 🙂.md"), "x").expect("a");
        std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [\"私人/\"]\n").expect("seed");
        let mut session = open(dir.path());
        let from = session.resolve("私人/秘密 🙂.md").expect("from");
        let to = session.resolve("公开/秘密 🙂.md").expect("to");
        session.rename(&from, &to).expect("move");
        let after = session.site_visibility().expect("list");
        assert!(after.is_hidden("公开/秘密 🙂.md"));
        assert!(after.is_hidden("私人/other.md"));
    }

    #[test]
    fn a_move_without_a_list_or_with_nothing_hidden_writes_no_list() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("a.md"), "x").expect("a");
        let mut session = open(dir.path());
        let (from, to) = (
            session.resolve("a.md").expect("f"),
            session.resolve("b.md").expect("t"),
        );
        session.rename(&from, &to).expect("move");
        assert!(!dir.path().join(SITE_CONFIG_FILE).exists());
    }

    #[test]
    fn a_move_with_a_corrupt_list_still_works() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("a.md"), "x").expect("a");
        std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [").expect("seed");
        let mut session = open(dir.path());
        let (from, to) = (
            session.resolve("a.md").expect("f"),
            session.resolve("b.md").expect("t"),
        );
        session.rename(&from, &to).expect("move");
        assert_eq!(list(dir.path()), "hidden = [");
    }

    #[test]
    fn a_move_is_refused_and_nothing_moves_when_the_list_cannot_be_written() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("草稿 🙂.md"), "x").expect("a");
        let config = dir.path().join(SITE_CONFIG_FILE);
        std::fs::write(&config, "hidden = [\"草稿 🙂.md\"]\n").expect("seed");
        let mut permissions = std::fs::metadata(&config).expect("meta").permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&config, permissions).expect("read-only");
        let mut session = open(dir.path());
        let (from, to) = (
            session.resolve("草稿 🙂.md").expect("f"),
            session.resolve("新.md").expect("t"),
        );
        assert!(matches!(
            session.rename(&from, &to),
            Err(WorkspaceError::ReadOnly { .. })
        ));
        assert!(dir.path().join("草稿 🙂.md").exists() && !dir.path().join("新.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_config_symlinked_outside_the_workspace_is_refused() {
        let outside = tempfile::tempdir().expect("outside");
        let target = outside.path().join("x.toml");
        std::fs::write(&target, "hidden = []\n").expect("seed");
        let dir = tempfile::tempdir().expect("dir");
        std::os::unix::fs::symlink(&target, dir.path().join(SITE_CONFIG_FILE)).expect("link");
        assert!(open(dir.path()).site_visibility().is_err());
    }
}
