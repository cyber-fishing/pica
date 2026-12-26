//! File-opening, auto-save, asset-directory, and orphan-media cleanup settings.

use serde::{Deserialize, Serialize};

use crate::{SettingsError, SettingsSectionModel};

/// Shortest accepted auto-save delay, in milliseconds. It is not shorter than
/// the undo coalescing window, so a save never splits a typing run's undo step.
pub const AUTO_SAVE_DELAY_MIN: u32 = 1_000;
/// Longest accepted auto-save delay, in milliseconds.
pub const AUTO_SAVE_DELAY_MAX: u32 = 60_000;
/// The auto-save delay used until the user picks another, in milliseconds.
pub const AUTO_SAVE_DELAY_DEFAULT: u32 = 1_000;

/// When edited documents are written to their files without a save command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSaveMode {
    /// Only an explicit save writes a file.
    Off,
    /// A document is saved once it has been idle for the configured delay.
    #[default]
    AfterDelay,
    /// Documents are saved when the window, the tab or the pane loses focus.
    OnFocusChange,
}

/// Pointer gesture that opens files from the file tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileOpenGesture {
    /// A single click reuses a preview tab. A double-click keeps the file open.
    #[default]
    Preview,
    /// The first click opens a regular tab.
    SingleClick,
    /// A single click selects. The second click of a double-click opens.
    DoubleClick,
}

/// Where an explicit file-tree open is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileOpenLocation {
    /// Open or reuse a tab in the current workbench.
    #[default]
    CurrentWindow,
    /// Open a separate workbench window for the file.
    NewWindow,
}

/// File handling and imported-resource behavior.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FilesSettings {
    /// How the file tree opens a file from a pointer click.
    pub open_gesture: FileOpenGesture,
    /// The window used by file-tree opens.
    pub open_location: FileOpenLocation,
    /// Workspace-relative directory used for imported images.
    pub asset_directory: String,
    /// When edited documents are saved without a save command.
    pub auto_save: AutoSaveMode,
    /// How long a document must be idle before [`AutoSaveMode::AfterDelay`]
    /// saves it, in milliseconds (1000–60000).
    pub auto_save_delay_ms: u32,
    /// Whether to automatically move unreferenced media files older than 24 hours
    /// in `.pica-assets` to the system Trash on workspace startup. Defaults to `false`.
    pub auto_clean_orphan_media: bool,
}

impl Default for FilesSettings {
    fn default() -> Self {
        Self {
            open_gesture: FileOpenGesture::default(),
            open_location: FileOpenLocation::default(),
            asset_directory: ".pica-assets".to_owned(),
            auto_save: AutoSaveMode::default(),
            auto_save_delay_ms: AUTO_SAVE_DELAY_DEFAULT,
            auto_clean_orphan_media: false,
        }
    }
}

impl SettingsSectionModel for FilesSettings {
    const KEY: &'static str = "files";

    fn validate(&self) -> Result<(), SettingsError> {
        if !(AUTO_SAVE_DELAY_MIN..=AUTO_SAVE_DELAY_MAX).contains(&self.auto_save_delay_ms) {
            return Err(SettingsError::InvalidValue {
                field: "files.auto_save_delay_ms",
                reason: "auto-save delay must be 1000–60000 milliseconds",
            });
        }
        let directory = &self.asset_directory;
        let invalid = |reason| {
            Err(SettingsError::InvalidValue {
                field: "files.asset_directory",
                reason,
            })
        };
        if directory.is_empty() || directory.len() > 256 {
            return invalid("asset directory must contain 1–256 UTF-8 bytes");
        }
        if directory.starts_with('/')
            || directory.contains('\\')
            || directory.contains('\0')
            || directory.chars().any(char::is_control)
        {
            return invalid(
                "asset directory must be relative and contain no backslashes or control characters",
            );
        }
        if directory
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
        {
            return invalid("asset directory cannot contain empty, `.` or `..` components");
        }
        Ok(())
    }
}
