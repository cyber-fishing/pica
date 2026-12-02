//! Adapters between the headless `pica-lark` core and the workbench: the
//! workspace as media store, the user's CLI settings, the private link store
//! and user-facing error text.

use std::path::{Path, PathBuf};

use gpui::SharedString;
use pica_lark::docx::{LocalMediaResolver, MediaLimits, MediaSink, SinkError, SyncContext};
use pica_lark::{CancelToken, FeishuMarkdownCli, LarkEnv, LarkError, StoreError, SyncStore};
use pica_workspace::MediaFiles;

use crate::i18n;

/// Downloaded media goes through the workspace sandbox and atomic writes.
pub(super) struct WorkspaceSink(pub MediaFiles);

impl MediaSink for WorkspaceSink {
    fn list(&self, directory: &str) -> Result<Vec<String>, SinkError> {
        Ok(self.0.names(directory)?)
    }

    fn store(&mut self, directory: &str, file_name: &str, bytes: &[u8]) -> Result<(), SinkError> {
        Ok(self.0.store(directory, file_name, bytes)?)
    }
}

/// Note-relative links resolve inside the workspace only.
pub(super) struct NoteMedia(pub MediaFiles);

impl LocalMediaResolver for NoteMedia {
    fn resolve(&self, destination: &str) -> Option<std::path::PathBuf> {
        self.0.resolve(destination)
    }
}

/// Runs `job` against the configured CLI, with downloads going into the
/// workspace through `files`. For background executors.
pub(super) fn with_context<T>(
    cli_path: &str,
    files: MediaFiles,
    cancel: &CancelToken,
    job: impl FnOnce(&mut SyncContext<'_>) -> T,
) -> T {
    let mut cli = lark_cli(cli_path);
    let mut sink = WorkspaceSink(files);
    let mut context = SyncContext {
        transport: &mut cli,
        sink: &mut sink,
        limits: MediaLimits::default(),
        cancel,
    };
    job(&mut context)
}

/// The CLI configured in Settings (an empty path means `PATH`).
pub(super) fn lark_cli(configured: &str) -> FeishuMarkdownCli {
    if configured.is_empty() {
        FeishuMarkdownCli::system()
    } else {
        FeishuMarkdownCli::new(configured, LarkEnv::from_process())
    }
}

/// The private link store: under `root` in tests, else in the user data
/// directory (never in the workspace).
pub(super) fn link_store(root: Option<&Path>) -> Result<SyncStore, StoreError> {
    SyncStore::new(store_path(root))
}

/// Where the private link store lives.
pub(super) fn store_path(root: Option<&Path>) -> PathBuf {
    root.map_or_else(
        || pica_settings::user_data_dir().join("feishu"),
        Path::to_path_buf,
    )
}

/// A note name from a document title: one plain file name with `.md`.
pub(super) fn note_file_name(title: Option<&str>, document_id: &str) -> String {
    let cleaned: String = title
        .unwrap_or_default()
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            ch if ch.is_control() => ' ',
            ch => ch,
        })
        .collect();
    let stem: String = cleaned
        .trim()
        .trim_start_matches('.')
        .chars()
        .take(80)
        .collect();
    let stem = stem.trim_end();
    format!("{}.md", if stem.is_empty() { document_id } else { stem })
}

/// What went wrong, in words the user can act on. Never includes CLI output.
pub(super) fn failure_text(error: &LarkError) -> SharedString {
    let key = match error {
        LarkError::CliNotFound | LarkError::CliTooOld { .. } | LarkError::InvalidCliVersion => {
            "feishu_sync.err_cli"
        }
        LarkError::AuthenticationRequired | LarkError::AccountUnavailable => "feishu_sync.err_auth",
        LarkError::PermissionDenied => "feishu_sync.err_permission",
        LarkError::RemoteNotFound => "feishu_sync.err_not_found",
        LarkError::AccountMismatch => "feishu_sync.err_account",
        LarkError::RemoteChanged | LarkError::StalePlan | LarkError::VerificationFailed => {
            "feishu_sync.err_changed"
        }
        LarkError::Timeout(_) => "feishu_sync.err_timeout",
        LarkError::CreatedUnlinked => "feishu_sync.err_unlinked",
        LarkError::MediaTooLarge { .. } => "feishu_sync.err_too_large",
        _ => "feishu_sync.err_other",
    };
    i18n::tr(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_names_are_plain_files_even_for_hostile_titles() {
        assert_eq!(
            note_file_name(Some("项目 进度 🙂"), "doc"),
            "项目 进度 🙂.md"
        );
        assert_eq!(note_file_name(Some("a/b\\c:d"), "doc"), "a_b_c_d.md");
        assert_eq!(note_file_name(Some("..hidden"), "doc"), "hidden.md");
        assert_eq!(note_file_name(Some("  "), "doc1"), "doc1.md");
        assert_eq!(note_file_name(None, "doc1"), "doc1.md");
        let long = note_file_name(Some(&"字".repeat(200)), "doc");
        assert_eq!(long.chars().count(), 83);
    }

    #[test]
    fn failures_never_echo_cli_output() {
        let error = LarkError::Remote {
            kind: "api".to_owned(),
            subtype: Some("canary-subtype".to_owned()),
            code: Some(1),
        };
        assert!(!failure_text(&error).contains("canary"));
    }
}
