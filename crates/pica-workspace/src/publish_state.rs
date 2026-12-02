//! Reading and atomically replacing the workspace's `.pica-publish/state.json`.
//!
//! The file belongs to the publish adapter layer (`pica-publish`), which owns
//! its format. The workspace only guarantees the location is sandboxed and the
//! write is atomic, and that the folder is never part of the tree, an export or
//! a publish: names starting with `.pica-` are hidden like `.pica-site.toml`.

use std::path::{Path, PathBuf};

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::session::WorkspaceSession;

/// The workspace folder that holds publish settings and results.
pub const PUBLISH_STATE_DIR: &str = ".pica-publish";

/// The state file, relative to the workspace root.
pub const PUBLISH_STATE_FILE: &str = ".pica-publish/state.json";

/// The largest state file that is read, so that a damaged file cannot exhaust
/// memory.
pub const MAX_PUBLISH_STATE_BYTES: u64 = 4 * 1024 * 1024;

impl WorkspaceSession {
    fn publish_state_path(&self) -> Result<PathBuf, WorkspaceError> {
        self.checked_real(&self.resolve(PUBLISH_STATE_FILE)?)
    }

    /// The text of `.pica-publish/state.json`, or `None` when it does not exist.
    ///
    /// # Errors
    ///
    /// A sandbox error when the folder is a link out of the workspace,
    /// [`WorkspaceError::InvalidPath`] when the file is larger than
    /// [`MAX_PUBLISH_STATE_BYTES`], and I/O errors.
    pub fn read_publish_state(&self) -> Result<Option<String>, WorkspaceError> {
        let shown = Path::new(PUBLISH_STATE_FILE);
        let real = self.publish_state_path()?;
        let io = |error| WorkspaceError::from_io(shown, error);
        match std::fs::metadata(&real) {
            Ok(meta) if meta.len() > MAX_PUBLISH_STATE_BYTES => {
                return Err(WorkspaceError::InvalidPath {
                    path: shown.to_path_buf(),
                    reason: "publish state is too large",
                });
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io(error)),
        }
        std::fs::read_to_string(&real).map(Some).map_err(io)
    }

    /// Replaces `.pica-publish/state.json` with `text`, atomically, creating
    /// the folder when needed.
    ///
    /// # Errors
    ///
    /// Sandbox, read-only and I/O errors; the old file stays on failure.
    pub fn write_publish_state(&self, text: &str) -> Result<(), WorkspaceError> {
        let shown = Path::new(PUBLISH_STATE_FILE);
        let real = self.publish_state_path()?;
        if let Some(directory) = real.parent() {
            std::fs::create_dir_all(directory)
                .map_err(|error| WorkspaceError::from_io(shown, error))?;
        }
        // The folder now exists: check again that no link leads out of the root.
        let real = self.publish_state_path()?;
        write_atomic(&real, text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::WorkspaceConfig;

    fn session(root: &Path) -> WorkspaceSession {
        WorkspaceSession::open(root, WorkspaceConfig::default()).expect("workspace")
    }

    #[test]
    fn a_missing_file_reads_as_none_and_a_write_creates_the_folder() {
        let root = tempfile::tempdir().expect("root");
        let session = session(root.path());
        assert_eq!(session.read_publish_state().expect("read"), None);
        session.write_publish_state("{\"版本\":1}").expect("write");
        assert_eq!(
            session.read_publish_state().expect("read"),
            Some("{\"版本\":1}".to_owned())
        );
        session.write_publish_state("{}").expect("replace");
        assert_eq!(
            session.read_publish_state().expect("read"),
            Some("{}".to_owned())
        );
    }

    #[test]
    fn the_state_folder_is_not_part_of_the_tree() {
        let root = tempfile::tempdir().expect("root");
        std::fs::write(root.path().join("笔记 🙂.md"), "# Note\r\n").expect("note");
        let session = session(root.path());
        session.write_publish_state("{}").expect("write");
        let listed = session.listed_files().expect("listed");
        assert!(
            listed
                .iter()
                .all(|path| !path.to_string().contains(".pica-publish"))
        );
        assert_eq!(listed.len(), 1);
    }

    #[test]
    fn an_oversized_state_file_is_refused() {
        let root = tempfile::tempdir().expect("root");
        let session = session(root.path());
        session.write_publish_state("{}").expect("write");
        let file = std::fs::File::options()
            .write(true)
            .open(root.path().join(PUBLISH_STATE_FILE))
            .expect("open");
        file.set_len(MAX_PUBLISH_STATE_BYTES + 1).expect("grow");
        assert!(matches!(
            session.read_publish_state(),
            Err(WorkspaceError::InvalidPath { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_state_folder_that_links_out_of_the_workspace_is_refused() {
        let root = tempfile::tempdir().expect("root");
        let outside = tempfile::tempdir().expect("outside");
        std::os::unix::fs::symlink(outside.path(), root.path().join(PUBLISH_STATE_DIR))
            .expect("link");
        let session = session(root.path());
        assert!(session.write_publish_state("{}").is_err());
        assert!(session.read_publish_state().is_err());
        assert!(!outside.path().join("state.json").exists());
    }
}
