//! Reading and atomically replacing the workspace's `.pica-publish/state.json`.
//!
//! The file belongs to the publish adapter layer (`pica-publish`), which owns
//! its format. The workspace only guarantees the location is sandboxed and the
//! write is atomic, and that the folder is never part of the tree, an export or
//! a publish: names starting with `.pica-` are hidden like `.pica-site.toml`.
//!
//! Neither the folder nor the file may be a symbolic link, even one that stays
//! inside the workspace: a committed `state.json -> ../README.md` would
//! otherwise make the first publish replace the README.

use std::fs::{File, Metadata};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::registry::file_id;
use crate::session::WorkspaceSession;

/// The workspace folder that holds publish settings and results.
pub const PUBLISH_STATE_DIR: &str = ".pica-publish";

/// The state file, relative to the workspace root.
pub const PUBLISH_STATE_FILE: &str = ".pica-publish/state.json";

/// The largest state file that is read, so that a damaged file cannot exhaust
/// memory.
pub const MAX_PUBLISH_STATE_BYTES: u64 = 4 * 1024 * 1024;

fn refused(shown: &str, reason: &'static str) -> WorkspaceError {
    WorkspaceError::InvalidPath {
        path: PathBuf::from(shown),
        reason,
    }
}

/// The entry's own metadata (a link is not followed), `None` when it is absent.
fn entry_metadata(entry: &Path, shown: &str) -> Result<Option<Metadata>, WorkspaceError> {
    match std::fs::symlink_metadata(entry) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(WorkspaceError::from_io(Path::new(shown), error)),
    }
}

impl WorkspaceSession {
    /// The state folder's entry, `None` when it does not exist yet.
    fn publish_state_dir(&self) -> Result<Option<PathBuf>, WorkspaceError> {
        let entry = self.checked_entry(&self.resolve(PUBLISH_STATE_DIR)?)?;
        match entry_metadata(&entry, PUBLISH_STATE_DIR)? {
            None => Ok(None),
            Some(metadata) if metadata.is_dir() => Ok(Some(entry)),
            Some(_) => Err(refused(
                PUBLISH_STATE_DIR,
                "the publish state folder is not a plain folder",
            )),
        }
    }

    /// The state file's entry and its metadata when it exists; a link or
    /// anything but a regular file is refused.
    fn publish_state_entry(&self) -> Result<(PathBuf, Option<Metadata>), WorkspaceError> {
        let entry = self.checked_entry(&self.resolve(PUBLISH_STATE_FILE)?)?;
        match entry_metadata(&entry, PUBLISH_STATE_FILE)? {
            Some(metadata) if !metadata.is_file() => Err(refused(
                PUBLISH_STATE_FILE,
                "the publish state is not a regular file",
            )),
            metadata => Ok((entry, metadata)),
        }
    }

    /// The text of `.pica-publish/state.json`, or `None` when it does not exist.
    ///
    /// # Errors
    ///
    /// A sandbox error when the folder leads out of the workspace,
    /// [`WorkspaceError::InvalidPath`] when the folder or the file is a link or
    /// not a plain folder and file, when the file changed while it was opened,
    /// or when it is larger than [`MAX_PUBLISH_STATE_BYTES`]; I/O errors.
    pub fn read_publish_state(&self) -> Result<Option<String>, WorkspaceError> {
        let shown = Path::new(PUBLISH_STATE_FILE);
        let io = |error| WorkspaceError::from_io(shown, error);
        if self.publish_state_dir()?.is_none() {
            return Ok(None);
        }
        let (entry, Some(checked)) = self.publish_state_entry()? else {
            return Ok(None);
        };
        let file = File::open(&entry).map_err(io)?;
        let opened = file.metadata().map_err(io)?;
        if !opened.is_file() || file_id(&opened) != file_id(&checked) {
            return Err(refused(
                PUBLISH_STATE_FILE,
                "the publish state changed while opened",
            ));
        }
        let mut bytes = Vec::new();
        file.take(MAX_PUBLISH_STATE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if bytes.len() as u64 > MAX_PUBLISH_STATE_BYTES {
            return Err(refused(PUBLISH_STATE_FILE, "publish state is too large"));
        }
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| refused(PUBLISH_STATE_FILE, "publish state is not UTF-8"))
    }

    /// Replaces `.pica-publish/state.json` with `text`, atomically, creating
    /// the folder when needed.
    ///
    /// # Errors
    ///
    /// The refusals of [`WorkspaceSession::read_publish_state`], read-only and
    /// I/O errors; the old file stays on failure.
    pub fn write_publish_state(&self, text: &str) -> Result<(), WorkspaceError> {
        if self.publish_state_dir()?.is_none() {
            let folder = self.checked_entry(&self.resolve(PUBLISH_STATE_DIR)?)?;
            match std::fs::create_dir(&folder) {
                Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                    return Err(WorkspaceError::from_io(Path::new(PUBLISH_STATE_DIR), error));
                }
                _ => {}
            }
        }
        // Check again now that the folder exists: no link may have appeared.
        self.publish_state_dir()?;
        let (entry, _) = self.publish_state_entry()?;
        write_atomic(&entry, text.as_bytes())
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
    fn a_state_file_that_links_to_a_workspace_note_is_refused_and_the_note_kept() {
        let root = tempfile::tempdir().expect("root");
        let note = root.path().join("读我 🙂.md");
        std::fs::write(&note, "# Notes\r\n").expect("note");
        std::fs::create_dir(root.path().join(PUBLISH_STATE_DIR)).expect("folder");
        std::os::unix::fs::symlink("../读我 🙂.md", root.path().join(PUBLISH_STATE_FILE))
            .expect("link");
        let session = session(root.path());
        assert!(matches!(
            session.write_publish_state("{}"),
            Err(WorkspaceError::InvalidPath { .. })
        ));
        assert!(matches!(
            session.read_publish_state(),
            Err(WorkspaceError::InvalidPath { .. })
        ));
        assert_eq!(std::fs::read_to_string(&note).expect("kept"), "# Notes\r\n");
        assert!(
            std::fs::symlink_metadata(root.path().join(PUBLISH_STATE_FILE))
                .expect("the link stays")
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_state_folder_that_links_to_a_workspace_folder_is_refused() {
        let root = tempfile::tempdir().expect("root");
        let docs = root.path().join("文档 docs");
        std::fs::create_dir(&docs).expect("docs");
        std::fs::write(docs.join("state.json"), "user data").expect("user file");
        std::os::unix::fs::symlink("文档 docs", root.path().join(PUBLISH_STATE_DIR)).expect("link");
        let session = session(root.path());
        assert!(session.write_publish_state("{}").is_err());
        assert!(session.read_publish_state().is_err());
        assert_eq!(
            std::fs::read_to_string(docs.join("state.json")).expect("kept"),
            "user data"
        );
    }

    #[test]
    fn a_state_file_that_is_not_utf8_is_refused() {
        let root = tempfile::tempdir().expect("root");
        let session = session(root.path());
        session.write_publish_state("{}").expect("write");
        std::fs::write(root.path().join(PUBLISH_STATE_FILE), [0xff, 0xfe]).expect("bytes");
        assert!(matches!(
            session.read_publish_state(),
            Err(WorkspaceError::InvalidPath { .. })
        ));
    }

    #[test]
    fn a_file_in_place_of_the_state_folder_is_refused() {
        let root = tempfile::tempdir().expect("root");
        std::fs::write(root.path().join(PUBLISH_STATE_DIR), "x").expect("file");
        let session = session(root.path());
        assert!(session.read_publish_state().is_err());
        assert!(session.write_publish_state("{}").is_err());
    }

    #[test]
    fn a_folder_in_place_of_the_state_file_is_refused() {
        let root = tempfile::tempdir().expect("root");
        std::fs::create_dir_all(root.path().join(PUBLISH_STATE_FILE)).expect("folder");
        let session = session(root.path());
        assert!(session.read_publish_state().is_err());
        assert!(session.write_publish_state("{}").is_err());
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
