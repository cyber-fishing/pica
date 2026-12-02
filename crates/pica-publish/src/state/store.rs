//! Reading and writing the state through the workspace, atomically and one
//! writer at a time.

use std::path::{Path, PathBuf};

use pica_settings::SitePublishRecord;
use pica_workspace::{WorkspaceConfig, WorkspaceError, WorkspaceSession};

use super::legacy;
use super::lock::{hold, workspace_lock};
use super::model::{PublishState, STATE_VERSION, TargetId};

/// The record of earlier versions, relative to the workspace root.
const LEGACY_RECORD: &str = ".pica-publish.toml";

/// Why the state could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    /// The workspace refused the location or the disk failed.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    /// The file is not valid state. It is left as it is.
    #[error("the publish state file is damaged: {0}")]
    Corrupt(String),
    /// The file was written by a newer Pica.
    #[error("the publish state file has version {0}, which this Pica does not know")]
    UnsupportedVersion(u32),
    /// The publish record of an earlier version could not be removed.
    #[error("could not remove {LEGACY_RECORD}: {0}")]
    Legacy(#[source] std::io::Error),
}

/// Where a workspace keeps its [`PublishState`].
#[derive(Clone, Debug)]
pub struct StateStore {
    root: PathBuf,
    config: WorkspaceConfig,
}

impl StateStore {
    /// The store of the workspace at `root`.
    #[must_use]
    pub fn new(root: &Path, config: WorkspaceConfig) -> Self {
        Self {
            root: root.to_path_buf(),
            config,
        }
    }

    /// The state; empty when nothing has been published yet. The destination
    /// an earlier version remembered in `.pica-publish.toml` is moved into the
    /// state the first time it is read.
    ///
    /// # Errors
    ///
    /// [`StateError::Corrupt`] and [`StateError::UnsupportedVersion`] leave the
    /// file untouched, so a damaged file is never replaced by an empty one
    /// without the caller deciding to; workspace and disk errors.
    pub fn load(&self) -> Result<PublishState, StateError> {
        let lock = workspace_lock(&self.root);
        let _held = hold(&lock);
        self.read_current()
    }

    /// Changes the state with `change` and writes it back when it changed,
    /// with no other writer of the workspace in between, so concurrent changes
    /// never lose one another.
    ///
    /// # Errors
    ///
    /// The errors of [`StateStore::load`], then workspace and disk errors;
    /// the old file stays.
    pub fn update<R>(&self, change: impl FnOnce(&mut PublishState) -> R) -> Result<R, StateError> {
        let lock = workspace_lock(&self.root);
        let _held = hold(&lock);
        let mut state = self.read_current()?;
        let before = state.clone();
        let result = change(&mut state);
        if state != before {
            self.write(&state)?;
        }
        Ok(result)
    }

    /// Forgets the target `id` and anything an earlier version remembered,
    /// so that no form is filled with it again. The destination itself is not
    /// touched. Removing a target that is not there is not an error.
    ///
    /// # Errors
    ///
    /// The errors of [`StateStore::update`], and disk errors removing the
    /// earlier version's record.
    pub fn remove(&self, id: &TargetId) -> Result<(), StateError> {
        let lock = workspace_lock(&self.root);
        let _held = hold(&lock);
        let mut state = self.read_current()?;
        state.remove(id);
        self.write(&state)?;
        SitePublishRecord::clear(&self.root).map_err(StateError::Legacy)
    }

    /// The state with any legacy record moved in. Called with the lock held.
    fn read_current(&self) -> Result<PublishState, StateError> {
        let mut state = self.read()?;
        if let Some(record) = SitePublishRecord::load(&self.root) {
            legacy::adopt(&record, &mut state);
            // The record is removed only once the state holds it; until then
            // adopting it again is harmless.
            if self.write(&state).is_ok() {
                let _ = SitePublishRecord::clear(&self.root);
            }
        }
        Ok(state)
    }

    fn read(&self) -> Result<PublishState, StateError> {
        let session = WorkspaceSession::open(&self.root, self.config)?;
        let Some(text) = session.read_publish_state()? else {
            return Ok(PublishState::default());
        };
        let state: PublishState =
            serde_json::from_str(&text).map_err(|error| StateError::Corrupt(error.to_string()))?;
        if state.version() != STATE_VERSION {
            return Err(StateError::UnsupportedVersion(state.version()));
        }
        Ok(state)
    }

    fn write(&self, state: &PublishState) -> Result<(), StateError> {
        let session = WorkspaceSession::open(&self.root, self.config)?;
        let text = serde_json::to_string_pretty(state)
            .map_err(|error| StateError::Corrupt(error.to_string()))?;
        session.write_publish_state(&text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use pica_workspace::PUBLISH_STATE_FILE;

    use super::*;
    use crate::values::ConfigValues;

    const LEGACY: &str = LEGACY_RECORD;

    fn store(root: &Path) -> StateStore {
        StateStore::new(root, WorkspaceConfig::default())
    }

    fn values(folder: &str) -> ConfigValues {
        let mut values = ConfigValues::new();
        values.set_text("folder", folder);
        values
    }

    fn legacy_record(remote: &str) -> String {
        format!(
            "remote = \"{remote}\"\nbranch = \"gh-pages\"\nfolder = \"站点 🌱 docs\"\n\
             title = \"笔记 🙂\"\ndark = false\nstrict = false\npublished_at = 7\n"
        )
    }

    #[test]
    fn nothing_published_loads_as_an_empty_state() {
        let root = tempfile::tempdir().expect("root");
        assert_eq!(
            store(root.path()).load().expect("load"),
            PublishState::default()
        );
    }

    #[test]
    fn an_update_survives_a_load_with_cjk_and_emoji_values() {
        let root = tempfile::tempdir().expect("root");
        let store = store(root.path());
        let id = store
            .update(|state| state.upsert("fake", "我的 站点", &values("站点 🌱 docs")))
            .expect("update");
        let state = store.load().expect("load");
        assert_eq!(state.get(&id).map(|t| t.name.as_str()), Some("我的 站点"));
        let text = std::fs::read_to_string(root.path().join(PUBLISH_STATE_FILE)).expect("file");
        assert!(text.contains("站点 🌱 docs"));
    }

    #[test]
    fn concurrent_updates_keep_every_change() {
        let root = tempfile::tempdir().expect("root");
        let barrier = Arc::new(Barrier::new(6));
        let writers: Vec<_> = (0..6)
            .map(|writer| {
                let (store, barrier) = (store(root.path()), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    barrier.wait();
                    store
                        .update(|state| state.upsert("fake", "t", &values(&format!("{writer} 🙂"))))
                        .expect("update");
                })
            })
            .collect();
        for writer in writers {
            writer.join().expect("writer");
        }
        assert_eq!(store(root.path()).load().expect("load").targets().len(), 6);
    }

    #[test]
    fn a_damaged_or_newer_file_is_reported_and_left_alone() {
        let root = tempfile::tempdir().expect("root");
        let store = store(root.path());
        assert!(store.update(|_| ()).is_ok());
        assert!(
            !root.path().join(PUBLISH_STATE_FILE).exists(),
            "nothing changed"
        );
        std::fs::create_dir(root.path().join(".pica-publish")).expect("folder");
        let file = root.path().join(PUBLISH_STATE_FILE);
        std::fs::write(&file, "{ not json").expect("damage");
        assert!(matches!(store.load(), Err(StateError::Corrupt(_))));
        assert!(matches!(store.update(|_| ()), Err(StateError::Corrupt(_))));
        assert_eq!(std::fs::read_to_string(&file).expect("kept"), "{ not json");
        std::fs::write(&file, r#"{"version":99,"targets":[]}"#).expect("newer");
        assert!(matches!(
            store.load(),
            Err(StateError::UnsupportedVersion(99))
        ));
    }

    #[test]
    fn the_legacy_record_moves_into_the_state_once() {
        let root = tempfile::tempdir().expect("root");
        std::fs::write(
            root.path().join(LEGACY),
            legacy_record("/srv/远端 🙂/site.git"),
        )
        .expect("legacy");
        let store = store(root.path());
        let state = store.load().expect("load");
        assert_eq!(state.targets().len(), 1);
        assert_eq!(
            state.targets()[0].values.text("remote"),
            "/srv/远端 🙂/site.git"
        );
        assert!(!root.path().join(LEGACY).exists(), "moved, not copied");
        store
            .update(|state| {
                let id = state.targets()[0].id.clone();
                state.remove(&id);
            })
            .expect("remove");
        assert!(
            store.load().expect("load").targets().is_empty(),
            "not moved again"
        );
    }

    #[test]
    fn removing_a_target_forgets_it_and_any_earlier_record() {
        let root = tempfile::tempdir().expect("root");
        let store = store(root.path());
        let (kept, gone) = store
            .update(|state| {
                (
                    state.upsert("fake", "留下", &values("a")),
                    state.upsert("fake", "去掉 🙂", &values("b")),
                )
            })
            .expect("update");
        std::fs::write(root.path().join(LEGACY), "not = [toml").expect("unreadable legacy");
        store.remove(&gone).expect("remove");
        store.remove(&gone).expect("removing twice is fine");
        let state = store.load().expect("load");
        assert!(state.get(&gone).is_none());
        assert!(state.get(&kept).is_some());
        assert!(!root.path().join(LEGACY).exists());
        std::fs::create_dir(root.path().join(LEGACY)).expect("a folder in its place");
        assert!(matches!(store.remove(&kept), Err(StateError::Legacy(_))));
    }

    #[test]
    fn a_legacy_record_stays_while_the_state_is_damaged() {
        let root = tempfile::tempdir().expect("root");
        let store = store(root.path());
        std::fs::create_dir(root.path().join(".pica-publish")).expect("folder");
        std::fs::write(root.path().join(PUBLISH_STATE_FILE), "{ damaged").expect("damage");
        std::fs::write(root.path().join(LEGACY), legacy_record("/srv/site.git")).expect("legacy");
        assert!(store.load().is_err());
        assert!(root.path().join(LEGACY).exists());
    }
}
