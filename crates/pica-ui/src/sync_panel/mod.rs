//! Embedded Content-Addressed Backup & Multi-Device Sync settings module (`pica-sync`).
//!
//! Defaults to fast, unencrypted, content-addressed local directory backups under
//! the platform Documents folder (`~/Documents/Pica Backups/<workspace>`), ready
//! for immediate one-click manual snapshots or optional hourly background backups,
//! with S3 / R2 / OSS / MinIO and WebDAV available as alternate targets.
//!
//! All storage I/O and SHA-256 hashing run off the UI thread via
//! [`rune::task::spawn`] and wake the window cleanly through [`rune::Waker`].
//! Remote credentials (S3 / WebDAV) live strictly in [`SyncCredentialStore`]
//! (OS Keychain in production, in-memory in isolated tests) and never touch
//! `.pica-sync.toml`.

mod ops;
mod state;
mod view;
mod view_config;

use rune::Icon;

static ICON_CLOUD_SYNC: Icon = Icon {
    name: "pica-sync-cloud",
    view: 16.0,
    body: r#"<path d="M4.2 12.2H11.6A2.6 2.6 0 0 0 11.9 7.05A3.9 3.9 0 0 0 4.4 6.1A2.9 2.9 0 0 0 4.2 12.2Z" stroke="currentColor" stroke-linejoin="round"/><path d="M6.4 9.6L8 8L9.6 9.6M8 8V11.2" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static ICON_REFRESH: Icon = Icon {
    name: "pica-sync-refresh",
    view: 16.0,
    body: r#"<path d="M13 8A5 5 0 1 1 11.4 4.35M13 2.5V5.5H10" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static ICON_SLIDERS: Icon = Icon {
    name: "pica-sync-sliders",
    view: 16.0,
    body: r#"<path d="M2.5 4.5H13.5M2.5 8H13.5M2.5 11.5H13.5" stroke="currentColor" stroke-linecap="round"/><circle cx="5.5" cy="4.5" r="1.4" fill="currentColor"/><circle cx="10.5" cy="8" r="1.4" fill="currentColor"/><circle cx="6.5" cy="11.5" r="1.4" fill="currentColor"/>"#,
};

#[allow(unused_imports)]
pub(crate) use self::state::{
    BackendChoice, PendingSyncOp, SyncHostAction, SyncOpKind, SyncPanelState,
};
#[allow(unused_imports)]
pub(crate) use self::view::settings_card_view;

#[cfg(test)]
#[allow(unused_imports)]
use {
    self::ops::{default_local_config_for, format_timestamp, load_required_secrets},
    crate::i18n::{text as tr_text, tr, tr_fmt},
    crate::theme::WorkbenchTheme,
    pica_sync::{
        BackendConfig, BackupReport, CONFIG_FILE_NAME, ConflictPolicy,
        DEFAULT_AUTO_BACKUP_INTERVAL_MINS, GcReport, KeyringSyncCredentials, MemorySyncCredentials,
        RepoSecrets, RestoreReport, SecretSlot, SnapshotManifest, SyncCredentialStore, SyncEngine,
        SyncRepoConfig, SyncReport, open_backend, sha256_hex,
    },
    rune::{Cursor, El, FileDialogOptions, TextEdit, TextStyle, Tx, Waker, col, icon, row, text},
    rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize},
    secrecy::SecretString,
    std::path::{Path, PathBuf},
    std::sync::Arc,
    std::time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
#[path = "../sync_panel_tests.rs"]
mod tests;
