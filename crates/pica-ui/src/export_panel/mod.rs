//! Rune-native Export panel for single-document Markdown export (`pica-export`).
//!
//! Owns the per-window draft options, debounced/manual runtime verification,
//! overwrite confirmation, and cooperative background export execution via
//! [`crate::async_slot::ProgressTaskSlot`]. Document text stays exclusively in
//! `pica-buffer::Rope` / `DocumentSession`. Guarantees single terminal event
//! emission ([`ExportTerminalEvent`]) so the workbench displays exactly one
//! terminal toast per export run (with a "Reveal in file manager" action on
//! success, matching desktop behavior).

mod messages;
mod state;
mod view;
mod view_sections;

use std::time::Duration;

/// Root element key for the Export panel overlay.
pub(crate) const EXPORT_PANEL_KEY: &str = "export-panel";
/// Element key for the output path text input.
pub(crate) const EXPORT_OUTPUT_INPUT_KEY: &str = "export-output-input";
/// Element key for the Export submit button.
pub(crate) const EXPORT_START_BUTTON_KEY: &str = "export-run";
/// Element key for the Cancel running export button.
pub(crate) const EXPORT_CANCEL_BUTTON_KEY: &str = "export-cancel";
/// Element key for the Reveal in file manager button.
pub(crate) const EXPORT_REVEAL_BUTTON_KEY: &str = "export-reveal";
/// Element key for the Open export settings CTA button.
pub(crate) const EXPORT_SETTINGS_BUTTON_KEY: &str = "export-runtime-settings";
/// Element key for the Retry runtime verification button.
pub(crate) const EXPORT_RECHECK_BUTTON_KEY: &str = "export-runtime-recheck";
/// Element key for the overwrite confirmation button.
pub(crate) const EXPORT_OVERWRITE_CONFIRM_KEY: &str = "export-overwrite-confirm";

const EXPORT_TIMEOUT: Duration = Duration::from_secs(60);
const PANEL_WIDTH: f32 = 408.0;

#[allow(unused_imports)]
pub(crate) use self::messages::{
    check_message, failure_message, needs_repair_hint, stage_message, status_message,
    success_message, terminal_toast, unavailable_message,
};
#[allow(unused_imports)]
pub(crate) use self::state::{
    ExportPanel, ExportPoll, ExportTarget, ExportTerminalEvent, ExportToast, ExportToastKind,
    PendingOverwrite, TargetState,
};
#[allow(unused_imports)]
pub(crate) use self::view::{ExportPanelActions, view};

#[cfg(test)]
#[allow(unused_imports)]
use {
    crate::i18n,
    crate::status_chrome::ToastSeverity,
    crate::theme::WorkbenchTheme,
    pica_buffer::Revision,
    pica_export::{
        BundledEnvironment, ExportEnvironment, ExportError, ExportFormat, ExportJob, ExportReport,
        ExportStage, ExportTheme, OutputLayout, ReadyRuntime, RuntimeStatus, contains_emoji_chunks,
    },
    pica_workbench::export_model::{
        Blocker, ExportOptions, ExportRun, ExportState, Failure, FormatControls, OutputCheck,
        RuntimeCheck, Unavailable, default_output, format_label_key, inspect_output,
        inspect_portable_directory, normalize_output, portable_file_name, retarget_output,
    },
    pica_workspace::{DocumentId, WorkspaceSession},
    rune::{
        Color, El, FileDialogOptions, InputMode, Key, KeyEvent, ScrollSpec, Spring, SpringPair,
        TextEdit, Transition, Tx, Waker, col, el, row, text,
    },
    rune_kit::{
        Badge, BadgeVariant, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant,
        Kit, Progress, SegmentedControl, Select, SelectAppearance, SelectOption, SelectState,
    },
    std::path::{Path, PathBuf},
    std::rc::Rc,
    std::sync::{Arc, Mutex},
};

#[cfg(test)]
#[path = "../export_panel_tests.rs"]
mod tests;
