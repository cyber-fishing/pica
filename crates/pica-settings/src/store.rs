use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::Builder;

use crate::{Settings, SettingsError};

/// Why the store fell back to defaults while loading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsNoticeKind {
    /// The file could not be read.
    Io,
    /// TOML or a known field was malformed.
    Corrupt,
    /// The schema belongs to a different application version.
    UnsupportedVersion,
    /// A value failed range validation.
    Invalid,
}

/// A user-visible load warning. The original file has not been modified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsNotice {
    /// Stable category for presentation and tests.
    pub kind: SettingsNoticeKind,
    /// A complete local message suitable for the settings panel or status bar.
    pub message: String,
}

/// A successful settings replacement, broadcast by the UI after applying it.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsChange {
    /// The settings in effect before the replacement.
    pub previous: Settings,
    /// The settings now in effect.
    pub current: Settings,
}

impl SettingsChange {
    /// Whether the built-in theme selection changed.
    #[must_use]
    pub fn theme_changed(&self) -> bool {
        self.previous.appearance != self.current.appearance
    }

    /// Whether the interface language setting changed.
    #[must_use]
    pub fn language_changed(&self) -> bool {
        self.previous.general.language != self.current.general.language
    }

    /// Whether text metrics changed and editor layouts must be invalidated.
    #[must_use]
    pub fn typography_changed(&self) -> bool {
        self.previous.typography != self.current.typography
    }

    /// Whether global workbench layout preferences changed.
    #[must_use]
    pub fn layout_changed(&self) -> bool {
        self.previous.layout != self.current.layout
    }
}

/// The loaded settings and their optional durable file. No background watcher
/// or load fallback writes to that file; only [`SettingsStore::save`] does.
#[derive(Clone, Debug)]
pub struct SettingsStore {
    path: Option<PathBuf>,
    settings: Arc<Settings>,
    notice: Option<SettingsNotice>,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl SettingsStore {
    /// A non-persisting store, useful for isolated UI tests and embedding.
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            path: None,
            settings: Arc::default(),
            notice: None,
        }
    }

    /// Loads the user's platform configuration, falling back without writing
    /// when it is malformed, unsupported, unreadable or out of range.
    #[must_use]
    pub fn user() -> Self {
        Self::load(user_config_path())
    }

    /// Loads one explicit file. A missing file is the normal first-run state.
    #[must_use]
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut store = Self {
            path: Some(path.clone()),
            ..Self::in_memory()
        };
        match std::fs::read_to_string(&path) {
            Ok(input) => match Settings::from_toml(&input) {
                Ok(settings) => store.settings = Arc::new(settings),
                Err(error) => {
                    let kind = match &error {
                        SettingsError::UnsupportedVersion(_) => {
                            SettingsNoticeKind::UnsupportedVersion
                        }
                        SettingsError::OutOfRange { .. } | SettingsError::InvalidValue { .. } => {
                            SettingsNoticeKind::Invalid
                        }
                        _ => SettingsNoticeKind::Corrupt,
                    };
                    store.notice = Some(SettingsNotice {
                        kind,
                        message: format!(
                            "Using default settings; {} was not changed: {error}",
                            path.display()
                        ),
                    });
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                store.notice = Some(SettingsNotice {
                    kind: SettingsNoticeKind::Io,
                    message: format!(
                        "Using default settings; cannot read {}: {error}",
                        path.display()
                    ),
                });
            }
        }
        store
    }

    /// The validated settings currently in effect.
    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Shares this validated revision, including large prompt templates
    /// and style rules, with readers that must outlive a borrow of the store.
    #[must_use]
    pub fn snapshot(&self) -> Arc<Settings> {
        Arc::clone(&self.settings)
    }

    /// Update the geometry in memory without copying unrelated preferences
    /// when no other reader holds this revision.
    ///
    /// # Errors
    ///
    /// Invalid coordinates leave the last valid settings intact.
    pub fn apply_geometry(&mut self, update: crate::GeometryUpdate) -> Result<(), SettingsError> {
        use crate::SettingsSectionModel;
        let mut layout = self.settings.layout;
        let mut typography = self.settings.typography.clone();
        update.apply_sections(&mut layout, &mut typography);
        layout.validate()?;
        typography.validate()?;
        update.apply(Arc::make_mut(&mut self.settings));
        Ok(())
    }

    /// The file saved to, or `None` for an in-memory store.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The non-destructive load warning, if any.
    #[must_use]
    pub fn notice(&self) -> Option<&SettingsNotice> {
        self.notice.as_ref()
    }

    /// Applies a validated launch-time override without file IO. A later
    /// explicit save persists it through the normal atomic path.
    pub fn set_runtime(&mut self, next: Settings) -> Result<SettingsChange, SettingsError> {
        next.validate()?;
        Ok(SettingsChange {
            previous: Arc::unwrap_or_clone(std::mem::replace(
                &mut self.settings,
                Arc::new(next.clone()),
            )),
            current: next,
        })
    }

    /// Validates and atomically saves `next`. On every error the old file and
    /// the old in-memory value stay untouched. Successful no-ops skip file IO.
    pub fn save(&mut self, next: Settings) -> Result<SettingsChange, SettingsError> {
        next.validate()?;
        if next == *self.settings {
            return Ok(SettingsChange {
                previous: (*self.settings).clone(),
                current: next,
            });
        }
        let encoded = next.to_toml()?;
        if let Some(path) = &self.path {
            write_atomic(path, encoded.as_bytes())?;
        }
        Ok(SettingsChange {
            previous: Arc::unwrap_or_clone(std::mem::replace(
                &mut self.settings,
                Arc::new(next.clone()),
            )),
            current: next,
        })
    }

    /// Ensures the backing `settings.toml` file exists on disk when this store
    /// is file-backed, writing the current committed settings atomically if missing.
    pub fn ensure_file_exists(&self) -> Result<Option<PathBuf>, SettingsError> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        if !path.exists() {
            let encoded = self.settings.to_toml()?;
            write_atomic(path, encoded.as_bytes())?;
        }
        Ok(Some(path.clone()))
    }
}

/// Platform default user configuration directory, ignoring `PICA_CONFIG_DIR`.
pub(crate) fn default_user_config_dir_with(
    lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = lookup("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = lookup("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .map(|home| home.join("Library").join("Application Support"));
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let base = lookup("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            lookup("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .map(|home| home.join(".config"))
        });
    base.unwrap_or_default().join("pica")
}

/// Platform default user configuration directory (ignoring `PICA_CONFIG_DIR`).
#[must_use]
pub fn default_user_config_dir() -> PathBuf {
    default_user_config_dir_with(&|k| std::env::var_os(k))
}

/// Platform default user data directory, ignoring `PICA_DATA_DIR`.
pub(crate) fn default_user_data_dir_with(
    lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = lookup("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = lookup("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .map(|home| home.join("Library").join("Application Support"));
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let base = lookup("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            lookup("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .map(|home| home.join(".local").join("share"))
        });
    base.unwrap_or_default().join("pica")
}

/// Platform default user data directory (ignoring `PICA_DATA_DIR`).
#[must_use]
pub fn default_user_data_dir() -> PathBuf {
    default_user_data_dir_with(&|k| std::env::var_os(k))
}

/// The platform user configuration file. `PICA_CONFIG_DIR` is an explicit
/// directory override for portable launches and integration tests.
#[must_use]
pub fn user_config_path() -> PathBuf {
    if let Some(directory) = std::env::var_os("PICA_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(directory).join("settings.toml");
    }
    default_user_config_dir().join("settings.toml")
}

/// The platform user custom spellcheck dictionary file (`user-dictionary.txt`).
/// Honors `PICA_CONFIG_DIR` identically to [`user_config_path`].
#[must_use]
pub fn user_dictionary_path() -> PathBuf {
    if let Some(directory) = std::env::var_os("PICA_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(directory).join("user-dictionary.txt");
    }
    default_user_config_dir().join("user-dictionary.txt")
}

/// The platform user data directory for local crash drafts and caches.
/// `PICA_DATA_DIR` is an explicit override for portable launches and tests.
#[must_use]
pub fn user_data_dir() -> PathBuf {
    if let Some(directory) = std::env::var_os("PICA_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(directory);
    }
    default_user_data_dir()
}

/// Trusted storage for workspace site cache digests and application-wide HTML.
#[must_use]
pub fn site_render_cache_dir() -> PathBuf {
    user_data_dir().join("site-html")
}

fn io(action: &'static str, path: &Path, source: std::io::Error) -> SettingsError {
    SettingsError::Io {
        action,
        path: path.to_path_buf(),
        source,
    }
}

/// Writes a temporary sibling, flushes it, then atomically renames it over the
/// destination. Tempfile's drop removes the sibling on every failure path.
///
/// # Errors
///
/// Returns [`SettingsError::Io`] if creating the parent directory, writing,
/// syncing, or atomically replacing `path` fails.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), SettingsError> {
    write_if_current(path, bytes, || Ok(true)).map(|_| ())
}

/// Check the source after the slower flush, immediately before publishing
/// an automatic update. A mismatch drops the temporary sibling.
pub(crate) fn write_if_current(
    path: &Path,
    bytes: &[u8],
    current: impl FnOnce() -> Result<bool, SettingsError>,
) -> Result<bool, SettingsError> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(directory)
        .map_err(|error| io("create the settings directory for", directory, error))?;
    let mut temporary = Builder::new()
        .prefix(".pica-")
        .suffix(".tmp")
        .tempfile_in(directory)
        .map_err(|error| io("create a temporary settings file in", directory, error))?;
    temporary
        .write_all(bytes)
        .map_err(|error| io("write", path, error))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| io("sync", path, error))?;
    if !current()? {
        return Ok(false);
    }
    temporary
        .persist(path)
        .map_err(|error| io("replace", path, error.error))?;
    // The rename has committed. Directory sync is a best-effort durability
    // barrier: reporting it as a failed save would falsely claim the old file
    // was still in place and leave the in-memory value inconsistent with disk.
    #[cfg(unix)]
    if let Ok(directory) = std::fs::File::open(directory) {
        let _ = directory.sync_all();
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ThemeSetting, TypographySettings};

    #[test]
    fn layout_gestures_share_unchanged_settings_and_validate_before_publishing() {
        let mut store = SettingsStore::in_memory();
        let initial = store.snapshot();
        let valid = crate::GeometryUpdate {
            sidebar_width: Some(376.),
            ..Default::default()
        };
        let invalid = crate::GeometryUpdate {
            page_margin: Some(f32::NAN),
            ..valid
        };
        assert!(store.apply_geometry(invalid).is_err());
        assert!(Arc::ptr_eq(&initial, &store.snapshot()));
        store.apply_geometry(valid).unwrap();
        assert_eq!(initial.layout, Settings::default().layout);
        assert_eq!(store.settings().layout.sidebar_width, 376.);
        assert!(!Arc::ptr_eq(&initial, &store.snapshot()));
        let ptr = store.settings() as *const _;
        store
            .apply_geometry(crate::GeometryUpdate {
                sidebar_width: Some(360.),
                ..valid
            })
            .unwrap();
        assert!(std::ptr::eq(ptr, store.settings()));
        assert_eq!(store.settings().layout.sidebar_width, 360.);
    }

    #[test]
    fn missing_file_uses_defaults_and_save_round_trips() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("nested/settings.toml");
        let mut store = SettingsStore::load(&path);
        assert_eq!(store.settings(), &Settings::default());
        assert!(store.notice().is_none());
        let mut next = Settings::default();
        next.appearance.theme = ThemeSetting::Dark;
        next.typography.font_size = 20.0;
        let change = store.save(next.clone()).expect("save");
        assert!(change.theme_changed() && change.typography_changed());
        assert_eq!(SettingsStore::load(&path).settings(), &next);
        assert_eq!(
            std::fs::read_dir(path.parent().expect("parent"))
                .expect("directory")
                .count(),
            1,
            "no temporary sibling remains"
        );
    }

    #[test]
    fn corrupt_and_future_files_fall_back_without_being_overwritten() {
        for (contents, kind) in [
            ("not = [toml", SettingsNoticeKind::Corrupt),
            ("version = 99\n", SettingsNoticeKind::UnsupportedVersion),
            (
                "version = 1\n[typography]\nfont_size = 1000.0\n",
                SettingsNoticeKind::Invalid,
            ),
        ] {
            let directory = tempfile::tempdir().expect("tempdir");
            let path = directory.path().join("settings.toml");
            std::fs::write(&path, contents).expect("original");
            let store = SettingsStore::load(&path);
            assert_eq!(store.settings(), &Settings::default());
            assert_eq!(store.notice().map(|notice| notice.kind), Some(kind));
            assert_eq!(std::fs::read_to_string(&path).expect("original"), contents);
        }
    }

    #[test]
    fn failed_atomic_save_keeps_the_old_value_and_does_not_publish_an_event_value() {
        let directory = tempfile::tempdir().expect("tempdir");
        let parent = directory.path().join("not-a-directory");
        std::fs::write(&parent, "original bytes").expect("parent file");
        let mut store = SettingsStore::load(parent.join("settings.toml"));
        // Unix reports `ENOTDIR` on traversing a regular file; Windows reports
        // `ERROR_PATH_NOT_FOUND` (`NotFound`), which `load` treats as absent.
        #[cfg(unix)]
        assert_eq!(
            store.notice().map(|notice| notice.kind),
            Some(SettingsNoticeKind::Io)
        );
        let before = store.settings().clone();
        let mut next = before.clone();
        next.typography = TypographySettings {
            font_size: 24.0,
            ..TypographySettings::default()
        };
        let error = store.save(next).expect_err("save must fail");
        assert!(matches!(error, SettingsError::Io { .. }));
        assert_eq!(store.settings(), &before);
        assert_eq!(std::fs::read(&parent).expect("original"), b"original bytes");
    }

    #[test]
    fn invalid_values_fail_before_creating_a_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("settings.toml");
        let mut store = SettingsStore::load(&path);
        let mut invalid = Settings::default();
        invalid.typography.line_height = f32::NAN;
        assert!(matches!(
            store.save(invalid),
            Err(SettingsError::OutOfRange {
                field: "typography.line_height",
                ..
            })
        ));
        assert!(!path.exists());
    }
}
