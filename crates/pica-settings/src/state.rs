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
    /// Set when the file on disk was written by a newer Pica: it is never
    /// replaced, so downgrading and upgrading again loses nothing.
    #[serde(skip)]
    keep_file: bool,
    /// The last window frame, if one was recorded.
    pub window: Option<WindowFrame>,
    recents: Vec<RecentEntry>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            keep_file: false,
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
    /// Loads `path`. A missing, unreadable or corrupt file yields an empty
    /// state, and so does one from a newer Pica, which a later [`save`] then
    /// leaves alone. Recent places that are not absolute paths are dropped:
    /// they would be looked up against whatever directory Pica started in.
    ///
    /// [`save`]: Self::save
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let Ok(input) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let version = toml::from_str::<toml::Table>(&input)
            .ok()
            .and_then(|table| table.get("version")?.as_integer());
        match version {
            Some(version) if version > i64::from(STATE_VERSION) => {
                return Self {
                    keep_file: true,
                    ..Self::default()
                };
            }
            Some(version) if version != i64::from(STATE_VERSION) => return Self::default(),
            _ => {}
        }
        let mut state = toml::from_str::<Self>(&input).unwrap_or_default();
        state.recents.retain(|entry| entry.path.is_absolute());
        state.recents.truncate(RECENT_LIMIT);
        state
    }

    /// Atomically writes the state to `path`, unless the file there came from
    /// a newer Pica.
    ///
    /// # Errors
    ///
    /// Returns a serialization or I/O error; the old file is untouched.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        if self.keep_file {
            return Ok(());
        }
        write_atomic(path, toml::to_string_pretty(self)?.as_bytes())
    }

    /// The recent places, newest first.
    #[must_use]
    pub fn recents(&self) -> &[RecentEntry] {
        &self.recents
    }

    /// Moves `path` to the front, dropping an earlier entry for it and the
    /// oldest entries beyond [`RECENT_LIMIT`]. Paths that are not absolute or cannot
    /// be stored as UTF-8 text are not remembered.
    pub fn push_recent(&mut self, path: PathBuf, kind: RecentKind) {
        if path.to_str().is_none() || !path.is_absolute() {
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
        std::fs::write(&path, "version = 0\n").expect("write");
        assert_eq!(AppState::load(&path), AppState::default());
    }

    #[test]
    fn a_newer_state_file_is_never_overwritten() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("state.toml");
        let newer = "version = 99\nfuture = \"keep\"\n";
        std::fs::write(&path, newer).expect("write");
        let mut state = AppState::load(&path);
        state.push_recent(PathBuf::from("/notes"), RecentKind::Folder);
        state.save(&path).expect("save is a no-op");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), newer);
    }

    #[test]
    fn relative_recents_are_dropped_on_load_and_refused_on_push() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("state.toml");
        std::fs::write(
            &path,
            "version = 1\n[[recents]]\npath = \"relative/笔记\"\nkind = \"folder\"\n\n[[recents]]\npath = \"/abs/日记\"\nkind = \"folder\"\n",
        )
        .expect("write");
        let mut state = AppState::load(&path);
        assert_eq!(state.recents().len(), 1);
        state.push_recent(PathBuf::from("also/relative"), RecentKind::File);
        assert_eq!(state.recents().len(), 1);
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
