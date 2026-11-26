//! Application state that is not a preference: the last window frame and the
//! places opened recently. It lives next to the user data, apart from
//! `settings.toml`, and is disposable: a corrupt file loads as empty.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store::write_atomic;
use crate::{SettingsError, WindowFrame, user_data_dir};

/// How many recent places are remembered.
pub const RECENT_LIMIT: usize = 10;

const STATE_VERSION: u32 = 1;

/// What a recent place is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecentKind {
    /// A workspace folder.
    Folder,
    /// A single file, opened together with its folder.
    File,
}

/// One recently opened place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry {
    /// The canonical absolute path.
    pub path: PathBuf,
    /// Whether it is a folder or a file.
    pub kind: RecentKind,
}

/// The persisted application state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    version: u32,
    /// The last window frame, if one was recorded.
    pub window: Option<WindowFrame>,
    recents: Vec<RecentEntry>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            window: None,
            recents: Vec::new(),
        }
    }
}

/// The platform file holding the [`AppState`].
#[must_use]
pub fn user_state_path() -> PathBuf {
    user_data_dir().join("state.toml")
}

impl AppState {
    /// Loads `path`. A missing, unreadable, corrupt or foreign-version file
    /// yields an empty state; the file is only replaced by the next save.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|input| toml::from_str::<Self>(&input).ok())
            .filter(|state| state.version == STATE_VERSION)
            .map(|mut state| {
                state.recents.truncate(RECENT_LIMIT);
                state
            })
            .unwrap_or_default()
    }

    /// Atomically writes the state to `path`.
    ///
    /// # Errors
    ///
    /// Returns a serialization or I/O error; the old file is untouched.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        write_atomic(path, toml::to_string_pretty(self)?.as_bytes())
    }

    /// The recent places, newest first.
    #[must_use]
    pub fn recents(&self) -> &[RecentEntry] {
        &self.recents
    }

    /// Moves `path` to the front, dropping an earlier entry for it and the
    /// oldest entries beyond [`RECENT_LIMIT`]. Paths that cannot be stored as
    /// UTF-8 text are not remembered.
    pub fn push_recent(&mut self, path: PathBuf, kind: RecentKind) {
        if path.to_str().is_none() {
            return;
        }
        self.recents.retain(|entry| entry.path != path);
        self.recents.insert(0, RecentEntry { path, kind });
        self.recents.truncate(RECENT_LIMIT);
    }

    /// Forgets one place, for example because it no longer exists.
    pub fn forget_recent(&mut self, path: &Path) {
        self.recents.retain(|entry| entry.path != path);
    }

    /// Forgets every recent place.
    pub fn clear_recents(&mut self) {
        self.recents.clear();
    }

    /// The most recent place that still exists on disk.
    #[must_use]
    pub fn last_existing(&self) -> Option<&RecentEntry> {
        self.recents.iter().find(|entry| entry.path.exists())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Rect, WindowMode};

    fn folder(path: &str) -> (PathBuf, RecentKind) {
        (PathBuf::from(path), RecentKind::Folder)
    }

    #[test]
    fn recents_are_newest_first_without_duplicates_and_capped() {
        let mut state = AppState::default();
        for index in 0..(RECENT_LIMIT + 3) {
            let (path, kind) = folder(&format!("/notes/笔记 {index} 🙂"));
            state.push_recent(path, kind);
        }
        let (again, kind) = folder("/notes/笔记 5 🙂");
        state.push_recent(again.clone(), kind);
        assert_eq!(state.recents().len(), RECENT_LIMIT);
        assert_eq!(state.recents()[0].path, again);
        assert_eq!(
            state
                .recents()
                .iter()
                .filter(|entry| entry.path == again)
                .count(),
            1
        );
    }

    #[test]
    fn forget_and_clear_remove_entries() {
        let mut state = AppState::default();
        let (a, kind) = folder("/a");
        state.push_recent(a.clone(), kind);
        let (b, kind) = folder("/b");
        state.push_recent(b, kind);
        state.forget_recent(&a);
        assert_eq!(state.recents().len(), 1);
        state.clear_recents();
        assert!(state.recents().is_empty());
    }

    #[test]
    fn state_round_trips_through_the_atomic_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("nested/state.toml");
        let mut state = AppState::default();
        state.push_recent(PathBuf::from("/notes/my docs"), RecentKind::Folder);
        state.push_recent(PathBuf::from("/notes/日记.md"), RecentKind::File);
        state.window = Some(WindowFrame {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                width: 1200.0,
                height: 800.0,
            },
            mode: WindowMode::Maximized,
        });
        state.save(&path).expect("save");
        assert_eq!(AppState::load(&path), state);
    }

    #[test]
    fn a_corrupt_or_missing_file_loads_empty() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("state.toml");
        assert_eq!(AppState::load(&path), AppState::default());
        std::fs::write(&path, "recents = [[[").expect("write");
        assert_eq!(AppState::load(&path), AppState::default());
        std::fs::write(&path, "version = 99\n").expect("write");
        assert_eq!(AppState::load(&path), AppState::default());
    }

    #[test]
    fn last_existing_skips_vanished_places() {
        let directory = tempfile::tempdir().expect("tempdir");
        let real = directory.path().join("空 格");
        std::fs::create_dir(&real).expect("dir");
        let mut state = AppState::default();
        state.push_recent(real.clone(), RecentKind::Folder);
        state.push_recent(directory.path().join("gone"), RecentKind::Folder);
        assert_eq!(state.last_existing().map(|entry| &entry.path), Some(&real));
    }
}
