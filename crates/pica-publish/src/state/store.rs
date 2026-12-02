//! Reading and writing the state through the workspace, atomically.

use std::path::{Path, PathBuf};

use pica_workspace::{WorkspaceConfig, WorkspaceError, WorkspaceSession};

use super::model::{PublishState, STATE_VERSION};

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

    /// The state; empty when nothing has been published yet.
    ///
    /// # Errors
    ///
    /// [`StateError::Corrupt`] and [`StateError::UnsupportedVersion`] leave the
    /// file untouched, so a damaged file is never replaced by an empty one
    /// without the caller deciding to; workspace and disk errors.
    pub fn load(&self) -> Result<PublishState, StateError> {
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

    /// Replaces the state on disk, atomically.
    ///
    /// # Errors
    ///
    /// Workspace and disk errors; the old file stays.
    pub fn save(&self, state: &PublishState) -> Result<(), StateError> {
        let session = WorkspaceSession::open(&self.root, self.config)?;
        let text = serde_json::to_string_pretty(state)
            .map_err(|error| StateError::Corrupt(error.to_string()))?;
        session.write_publish_state(&text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use pica_workspace::PUBLISH_STATE_FILE;

    use super::*;
    use crate::values::ConfigValues;

    fn store(root: &Path) -> StateStore {
        StateStore::new(root, WorkspaceConfig::default())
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
    fn state_survives_a_save_and_load_with_cjk_and_emoji_values() {
        let root = tempfile::tempdir().expect("root");
        let store = store(root.path());
        let mut state = PublishState::default();
        let mut values = ConfigValues::new();
        values.set_text("folder", "站点 🌱 docs");
        state.upsert("fake", "我的 站点", &values);
        store.save(&state).expect("save");
        assert_eq!(store.load().expect("load"), state);
        let text = std::fs::read_to_string(root.path().join(PUBLISH_STATE_FILE)).expect("file");
        assert!(text.contains("站点 🌱 docs"));
    }

    #[test]
    fn a_damaged_or_newer_file_is_reported_and_left_alone() {
        let root = tempfile::tempdir().expect("root");
        let store = store(root.path());
        store
            .save(&PublishState::default())
            .expect("create the folder");
        let file = root.path().join(PUBLISH_STATE_FILE);
        std::fs::write(&file, "{ not json").expect("damage");
        assert!(matches!(store.load(), Err(StateError::Corrupt(_))));
        assert_eq!(std::fs::read_to_string(&file).expect("kept"), "{ not json");
        std::fs::write(&file, r#"{"version":99,"targets":[]}"#).expect("newer");
        assert!(matches!(
            store.load(),
            Err(StateError::UnsupportedVersion(99))
        ));
    }
}
