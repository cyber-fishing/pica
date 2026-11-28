//! User key-binding overrides, kept in `keybindings.toml` next to
//! `settings.toml` so they are per machine and never part of a workspace.
//!
//! The file maps stable action IDs to GPUI chord strings; an empty chord means
//! "no shortcut". This crate only stores text: which IDs exist and which chords
//! are valid is decided by `pica-ui`, which owns the action registry and GPUI.
//!
//! ```toml
//! version = 1
//!
//! [bindings]
//! "document.export" = "cmd-alt-e"
//! "editor.toggle_projection" = ""
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::store::write_atomic;
use crate::{SettingsError, user_config_path};

const KEYBINDINGS_VERSION: i64 = 1;

/// Why part of the keybindings file was not used. The file itself is never
/// modified by loading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeybindingsIssue {
    /// The file exists but could not be read.
    Unreadable(String),
    /// The file is not valid TOML or has the wrong shape.
    Corrupt(String),
    /// The file was written by an unsupported schema version.
    UnsupportedVersion(String),
    /// One binding's value is not text; it was ignored.
    NotText {
        /// The action ID whose value is malformed.
        id: String,
    },
}

/// The loaded overrides and their optional durable file.
#[derive(Clone, Debug, Default)]
pub struct KeybindingsStore {
    path: Option<PathBuf>,
    entries: BTreeMap<String, String>,
    issues: Vec<KeybindingsIssue>,
    /// The file on disk could not be understood, so the first save keeps a
    /// copy of it instead of silently destroying a hand-edited file.
    backup_before_save: bool,
}

impl KeybindingsStore {
    /// A non-persisting store, useful for isolated UI tests and embedding.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Loads the user's platform keybindings file.
    #[must_use]
    pub fn user() -> Self {
        Self::load(user_keybindings_path())
    }

    /// Loads one explicit file. A missing file is the normal first-run state;
    /// an unusable one yields no overrides and a reported issue.
    #[must_use]
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut store = Self {
            path: Some(path.clone()),
            ..Self::default()
        };
        match std::fs::read_to_string(&path) {
            Ok(input) => store.parse(&input),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                store.issues.push(KeybindingsIssue::Unreadable(format!(
                    "{}: {error}",
                    path.display()
                )));
                store.backup_before_save = true;
            }
        }
        store
    }

    fn parse(&mut self, input: &str) {
        let table = match input.parse::<toml::Table>() {
            Ok(table) => table,
            Err(error) => return self.reject(KeybindingsIssue::Corrupt(error.to_string())),
        };
        match table.get("version") {
            Some(toml::Value::Integer(KEYBINDINGS_VERSION)) => {}
            other => {
                let found = other.map_or_else(|| "missing".to_owned(), ToString::to_string);
                return self.reject(KeybindingsIssue::UnsupportedVersion(found));
            }
        }
        let bindings = match table.get("bindings") {
            None => return,
            Some(toml::Value::Table(bindings)) => bindings,
            Some(_) => {
                return self.reject(KeybindingsIssue::Corrupt(
                    "`bindings` must be a table".to_owned(),
                ));
            }
        };
        for (id, value) in bindings {
            match value {
                toml::Value::String(chord) => {
                    self.entries.insert(id.clone(), chord.clone());
                }
                _ => self
                    .issues
                    .push(KeybindingsIssue::NotText { id: id.clone() }),
            }
        }
    }

    fn reject(&mut self, issue: KeybindingsIssue) {
        self.issues.push(issue);
        self.backup_before_save = true;
    }

    /// The stored chords by action ID, valid or not.
    #[must_use]
    pub fn entries(&self) -> &BTreeMap<String, String> {
        &self.entries
    }

    /// What was wrong with the file when it was loaded.
    #[must_use]
    pub fn issues(&self) -> &[KeybindingsIssue] {
        &self.issues
    }

    /// The file saved to, or `None` for an in-memory store.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Atomically replaces every override. On error the old file and the old
    /// in-memory value stay untouched.
    ///
    /// # Errors
    ///
    /// Returns a serialization or I/O error.
    pub fn replace(&mut self, next: BTreeMap<String, String>) -> Result<(), SettingsError> {
        if let Some(path) = &self.path {
            let encoded = encode(&next)?;
            if self.backup_before_save {
                keep_copy(path)?;
            }
            write_atomic(path, encoded.as_bytes())?;
        }
        self.entries = next;
        self.issues.clear();
        self.backup_before_save = false;
        Ok(())
    }
}

fn encode(entries: &BTreeMap<String, String>) -> Result<String, SettingsError> {
    let mut table = toml::Table::new();
    table.insert(
        "version".to_owned(),
        toml::Value::Integer(KEYBINDINGS_VERSION),
    );
    let bindings = entries
        .iter()
        .map(|(id, chord)| (id.clone(), toml::Value::String(chord.clone())))
        .collect();
    table.insert("bindings".to_owned(), toml::Value::Table(bindings));
    Ok(toml::to_string_pretty(&table)?)
}

/// Copies an unusable file to `<name>.bak` before it is replaced.
fn keep_copy(path: &Path) -> Result<(), SettingsError> {
    if !path.exists() {
        return Ok(());
    }
    let mut backup = path.as_os_str().to_owned();
    backup.push(".bak");
    std::fs::copy(path, &backup)
        .map(drop)
        .map_err(|source| SettingsError::Io {
            action: "keep a copy of",
            path: path.to_path_buf(),
            source,
        })
}

/// The platform file holding user key bindings, beside `settings.toml`.
#[must_use]
pub fn user_keybindings_path() -> PathBuf {
    user_config_path().with_file_name("keybindings.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(id, chord)| ((*id).to_owned(), (*chord).to_owned()))
            .collect()
    }

    #[test]
    fn a_missing_file_is_empty_and_save_round_trips_including_unbound() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("nested/keybindings.toml");
        let mut store = KeybindingsStore::load(&path);
        assert!(store.entries().is_empty() && store.issues().is_empty());
        let next = entries(&[("document.export", "cmd-alt-e"), ("editor.x", "")]);
        store.replace(next.clone()).expect("save");
        let reloaded = KeybindingsStore::load(&path);
        assert_eq!(reloaded.entries(), &next);
        assert!(reloaded.issues().is_empty());
        assert_eq!(
            std::fs::read_dir(path.parent().expect("parent"))
                .expect("directory")
                .count(),
            1,
            "no temporary sibling remains"
        );
    }

    #[test]
    fn unusable_files_load_empty_report_why_and_are_backed_up_by_the_next_save() {
        for (contents, issue) in [
            (
                "not = [toml",
                matches_corrupt as fn(&KeybindingsIssue) -> bool,
            ),
            ("version = 2\n", matches_unsupported),
            ("[bindings]\n", matches_unsupported),
            ("version = 1\nbindings = 3\n", matches_corrupt),
        ] {
            let directory = tempfile::tempdir().expect("tempdir");
            let path = directory.path().join("keybindings.toml");
            std::fs::write(&path, contents).expect("original");
            let mut store = KeybindingsStore::load(&path);
            assert!(store.entries().is_empty());
            assert!(store.issues().iter().all(issue) && !store.issues().is_empty());
            assert_eq!(std::fs::read_to_string(&path).expect("kept"), contents);
            store.replace(entries(&[("a.b", "ctrl-k")])).expect("save");
            let backup = directory.path().join("keybindings.toml.bak");
            assert_eq!(std::fs::read_to_string(backup).expect("backup"), contents);
            assert!(KeybindingsStore::load(&path).issues().is_empty());
        }
    }

    fn matches_corrupt(issue: &KeybindingsIssue) -> bool {
        matches!(issue, KeybindingsIssue::Corrupt(_))
    }

    fn matches_unsupported(issue: &KeybindingsIssue) -> bool {
        matches!(issue, KeybindingsIssue::UnsupportedVersion(_))
    }

    #[test]
    fn non_text_values_are_reported_and_the_rest_still_loads() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("keybindings.toml");
        std::fs::write(
            &path,
            "version = 1\n[bindings]\n\"a.b\" = 7\n\"c.d\" = \"ctrl-j\"\n",
        )
        .expect("file");
        let store = KeybindingsStore::load(&path);
        assert_eq!(store.entries(), &entries(&[("c.d", "ctrl-j")]));
        assert_eq!(
            store.issues(),
            [KeybindingsIssue::NotText {
                id: "a.b".to_owned()
            }]
        );
    }

    #[test]
    fn a_failed_save_keeps_the_old_value() {
        let directory = tempfile::tempdir().expect("tempdir");
        let parent = directory.path().join("not-a-directory");
        std::fs::write(&parent, "original bytes").expect("parent file");
        let mut store = KeybindingsStore::load(parent.join("keybindings.toml"));
        assert!(matches!(
            store.replace(entries(&[("a.b", "ctrl-k")])),
            Err(SettingsError::Io { .. })
        ));
        assert!(store.entries().is_empty());
        assert_eq!(std::fs::read(&parent).expect("original"), b"original bytes");
    }

    #[test]
    fn the_file_sits_beside_the_settings_file() {
        assert_eq!(
            user_keybindings_path().parent(),
            user_config_path().parent()
        );
        assert_eq!(
            user_keybindings_path().file_name(),
            Some(std::ffi::OsStr::new("keybindings.toml"))
        );
    }
}
