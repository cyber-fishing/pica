use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use pica_buffer::Timestamp;
use pica_lark::docx::{
    CreateParent, DocSource, LocalMediaResolver, MediaLimits, MediaSink, RichKind, RichLoss,
    SinkError, SyncContext,
};
use pica_lark::{CancelToken, FeishuMarkdownCli, LarkEnv, LarkError, StoreError, SyncStore};
use pica_settings::{FeishuSettings, SettingsError, SettingsSectionModel as _};
use pica_workspace::MediaFiles;

use crate::diff_ui::{DiffLayoutMode, VirtualDiffFile, VirtualDiffState};
use crate::i18n;

use super::DIFF_CONTEXT_LINES;
use super::types::FeishuHostAction;

// ---------------------------------------------------------------------------
// 2. Domain Bridge, Validation & Localization Helpers
// ---------------------------------------------------------------------------

pub(super) struct WorkspaceSink(pub(super) MediaFiles);

impl MediaSink for WorkspaceSink {
    fn list(&self, directory: &str) -> Result<Vec<String>, SinkError> {
        Ok(self.0.names(directory)?)
    }

    fn store(&mut self, directory: &str, file_name: &str, bytes: &[u8]) -> Result<(), SinkError> {
        Ok(self.0.store(directory, file_name, bytes)?)
    }
}

pub(super) struct NoteMedia(pub(super) MediaFiles);

impl LocalMediaResolver for NoteMedia {
    fn resolve(&self, destination: &str) -> Option<PathBuf> {
        self.0.resolve(destination)
    }
}

/// Strictly validates a `https://*.feishu.cn/docx/<token>`,
/// `https://*.feishu.cn/wiki/<token>` URL, or bare Feishu document token.
pub(crate) fn validate_doc_source(input: &str) -> Result<DocSource, LarkError> {
    let trimmed = input.trim();
    if let Ok(parsed) = url::Url::parse(trimmed)
        && (!parsed.username().is_empty() || parsed.password().is_some())
    {
        return Err(LarkError::InvalidInput(
            "Feishu link must not include URL credentials",
        ));
    }
    DocSource::parse(trimmed)
}

/// Strictly validates a Feishu Drive folder / Wiki node link or bare token.
pub(crate) fn validate_create_parent(input: &str) -> Result<CreateParent, LarkError> {
    CreateParent::from_link(input)
}

/// Validates `settings.feishu.cli_path` using `pica-settings`'s own contract.
pub(crate) fn validate_cli_path(cli_path: &str) -> Result<(), SettingsError> {
    FeishuSettings {
        cli_path: cli_path.to_owned(),
    }
    .validate()
}

/// Builds a read-only [`VirtualDiffState`] comparing `local` vs `remote`.
#[must_use]
pub(crate) fn build_diff_state(
    path: &str,
    local: &str,
    remote: &str,
    mode: DiffLayoutMode,
) -> VirtualDiffState {
    let file = VirtualDiffFile::from_texts(path, local, remote, DIFF_CONTEXT_LINES);
    let mut state = VirtualDiffState::new(vec![file]);
    state.set_mode(mode);
    state
}

pub(super) fn lark_cli(configured: &str) -> FeishuMarkdownCli {
    if configured.is_empty() {
        FeishuMarkdownCli::system()
    } else {
        FeishuMarkdownCli::new(configured, LarkEnv::from_process())
    }
}

pub(super) fn store_path(root: Option<&Path>) -> PathBuf {
    root.map_or_else(
        || pica_settings::user_data_dir().join("feishu"),
        Path::to_path_buf,
    )
}

pub(super) fn link_store(root: Option<&Path>) -> Result<SyncStore, StoreError> {
    SyncStore::new(store_path(root))
}

pub(super) fn with_context<T>(
    cli_path: &str,
    files: MediaFiles,
    limits: MediaLimits,
    cancel: &CancelToken,
    job: impl FnOnce(&mut SyncContext<'_>) -> T,
) -> T {
    let mut cli = lark_cli(cli_path);
    let mut sink = WorkspaceSink(files);
    let mut ctx = SyncContext {
        transport: &mut cli,
        sink: &mut sink,
        limits,
        cancel,
    };
    job(&mut ctx)
}

pub(super) fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

pub(super) fn toast(key: &str) -> Vec<FeishuHostAction> {
    vec![FeishuHostAction::Toast(i18n::tr(key))]
}

pub(super) fn toast_msg(msg: String) -> Vec<FeishuHostAction> {
    vec![FeishuHostAction::Toast(msg)]
}

/// Sanitizes a Feishu document title into one safe workspace `.md` file name.
#[must_use]
pub(crate) fn note_file_name(title: Option<&str>, document_id: &str) -> String {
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

/// Maps any [`LarkError`] to safe localized copy (never echoing CLI stderr).
#[must_use]
pub(crate) fn failure_text(error: &LarkError) -> String {
    i18n::tr(match error {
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
    })
}

/// Formats one fail-closed [`RichLoss`] warning in the active locale.
#[must_use]
pub(crate) fn loss_text(loss: &RichLoss) -> String {
    let key = match loss.kind {
        RichKind::Image => "feishu_sync.loss_image",
        RichKind::Attachment => "feishu_sync.loss_attachment",
        RichKind::TableMedia => "feishu_sync.loss_table_media",
        RichKind::Whiteboard => "feishu_sync.loss_whiteboard",
        RichKind::Sheet => "feishu_sync.loss_sheet",
        RichKind::Bitable => "feishu_sync.loss_bitable",
        RichKind::SyncedBlock => "feishu_sync.loss_synced",
        RichKind::ChatCard => "feishu_sync.loss_chat_card",
        RichKind::Task => "feishu_sync.loss_task",
        RichKind::Layout => "feishu_sync.loss_layout",
        RichKind::Embed => "feishu_sync.loss_embed",
        RichKind::Mindnote => "feishu_sync.loss_mindnote",
        RichKind::Mention => "feishu_sync.loss_mention",
        RichKind::Reference => "feishu_sync.loss_reference",
        RichKind::Comments => "feishu_sync.loss_comments",
        RichKind::RemoteReference => "feishu_sync.loss_remote_reference",
        RichKind::Other => "feishu_sync.loss_other",
    };
    i18n::tr_fmt!(key, count => loss.count, names => loss.names.join(", "))
}

/// Localized display label for a [`CreateParent`] destination.
#[must_use]
pub(crate) fn target_name(parent: &CreateParent) -> String {
    match parent {
        CreateParent::Root => i18n::tr("feishu_sync.parent_root"),
        CreateParent::Position(_) => i18n::tr("feishu_sync.parent_library"),
        CreateParent::Token(tok) => {
            format!("{} {}", i18n::tr("feishu_sync.parent_token"), tok.as_str())
        }
    }
}

pub(super) fn skipped_media_text(count: usize) -> String {
    i18n::tr_fmt!("feishu_sync.imported_skipped", count => count)
}

pub(super) fn now_timestamp() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    Timestamp::from_millis(millis)
}

pub(super) fn is_zh_locale() -> bool {
    i18n::current_locale() == i18n::SIMPLIFIED_CHINESE
}
