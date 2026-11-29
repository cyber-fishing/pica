//! Reading and atomically rewriting the workspace's `.pica-site.toml`.

use std::io::Read as _;
use std::path::Path;

use pica_buffer::Rope;
use pica_markdown::{DialectFlags, SyntaxTree};

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::WorkspaceSession;
use crate::site_visibility::{SiteVisibility, page_hidden_by_front_matter};

/// How much of a page is read to find its front matter, which must open the
/// file.
const FRONT_MATTER_PROBE: u64 = 16 * 1024;

/// The workspace file that lists the documents the website leaves out.
pub const SITE_CONFIG_FILE: &str = ".pica-site.toml";

impl WorkspaceSession {
    /// The visibility list of the workspace: empty when `.pica-site.toml` is
    /// absent.
    ///
    /// # Errors
    ///
    /// [`WorkspaceError::InvalidSiteConfig`] when the file is corrupt or has a
    /// shape Pica does not know, so that a site is never published as if
    /// nothing were hidden; sandbox and I/O errors otherwise.
    pub fn site_visibility(&self) -> Result<SiteVisibility, WorkspaceError> {
        let shown = Path::new(SITE_CONFIG_FILE);
        let real = self.checked_real(&self.resolve(SITE_CONFIG_FILE)?)?;
        let input = match std::fs::read_to_string(real) {
            Ok(input) => input,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(SiteVisibility::default());
            }
            Err(error) => return Err(WorkspaceError::from_io(shown, error)),
        };
        SiteVisibility::parse(&input).map_err(|error| WorkspaceError::InvalidSiteConfig {
            path: shown.to_path_buf(),
            reason: error.to_string(),
        })
    }

    /// Replaces `.pica-site.toml` with `visibility`, atomically. Documents are
    /// not touched.
    ///
    /// # Errors
    ///
    /// Sandbox, read-only and I/O errors; the old file stays on failure.
    pub fn write_site_visibility(&self, visibility: &SiteVisibility) -> Result<(), WorkspaceError> {
        let real = self.checked_real(&self.resolve(SITE_CONFIG_FILE)?)?;
        write_atomic(&real, visibility.to_toml().as_bytes())
    }

    /// Whether the front matter of the page `path` on disk says
    /// `publish: false` or `draft: true`. Only the start of the file is read; a
    /// page that cannot be read, or whose front matter is missing or malformed,
    /// is not hidden.
    #[must_use]
    pub fn front_matter_hides(&self, path: &WorkspacePath) -> bool {
        let Ok(real) = self.checked_real(path) else {
            return false;
        };
        let mut head = Vec::new();
        let read = std::fs::File::open(real)
            .and_then(|file| file.take(FRONT_MATTER_PROBE).read_to_end(&mut head));
        if read.is_err() {
            return false;
        }
        let source = Rope::from(String::from_utf8_lossy(&head).as_ref());
        let tree = SyntaxTree::parse(&source, DialectFlags::pica());
        page_hidden_by_front_matter(&tree, &source)
    }

    /// Hides or shows one document or folder and writes the result.
    ///
    /// # Errors
    ///
    /// The errors of [`site_visibility`](Self::site_visibility) (a corrupt file
    /// is never overwritten) and of
    /// [`write_site_visibility`](Self::write_site_visibility).
    pub fn set_site_hidden(
        &self,
        path: &WorkspacePath,
        is_folder: bool,
        hidden: bool,
    ) -> Result<SiteVisibility, WorkspaceError> {
        let mut visibility = self.site_visibility()?;
        if is_folder {
            visibility.set_folder_hidden(path.as_str(), hidden);
        } else {
            visibility.set_file_hidden(path.as_str(), hidden);
        }
        self.write_site_visibility(&visibility)?;
        Ok(visibility)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::WorkspaceConfig;

    fn open(dir: &Path) -> WorkspaceSession {
        WorkspaceSession::open(dir, WorkspaceConfig::default()).expect("open")
    }

    #[test]
    fn a_missing_file_hides_nothing_and_toggling_creates_it_atomically() {
        let dir = tempfile::tempdir().expect("dir");
        let session = open(dir.path());
        assert!(session.site_visibility().expect("read").is_empty());
        let page = session.resolve("笔记/草稿 🙂.md").expect("path");
        let after = session.set_site_hidden(&page, false, true).expect("hide");
        assert!(after.is_hidden("笔记/草稿 🙂.md"));
        let text = std::fs::read_to_string(dir.path().join(SITE_CONFIG_FILE)).expect("file");
        assert_eq!(text, "hidden = [\n  \"笔记/草稿 🙂.md\",\n]\n");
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
    fn folders_are_written_with_a_trailing_slash() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir(dir.path().join("私人 文件夹")).expect("folder");
        let session = open(dir.path());
        let folder = session.resolve("私人 文件夹").expect("path");
        session.set_site_hidden(&folder, true, true).expect("hide");
        let text = std::fs::read_to_string(dir.path().join(SITE_CONFIG_FILE)).expect("file");
        assert!(text.contains("\"私人 文件夹/\""), "{text}");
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
        let long = format!("---\ndraft: true\n---\n{}", "字".repeat(40_000));
        std::fs::write(dir.path().join("长.md"), long).expect("c");
        let session = open(dir.path());
        let hides = |name: &str| session.front_matter_hides(&session.resolve(name).expect("path"));
        assert!(hides("草稿 🙂.md"));
        assert!(!hides("正文.md"));
        assert!(
            hides("长.md"),
            "a long body is not read, the front matter is"
        );
        assert!(!hides("不存在.md"));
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
