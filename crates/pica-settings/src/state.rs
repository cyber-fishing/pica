//! Application state that is not a preference: the last window frame and the
//! places opened recently. It lives next to the user data, apart from
//! `settings.toml`, and is disposable: a corrupt file loads as empty.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store::write_atomic;
use crate::versioned::{Versioned, read_versioned};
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
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    version: u32,
    /// Set when the file on disk was written by a newer Pica or is corrupt:
    /// it is never silently replaced, preserving newer schemas and broken bytes.
    #[serde(skip)]
    keep_file: bool,
    /// The last window frame, if one was recorded.
    pub window: Option<WindowFrame>,
    recents: Vec<RecentEntry>,
    /// User-pinned workspace folders shown first in the Launcher & tray menu.
    #[serde(default)]
    pinned_workspaces: Vec<PathBuf>,
    /// Per-workspace user-pinned/starred relative Markdown paths shown at the top
    /// of the Files sidebar and Quick Open.
    #[serde(default)]
    pinned_notes: BTreeMap<PathBuf, Vec<String>>,
}

impl PartialEq for AppState {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
            && self.window == other.window
            && self.recents == other.recents
            && self.pinned_workspaces == other.pinned_workspaces
            && self.pinned_notes == other.pinned_notes
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            keep_file: false,
            window: None,
            recents: Vec::new(),
            pinned_workspaces: Vec::new(),
            pinned_notes: BTreeMap::new(),
        }
    }
}

/// The platform file holding the [`AppState`].
#[must_use]
pub fn user_state_path() -> PathBuf {
    user_data_dir().join("state.toml")
}

impl AppState {
    /// Loads `path`. A missing or older-schema file yields an empty state; a
    /// corrupt or newer-schema file also loads empty in memory while locking
    /// [`save`] so existing bytes on disk are never silently overwritten.
    /// Recent places that are not absolute paths are dropped: they would be
    /// looked up against whatever directory Pica started in.
    ///
    /// [`save`]: Self::save
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let input = match read_versioned(path, STATE_VERSION) {
            Versioned::Current(input) => input,
            Versioned::Newer | Versioned::Corrupt => {
                return Self {
                    keep_file: true,
                    ..Self::default()
                };
            }
            Versioned::Missing | Versioned::Older(_) => return Self::default(),
        };
        let Ok(mut state) = toml::from_str::<Self>(&input) else {
            return Self {
                keep_file: true,
                ..Self::default()
            };
        };
        state.recents.retain(|entry| entry.path.is_absolute());
        state.recents.truncate(RECENT_LIMIT);
        state.pinned_workspaces.retain(|path| path.is_absolute());
        state.pinned_notes.retain(|root, notes| {
            notes.retain(|rel| !rel.trim().is_empty());
            root.is_absolute() && !notes.is_empty()
        });
        state
    }

    /// Atomically writes the state to `path`, unless the file there came from
    /// a newer Pica or is corrupt on disk.
    ///
    /// # Errors
    ///
    /// Returns a serialization or I/O error; the old file is untouched.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        if self.keep_file || is_protected_state_file(path) {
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

    /// The most recent existing workspace folder (ignoring standalone recent files).
    #[must_use]
    pub fn last_existing_workspace(&self) -> Option<&RecentEntry> {
        self.recents
            .iter()
            .find(|entry| entry.kind == RecentKind::Folder && entry.path.is_dir())
    }

    /// All recent workspace folders, newest first.
    pub fn recent_workspaces(&self) -> impl Iterator<Item = &RecentEntry> {
        self.recents
            .iter()
            .filter(|entry| entry.kind == RecentKind::Folder)
    }

    /// All recent standalone files, newest first.
    pub fn recent_files(&self) -> impl Iterator<Item = &RecentEntry> {
        self.recents
            .iter()
            .filter(|entry| entry.kind == RecentKind::File)
    }

    /// Pinned workspace folders in user-pinned order.
    #[must_use]
    pub fn pinned_workspaces(&self) -> &[PathBuf] {
        &self.pinned_workspaces
    }

    /// Returns whether `path` is pinned as a favorite workspace.
    #[must_use]
    pub fn is_workspace_pinned(&self, path: &Path) -> bool {
        self.pinned_workspaces.iter().any(|p| p == path)
    }

    /// Toggles pin state for workspace folder `path`; returns the new pinned state.
    pub fn toggle_pinned_workspace(&mut self, path: PathBuf) -> bool {
        if path.to_str().is_none() || !path.is_absolute() {
            return false;
        }
        if let Some(pos) = self.pinned_workspaces.iter().position(|p| p == &path) {
            self.pinned_workspaces.remove(pos);
            false
        } else {
            self.pinned_workspaces.push(path);
            true
        }
    }

    /// Starred/pinned note relative paths for `workspace_root`.
    #[must_use]
    pub fn pinned_notes(&self, workspace_root: &Path) -> &[String] {
        self.pinned_notes
            .get(workspace_root)
            .map_or(&[], Vec::as_slice)
    }

    /// Returns whether `rel` is starred in `workspace_root`.
    #[must_use]
    pub fn is_note_pinned(&self, workspace_root: &Path, rel: &str) -> bool {
        self.pinned_notes(workspace_root)
            .iter()
            .any(|item| item == rel)
    }

    /// Toggles star state for note `rel` in `workspace_root`; returns the new starred state.
    pub fn toggle_pinned_note(&mut self, workspace_root: &Path, rel: &str) -> bool {
        if !workspace_root.is_absolute() || workspace_root.to_str().is_none() || rel.is_empty() {
            return false;
        }
        let list = self
            .pinned_notes
            .entry(workspace_root.to_path_buf())
            .or_default();
        if let Some(pos) = list.iter().position(|item| item == rel) {
            list.remove(pos);
            if list.is_empty() {
                self.pinned_notes.remove(workspace_root);
            }
            false
        } else {
            list.insert(0, rel.to_owned());
            true
        }
    }

    /// Updates a starred note's relative path when renamed or moved within a workspace.
    pub fn rename_pinned_note(&mut self, workspace_root: &Path, old_rel: &str, new_rel: &str) {
        if let Some(list) = self.pinned_notes.get_mut(workspace_root) {
            for item in list.iter_mut() {
                if item == old_rel {
                    *item = new_rel.to_owned();
                }
            }
            let mut seen = std::collections::HashSet::new();
            list.retain(|item| seen.insert(item.clone()));
        }
    }

    /// Removes a deleted note from a workspace's starred list.
    pub fn remove_pinned_note(&mut self, workspace_root: &Path, rel: &str) {
        if let Some(list) = self.pinned_notes.get_mut(workspace_root) {
            list.retain(|item| item != rel);
            if list.is_empty() {
                self.pinned_notes.remove(workspace_root);
            }
        }
    }
}

fn is_protected_state_file(path: &Path) -> bool {
    match read_versioned(path, STATE_VERSION) {
        Versioned::Newer | Versioned::Corrupt => true,
        Versioned::Current(raw) => toml::from_str::<AppState>(&raw).is_err(),
        Versioned::Missing | Versioned::Older(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Rect, WindowMode};

    fn abs(rel: &str) -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(format!("C:\\{}", rel.replace('/', "\\")))
        }
        #[cfg(not(windows))]
        {
            PathBuf::from(format!("/{rel}"))
        }
    }

    fn folder(rel: &str) -> (PathBuf, RecentKind) {
        (abs(rel), RecentKind::Folder)
    }

    #[test]
    fn recents_are_newest_first_without_duplicates_and_capped() {
        let mut state = AppState::default();
        for index in 0..(RECENT_LIMIT + 3) {
            let (path, kind) = folder(&format!("notes/笔记 {index} 🙂"));
            state.push_recent(path, kind);
        }
        let (again, kind) = folder("notes/笔记 5 🙂");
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
        let (a, kind) = folder("a");
        state.push_recent(a.clone(), kind);
        let (b, kind) = folder("b");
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
        state.push_recent(abs("notes/my docs"), RecentKind::Folder);
        state.push_recent(abs("notes/日记.md"), RecentKind::File);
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
        state.push_recent(abs("notes"), RecentKind::Folder);
        state.save(&path).expect("save is a no-op");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), newer);
    }

    #[test]
    fn a_corrupt_state_file_is_never_overwritten() {
        let directory = tempfile::tempdir().expect("tempdir");
        for corrupt in ["recents = [[[", "version = 1\nrecents = 42\n"] {
            let path = directory.path().join("state.toml");
            std::fs::write(&path, corrupt).expect("write");
            let mut state = AppState::load(&path);
            assert_eq!(state, AppState::default());
            state.push_recent(abs("notes"), RecentKind::Folder);
            state.save(&path).expect("corrupt save must be a no-op");
            assert_eq!(std::fs::read_to_string(&path).expect("read"), corrupt);
            let mut fresh = AppState::default();
            fresh.push_recent(abs("other"), RecentKind::Folder);
            fresh.save(&path).expect("fresh save must not clobber");
            assert_eq!(std::fs::read_to_string(&path).expect("read"), corrupt);
        }
    }

    #[test]
    fn relative_recents_are_dropped_on_load_and_refused_on_push() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("state.toml");
        let abs_dir = abs("abs/日记");
        let abs_toml = abs_dir.to_string_lossy().replace('\\', "\\\\");
        std::fs::write(
            &path,
            format!(
                "version = 1\n[[recents]]\npath = \"relative/笔记\"\nkind = \"folder\"\n\n[[recents]]\npath = \"{abs_toml}\"\nkind = \"folder\"\n"
            ),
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
