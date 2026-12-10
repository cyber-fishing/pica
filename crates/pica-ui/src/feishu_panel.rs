//! Rune-native Feishu / Lark Sync suite (`feishu` official plugin).
//!
//! Covers all six registered Feishu commands (`feishu.import`, `feishu.link`,
//! `feishu.create`, `feishu.sync`, `feishu.diff`, `feishu.unlink`), the status
//! bar link badge ([`FeishuLinkStatus`]), the reusable Settings connection
//! probe ([`FeishuConnectionProbe`]), and [`FeishuHostState`] for modal
//! lifecycle, cancellable background `lark-cli` jobs, and link-status caching.
//!
//! All Feishu transport, merge, recovery, and loss-detection logic lives in
//! `pica-lark`; document text stays exclusively in `pica-buffer::Rope` /
//! `pica-editor::DocumentSession` and is never duplicated into `rune::TextEdit`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use pica_buffer::{Revision, Timestamp};
use pica_lark::docx::{
    ConflictBlock, CreateParent, DocSource, DocxConflict, DocxPlan, DocxPull, DocxPush, FirstLink,
    ImportProgress, ImportRequest, ImportedDoc, Keep, LinkRequest, LocalMediaResolver, MediaLimits,
    MediaSink, NewDocument, RichKind, RichLoss, SinkError, SyncContext, Upload, WriteOutcome,
    create_document, fetch_rendering, import_document, plan_docx_sync, prepare_create,
    prepare_link, prepare_push,
};
use pica_lark::{
    AccountId, BaseSnapshot, CancelToken, ContentHash, FeishuMarkdownCli, LarkEnv, LarkError,
    LarkTransport, LocalSnapshot, PullKind, RemoteKind, StoreError, SyncGate, SyncRecord,
    SyncStore,
};
use pica_settings::{FeishuSettings, SettingsError, SettingsSectionModel as _};
use pica_workbench::actions::{
    FEISHU_CREATE_ID, FEISHU_DIFF_ID, FEISHU_IMPORT_ID, FEISHU_LINK_ID, FEISHU_SYNC_ID,
    FEISHU_UNLINK_ID,
};
use pica_workspace::{DocumentId, MediaFiles, WorkspacePath, WorkspaceSession};
use rune::{El, InputMode, ScrollSpec, TextEdit, Tx, Waker, col, row, spacer, text, text_input};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Checkbox, ControlSize, Dialog, Kit, Progress,
    SegmentedControl, Spinner,
};

use crate::i18n;
use crate::theme::{WorkbenchTheme, focus_color};

/// Official plugin identifier for Feishu / Lark sync.
pub(crate) const FEISHU_PLUGIN_ID: &str = pica_workbench::plugins::ids::FEISHU;
/// Stable element key of the status-bar sync badge.
pub(crate) const STATUS_BADGE_KEY: &str = "status-feishu";
/// Stable element key of the active Feishu modal dialog.
pub(crate) const MODAL_KEY: &str = "feishu-modal";

const DIFF_CONTEXT_LINES: u32 = 2;
const CONFLICT_PREVIEW_LINES: usize = 8;
const IMPORT_PREVIEW_LINES: usize = 10;

// ---------------------------------------------------------------------------
// 1. Commands, Status Badge & Host Actions
// ---------------------------------------------------------------------------

/// The six registered official Feishu plugin commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FeishuCommand {
    /// `feishu.import` — Import a Feishu online document as a local note.
    Import,
    /// `feishu.link` — Link an existing local note to a Feishu document.
    Link,
    /// `feishu.create` — Create a Feishu document from an existing local note.
    Create,
    /// `feishu.sync` — Check and synchronize a linked note with Feishu.
    Sync,
    /// `feishu.diff` — Show a strictly read-only diff against Feishu.
    Diff,
    /// `feishu.unlink` — Remove local sync metadata without touching files.
    Unlink,
}

impl FeishuCommand {
    /// All six registered Feishu commands in display order.
    pub(crate) const ALL: [Self; 6] = [
        Self::Import,
        Self::Link,
        Self::Create,
        Self::Sync,
        Self::Diff,
        Self::Unlink,
    ];

    /// Stable product action ID from `pica-workbench`.
    #[must_use]
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Import => FEISHU_IMPORT_ID,
            Self::Link => FEISHU_LINK_ID,
            Self::Create => FEISHU_CREATE_ID,
            Self::Sync => FEISHU_SYNC_ID,
            Self::Diff => FEISHU_DIFF_ID,
            Self::Unlink => FEISHU_UNLINK_ID,
        }
    }

    /// Resolves a registered Feishu command ID.
    #[must_use]
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        let trimmed = id.trim();
        Self::ALL
            .into_iter()
            .find(|cmd| cmd.id().eq_ignore_ascii_case(trimmed))
    }
}

/// Last known remote state learned from an explicit sync check (never polled).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RemoteState {
    /// The remote Feishu document moved past Base.
    Updated,
    /// Both the local note and remote Feishu document edited overlapping lines.
    Conflict,
}

/// Status-bar synchronization state for the active note.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum FeishuLinkStatus {
    /// Note is not linked to any Feishu document.
    #[default]
    Unlinked,
    /// Note matches Base and no remote update is known.
    Synced,
    /// Local note differs from Base.
    LocalChanges,
    /// Last explicit check found remote changes.
    RemoteUpdated,
    /// Last explicit check found overlapping conflicts.
    Conflict,
}

impl FeishuLinkStatus {
    /// Whether the note is currently linked to a Feishu document.
    #[must_use]
    pub(crate) const fn is_linked(self) -> bool {
        !matches!(self, Self::Unlinked)
    }

    /// Localized badge label, or `None` when unlinked.
    #[must_use]
    pub(crate) fn label(self) -> Option<String> {
        Some(i18n::tr(match self {
            Self::Unlinked => return None,
            Self::Synced => "feishu_sync.state_synced",
            Self::LocalChanges => "feishu_sync.state_local",
            Self::RemoteUpdated => "feishu_sync.state_remote",
            Self::Conflict => "feishu_sync.state_conflict",
        }))
    }

    /// Semantic `rune-kit` badge variant for this status.
    #[must_use]
    pub(crate) const fn badge_variant(self) -> BadgeVariant {
        match self {
            Self::Unlinked => BadgeVariant::Subtle,
            Self::Synced => BadgeVariant::Success,
            Self::LocalChanges => BadgeVariant::Accent,
            Self::RemoteUpdated => BadgeVariant::Warning,
            Self::Conflict => BadgeVariant::Danger,
        }
    }
}

/// Host actions emitted by [`FeishuHostState`] for the workbench shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FeishuHostAction {
    /// Open or focus the workspace-relative Markdown note path.
    OpenNote(String),
    /// Signals that approved pulled/merged text was committed to `path` via a
    /// single undoable `DocumentSession` transaction so the shell can refresh
    /// editor projections, outline, and status.
    ApplyPulledText {
        /// Workspace-relative path of the updated Markdown note.
        path: String,
        /// Approved pulled or merged Markdown text.
        text: String,
    },
    /// Ephemeral user-facing toast message.
    Toast(String),
    /// Persistent workbench notice (for example skipped media warnings).
    Notice(String),
}

// ---------------------------------------------------------------------------
// 2. Domain Bridge, Validation & Localization Helpers
// ---------------------------------------------------------------------------

struct WorkspaceSink(MediaFiles);

impl MediaSink for WorkspaceSink {
    fn list(&self, directory: &str) -> Result<Vec<String>, SinkError> {
        Ok(self.0.names(directory)?)
    }

    fn store(&mut self, directory: &str, file_name: &str, bytes: &[u8]) -> Result<(), SinkError> {
        Ok(self.0.store(directory, file_name, bytes)?)
    }
}

struct NoteMedia(MediaFiles);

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

/// Builds a read-only `rune_kit::diff::DiffState` comparing `local` vs `remote`.
#[must_use]
pub(crate) fn build_diff_state(path: &str, local: &str, remote: &str, mode: DiffMode) -> DiffState {
    let file = FileDiff::from_texts_with_context(path, local, remote, DIFF_CONTEXT_LINES);
    let mut state = DiffState::new(vec![file]);
    state.set_mode(mode);
    state
}

fn lark_cli(configured: &str) -> FeishuMarkdownCli {
    if configured.is_empty() {
        FeishuMarkdownCli::system()
    } else {
        FeishuMarkdownCli::new(configured, LarkEnv::from_process())
    }
}

fn store_path(root: Option<&Path>) -> PathBuf {
    root.map_or_else(
        || pica_settings::user_data_dir().join("feishu"),
        Path::to_path_buf,
    )
}

fn link_store(root: Option<&Path>) -> Result<SyncStore, StoreError> {
    SyncStore::new(store_path(root))
}

fn with_context<T>(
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

fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

fn toast(key: &str) -> Vec<FeishuHostAction> {
    vec![FeishuHostAction::Toast(i18n::tr(key))]
}

fn toast_msg(msg: String) -> Vec<FeishuHostAction> {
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
    i18n::text(
        key,
        &[
            ("count".to_owned(), loss.count.to_string()),
            ("names".to_owned(), loss.names.join(", ")),
        ],
        key,
    )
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

fn skipped_media_text(count: usize) -> String {
    i18n::text(
        "feishu_sync.imported_skipped",
        &[("count".to_owned(), count.to_string())],
        "Some media stayed online",
    )
}

fn now_timestamp() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    Timestamp::from_millis(millis)
}

fn is_zh_locale() -> bool {
    i18n::current_locale() == i18n::SIMPLIFIED_CHINESE
}

// ---------------------------------------------------------------------------
// 3. Background FeishuConnectionProbe (Settings → Plugins → Feishu)
// ---------------------------------------------------------------------------

/// Verified CLI version and account identity from [`FeishuConnectionProbe`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FeishuConnectionInfo {
    /// Verified `lark-cli` semantic version.
    pub version: String,
    /// Verified non-secret Feishu account identifier.
    pub account: AccountId,
}

/// Structured, secret-free failure classification for connection probes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProbeFailure {
    /// `lark-cli` executable was not found.
    CliMissing,
    /// Installed `lark-cli` is below [`pica_lark::MINIMUM_CLI_VERSION`].
    CliTooOld,
    /// User has not signed in via `lark-cli auth login`.
    AuthRequired,
    /// Account verification did not succeed.
    AccountUnverified,
    /// Feishu denied authorization or required scope.
    PermissionDenied,
    /// CLI timed out.
    Timeout,
    /// Any other unexpected CLI/protocol failure.
    Failed,
}

impl ProbeFailure {
    /// Classifies a [`LarkError`] without retaining stderr or tokens.
    #[must_use]
    pub(crate) fn from_error(error: &LarkError) -> Self {
        match error {
            LarkError::CliNotFound => Self::CliMissing,
            LarkError::CliTooOld { .. } => Self::CliTooOld,
            LarkError::AuthenticationRequired => Self::AuthRequired,
            LarkError::AccountUnavailable => Self::AccountUnverified,
            LarkError::PermissionDenied => Self::PermissionDenied,
            LarkError::Timeout(_) => Self::Timeout,
            _ => Self::Failed,
        }
    }

    /// Corresponding `settings.feishu_*` localization key.
    #[must_use]
    pub(crate) const fn i18n_key(self) -> &'static str {
        match self {
            Self::CliMissing => "settings.feishu_missing",
            Self::CliTooOld => "settings.feishu_old",
            Self::AuthRequired => "settings.feishu_sign_in",
            Self::AccountUnverified => "settings.feishu_unverified",
            Self::PermissionDenied => "settings.feishu_permission",
            Self::Timeout => "settings.feishu_timeout",
            Self::Failed => "settings.feishu_failed",
        }
    }

    /// Localized user guidance text.
    #[must_use]
    pub(crate) fn message(self) -> String {
        i18n::tr(self.i18n_key())
    }
}

/// Lifecycle state of [`FeishuConnectionProbe`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ProbeState {
    /// No check has been run yet (or the check was reset / cancelled).
    #[default]
    Idle,
    /// Background `check_version` + `current_account` probe is running.
    Checking,
    /// CLI version and user account were verified.
    Verified(FeishuConnectionInfo),
    /// Verification failed with safe actionable guidance.
    Failed(ProbeFailure),
}

type ProbeResult = (u64, Result<FeishuConnectionInfo, Option<ProbeFailure>>);

/// Background connection probe (`check_version` + `current_account`) using
/// `settings.feishu.cli_path`, reusable in Settings → Plugins → Feishu.
pub(crate) struct FeishuConnectionProbe {
    state: ProbeState,
    pending: Option<CancelToken>,
    generation: u64,
    sender: Sender<ProbeResult>,
    receiver: Receiver<ProbeResult>,
    waker: Option<Waker>,
}

impl Default for FeishuConnectionProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FeishuConnectionProbe {
    fn drop(&mut self) {
        self.reset();
    }
}

impl FeishuConnectionProbe {
    /// Creates an idle probe with no background check running.
    #[must_use]
    pub(crate) fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            state: ProbeState::Idle,
            pending: None,
            generation: 0,
            sender,
            receiver,
            waker: None,
        }
    }

    /// Installs the Rune `Waker` so completed checks wake the UI immediately.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Current probe state.
    #[must_use]
    pub(crate) fn state(&self) -> &ProbeState {
        &self.state
    }

    /// Whether a background check is currently in flight.
    #[must_use]
    pub(crate) fn is_checking(&self) -> bool {
        self.pending.is_some()
    }

    /// Cancels any active check and returns to [`ProbeState::Idle`].
    pub(crate) fn reset(&mut self) {
        if let Some(cancel) = self.pending.take() {
            cancel.cancel();
        }
        self.generation = self.generation.wrapping_add(1);
        self.state = ProbeState::Idle;
    }

    /// Starts a manual background probe for `cli_path` (empty means `PATH`).
    pub(crate) fn start(&mut self, cli_path: &str) -> Result<(), SettingsError> {
        validate_cli_path(cli_path)?;
        self.reset();
        let generation = self.generation;
        let cancel = CancelToken::new();
        self.pending = Some(cancel.clone());
        self.state = ProbeState::Checking;

        let path = cli_path.to_owned();
        let sender = self.sender.clone();
        let waker = self.waker.clone();
        if rune::task::spawn("pica-feishu-probe", move || {
            let outcome = run_probe(&path, &cancel);
            if sender.send((generation, outcome)).is_ok()
                && let Some(wake) = &waker
            {
                wake();
            }
        })
        .is_err()
        {
            self.pending = None;
            self.state = ProbeState::Failed(ProbeFailure::Failed);
        }
        Ok(())
    }

    /// Drains finished probe results on the UI thread. Returns `true` if changed.
    pub(crate) fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok((generation, outcome)) = self.receiver.try_recv() {
            if generation != self.generation {
                continue;
            }
            self.pending = None;
            changed = true;
            self.state = match outcome {
                Ok(info) => ProbeState::Verified(info),
                Err(Some(failure)) => ProbeState::Failed(failure),
                Err(None) => ProbeState::Idle,
            };
        }
        changed
    }

    /// Localized status copy matching GPUI Settings → Plugins → Feishu.
    #[must_use]
    pub(crate) fn status_text(&self) -> String {
        match &self.state {
            ProbeState::Idle => i18n::tr("settings.feishu_manual_check"),
            ProbeState::Checking => i18n::tr("settings.feishu_checking"),
            ProbeState::Verified(info) => i18n::text(
                "settings.feishu_verified",
                &[
                    ("version".to_owned(), info.version.clone()),
                    ("account".to_owned(), info.account.as_str().to_owned()),
                ],
                "Feishu CLI account verified",
            ),
            ProbeState::Failed(failure) => failure.message(),
        }
    }
}

fn run_probe(
    cli_path: &str,
    cancel: &CancelToken,
) -> Result<FeishuConnectionInfo, Option<ProbeFailure>> {
    let mut cli = lark_cli(cli_path);
    let map_err = |err: LarkError| {
        if matches!(err, LarkError::Cancelled) {
            None
        } else {
            Some(ProbeFailure::from_error(&err))
        }
    };
    let version = cli.check_version(cancel).map_err(map_err)?;
    let account = LarkTransport::current_account(&mut cli, cancel).map_err(map_err)?;
    Ok(FeishuConnectionInfo { version, account })
}

// ---------------------------------------------------------------------------
// 4. Modal Definitions & Interactive Block-by-Block Conflict Resolver
// ---------------------------------------------------------------------------

/// Purpose of the validated URL / token input dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UrlPurpose {
    /// Import a Feishu document into `directory` (`None` is workspace root).
    Import {
        /// Optional target workspace directory.
        directory: Option<WorkspacePath>,
    },
    /// Link an existing local note to a Feishu document.
    Link {
        /// Target workspace-relative note path.
        path: WorkspacePath,
    },
}

/// Destination option when creating a new Feishu document from a local note.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CreateDestination {
    /// User's personal space root (`CreateParent::Root`).
    #[default]
    MySpace,
    /// User's personal Wiki library (`CreateParent::Position("my_library")`).
    MyLibrary,
    /// Explicit Drive folder or Wiki node URL/token (`CreateParent::Token`).
    FolderOrWiki,
}

impl CreateDestination {
    #[must_use]
    const fn index(self) -> usize {
        match self {
            Self::MySpace => 0,
            Self::MyLibrary => 1,
            Self::FolderOrWiki => 2,
        }
    }

    #[must_use]
    const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::MyLibrary,
            2 => Self::FolderOrWiki,
            _ => Self::MySpace,
        }
    }
}

/// Review confirmation payload for Pull, Rendering follow-up, Push, or Unlink.
#[derive(Clone, Debug)]
pub(crate) enum ReviewKind {
    /// Apply remote updates or a clean three-way merge to the local note.
    Pull {
        /// Planned pull/merge payload.
        pull: Arc<DocxPull>,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
        /// Whether local text differs from `pull.result`.
        has_diff: bool,
    },
    /// Offer to align the local note with Feishu's normalized rendering after write.
    Rendering {
        /// Planned rendering pull payload.
        pull: Arc<DocxPull>,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
        /// Whether local text differs from `pull.result`.
        has_diff: bool,
    },
    /// Overwrite the linked Feishu document after explicit loss acknowledgment.
    Push {
        /// Planned overwrite payload with fail-closed loss detection.
        push: Arc<DocxPush>,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
        /// User acknowledgment checkbox state (required when `!push.losses.is_empty()`).
        acknowledged: bool,
        /// Whether local text differs from Base.
        has_diff: bool,
    },
    /// Remove local sync metadata only; leaves both note and Feishu doc untouched.
    Unlink {
        /// Persisted link record to remove.
        record: Arc<SyncRecord>,
        /// Target note path.
        path: WorkspacePath,
    },
}

/// Interactive block-by-block three-way conflict resolver state.
///
/// Non-conflicting edits from either side are automatically preserved by
/// `pica-lark`; every conflicting region is decided explicitly by the user.
#[derive(Clone, Debug)]
pub(crate) struct ConflictResolver {
    /// Headless three-way conflict plan from `pica-lark`.
    pub conflict: Arc<DocxConflict>,
    /// Target note path.
    pub path: WorkspacePath,
    /// Open document handle.
    pub document: DocumentId,
    choices: Vec<Keep>,
}

impl ConflictResolver {
    /// Creates a resolver defaulting every conflict block to [`Keep::Local`].
    #[must_use]
    pub(crate) fn new(
        conflict: Arc<DocxConflict>,
        path: WorkspacePath,
        document: DocumentId,
    ) -> Self {
        let choices = vec![Keep::Local; conflict.blocks.len()];
        Self {
            conflict,
            path,
            document,
            choices,
        }
    }

    /// Conflicting regions in document order.
    #[must_use]
    pub(crate) fn blocks(&self) -> &[ConflictBlock] {
        &self.conflict.blocks
    }

    /// Current per-block choices.
    #[must_use]
    pub(crate) fn choices(&self) -> &[Keep] {
        &self.choices
    }

    /// Current choice for block `index`.
    #[must_use]
    pub(crate) fn choice(&self, index: usize) -> Option<Keep> {
        self.choices.get(index).copied()
    }

    /// Sets the kept side for block `index`.
    pub(crate) fn set_choice(&mut self, index: usize, keep: Keep) {
        if let Some(slot) = self.choices.get_mut(index) {
            *slot = keep;
        }
    }

    /// Toggles block `index` between [`Keep::Local`] and [`Keep::Remote`].
    pub(crate) fn toggle_choice(&mut self, index: usize) {
        if let Some(slot) = self.choices.get_mut(index) {
            *slot = match *slot {
                Keep::Local => Keep::Remote,
                Keep::Remote => Keep::Local,
            };
        }
    }

    /// Sets every conflict block to `keep`.
    pub(crate) fn choose_all(&mut self, keep: Keep) {
        self.choices.fill(keep);
    }

    /// Builds the resolved [`DocxPull`] with all non-conflicting edits kept.
    pub(crate) fn resolve(&self) -> Result<DocxPull, LarkError> {
        self.conflict.resolve(&self.choices)
    }
}

/// Active Feishu modal covering all six registered commands.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub(crate) enum FeishuModal {
    /// Strict `feishu.cn` Docx/Wiki URL or bare token prompt.
    UrlInput {
        /// Import or Link workflow.
        purpose: UrlPurpose,
        /// Inline validation error, if any.
        error: Option<String>,
    },
    /// Cancellable background progress dialog.
    Working {
        /// Localization key describing the active operation.
        title_key: &'static str,
        /// Latest media localization progress, when known.
        progress: Option<ImportProgress>,
    },
    /// Preview of an imported Feishu document before writing note & link.
    ImportPreview {
        /// Fetched & media-localized document.
        imported: Arc<ImportedDoc>,
        /// Optional target workspace directory.
        directory: Option<WorkspacePath>,
        /// Sanitized `.md` file name proposed for the workspace.
        suggested_name: String,
    },
    /// First-link confirmation when no common Base exists (Local vs Remote).
    FirstLink {
        /// Fetched preview with held media (zero writes until confirmed).
        link: Arc<FirstLink>,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
    },
    /// Destination selector & upload preview for creating a new remote doc.
    Create {
        /// Target workspace/note metadata and chosen parent.
        request: NewDocument,
        /// Frozen note snapshot (re-checked before upload).
        local: LocalSnapshot,
        /// Sandboxed media resolver for staging local attachments.
        files: MediaFiles,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
        /// Selected destination tab.
        destination: CreateDestination,
        /// Prepared upload preview once the user clicked Next.
        upload: Option<Arc<Upload>>,
        /// Validation or stale-note error, if any.
        error: Option<String>,
    },
    /// Read-only `DiffView` comparing local note vs remote document.
    Diff {
        /// Target note path.
        path: WorkspacePath,
        /// Remote document title.
        remote_title: String,
        /// Added lines in remote relative to local.
        additions: usize,
        /// Removed lines in local relative to remote.
        deletions: usize,
    },
    /// Explicit confirmation for Pull, Rendering follow-up, Push, or Unlink.
    Review(ReviewKind),
    /// Interactive block-by-block three-way conflict resolver.
    Conflict(ConflictResolver),
}

// ---------------------------------------------------------------------------
// 5. FeishuHostState (Modal + Background Jobs + Link Status Cache)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct SharedProgress(Arc<Mutex<Option<ImportProgress>>>);

impl SharedProgress {
    fn publish(&self, progress: ImportProgress) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(progress);
    }

    fn take(&self) -> Option<ImportProgress> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

struct ActiveJob {
    id: u64,
    cancel: CancelToken,
    progress: SharedProgress,
}

struct LinkedTarget {
    record: SyncRecord,
    path: WorkspacePath,
    document: DocumentId,
    local: LocalSnapshot,
    files: MediaFiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingModalAction {
    SubmitUrl,
    ConfirmImport,
    FirstLinkChoice { keep_remote: bool },
    CreatePreview,
    ConfirmCreate,
    ConfirmReview,
    ApplyConflict(Option<Keep>),
}

enum WorkerOutcome {
    Imported {
        imported: ImportedDoc,
        directory: Option<WorkspacePath>,
    },
    PreparedLink {
        link: FirstLink,
        path: WorkspacePath,
        document: DocumentId,
    },
    FetchedFirstLinkMedia {
        link: Arc<FirstLink>,
        path: WorkspacePath,
        document: DocumentId,
    },
    FetchedDiff {
        path: WorkspacePath,
        remote_title: String,
        local: String,
        remote: String,
    },
    PlannedSync {
        record: SyncRecord,
        path: WorkspacePath,
        document: DocumentId,
        plan: DocxPlan,
    },
    PreparedPush {
        push: DocxPush,
        base_content: String,
        path: WorkspacePath,
        document: DocumentId,
    },
    RecheckedPull {
        pull: Arc<DocxPull>,
        path: WorkspacePath,
        document: DocumentId,
    },
    WrittenDoc {
        outcome: WriteOutcome,
        path: WorkspacePath,
        document: DocumentId,
        done_key: &'static str,
    },
}

struct WorkerMessage {
    job_id: u64,
    result: Result<WorkerOutcome, LarkError>,
}

/// Manages active Feishu modal state, cancellable background `lark-cli` jobs,
/// and the per-workspace link status cache.
pub(crate) struct FeishuHostState {
    store_root: Option<PathBuf>,
    gate: Arc<SyncGate>,
    modal: Option<FeishuModal>,
    url_edit: TextEdit,
    parent_edit: TextEdit,
    diff_state: DiffState,
    active_job: Option<ActiveJob>,
    next_job_id: u64,
    sender: Sender<WorkerMessage>,
    receiver: Receiver<WorkerMessage>,
    waker: Option<Waker>,
    pending_action: Option<PendingModalAction>,
    links: HashMap<WorkspacePath, ContentHash>,
    links_rx: Option<Receiver<Vec<(String, ContentHash)>>>,
    remote_states: HashMap<WorkspacePath, RemoteState>,
    local_cache: RefCell<Option<(DocumentId, Revision, bool)>>,
}

impl Default for FeishuHostState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FeishuHostState {
    fn drop(&mut self) {
        if let Some(job) = self.active_job.take() {
            job.cancel.cancel();
        }
    }
}

impl FeishuHostState {
    /// Creates an idle Feishu host using the user's private data store.
    #[must_use]
    pub(crate) fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            store_root: None,
            gate: Arc::new(SyncGate::new()),
            modal: None,
            url_edit: TextEdit::default(),
            parent_edit: TextEdit::default(),
            diff_state: DiffState::default(),
            active_job: None,
            next_job_id: 1,
            sender,
            receiver,
            waker: None,
            pending_action: None,
            links: HashMap::new(),
            links_rx: None,
            remote_states: HashMap::new(),
            local_cache: RefCell::new(None),
        }
    }

    /// Creates a Feishu host backed by a custom private store root (for tests).
    #[must_use]
    pub(crate) fn with_store_root(root: impl Into<PathBuf>) -> Self {
        let mut host = Self::new();
        host.store_root = Some(root.into());
        host
    }

    /// Shares one process-local [`SyncGate`] across multiple Rune windows.
    #[must_use]
    pub(crate) fn with_gate(mut self, gate: Arc<SyncGate>) -> Self {
        self.gate = gate;
        self
    }

    /// Overrides the private link store root (`None` uses the platform user dir).
    pub(crate) fn set_store_root(&mut self, root: Option<PathBuf>) {
        self.store_root = root;
        self.links.clear();
        self.remote_states.clear();
        self.local_cache.replace(None);
    }

    /// Installs the Rune `Waker` so finished background jobs wake the UI loop.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Tears down modals, cancels running jobs, and clears cached link state
    /// when the `feishu` official plugin is disabled at runtime.
    pub(crate) fn disable_plugin(&mut self) {
        self.cancel_active_job();
        self.close_modal();
        self.links.clear();
        self.remote_states.clear();
        self.local_cache.replace(None);
    }

    /// Active modal dialog, if any.
    #[must_use]
    pub(crate) fn modal(&self) -> Option<&FeishuModal> {
        self.modal.as_ref()
    }

    /// Whether any Feishu modal is currently open.
    #[must_use]
    pub(crate) fn has_modal(&self) -> bool {
        self.modal.is_some()
    }

    /// Whether a background `lark-cli` job is currently running.
    #[must_use]
    pub(crate) fn is_busy(&self) -> bool {
        self.active_job.is_some()
    }

    /// Read-only access to the active `DiffState` backing `DiffView`.
    #[must_use]
    pub(crate) fn diff_state(&self) -> &DiffState {
        &self.diff_state
    }

    /// Mutable access to the active `DiffState` backing `DiffView`.
    pub(crate) fn diff_state_mut(&mut self) -> &mut DiffState {
        &mut self.diff_state
    }

    /// Short URL / token input state for [`FeishuModal::UrlInput`].
    #[must_use]
    pub(crate) fn url_edit(&self) -> &TextEdit {
        &self.url_edit
    }

    /// Mutable short URL / token input state (never document storage).
    pub(crate) fn url_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.url_edit
    }

    /// Short folder / Wiki parent input state for [`FeishuModal::Create`].
    #[must_use]
    pub(crate) fn parent_edit(&self) -> &TextEdit {
        &self.parent_edit
    }

    /// Mutable short folder / Wiki parent input state (never document storage).
    pub(crate) fn parent_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.parent_edit
    }

    /// Closes the active modal, cancelling any running background job first.
    pub(crate) fn close_modal(&mut self) {
        if matches!(self.modal, Some(FeishuModal::Working { .. })) {
            self.cancel_active_job();
        }
        self.modal = None;
        self.pending_action = None;
        self.diff_state.set_files(Vec::new());
    }

    /// Requests cancellation of any in-flight `lark-cli` process.
    pub(crate) fn cancel_active_job(&mut self) {
        if let Some(job) = self.active_job.take() {
            job.cancel.cancel();
        }
        if matches!(self.modal, Some(FeishuModal::Working { .. })) {
            self.modal = None;
        }
    }

    /// Switches Unified vs Split layout on the active `DiffView`.
    pub(crate) fn set_diff_mode(&mut self, mode: DiffMode) {
        self.diff_state.set_mode(mode);
    }

    /// Selects destination tab inside [`FeishuModal::Create`].
    pub(crate) fn set_create_destination(&mut self, destination: CreateDestination) {
        if let Some(FeishuModal::Create {
            destination: slot,
            error,
            ..
        }) = &mut self.modal
        {
            *slot = destination;
            *error = None;
        }
    }

    /// Returns from Step 2 (upload preview) to Step 1 (destination choice) in Create.
    pub(crate) fn back_to_create_destination(&mut self) {
        if let Some(FeishuModal::Create { upload, error, .. }) = &mut self.modal {
            *upload = None;
            *error = None;
        }
    }

    /// Toggles the fail-closed loss acknowledgment checkbox for a Push review.
    pub(crate) fn toggle_push_acknowledged(&mut self) {
        if let Some(FeishuModal::Review(ReviewKind::Push { acknowledged, .. })) = &mut self.modal {
            *acknowledged = !*acknowledged;
        }
    }

    /// Updates one conflict block's kept side inside [`FeishuModal::Conflict`].
    pub(crate) fn set_conflict_choice(&mut self, index: usize, keep: Keep) {
        if let Some(FeishuModal::Conflict(resolver)) = &mut self.modal {
            resolver.set_choice(index, keep);
        }
    }

    fn queue_action(&mut self, action: PendingModalAction) {
        self.pending_action = Some(action);
    }

    /// Re-reads persisted Docx links for `workspace` on a background thread so
    /// startup `poll` never blocks on filesystem reads.
    pub(crate) fn reload_links_async(&mut self, workspace: &WorkspaceSession) {
        let store_root = self.store_root.clone();
        let ws_root = workspace.root().to_path_buf();
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.links_rx = Some(rx);
        let _ = rune::task::spawn("pica-feishu-links", move || {
            let links_dir = store_path(store_root.as_deref()).join("links");
            let pairs = if links_dir.is_dir() {
                let records = link_store(store_root.as_deref())
                    .and_then(|store| store.list())
                    .unwrap_or_default();
                let root = std::fs::canonicalize(&ws_root).unwrap_or(ws_root);
                records
                    .into_iter()
                    .filter(|rec| rec.remote_kind == RemoteKind::Docx && rec.workspace_root == root)
                    .filter_map(|rec| {
                        let rel = rec
                            .local_path
                            .strip_prefix(&root)
                            .ok()?
                            .to_str()?
                            .to_owned();
                        Some((rel, rec.base.content_hash))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let _ = tx.send(pairs);
            if let Some(waker) = waker {
                waker();
            }
        });
    }

    /// Drains any completed background [`Self::reload_links_async`] result.
    pub(crate) fn poll_links(&mut self, workspace: &WorkspaceSession) -> bool {
        let Some(pairs) = self.links_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return false;
        };
        self.links_rx = None;
        self.links = pairs
            .into_iter()
            .filter_map(|(rel, hash)| Some((workspace.resolve(&rel).ok()?, hash)))
            .collect();
        self.remote_states
            .retain(|path, _| self.links.contains_key(path));
        self.local_cache.replace(None);
        true
    }

    /// Re-reads persisted Docx links for `workspace` without creating an empty
    /// private store directory on first open.
    pub(crate) fn reload_links(&mut self, workspace: &WorkspaceSession) {
        let links_dir = store_path(self.store_root.as_deref()).join("links");
        let records = if links_dir.is_dir() {
            link_store(self.store_root.as_deref())
                .and_then(|store| store.list())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let root = std::fs::canonicalize(workspace.root()).unwrap_or_default();
        self.links = records
            .iter()
            .filter(|rec| rec.remote_kind == RemoteKind::Docx && rec.workspace_root == root)
            .filter_map(|rec| {
                let rel = rec.local_path.strip_prefix(&root).ok()?.to_str()?;
                Some((workspace.resolve(rel).ok()?, rec.base.content_hash.clone()))
            })
            .collect();
        self.remote_states
            .retain(|path, _| self.links.contains_key(path));
        self.local_cache.replace(None);
    }

    /// Records the remote state discovered during an explicit sync check.
    pub(crate) fn mark_remote_state(&mut self, path: &WorkspacePath, state: Option<RemoteState>) {
        match state {
            Some(remote) => {
                self.remote_states.insert(path.clone(), remote);
            }
            None => {
                self.remote_states.remove(path);
            }
        }
    }

    /// Computes the status-bar [`FeishuLinkStatus`] for `document`.
    #[must_use]
    pub(crate) fn link_status(
        &self,
        workspace: &WorkspaceSession,
        document: Option<DocumentId>,
    ) -> FeishuLinkStatus {
        let Some(doc_id) = document else {
            return FeishuLinkStatus::Unlinked;
        };
        let Some(path) = workspace.document_path(doc_id) else {
            return FeishuLinkStatus::Unlinked;
        };
        let Some(base_hash) = self.links.get(path) else {
            return FeishuLinkStatus::Unlinked;
        };
        if let Some(remote) = self.remote_states.get(path) {
            return match remote {
                RemoteState::Updated => FeishuLinkStatus::RemoteUpdated,
                RemoteState::Conflict => FeishuLinkStatus::Conflict,
            };
        }
        let Some(session) = workspace.document(doc_id) else {
            return FeishuLinkStatus::Synced;
        };
        let revision = session.revision();
        let cached = *self.local_cache.borrow();
        let changed = match cached {
            Some((id, at, changed)) if id == doc_id && at == revision => changed,
            _ => {
                let changed = ContentHash::from_rope(session.text()) != *base_hash;
                self.local_cache.replace(Some((doc_id, revision, changed)));
                changed
            }
        };
        if changed {
            FeishuLinkStatus::LocalChanges
        } else {
            FeishuLinkStatus::Synced
        }
    }

    /// Dispatches one of the six registered Feishu commands.
    pub(crate) fn run_command(
        &mut self,
        command: FeishuCommand,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        if self.active_job.is_some() {
            return toast("feishu_sync.task_check");
        }
        match command {
            FeishuCommand::Import => {
                self.url_edit = TextEdit::default();
                self.modal = Some(FeishuModal::UrlInput {
                    purpose: UrlPurpose::Import { directory: target },
                    error: None,
                });
                Vec::new()
            }
            FeishuCommand::Link => self.begin_link(target, active_document, workspace),
            FeishuCommand::Create => self.begin_create(target, active_document, workspace),
            FeishuCommand::Sync => self.begin_sync(target, active_document, workspace, cli_path),
            FeishuCommand::Diff => self.begin_diff(target, active_document, workspace, cli_path),
            FeishuCommand::Unlink => self.begin_unlink(target, active_document, workspace),
        }
    }

    fn resolve_target(
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &WorkspaceSession,
    ) -> Option<WorkspacePath> {
        target.or_else(|| active_document.and_then(|id| workspace.document_path(id).cloned()))
    }

    fn linked_record(
        &self,
        workspace: &WorkspaceSession,
        path: &WorkspacePath,
    ) -> Result<Option<SyncRecord>, LarkError> {
        let Ok(local) = std::fs::canonicalize(workspace.absolute(path)) else {
            return Ok(None);
        };
        if !store_path(self.store_root.as_deref())
            .join("links")
            .is_dir()
        {
            return Ok(None);
        }
        let store = link_store(self.store_root.as_deref())?;
        Ok(store
            .list()?
            .into_iter()
            .find(|rec| rec.remote_kind == RemoteKind::Docx && rec.local_path == local))
    }

    fn ensure_open(
        workspace: &mut WorkspaceSession,
        path: &WorkspacePath,
    ) -> Result<DocumentId, String> {
        if let Some(id) = workspace.find_open(path) {
            return Ok(id);
        }
        workspace
            .open_document(path)
            .map_err(|_| i18n::tr("feishu_sync.err_other"))
    }

    fn canonical_pair(
        workspace: &WorkspaceSession,
        path: &WorkspacePath,
    ) -> Option<(PathBuf, PathBuf)> {
        Some((
            std::fs::canonicalize(workspace.root()).ok()?,
            std::fs::canonicalize(workspace.absolute(path)).ok()?,
        ))
    }

    fn prepare_linked_target(
        &self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
    ) -> Result<LinkedTarget, String> {
        let path = Self::resolve_target(target, active_document, workspace)
            .ok_or_else(|| i18n::tr("feishu_sync.no_note"))?;
        let record = match self.linked_record(workspace, &path) {
            Ok(Some(rec)) => rec,
            Ok(None) => return Err(i18n::tr("feishu_sync.not_linked")),
            Err(err) => return Err(failure_text(&err)),
        };
        let document = Self::ensure_open(workspace, &path)?;
        let local = workspace
            .document(document)
            .map(LocalSnapshot::capture)
            .ok_or_else(|| i18n::tr("feishu_sync.err_other"))?;
        let files = workspace.media_files(&path);
        Ok(LinkedTarget {
            record,
            path,
            document,
            local,
            files,
        })
    }

    fn begin_link(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let Some(path) = Self::resolve_target(target, active_document, workspace) else {
            return toast("feishu_sync.no_note");
        };
        if !matches!(self.linked_record(workspace, &path), Ok(None)) {
            return toast("feishu_sync.already_linked");
        }
        self.url_edit = TextEdit::default();
        self.modal = Some(FeishuModal::UrlInput {
            purpose: UrlPurpose::Link { path },
            error: None,
        });
        Vec::new()
    }

    fn begin_create(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let Some(path) = Self::resolve_target(target, active_document, workspace) else {
            return toast("feishu_sync.no_note");
        };
        if !matches!(self.linked_record(workspace, &path), Ok(None)) {
            return toast("feishu_sync.already_linked");
        }
        let Ok(document) = Self::ensure_open(workspace, &path) else {
            return toast("feishu_sync.err_other");
        };
        let (Some((workspace_root, local_path)), Some(local)) = (
            Self::canonical_pair(workspace, &path),
            workspace.document(document).map(LocalSnapshot::capture),
        ) else {
            return toast("feishu_sync.err_other");
        };
        let fallback_title = path.file_name().trim_end_matches(".md").to_owned();
        let files = workspace.media_files(&path);
        self.parent_edit = TextEdit::default();
        self.modal = Some(FeishuModal::Create {
            request: NewDocument {
                workspace_root,
                local_path,
                fallback_title,
                parent: CreateParent::Root,
            },
            local,
            files,
            path,
            document,
            destination: CreateDestination::MySpace,
            upload: None,
            error: None,
        });
        Vec::new()
    }

    fn begin_sync(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let target = match self.prepare_linked_target(target, active_document, workspace) {
            Ok(t) => t,
            Err(msg) => return toast_msg(msg),
        };
        let gate = Arc::clone(&self.gate);
        self.spawn_cli_job(
            "feishu_sync.task_check",
            cli_path,
            move |cli, cancel, progress| {
                let _permit = gate.try_begin(&target.record.file_token)?;
                let plan =
                    with_context(&cli, target.files, MediaLimits::default(), &cancel, |ctx| {
                        plan_docx_sync(&target.record, target.local, ctx, &mut |p| {
                            progress.publish(p)
                        })
                    })?;
                Ok(WorkerOutcome::PlannedSync {
                    record: target.record,
                    path: target.path,
                    document: target.document,
                    plan,
                })
            },
        )
    }

    fn begin_diff(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let target = match self.prepare_linked_target(target, active_document, workspace) {
            Ok(t) => t,
            Err(msg) => return toast_msg(msg),
        };
        let remote_title = target.record.file_name.clone();
        // Zero download limits + HoldingSink strictly guarantee zero local writes,
        // zero remote writes, and zero media downloads during read-only diff.
        let read_only = MediaLimits {
            per_file: 0,
            total: 0,
            files: 0,
        };
        self.spawn_cli_job(
            "feishu_sync.task_diff",
            cli_path,
            move |cli, cancel, progress| {
                let local_text = target.local.rope.to_string();
                let rendered = with_context(&cli, target.files, read_only, &cancel, |ctx| {
                    fetch_rendering(&target.record, &local_text, ctx, &mut |p| {
                        progress.publish(p)
                    })
                })?;
                Ok(WorkerOutcome::FetchedDiff {
                    path: target.path,
                    remote_title,
                    local: local_text,
                    remote: rendered.text,
                })
            },
        )
    }

    fn begin_unlink(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let Some(path) = Self::resolve_target(target, active_document, workspace) else {
            return toast("feishu_sync.no_note");
        };
        match self.linked_record(workspace, &path) {
            Ok(Some(record)) => {
                self.modal = Some(FeishuModal::Review(ReviewKind::Unlink {
                    record: Arc::new(record),
                    path,
                }));
                Vec::new()
            }
            Ok(None) => toast("feishu_sync.not_linked"),
            Err(err) => toast_msg(failure_text(&err)),
        }
    }

    /// Validates and submits [`FeishuModal::UrlInput`], starting the background fetch.
    pub(crate) fn submit_url(
        &mut self,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let purpose = match &self.modal {
            Some(FeishuModal::UrlInput { purpose, .. }) => purpose.clone(),
            _ => return Vec::new(),
        };
        let source = match validate_doc_source(&self.url_edit.text) {
            Ok(source) => source,
            Err(_) => {
                if let Some(FeishuModal::UrlInput { error, .. }) = &mut self.modal {
                    *error = Some(i18n::tr("feishu_sync.invalid_url"));
                }
                return Vec::new();
            }
        };
        match purpose {
            UrlPurpose::Import { directory } => {
                let note_dir = directory
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let Ok(probe) = workspace.resolve(&join_rel(&note_dir, "import.md")) else {
                    return toast("feishu_sync.err_other");
                };
                let files = workspace.media_files(&probe);
                self.spawn_cli_job(
                    "feishu_sync.task_import",
                    cli_path,
                    move |cli, cancel, progress| {
                        let req = ImportRequest {
                            source: &source,
                            note_dir: &note_dir,
                            limits: MediaLimits::default(),
                        };
                        let imported = import_document(
                            &mut lark_cli(&cli),
                            &mut WorkspaceSink(files),
                            &req,
                            &mut |p| progress.publish(p),
                            &cancel,
                        )?;
                        Ok(WorkerOutcome::Imported {
                            imported,
                            directory,
                        })
                    },
                )
            }
            UrlPurpose::Link { path } => {
                let Ok(document) = Self::ensure_open(workspace, &path) else {
                    return toast("feishu_sync.err_other");
                };
                let (Some((workspace_root, local_path)), Some(local)) = (
                    Self::canonical_pair(workspace, &path),
                    workspace.document(document).map(LocalSnapshot::capture),
                ) else {
                    return toast("feishu_sync.err_other");
                };
                let files = workspace.media_files(&path);
                let req = LinkRequest {
                    workspace_root,
                    local_path,
                    source,
                };
                self.spawn_cli_job(
                    "feishu_sync.task_link",
                    cli_path,
                    move |cli, cancel, progress| {
                        let link =
                            with_context(&cli, files, MediaLimits::default(), &cancel, |ctx| {
                                prepare_link(&req, local, ctx, &mut |p| progress.publish(p))
                            })?;
                        Ok(WorkerOutcome::PreparedLink {
                            link,
                            path,
                            document,
                        })
                    },
                )
            }
        }
    }

    /// Confirms [`FeishuModal::ImportPreview`]: writes the local Markdown note
    /// atomically, saves its Docx sync link, and emits open/toast actions.
    pub(crate) fn confirm_import(
        &mut self,
        workspace: &mut WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let (imported, directory, wanted) = match self.modal.take() {
            Some(FeishuModal::ImportPreview {
                imported,
                directory,
                suggested_name,
            }) => (imported, directory, suggested_name),
            other => {
                self.modal = other;
                return Vec::new();
            }
        };
        let created = (|| {
            let free = workspace
                .free_name(directory.as_ref(), &wanted, false)
                .map_err(|e| e.to_string())?;
            let dir_str = directory
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            let path = workspace
                .resolve(&join_rel(&dir_str, &free))
                .map_err(|e| e.to_string())?;
            workspace
                .create_file(&path, &imported.text, false)
                .map_err(|e| e.to_string())?;
            let (root, local) =
                Self::canonical_pair(workspace, &path).ok_or_else(|| "canonical".to_owned())?;
            Ok::<_, String>((path, root, local))
        })();
        let Ok((path, root, local)) = created else {
            return toast("feishu_sync.err_other");
        };
        let title = imported.title.clone().unwrap_or(wanted);
        let saved = SyncRecord::new_docx(
            root,
            local,
            imported.account.clone(),
            (&imported.document_id, &imported.source, &title),
            BaseSnapshot::new(imported.text.clone(), imported.revision.clone()),
            None,
        )
        .and_then(|rec| link_store(self.store_root.as_deref())?.save(&rec));
        self.reload_links(workspace);

        let mut actions = vec![FeishuHostAction::OpenNote(path.to_string())];
        if saved.is_err() {
            actions.push(FeishuHostAction::Notice(i18n::tr(
                "feishu_sync.err_link_not_saved",
            )));
        } else {
            let done = i18n::text(
                "feishu_sync.imported",
                &[("name".to_owned(), path.file_name().to_owned())],
                "Imported",
            );
            actions.push(FeishuHostAction::Toast(done));
        }
        if !imported.report.skipped.is_empty() {
            actions.push(FeishuHostAction::Notice(skipped_media_text(
                imported.report.skipped.len(),
            )));
        }
        actions
    }

    /// Executes the user's explicit one-side choice in [`FeishuModal::FirstLink`].
    pub(crate) fn choose_first_link(
        &mut self,
        keep_remote: bool,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let (link, path, document) = match self.modal.take() {
            Some(FeishuModal::FirstLink {
                link,
                path,
                document,
            }) => (link, path, document),
            other => {
                self.modal = other;
                return Vec::new();
            }
        };
        self.diff_state.set_files(Vec::new());
        if !keep_remote {
            let res = link_store(self.store_root.as_deref())
                .map_err(LarkError::from)
                .and_then(|store| link.keep_local(&store));
            self.reload_links(workspace);
            return match res {
                Ok(_) => toast("feishu_sync.linked"),
                Err(err) => toast_msg(failure_text(&err)),
            };
        }
        let files = workspace.media_files(&path);
        let gate = Arc::clone(&self.gate);
        self.spawn_cli_job("feishu_sync.task_apply", cli_path, move |cli, cancel, _| {
            let _permit = gate.try_begin(&link.record.file_token)?;
            with_context(&cli, files, MediaLimits::default(), &cancel, |ctx| {
                link.fetch_media(ctx)
            })?;
            Ok(WorkerOutcome::FetchedFirstLinkMedia {
                link,
                path,
                document,
            })
        })
    }

    /// Validates destination and prepares upload preview inside [`FeishuModal::Create`].
    pub(crate) fn preview_create(&mut self) {
        let parent_input = self.parent_edit.text.clone();
        let Some(FeishuModal::Create {
            request,
            local,
            files,
            destination,
            upload,
            error,
            ..
        }) = &mut self.modal
        else {
            return;
        };
        let parent = match destination {
            CreateDestination::MySpace => Ok(CreateParent::Root),
            CreateDestination::MyLibrary => Ok(CreateParent::Position("my_library".to_owned())),
            CreateDestination::FolderOrWiki => validate_create_parent(&parent_input)
                .map_err(|_| i18n::tr("feishu_sync.invalid_parent")),
        };
        match parent.and_then(|chosen| {
            request.parent = chosen;
            prepare_create(request, local, &NoteMedia(files.clone())).map_err(|e| failure_text(&e))
        }) {
            Ok(built) => {
                *upload = Some(Arc::new(built));
                *error = None;
            }
            Err(msg) => *error = Some(msg),
        }
    }

    /// Re-verifies the open note has not changed and creates the remote Feishu doc.
    pub(crate) fn confirm_create(
        &mut self,
        workspace: &WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let Some(FeishuModal::Create {
            local,
            document,
            upload,
            error,
            ..
        }) = &mut self.modal
        else {
            return Vec::new();
        };
        if upload.is_none() {
            return Vec::new();
        }
        let Some(session) = workspace.document(*document) else {
            return toast("feishu_sync.err_changed");
        };
        if local.verify_current(session).is_err() {
            *local = LocalSnapshot::capture(session);
            *upload = None;
            *error = Some(i18n::tr("feishu_sync.note_changed"));
            return Vec::new();
        }
        let Some(FeishuModal::Create {
            request,
            local,
            files,
            path,
            document,
            upload: Some(upload),
            ..
        }) = self.modal.take()
        else {
            return Vec::new();
        };
        let store_root = self.store_root.clone();
        self.spawn_cli_job(
            "feishu_sync.task_create",
            cli_path,
            move |cli, cancel, _| {
                let store = link_store(store_root.as_deref())?;
                let outcome = with_context(&cli, files, MediaLimits::default(), &cancel, |ctx| {
                    create_document(&request, &local, &upload, ctx, &store)
                })?;
                Ok(WorkerOutcome::WrittenDoc {
                    outcome,
                    path,
                    document,
                    done_key: "feishu_sync.created",
                })
            },
        )
    }

    /// Applies the user's per-block (or all-local / all-remote) choices in
    /// [`FeishuModal::Conflict`], running `recheck_remote` before applying.
    pub(crate) fn apply_conflict(
        &mut self,
        all_override: Option<Keep>,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let mut resolver = match self.modal.take() {
            Some(FeishuModal::Conflict(resolver)) => resolver,
            other => {
                self.modal = other;
                return Vec::new();
            }
        };
        if let Some(keep) = all_override {
            resolver.choose_all(keep);
        }
        match resolver.resolve() {
            Ok(pull) => {
                self.start_recheck_pull(Arc::new(pull), resolver.path, resolver.document, cli_path)
            }
            Err(err) => toast_msg(failure_text(&err)),
        }
    }

    /// Executes the confirmed action of [`FeishuModal::Review`].
    pub(crate) fn confirm_review(
        &mut self,
        workspace: &WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let review = match &self.modal {
            Some(FeishuModal::Review(kind)) => kind.clone(),
            _ => return Vec::new(),
        };
        match review {
            ReviewKind::Unlink { record, .. } => {
                self.close_modal();
                let removed =
                    link_store(self.store_root.as_deref()).and_then(|s| s.remove(&record.id));
                self.reload_links(workspace);
                if removed.is_ok() {
                    toast("feishu_sync.unlinked")
                } else {
                    toast("feishu_sync.err_other")
                }
            }
            ReviewKind::Pull {
                pull,
                path,
                document,
                ..
            }
            | ReviewKind::Rendering {
                pull,
                path,
                document,
                ..
            } => {
                self.close_modal();
                self.start_recheck_pull(pull, path, document, cli_path)
            }
            ReviewKind::Push {
                push,
                path,
                document,
                acknowledged,
                ..
            } => {
                if !push.losses.is_empty() && !acknowledged {
                    return Vec::new();
                }
                let kinds: Vec<RichKind> = push.losses.iter().map(|l| l.kind).collect();
                let approval = match push.approve(&kinds) {
                    Ok(a) => a,
                    Err(err) => return toast_msg(failure_text(&err)),
                };
                if !workspace
                    .document(document)
                    .is_some_and(|s| push.verify_local(s).is_ok())
                {
                    self.close_modal();
                    return toast_msg(failure_text(&LarkError::StalePlan));
                }
                self.close_modal();
                let files = workspace.media_files(&path);
                let store_root = self.store_root.clone();
                let gate = Arc::clone(&self.gate);
                self.spawn_cli_job("feishu_sync.task_push", cli_path, move |cli, cancel, _| {
                    let _permit = gate.try_begin(&push.document)?;
                    let store = link_store(store_root.as_deref())?;
                    let outcome =
                        with_context(&cli, files, MediaLimits::default(), &cancel, |ctx| {
                            push.execute(&approval, ctx, &store)
                        })?;
                    Ok(WorkerOutcome::WrittenDoc {
                        outcome,
                        path,
                        document,
                        done_key: "feishu_sync.pushed",
                    })
                })
            }
        }
    }

    fn start_recheck_pull(
        &mut self,
        pull: Arc<DocxPull>,
        path: WorkspacePath,
        document: DocumentId,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let store_root = self.store_root.clone();
        let gate = Arc::clone(&self.gate);
        self.spawn_cli_job("feishu_sync.task_apply", cli_path, move |cli, cancel, _| {
            let stored = link_store(store_root.as_deref())?.load(&pull.link_id)?;
            let _permit = gate.try_begin(&stored.file_token)?;
            pull.recheck_remote(&mut lark_cli(&cli), &cancel)?;
            Ok(WorkerOutcome::RecheckedPull {
                pull,
                path,
                document,
            })
        })
    }

    fn spawn_cli_job(
        &mut self,
        title_key: &'static str,
        cli_path: &str,
        work: impl FnOnce(String, CancelToken, SharedProgress) -> Result<WorkerOutcome, LarkError>
        + Send
        + 'static,
    ) -> Vec<FeishuHostAction> {
        if validate_cli_path(cli_path).is_err() {
            return toast("feishu_sync.err_cli");
        }
        self.cancel_active_job();
        let job_id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1).max(1);
        let cancel = CancelToken::new();
        let progress = SharedProgress::default();
        self.active_job = Some(ActiveJob {
            id: job_id,
            cancel: cancel.clone(),
            progress: progress.clone(),
        });
        self.modal = Some(FeishuModal::Working {
            title_key,
            progress: None,
        });
        let cli = cli_path.to_owned();
        let sender = self.sender.clone();
        let waker = self.waker.clone();
        if rune::task::spawn("pica-feishu-job", move || {
            let result = work(cli, cancel, progress);
            if sender.send(WorkerMessage { job_id, result }).is_ok()
                && let Some(wake) = &waker
            {
                wake();
            }
        })
        .is_err()
        {
            self.active_job = None;
            self.modal = None;
            return toast("feishu_sync.err_other");
        }
        Vec::new()
    }

    /// Executes any pending UI modal confirmation queued by [`modal_view`].
    pub(crate) fn process_pending(
        &mut self,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let Some(action) = self.pending_action.take() else {
            return Vec::new();
        };
        match action {
            PendingModalAction::SubmitUrl => self.submit_url(workspace, cli_path),
            PendingModalAction::ConfirmImport => self.confirm_import(workspace),
            PendingModalAction::FirstLinkChoice { keep_remote } => {
                self.choose_first_link(keep_remote, workspace, cli_path)
            }
            PendingModalAction::CreatePreview => {
                self.preview_create();
                Vec::new()
            }
            PendingModalAction::ConfirmCreate => self.confirm_create(workspace, cli_path),
            PendingModalAction::ConfirmReview => self.confirm_review(workspace, cli_path),
            PendingModalAction::ApplyConflict(override_all) => {
                self.apply_conflict(override_all, cli_path)
            }
        }
    }

    /// Polls progress updates and finished background jobs on the UI thread.
    pub(crate) fn drain(
        &mut self,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let mut actions = self.process_pending(workspace, cli_path);
        if let Some(job) = &self.active_job
            && let Some(latest) = job.progress.take()
            && let Some(FeishuModal::Working { progress, .. }) = &mut self.modal
        {
            *progress = Some(latest);
        }
        while let Ok(message) = self.receiver.try_recv() {
            if !self
                .active_job
                .as_ref()
                .is_some_and(|j| j.id == message.job_id)
            {
                continue;
            }
            self.active_job = None;
            if matches!(self.modal, Some(FeishuModal::Working { .. })) {
                self.modal = None;
            }
            match message.result {
                Err(LarkError::Cancelled) => {}
                Err(error) => {
                    self.reload_links(workspace);
                    actions.push(FeishuHostAction::Toast(failure_text(&error)));
                }
                Ok(outcome) => actions.extend(self.handle_outcome(outcome, workspace, cli_path)),
            }
        }
        actions
    }

    fn load_diff(&mut self, path: &WorkspacePath, old: &str, new: &str) -> bool {
        if old == new {
            self.diff_state.set_files(Vec::new());
            return false;
        }
        self.diff_state = build_diff_state(&path.to_string(), old, new, self.diff_state.mode());
        true
    }

    fn handle_outcome(
        &mut self,
        outcome: WorkerOutcome,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        match outcome {
            WorkerOutcome::Imported {
                imported,
                directory,
            } => {
                let suggested_name =
                    note_file_name(imported.title.as_deref(), imported.document_id.as_str());
                self.modal = Some(FeishuModal::ImportPreview {
                    imported: Arc::new(imported),
                    directory,
                    suggested_name,
                });
                Vec::new()
            }
            WorkerOutcome::PreparedLink {
                link,
                path,
                document,
            } => {
                if link.is_identical() {
                    let res = link_store(self.store_root.as_deref())
                        .map_err(LarkError::from)
                        .and_then(|s| link.keep_local(&s));
                    self.reload_links(workspace);
                    return match res {
                        Ok(_) => toast("feishu_sync.linked"),
                        Err(err) => toast_msg(failure_text(&err)),
                    };
                }
                self.load_diff(&path, &link.local.rope.to_string(), &link.remote_text);
                self.modal = Some(FeishuModal::FirstLink {
                    link: Arc::new(link),
                    path,
                    document,
                });
                Vec::new()
            }
            WorkerOutcome::FetchedFirstLinkMedia {
                link,
                path,
                document,
            } => self.commit_first_link_remote(&link, &path, document, workspace),
            WorkerOutcome::FetchedDiff {
                path,
                remote_title,
                local,
                remote,
            } => {
                let file = FileDiff::from_texts_with_context(
                    path.to_string(),
                    &local,
                    &remote,
                    DIFF_CONTEXT_LINES,
                );
                let (additions, deletions) = (file.additions(), file.deletions());
                if additions == 0 && deletions == 0 {
                    return toast("feishu_sync.up_to_date");
                }
                self.diff_state.set_files(vec![file]);
                self.modal = Some(FeishuModal::Diff {
                    path,
                    remote_title,
                    additions,
                    deletions,
                });
                Vec::new()
            }
            WorkerOutcome::PlannedSync {
                record,
                path,
                document,
                plan,
            } => self.handle_sync_plan(record, path, document, plan, workspace, cli_path),
            WorkerOutcome::PreparedPush {
                push,
                base_content,
                path,
                document,
            } => {
                let has_diff = self.load_diff(&path, &base_content, &push.local.rope.to_string());
                self.modal = Some(FeishuModal::Review(ReviewKind::Push {
                    push: Arc::new(push),
                    path,
                    document,
                    acknowledged: false,
                    has_diff,
                }));
                Vec::new()
            }
            WorkerOutcome::RecheckedPull {
                pull,
                path,
                document,
            } => self.commit_pull(&pull, &path, document, workspace),
            WorkerOutcome::WrittenDoc {
                outcome,
                path,
                document,
                done_key,
            } => {
                self.mark_remote_state(&path, None);
                self.reload_links(workspace);
                let actions = toast(done_key);
                if let Some(pull) = outcome.follow_up {
                    let has_diff =
                        self.load_diff(&path, &pull.local.rope.to_string(), &pull.result);
                    self.modal = Some(FeishuModal::Review(ReviewKind::Rendering {
                        pull: Arc::new(pull),
                        path,
                        document,
                        has_diff,
                    }));
                }
                actions
            }
        }
    }

    fn handle_sync_plan(
        &mut self,
        record: SyncRecord,
        path: WorkspacePath,
        document: DocumentId,
        plan: DocxPlan,
        workspace: &WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let remote = match &plan {
            DocxPlan::Pull(_) => Some(RemoteState::Updated),
            DocxPlan::Conflict(_) => Some(RemoteState::Conflict),
            _ => None,
        };
        self.mark_remote_state(&path, remote);
        match plan {
            DocxPlan::UpToDate => toast("feishu_sync.up_to_date"),
            DocxPlan::LocalChanges => {
                let Some(local) = workspace.document(document).map(LocalSnapshot::capture) else {
                    return toast_msg(failure_text(&LarkError::StalePlan));
                };
                let files = workspace.media_files(&path);
                let base_content = record.base.content.clone();
                let gate = Arc::clone(&self.gate);
                self.spawn_cli_job("feishu_sync.task_check", cli_path, move |cli, cancel, _| {
                    let _permit = gate.try_begin(&record.file_token)?;
                    let push = prepare_push(
                        &record,
                        local,
                        &NoteMedia(files),
                        &mut lark_cli(&cli),
                        &cancel,
                    )?;
                    Ok(WorkerOutcome::PreparedPush {
                        push,
                        base_content,
                        path,
                        document,
                    })
                })
            }
            DocxPlan::Pull(pull) => {
                let has_diff = self.load_diff(&path, &pull.local.rope.to_string(), &pull.result);
                self.modal = Some(FeishuModal::Review(ReviewKind::Pull {
                    pull: Arc::new(*pull),
                    path,
                    document,
                    has_diff,
                }));
                Vec::new()
            }
            DocxPlan::Conflict(conflict) => {
                self.modal = Some(FeishuModal::Conflict(ConflictResolver::new(
                    Arc::new(*conflict),
                    path,
                    document,
                )));
                Vec::new()
            }
            DocxPlan::ResourceLimit(_) | DocxPlan::RelinkRequired(_) => {
                toast_msg(failure_text(&LarkError::InvalidInput("relink")))
            }
        }
    }

    fn commit_first_link_remote(
        &mut self,
        link: &FirstLink,
        path: &WorkspacePath,
        document: DocumentId,
        workspace: &mut WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let applied = (|| {
            let store = link_store(self.store_root.as_deref())?;
            let session = workspace
                .document_mut(document)
                .ok_or(LarkError::StalePlan)?;
            link.keep_remote(session, &store, now_timestamp())
        })();
        self.reload_links(workspace);
        match applied {
            Ok(_) => {
                self.mark_remote_state(path, None);
                vec![
                    FeishuHostAction::ApplyPulledText {
                        path: path.to_string(),
                        text: link.remote_text.clone(),
                    },
                    FeishuHostAction::Toast(i18n::tr("feishu_sync.applied")),
                ]
            }
            Err(err) => toast_msg(failure_text(&err)),
        }
    }

    fn commit_pull(
        &mut self,
        pull: &DocxPull,
        path: &WorkspacePath,
        document: DocumentId,
        workspace: &mut WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let applied = (|| {
            let store = link_store(self.store_root.as_deref())?;
            let session = workspace
                .document_mut(document)
                .ok_or(LarkError::StalePlan)?;
            pull.apply(session, &store, now_timestamp())
        })();
        self.reload_links(workspace);
        match applied {
            Ok(_) => {
                self.mark_remote_state(path, None);
                let mut actions = vec![
                    FeishuHostAction::ApplyPulledText {
                        path: path.to_string(),
                        text: pull.result.clone(),
                    },
                    FeishuHostAction::Toast(i18n::tr("feishu_sync.applied")),
                ];
                if !pull.media.skipped.is_empty() {
                    actions.push(FeishuHostAction::Notice(skipped_media_text(
                        pull.media.skipped.len(),
                    )));
                }
                actions
            }
            Err(err) => toast_msg(failure_text(&err)),
        }
    }
}

// ---------------------------------------------------------------------------
// 6. Desktop UI Builders (Status Bar Badge, Settings Probe, Modal Views)
// ---------------------------------------------------------------------------

type Get<S> = Rc<dyn for<'a> Fn(&'a S) -> &'a FeishuHostState>;
type GetMut<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut FeishuHostState>;
type Dispatch<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

struct ModalCx<S> {
    theme: WorkbenchTheme,
    kit: Kit,
    get: Get<S>,
    get_mut: GetMut<S>,
    dispatch: Dispatch<S>,
}

impl<S: 'static> ModalCx<S> {
    fn close(&self) -> impl Fn(&mut S) + Clone + 'static {
        let get_mut = Rc::clone(&self.get_mut);
        move |s: &mut S| get_mut(s).close_modal()
    }

    fn action(&self, action: PendingModalAction) -> impl Fn(&mut S, &mut Tx) + 'static {
        let get_mut = Rc::clone(&self.get_mut);
        let dispatch = Rc::clone(&self.dispatch);
        move |s: &mut S, tx: &mut Tx| {
            get_mut(s).queue_action(action);
            dispatch(s, tx);
        }
    }

    fn btn_tx(
        &self,
        key: &'static str,
        label: String,
        variant: ButtonVariant,
        disabled: bool,
        on_press: impl Fn(&mut S, &mut Tx) + 'static,
    ) -> El {
        Button::new(label)
            .variant(variant)
            .disabled(disabled)
            .on_press_tx(on_press)
            .build(&self.kit)
            .key(key)
    }

    fn btn(
        &self,
        key: &'static str,
        label: String,
        variant: ButtonVariant,
        disabled: bool,
        on_press: impl Fn(&mut S) + 'static,
    ) -> El {
        Button::new(label)
            .variant(variant)
            .disabled(disabled)
            .on_press(on_press)
            .build(&self.kit)
            .key(key)
    }

    fn cancel_btn(&self, key: &'static str) -> El {
        self.btn(
            key,
            i18n::tr("feishu_sync.cancel"),
            ButtonVariant::Neutral,
            false,
            self.close(),
        )
    }

    fn diff_toolbar(&self, mode: DiffMode, counts: Option<(usize, usize)>) -> El {
        let labels = if is_zh_locale() {
            ["统一视图", "并排视图"]
        } else {
            ["Unified", "Split"]
        };
        let selected = usize::from(mode == DiffMode::Split);
        let toggle = SegmentedControl::new(&labels, Some(selected))
            .fit()
            .on_pick({
                let get_mut = Rc::clone(&self.get_mut);
                move |s: &mut S, index: usize, _tx: &mut Tx| {
                    get_mut(s).set_diff_mode(if index == 1 {
                        DiffMode::Split
                    } else {
                        DiffMode::Unified
                    });
                }
            })
            .build(&self.kit)
            .key("feishu-diff-mode");
        let mut bar = row().w_full().items_center().gap(8.0);
        if let Some((add, del)) = counts {
            bar = bar
                .child(
                    Badge::new(format!("+{add}"))
                        .variant(BadgeVariant::Success)
                        .mono()
                        .build(&self.kit),
                )
                .child(
                    Badge::new(format!("-{del}"))
                        .variant(BadgeVariant::Danger)
                        .mono()
                        .build(&self.kit),
                );
        }
        bar.child(spacer()).child(toggle)
    }

    fn diff_frame(&self, state: &S) -> El {
        let (get, get_mut) = (Rc::clone(&self.get), Rc::clone(&self.get_mut));
        let view = DiffView::new(
            move |s: &S| get(s).diff_state(),
            move |s: &mut S| get_mut(s).diff_state_mut(),
        )
        .key("feishu-diff-view")
        .look(self.theme.diff_look())
        .scroll_bar(true)
        .build(state, &self.kit);
        col()
            .key("feishu-diff-frame")
            .w_full()
            .grow(1.0)
            .min_h(200.0)
            .radius(6.0)
            .border(1.0, self.theme.rule)
            .clip_rounded(6.0)
            .child(view)
    }

    fn input(
        &self,
        edit: &TextEdit,
        key: &'static str,
        placeholder: String,
        lens: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
        action: PendingModalAction,
    ) -> El {
        let submit = self.action(action);
        text_input(edit, self.theme.ui)
            .key(key)
            .role("textbox")
            .single_line()
            .input_mode(InputMode::Url)
            .placeholder(placeholder, self.theme.muted)
            .color(self.theme.ink)
            .caret(self.theme.accent, self.theme.selection)
            .autofocus()
            .w_full()
            .px(10.0)
            .py(7.0)
            .fill(self.theme.paper)
            .outline(1.0, 0.0, self.theme.rule)
            .radius(6.0)
            .focus_ring(1.5, 1.0, focus_color(self.theme))
            .on_edit(lens)
            .on_submit(move |s: &mut S, tx: &mut Tx| submit(s, tx))
    }
}

/// Builds the status-bar Feishu sync badge when the active note is linked.
#[must_use]
pub(crate) fn status_badge<S: 'static>(
    status: FeishuLinkStatus,
    theme: WorkbenchTheme,
    on_sync: impl Fn(&mut S) + 'static,
) -> Option<El> {
    let label = status.label()?;
    let kit = theme.kit();
    let pill = Badge::new(label.clone())
        .variant(status.badge_variant())
        .build(&kit);
    Some(
        Button::new(label)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .help(i18n::tr("feishu_sync.sync_title"))
            .label_with(move |_, _| pill)
            .on_press(on_sync)
            .build(&kit)
            .key(STATUS_BADGE_KEY),
    )
}

/// Reusable connection-check controls for Settings → Plugins → Feishu.
#[must_use]
pub(crate) fn probe_controls_view<S: 'static>(
    probe: &FeishuConnectionProbe,
    cli_path_valid: bool,
    theme: WorkbenchTheme,
    on_check: impl Fn(&mut S) + 'static,
    on_cancel: impl Fn(&mut S) + 'static,
) -> El {
    let kit = theme.kit();
    let checking = probe.is_checking();
    let action = if checking {
        Button::new(i18n::tr("settings.feishu_cancel"))
            .variant(ButtonVariant::Outline)
            .on_press(on_cancel)
            .build(&kit)
            .key("settings-feishu-cancel")
    } else {
        Button::new(i18n::tr("settings.feishu_check"))
            .variant(ButtonVariant::Outline)
            .disabled(!cli_path_valid)
            .on_press(on_check)
            .build(&kit)
            .key("settings-feishu-check")
    };
    let status_color = match probe.state() {
        ProbeState::Verified(_) => theme.saved,
        ProbeState::Failed(_) => theme.error,
        ProbeState::Idle | ProbeState::Checking => theme.muted,
    };
    let mut status_row = row()
        .key("settings-feishu-status")
        .role("status")
        .gap(6.0)
        .items_center();
    if checking {
        status_row = status_row.child(Spinner::new().size(14.0).color(theme.accent).build(&kit));
    }
    status_row = status_row.child(
        text(probe.status_text())
            .font(theme.detail)
            .color(status_color)
            .wrap_anywhere(),
    );
    col()
        .key("settings-feishu-probe")
        .w_full()
        .gap(8.0)
        .child(row().gap(8.0).items_center().child(action))
        .child(status_row)
}

/// Mounts the active [`FeishuModal`] into `layer` (for `rune_kit::root`).
pub(crate) fn modal_view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    get: impl for<'a> Fn(&'a S) -> &'a FeishuHostState + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut FeishuHostState + 'static,
    on_dispatch: impl Fn(&mut S, &mut Tx) + 'static,
    layer: &mut Vec<El>,
) {
    let mcx = ModalCx {
        theme,
        kit: theme.kit(),
        get: Rc::new(get),
        get_mut: Rc::new(get_mut),
        dispatch: Rc::new(on_dispatch),
    };
    let feishu = (mcx.get)(state);
    let Some(modal) = feishu.modal() else {
        return;
    };
    match modal {
        FeishuModal::UrlInput { purpose, error } => {
            build_url_dialog(&mcx, feishu, purpose, error.as_deref(), layer);
        }
        FeishuModal::Working {
            title_key,
            progress,
        } => {
            build_working_dialog(&mcx, title_key, progress.as_ref(), layer);
        }
        FeishuModal::ImportPreview {
            imported,
            directory,
            suggested_name,
        } => {
            build_import_preview_dialog(&mcx, imported, directory.as_ref(), suggested_name, layer);
        }
        FeishuModal::FirstLink { .. } => build_first_link_dialog(&mcx, state, feishu, layer),
        FeishuModal::Create {
            request,
            destination,
            upload,
            error,
            ..
        } => {
            build_create_dialog(
                &mcx,
                feishu,
                request,
                *destination,
                upload.as_deref(),
                error.as_deref(),
                layer,
            );
        }
        FeishuModal::Diff {
            path,
            remote_title,
            additions,
            deletions,
        } => {
            build_diff_dialog(
                &mcx,
                state,
                feishu,
                path,
                remote_title,
                (*additions, *deletions),
                layer,
            );
        }
        FeishuModal::Review(kind) => build_review_dialog(&mcx, state, feishu, kind, layer),
        FeishuModal::Conflict(resolver) => build_conflict_dialog(&mcx, resolver, layer),
    }
}

fn build_url_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    feishu: &FeishuHostState,
    purpose: &UrlPurpose,
    error: Option<&str>,
    layer: &mut Vec<El>,
) {
    let (title_key, start_key) = match purpose {
        UrlPurpose::Import { .. } => ("feishu_sync.import_title", "feishu_sync.import_start"),
        UrlPurpose::Link { .. } => ("feishu_sync.link_title", "feishu_sync.link_start"),
    };
    let get_mut = Rc::clone(&mcx.get_mut);
    let field = mcx
        .input(
            feishu.url_edit(),
            "feishu-url-input",
            i18n::tr("feishu_sync.import_placeholder"),
            move |s: &mut S| get_mut(s).url_edit_mut(),
            PendingModalAction::SubmitUrl,
        )
        .label(i18n::tr("feishu_sync.import_url_label"));
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(
            text(i18n::tr("feishu_sync.import_url_label"))
                .font(mcx.theme.detail)
                .color(mcx.theme.muted),
        )
        .child(field)
        .child(
            text(i18n::tr("feishu_sync.import_hint"))
                .font(mcx.theme.detail)
                .color(mcx.theme.muted)
                .wrap_anywhere(),
        );
    if let Some(msg) = error {
        body = body.child(
            text(msg)
                .key("feishu-url-error")
                .font(mcx.theme.detail)
                .color(mcx.theme.error)
                .wrap_anywhere(),
        );
    }
    let footer = row()
        .gap(8.0)
        .child(mcx.cancel_btn("feishu-cancel"))
        .child(mcx.btn_tx(
            "feishu-url-submit",
            i18n::tr(start_key),
            ButtonVariant::Submit,
            false,
            mcx.action(PendingModalAction::SubmitUrl),
        ));
    Dialog::new(MODAL_KEY, i18n::tr(title_key))
        .open(true)
        .fit()
        .width(520.0)
        .body_padded(true)
        .on_close(mcx.close())
        .child(body)
        .footer(footer)
        .build(&mcx.kit, layer);
}

fn build_working_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    title_key: &'static str,
    progress: Option<&ImportProgress>,
    layer: &mut Vec<El>,
) {
    let (fraction, detail) = match progress {
        Some(p) if p.total > 0 => (
            Some((p.done as f32 / p.total as f32).clamp(0.0, 1.0)),
            i18n::text(
                "feishu_sync.media_progress",
                &[
                    ("done".to_owned(), p.done.to_string()),
                    ("total".to_owned(), p.total.to_string()),
                ],
                "Media",
            ),
        ),
        _ => (None, i18n::tr(title_key)),
    };
    let body = col()
        .w_full()
        .gap(12.0)
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(
                    Spinner::new()
                        .size(18.0)
                        .color(mcx.theme.accent)
                        .build(&mcx.kit),
                )
                .child(
                    text(i18n::tr(title_key))
                        .font(mcx.theme.ui)
                        .color(mcx.theme.ink),
                ),
        )
        .child(
            Progress::new(fraction)
                .label(detail)
                .show_value()
                .build(&mcx.kit),
        );
    let cancel_job = {
        let get_mut = Rc::clone(&mcx.get_mut);
        move |s: &mut S| get_mut(s).cancel_active_job()
    };
    Dialog::new(MODAL_KEY, i18n::tr(title_key))
        .open(true)
        .fit()
        .width(440.0)
        .body_padded(true)
        .click_outside(false)
        .on_close(cancel_job.clone())
        .child(body)
        .footer(mcx.btn(
            "feishu-working-cancel",
            i18n::tr("feishu_sync.cancel"),
            ButtonVariant::Outline,
            false,
            cancel_job,
        ))
        .build(&mcx.kit, layer);
}

fn build_import_preview_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    imported: &ImportedDoc,
    directory: Option<&WorkspacePath>,
    suggested_name: &str,
    layer: &mut Vec<El>,
) {
    let target_display = directory.map_or_else(
        || suggested_name.to_owned(),
        |d| format!("{d}/{suggested_name}"),
    );
    let snippet = imported
        .text
        .lines()
        .take(IMPORT_PREVIEW_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    let (dl_label, reuse_label) = if is_zh_locale() {
        ("已下载媒体", "已复用")
    } else {
        ("Media downloaded", "Reused")
    };
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(text(target_display).font(mcx.theme.ui).color(mcx.theme.ink))
        .child(
            row()
                .gap(6.0)
                .flex_wrap()
                .child(
                    Badge::new(format!("{dl_label}: {}", imported.report.downloaded))
                        .variant(BadgeVariant::Success)
                        .build(&mcx.kit),
                )
                .child(
                    Badge::new(format!("{reuse_label}: {}", imported.report.reused))
                        .variant(BadgeVariant::Neutral)
                        .build(&mcx.kit),
                ),
        );
    if !imported.report.skipped.is_empty() {
        body = body.child(
            text(skipped_media_text(imported.report.skipped.len()))
                .font(mcx.theme.detail)
                .color(mcx.theme.warning)
                .wrap_anywhere(),
        );
    }
    body = body.child(
        col()
            .w_full()
            .max_h(220.0)
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(mcx.theme.sunken)
            .border(1.0, mcx.theme.rule)
            .scroll(ScrollSpec::default())
            .child(
                text(snippet)
                    .font(mcx.theme.source)
                    .color(mcx.theme.ink)
                    .wrap_anywhere(),
            ),
    );
    let footer = row()
        .gap(8.0)
        .child(mcx.cancel_btn("feishu-import-preview-cancel"))
        .child(mcx.btn_tx(
            "feishu-import-preview-confirm",
            i18n::tr("feishu_sync.import_start"),
            ButtonVariant::Submit,
            false,
            mcx.action(PendingModalAction::ConfirmImport),
        ));
    Dialog::new(MODAL_KEY, i18n::tr("feishu_sync.import_title"))
        .open(true)
        .fit()
        .width(620.0)
        .body_padded(true)
        .on_close(mcx.close())
        .child(body)
        .footer(footer)
        .build(&mcx.kit, layer);
}

fn build_first_link_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    state: &S,
    feishu: &FeishuHostState,
    layer: &mut Vec<El>,
) {
    let body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0)
        .child(
            text(i18n::tr("feishu_sync.link_summary"))
                .font(mcx.theme.detail)
                .color(mcx.theme.muted)
                .wrap_anywhere(),
        )
        .child(mcx.diff_toolbar(feishu.diff_state().mode(), None))
        .child(mcx.diff_frame(state));
    let footer = row()
        .gap(8.0)
        .flex_wrap()
        .child(mcx.cancel_btn("feishu-link-cancel"))
        .child(mcx.btn_tx(
            "feishu-link-local",
            i18n::tr("feishu_sync.keep_local"),
            ButtonVariant::Outline,
            false,
            mcx.action(PendingModalAction::FirstLinkChoice { keep_remote: false }),
        ))
        .child(mcx.btn_tx(
            "feishu-link-remote",
            i18n::tr("feishu_sync.keep_remote"),
            ButtonVariant::Submit,
            false,
            mcx.action(PendingModalAction::FirstLinkChoice { keep_remote: true }),
        ));
    Dialog::new(MODAL_KEY, i18n::tr("feishu_sync.link_title"))
        .open(true)
        .width(820.0)
        .height(540.0)
        .body_padded(true)
        .on_close(mcx.close())
        .child(body)
        .footer(footer)
        .build(&mcx.kit, layer);
}

fn build_create_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    feishu: &FeishuHostState,
    request: &NewDocument,
    destination: CreateDestination,
    upload: Option<&Upload>,
    error: Option<&str>,
    layer: &mut Vec<El>,
) {
    let mut body = col().w_full().gap(10.0);
    let footer = if let Some(upload) = upload {
        let title = i18n::text(
            "feishu_sync.create_summary",
            &[("title".to_owned(), upload.title.clone())],
            "Create",
        );
        let target = i18n::text(
            "feishu_sync.create_target",
            &[("target".to_owned(), target_name(&request.parent))],
            "Location",
        );
        body = body
            .child(
                text(title)
                    .font(mcx.theme.ui)
                    .color(mcx.theme.ink)
                    .wrap_anywhere(),
            )
            .child(
                text(target)
                    .key("feishu-create-target")
                    .font(mcx.theme.detail)
                    .color(mcx.theme.muted)
                    .wrap_anywhere(),
            )
            .child(upload_summary_el(upload, mcx.theme));
        let back = {
            let get_mut = Rc::clone(&mcx.get_mut);
            move |s: &mut S| get_mut(s).back_to_create_destination()
        };
        row()
            .gap(8.0)
            .child(mcx.btn(
                "feishu-create-back",
                if is_zh_locale() {
                    "返回".to_owned()
                } else {
                    "Back".to_owned()
                },
                ButtonVariant::Ghost,
                false,
                back,
            ))
            .child(mcx.cancel_btn("feishu-create-cancel"))
            .child(mcx.btn_tx(
                "feishu-create-confirm",
                i18n::tr("feishu_sync.create_confirm"),
                ButtonVariant::Submit,
                false,
                mcx.action(PendingModalAction::ConfirmCreate),
            ))
    } else {
        let labels = [
            i18n::tr("feishu_sync.parent_root"),
            i18n::tr("feishu_sync.parent_library"),
            i18n::tr("feishu_sync.parent_token"),
        ];
        let seg = SegmentedControl::new(&labels, Some(destination.index()))
            .fit()
            .on_pick({
                let get_mut = Rc::clone(&mcx.get_mut);
                move |s: &mut S, idx: usize, _tx: &mut Tx| {
                    get_mut(s).set_create_destination(CreateDestination::from_index(idx));
                }
            })
            .build(&mcx.kit)
            .key("feishu-create-location");
        body = body
            .child(
                text(i18n::tr("feishu_sync.create_location"))
                    .font(mcx.theme.detail)
                    .color(mcx.theme.muted),
            )
            .child(seg);
        if destination == CreateDestination::FolderOrWiki {
            let get_mut = Rc::clone(&mcx.get_mut);
            body = body.child(mcx.input(
                feishu.parent_edit(),
                "feishu-parent-input",
                i18n::tr("feishu_sync.parent_placeholder"),
                move |s: &mut S| get_mut(s).parent_edit_mut(),
                PendingModalAction::CreatePreview,
            ));
        }
        row()
            .gap(8.0)
            .child(mcx.cancel_btn("feishu-create-cancel"))
            .child(mcx.btn_tx(
                "feishu-create-next",
                i18n::tr("feishu_sync.create_next"),
                ButtonVariant::Submit,
                false,
                mcx.action(PendingModalAction::CreatePreview),
            ))
    };
    if let Some(msg) = error {
        body = body.child(
            text(msg)
                .key("feishu-create-error")
                .font(mcx.theme.detail)
                .color(mcx.theme.error)
                .wrap_anywhere(),
        );
    }
    Dialog::new(MODAL_KEY, i18n::tr("feishu_sync.create_title"))
        .open(true)
        .fit()
        .width(560.0)
        .body_padded(true)
        .body_scrollable(true)
        .on_close(mcx.close())
        .child(body)
        .footer(footer)
        .build(&mcx.kit, layer);
}

fn build_diff_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    state: &S,
    feishu: &FeishuHostState,
    path: &WorkspacePath,
    remote_title: &str,
    counts: (usize, usize),
    layer: &mut Vec<El>,
) {
    let subtitle = if remote_title.is_empty() {
        path.to_string()
    } else {
        format!("{path} — {remote_title}")
    };
    let body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0)
        .child(
            text(i18n::tr("feishu_sync.diff_legend"))
                .font(mcx.theme.detail)
                .color(mcx.theme.muted)
                .wrap_anywhere(),
        )
        .child(mcx.diff_toolbar(feishu.diff_state().mode(), Some(counts)))
        .child(mcx.diff_frame(state));
    Dialog::new(MODAL_KEY, i18n::tr("feishu_sync.diff_title"))
        .description(crate::text_bounds::soft_break_unbreakable(&subtitle))
        .open(true)
        .width(860.0)
        .height(580.0)
        .body_padded(true)
        .on_close(mcx.close())
        .child(body)
        .footer(mcx.btn(
            "feishu-diff-close",
            i18n::tr("feishu_sync.close"),
            ButtonVariant::Neutral,
            false,
            mcx.close(),
        ))
        .build(&mcx.kit, layer);
}

fn build_review_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    state: &S,
    feishu: &FeishuHostState,
    kind: &ReviewKind,
    layer: &mut Vec<El>,
) {
    let (title_key, summary_key, confirm_key, variant, enabled, has_diff) = match kind {
        ReviewKind::Pull { pull, has_diff, .. } => {
            let sum = match pull.kind {
                PullKind::Pull => "feishu_sync.pull_summary",
                PullKind::Merge => "feishu_sync.merge_summary",
                PullKind::Converged => "feishu_sync.rebase_summary",
            };
            (
                "feishu_sync.review_title",
                sum,
                "feishu_sync.apply",
                ButtonVariant::Submit,
                true,
                *has_diff,
            )
        }
        ReviewKind::Rendering { has_diff, .. } => (
            "feishu_sync.review_title",
            "feishu_sync.rendering_summary",
            "feishu_sync.apply",
            ButtonVariant::Submit,
            true,
            *has_diff,
        ),
        ReviewKind::Push {
            push,
            acknowledged,
            has_diff,
            ..
        } => (
            "feishu_sync.review_title",
            "feishu_sync.push_summary",
            "feishu_sync.push_confirm",
            ButtonVariant::Submit,
            push.losses.is_empty() || *acknowledged,
            *has_diff,
        ),
        ReviewKind::Unlink { .. } => (
            "feishu_sync.unlink_title",
            "feishu_sync.unlink_summary",
            "feishu_sync.unlink",
            ButtonVariant::Danger,
            true,
            false,
        ),
    };
    let mut body = col().w_full().grow(1.0).min_h(0.0).gap(10.0).child(
        text(i18n::tr(summary_key))
            .font(mcx.theme.ui)
            .color(mcx.theme.ink)
            .wrap_anywhere(),
    );
    match kind {
        ReviewKind::Pull { pull, .. } | ReviewKind::Rendering { pull, .. } => {
            if !pull.media.skipped.is_empty() {
                body = body.child(
                    text(skipped_media_text(pull.media.skipped.len()))
                        .font(mcx.theme.detail)
                        .color(mcx.theme.warning)
                        .wrap_anywhere(),
                );
            }
        }
        ReviewKind::Push {
            push, acknowledged, ..
        } => {
            let mut details = col().w_full().gap(8.0);
            if !push.losses.is_empty() {
                details = details.child(loss_warnings_el(&push.losses, mcx.theme));
            }
            if !push.upload.staged.is_empty() || !push.upload.refused.is_empty() {
                details = details.child(upload_summary_el(&push.upload, mcx.theme));
            }
            if has_diff {
                details = details.max_h(160.0).scroll(ScrollSpec::default());
            }
            body = body.child(details);
            if !push.losses.is_empty() {
                let get_mut = Rc::clone(&mcx.get_mut);
                body = body.child(
                    Checkbox::new(*acknowledged)
                        .label(i18n::tr("feishu_sync.acknowledge"))
                        .on_toggle(move |s: &mut S| get_mut(s).toggle_push_acknowledged())
                        .build(&mcx.kit)
                        .key("feishu-acknowledge"),
                );
            }
        }
        ReviewKind::Unlink { record, path } => {
            body = body.child(
                col()
                    .w_full()
                    .px(10.0)
                    .py(8.0)
                    .gap(4.0)
                    .radius(6.0)
                    .fill(mcx.theme.sunken)
                    .border(1.0, mcx.theme.rule)
                    .child(
                        text(path.to_string())
                            .font(mcx.theme.detail)
                            .color(mcx.theme.ink),
                    )
                    .child(
                        text(record.file_name.clone())
                            .font(mcx.theme.detail)
                            .color(mcx.theme.muted),
                    ),
            );
        }
    }
    if has_diff {
        body = body
            .child(mcx.diff_toolbar(feishu.diff_state().mode(), None))
            .child(mcx.diff_frame(state));
    }
    let footer = row()
        .gap(8.0)
        .child(mcx.cancel_btn("feishu-review-cancel"))
        .child(mcx.btn_tx(
            "feishu-review-confirm",
            i18n::tr(confirm_key),
            variant,
            !enabled,
            mcx.action(PendingModalAction::ConfirmReview),
        ));
    let dialog = Dialog::new(MODAL_KEY, i18n::tr(title_key))
        .open(true)
        .body_padded(true)
        .on_close(mcx.close())
        .child(body)
        .footer(footer);
    let dialog = if has_diff {
        dialog.width(820.0).height(580.0)
    } else {
        dialog.width(540.0).fit().body_scrollable(true)
    };
    dialog.build(&mcx.kit, layer);
}

fn build_conflict_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    resolver: &ConflictResolver,
    layer: &mut Vec<El>,
) {
    let summary = i18n::text(
        "feishu_sync.conflict_summary",
        &[("count".to_owned(), resolver.blocks().len().to_string())],
        "Both sides changed the same lines.",
    );
    let (local_label, remote_label) = (
        i18n::tr("feishu_sync.block_local"),
        i18n::tr("feishu_sync.block_remote"),
    );
    let mut blocks_col = col().w_full().gap(12.0);
    for (index, block) in resolver.blocks().iter().enumerate() {
        let choice = resolver.choice(index).unwrap_or(Keep::Local);
        let title = i18n::text(
            "feishu_sync.conflict_block",
            &[("number".to_owned(), (index + 1).to_string())],
            "Region",
        );
        let picker = SegmentedControl::new(
            &[&local_label, &remote_label],
            Some(usize::from(choice == Keep::Remote)),
        )
        .fit()
        .on_pick({
            let get_mut = Rc::clone(&mcx.get_mut);
            move |s: &mut S, pick: usize, _tx: &mut Tx| {
                get_mut(s)
                    .set_conflict_choice(index, if pick == 1 { Keep::Remote } else { Keep::Local });
            }
        })
        .build(&mcx.kit)
        .key(format!("feishu-conflict-pick-{index}"));
        let card = col()
            .key(format!("feishu-conflict-block-{index}"))
            .w_full()
            .gap(6.0)
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(mcx.theme.paper)
            .border(1.0, mcx.theme.rule)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .child(text(title).font(mcx.theme.ui).color(mcx.theme.ink))
                    .child(spacer())
                    .child(picker),
            )
            .child(conflict_side_box(
                &local_label,
                &block.local,
                choice == Keep::Local,
                mcx.theme,
            ))
            .child(conflict_side_box(
                &remote_label,
                &block.remote,
                choice == Keep::Remote,
                mcx.theme,
            ));
        blocks_col = blocks_col.child(card);
    }
    let body = col()
        .w_full()
        .gap(12.0)
        .child(
            text(summary)
                .font(mcx.theme.detail)
                .color(mcx.theme.muted)
                .wrap_anywhere(),
        )
        .child(blocks_col);
    let footer = row()
        .gap(8.0)
        .flex_wrap()
        .child(mcx.cancel_btn("feishu-conflict-cancel"))
        .child(mcx.btn_tx(
            "feishu-keep-local",
            i18n::tr("feishu_sync.keep_local"),
            ButtonVariant::Outline,
            false,
            mcx.action(PendingModalAction::ApplyConflict(Some(Keep::Local))),
        ))
        .child(mcx.btn_tx(
            "feishu-keep-remote",
            i18n::tr("feishu_sync.keep_remote"),
            ButtonVariant::Outline,
            false,
            mcx.action(PendingModalAction::ApplyConflict(Some(Keep::Remote))),
        ))
        .child(mcx.btn_tx(
            "feishu-conflict-apply",
            i18n::tr("feishu_sync.conflict_apply"),
            ButtonVariant::Submit,
            false,
            mcx.action(PendingModalAction::ApplyConflict(None)),
        ));
    Dialog::new(MODAL_KEY, i18n::tr("feishu_sync.review_title"))
        .open(true)
        .width(720.0)
        .height(560.0)
        .body_padded(true)
        .body_scrollable(true)
        .on_close(mcx.close())
        .child(body)
        .footer(footer)
        .build(&mcx.kit, layer);
}

fn conflict_side_box(label: &str, content: &str, selected: bool, theme: WorkbenchTheme) -> El {
    let mut lines: Vec<&str> = content.lines().take(CONFLICT_PREVIEW_LINES).collect();
    if content.lines().nth(CONFLICT_PREVIEW_LINES).is_some() {
        lines.push("…");
    }
    let preview = if lines.is_empty() {
        "(empty)".to_owned()
    } else {
        lines.join("\n")
    };
    col()
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(2.0)
        .radius(4.0)
        .fill(theme.sunken)
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected { theme.accent } else { theme.rule },
        )
        .child(text(label).font(theme.detail).color(theme.muted))
        .child(
            text(preview)
                .font(theme.source)
                .color(theme.ink)
                .wrap_anywhere(),
        )
}

fn loss_warnings_el(losses: &[RichLoss], theme: WorkbenchTheme) -> El {
    let mut list = col()
        .key("feishu-losses")
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .radius(6.0)
        .fill(theme.warning.alpha(if theme.dark { 0.14 } else { 0.09 }))
        .border(1.0, theme.warning.alpha(0.45))
        .child(
            text(i18n::tr("feishu_sync.losses_heading"))
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    for loss in losses {
        list = list.child(
            text(format!("· {}", loss_text(loss)))
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    }
    list
}

fn upload_summary_el(upload: &Upload, theme: WorkbenchTheme) -> El {
    let mut list = col().w_full().gap(4.0);
    if !upload.staged.is_empty() {
        let heading = i18n::text(
            "feishu_sync.uploads",
            &[("count".to_owned(), upload.staged.len().to_string())],
            "Uploads:",
        );
        list = list.child(
            text(heading)
                .font(theme.detail)
                .color(theme.ink)
                .wrap_anywhere(),
        );
        for media in &upload.staged {
            list = list.child(
                text(format!("· {}", media.name))
                    .font(theme.detail)
                    .color(theme.muted),
            );
        }
    }
    if !upload.refused.is_empty() {
        let heading = i18n::text(
            "feishu_sync.refused",
            &[("count".to_owned(), upload.refused.len().to_string())],
            "Skipped:",
        );
        list = list.child(
            text(heading)
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
        for name in &upload.refused {
            list = list.child(
                text(format!("· {name}"))
                    .font(theme.detail)
                    .color(theme.warning)
                    .wrap_anywhere(),
            );
        }
    }
    list
}

// ---------------------------------------------------------------------------
// 7. Unit, Domain & Headless Rune Runtime Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::time::Duration;

    use pica_buffer::{TextEdit as BufferEdit, Transaction};
    use pica_lark::docx::{DocReceipt, DocxTransport, Downloaded, RawDoc, StagedMedia};
    use pica_lark::{FileToken, RemoteVersion};
    use pica_workspace::WorkspaceConfig;
    use rune::{Cx, Env, Runtime};
    use tempfile::TempDir;

    use super::*;

    fn test_workspace(files: &[(&str, &str)]) -> (TempDir, WorkspaceSession, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let ws_root = dir.path().join("workspace");
        fs::create_dir_all(&ws_root).unwrap();
        for (rel, body) in files {
            let full = ws_root.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, body).unwrap();
        }
        let store_root = dir.path().join("private-feishu");
        let session = WorkspaceSession::open(&ws_root, WorkspaceConfig::default()).unwrap();
        (dir, session, store_root)
    }

    fn seed_link(
        workspace: &WorkspaceSession,
        store_root: &Path,
        rel: &str,
        doc_id: &str,
        base_text: &str,
        revision: &str,
    ) -> SyncRecord {
        let path = workspace.resolve(rel).unwrap();
        let root = fs::canonicalize(workspace.root()).unwrap();
        let local = fs::canonicalize(workspace.absolute(&path)).unwrap();
        let account = AccountId::parse("feishu:cli_fake:ou_fake").unwrap();
        let token = FileToken::parse(doc_id).unwrap();
        let source = DocSource::parse(&format!("https://fake.feishu.cn/docx/{doc_id}")).unwrap();
        let record = SyncRecord::new_docx(
            root,
            local,
            account,
            (&token, &source, "测试文档 🙂"),
            BaseSnapshot::new(
                base_text.to_owned(),
                RemoteVersion::parse(revision).unwrap(),
            ),
            None,
        )
        .unwrap();
        link_store(Some(store_root)).unwrap().save(&record).unwrap();
        record
    }

    fn wait_host(
        host: &mut FeishuHostState,
        ws: &mut WorkspaceSession,
        cli: &str,
    ) -> Vec<FeishuHostAction> {
        let mut all = Vec::new();
        for _ in 0..500 {
            all.extend(host.drain(ws, cli));
            if !host.is_busy() {
                return all;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("background Feishu job did not complete in time");
    }

    #[test]
    fn url_and_parent_validation_strictly_rejects_non_feishu_urls() {
        assert_eq!(
            validate_doc_source("https://team.feishu.cn/docx/doxcnAbc_123?from=share#top")
                .unwrap()
                .as_str(),
            "https://team.feishu.cn/docx/doxcnAbc_123"
        );
        assert_eq!(
            validate_doc_source(" https://feishu.cn/wiki/wikcnXyZ-9 ")
                .unwrap()
                .as_str(),
            "https://feishu.cn/wiki/wikcnXyZ-9"
        );
        assert_eq!(
            validate_doc_source("doxcnBareToken_42").unwrap().as_str(),
            "doxcnBareToken_42"
        );
        for bad in [
            "",
            "   ",
            "http://team.feishu.cn/docx/doxcnAbc",
            "https://example.com/docx/doxcnAbc",
            "https://team.feishu.cn.evil.example/docx/doxcnAbc",
            "https://team.feishu.cn/sheets/shtcnAbc",
            "https://team.feishu.cn/docx/doxcnAbc/extra",
            "https://team.feishu.cn/docx/",
            "https://user:pass@team.feishu.cn/docx/doxcnAbc",
            "-flag",
            "tok;rm -rf /",
        ] {
            assert!(validate_doc_source(bad).is_err(), "must reject {bad:?}");
        }

        assert!(validate_create_parent("https://team.feishu.cn/drive/folder/fld_1").is_ok());
        assert!(validate_create_parent("https://team.feishu.cn/wiki/wik_1").is_ok());
        assert!(validate_create_parent("fldBare_1").is_ok());
        for bad in [
            "",
            "https://evil.example/drive/folder/fld_1",
            "https://team.feishu.cn/docx/doxcn_1",
            "-evil",
        ] {
            assert!(validate_create_parent(bad).is_err(), "must reject {bad:?}");
        }
    }

    #[test]
    fn cli_path_validation_matches_settings_contract() {
        assert!(validate_cli_path("").is_ok());
        assert!(validate_cli_path("/usr/local/bin/lark-cli").is_ok());
        assert!(validate_cli_path("/opt/feishu 飞书/lark-cli").is_ok());
        for bad in [
            "lark-cli",
            "./lark-cli",
            "../lark-cli",
            "/usr/bin/lark-cli\n--evil",
            "/usr/bin/lark\0cli",
        ] {
            assert!(validate_cli_path(bad).is_err(), "must reject {bad:?}");
        }
    }

    #[test]
    fn command_ids_round_trip_for_all_six_registered_commands() {
        assert_eq!(FeishuCommand::ALL.len(), 6);
        for cmd in FeishuCommand::ALL {
            assert_eq!(FeishuCommand::from_id(cmd.id()), Some(cmd));
            assert_eq!(
                FeishuCommand::from_id(&format!("  {}  ", cmd.id().to_uppercase())),
                Some(cmd)
            );
        }
        assert_eq!(FeishuCommand::from_id("feishu.unknown"), None);
    }

    struct MemoryTransport {
        account: AccountId,
        raw: RawDoc,
    }

    impl DocxTransport for MemoryTransport {
        fn current_account(&mut self, _: &CancelToken) -> Result<AccountId, LarkError> {
            Ok(self.account.clone())
        }
        fn fetch_doc(
            &mut self,
            _: &DocSource,
            _: Option<&RemoteVersion>,
            _: &CancelToken,
        ) -> Result<RawDoc, LarkError> {
            Ok(self.raw.clone())
        }
        fn download_media(
            &mut self,
            _: &FileToken,
            _: u64,
            _: &CancelToken,
        ) -> Result<Downloaded, LarkError> {
            Err(LarkError::PermissionDenied)
        }
        fn create_doc(
            &mut self,
            _: &str,
            _: &CreateParent,
            _: &str,
            _: &[StagedMedia],
            _: &CancelToken,
        ) -> Result<DocReceipt, LarkError> {
            Err(LarkError::WrongPlan)
        }
        fn overwrite_doc(
            &mut self,
            _: &FileToken,
            _: &RemoteVersion,
            _: &str,
            _: &[StagedMedia],
            _: &CancelToken,
        ) -> Result<DocReceipt, LarkError> {
            Err(LarkError::WrongPlan)
        }
    }

    struct EmptySink;
    impl MediaSink for EmptySink {
        fn list(&self, _: &str) -> Result<Vec<String>, SinkError> {
            Ok(Vec::new())
        }
        fn store(&mut self, _: &str, _: &str, _: &[u8]) -> Result<(), SinkError> {
            Ok(())
        }
    }

    #[test]
    fn block_by_block_conflict_resolver_toggles_sides_and_preserves_non_conflicting_edits() {
        let base = "一\n二\n三\n四\n五 🙂\n六\n";
        let local = "一 本地\n二\n三 本地独改\n四\n五 本地冲突\n六\n";
        let remote = "一 远端\n二 远端独改\n三\n四\n五 远端冲突\n六\n";
        let (_dir, mut ws, store_root) = test_workspace(&[("冲突 🙂.md", local)]);
        let record = seed_link(&ws, &store_root, "冲突 🙂.md", "doxcnConflict1", base, "10");
        let path = ws.resolve("冲突 🙂.md").unwrap();
        let doc_id = ws.open_document(&path).unwrap();
        let snapshot = LocalSnapshot::capture(ws.document(doc_id).unwrap());

        let mut transport = MemoryTransport {
            account: record.account.clone(),
            raw: RawDoc {
                document_id: record.file_token.clone(),
                revision: RemoteVersion::parse("11").unwrap(),
                content: remote.to_owned(),
                comment_groups: 0,
                references: 0,
            },
        };
        let mut sink = EmptySink;
        let cancel = CancelToken::new();
        let mut ctx = SyncContext {
            transport: &mut transport,
            sink: &mut sink,
            limits: MediaLimits::default(),
            cancel: &cancel,
        };
        let plan = plan_docx_sync(&record, snapshot, &mut ctx, &mut |_| {}).unwrap();
        let DocxPlan::Conflict(conflict) = plan else {
            panic!("expected DocxPlan::Conflict, got {plan:?}");
        };

        let mut resolver = ConflictResolver::new(Arc::new(*conflict), path, doc_id);
        assert_eq!(resolver.blocks().len(), 2);
        assert_eq!(resolver.choices(), &[Keep::Local, Keep::Local]);

        resolver.toggle_choice(0);
        assert_eq!(resolver.choice(0), Some(Keep::Remote));
        assert_eq!(resolver.choice(1), Some(Keep::Local));

        let mixed = resolver.resolve().unwrap();
        assert!(mixed.result.contains("一 远端\n"));
        assert!(mixed.result.contains("五 本地冲突\n"));
        assert!(mixed.result.contains("二 远端独改\n"));
        assert!(mixed.result.contains("三 本地独改\n"));
        assert!(!mixed.result.contains("<<<<<<<"));

        resolver.choose_all(Keep::Remote);
        let all_remote = resolver.resolve().unwrap();
        assert!(all_remote.result.contains("一 远端\n"));
        assert!(all_remote.result.contains("五 远端冲突\n"));
        assert!(all_remote.result.contains("三 本地独改\n"));
    }

    #[test]
    fn read_only_diff_state_supports_unified_and_split_modes() {
        let local = "# 标题\n本地行 🙂\n公共行\n";
        let remote = "# 标题\n远端行 🚀\n公共行\n新增行\n";
        let mut diff = build_diff_state("笔记.md", local, remote, DiffMode::Unified);
        assert_eq!(diff.mode(), DiffMode::Unified);
        assert_eq!(diff.files().len(), 1);
        assert_eq!(diff.files()[0].additions(), 2);
        assert_eq!(diff.files()[0].deletions(), 1);

        diff.set_mode(DiffMode::Split);
        assert_eq!(diff.mode(), DiffMode::Split);

        let identical = build_diff_state("same.md", local, local, DiffMode::Unified);
        assert_eq!(identical.files()[0].additions(), 0);
        assert_eq!(identical.files()[0].deletions(), 0);
    }

    #[test]
    fn unlink_removes_metadata_only_and_transitions_status_to_unlinked() {
        let (_dir, mut ws, store_root) = test_workspace(&[("笔记.md", "# 标题\n内容\n")]);
        let record = seed_link(
            &ws,
            &store_root,
            "笔记.md",
            "doxcnUnlink1",
            "# 标题\n内容\n",
            "3",
        );
        let path = ws.resolve("笔记.md").unwrap();
        let doc_id = ws.open_document(&path).unwrap();

        let mut host = FeishuHostState::with_store_root(&store_root);
        host.reload_links(&ws);
        assert_eq!(
            host.link_status(&ws, Some(doc_id)),
            FeishuLinkStatus::Synced
        );

        let session = ws.document_mut(doc_id).unwrap();
        let end = session.text().end();
        session
            .commit(
                None,
                &Transaction::new(vec![BufferEdit::replace(end..end, "追加\n".to_owned())]),
                None,
                Timestamp::from_millis(1),
            )
            .unwrap();
        assert_eq!(
            host.link_status(&ws, Some(doc_id)),
            FeishuLinkStatus::LocalChanges
        );

        let actions = host.run_command(FeishuCommand::Unlink, None, Some(doc_id), &mut ws, "");
        assert!(actions.is_empty());
        assert!(matches!(
            host.modal(),
            Some(FeishuModal::Review(ReviewKind::Unlink { .. }))
        ));

        let actions = host.confirm_review(&ws, "");
        assert_eq!(
            actions,
            vec![FeishuHostAction::Toast(i18n::tr("feishu_sync.unlinked"))]
        );
        assert_eq!(
            host.link_status(&ws, Some(doc_id)),
            FeishuLinkStatus::Unlinked
        );
        assert!(host.modal().is_none());
        assert!(
            link_store(Some(&store_root))
                .unwrap()
                .load(&record.id)
                .is_err()
        );
        assert!(
            ws.absolute(&path).exists(),
            "local note must never be deleted"
        );
        assert!(
            ws.document(doc_id)
                .unwrap()
                .text()
                .to_string()
                .contains("追加\n")
        );
    }

    #[test]
    fn url_dialog_rejects_arbitrary_url_and_renders_error_in_headless_runtime() {
        struct Harness {
            ws: WorkspaceSession,
            feishu: FeishuHostState,
            _dir: TempDir,
        }
        let (dir, mut ws, store_root) = test_workspace(&[("note.md", "hello\n")]);
        let mut feishu = FeishuHostState::with_store_root(store_root);
        feishu.run_command(FeishuCommand::Import, None, None, &mut ws, "");
        *feishu.url_edit_mut() = TextEdit::new("https://evil.example/docx/abc");

        let harness = Harness {
            ws,
            feishu,
            _dir: dir,
        };
        let view = |s: &Harness, _cx: &mut Cx<Harness>| {
            let theme = WorkbenchTheme::new(true);
            let mut layer = Vec::new();
            modal_view(
                s,
                theme,
                |h| &h.feishu,
                |h| &mut h.feishu,
                |h, _tx| {
                    let _ = h.feishu.process_pending(&mut h.ws, "");
                },
                &mut layer,
            );
            rune_kit::root(col().w_full().h_full(), layer)
        };
        let mut rt = Runtime::new(harness, view, (960.0, 680.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let actions = rt.state.feishu.submit_url(&mut rt.state.ws, "");
        assert!(actions.is_empty());
        assert!(!rt.state.feishu.is_busy());
        rt.invalidate();
        rt.frame(0.1);
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.key.as_deref() == Some("feishu-url-error")),
            "inline validation error must render for non-Feishu URL"
        );
    }

    #[cfg(unix)]
    #[test]
    fn fake_lark_read_only_diff_writes_nothing_and_downloads_zero_media() {
        let fake = pica_lark::testing::FakeLark::new().unwrap();
        let cli_path = fake.program().to_string_lossy().into_owned();
        fake.set_media("imgTok1", "png", b"PNGDATA").unwrap();
        fake.set_doc(
            "doxcnDiff1",
            2,
            "<title>远端文档</title>\n\n本地没有的新段\n\n![](https://fake.feishu.cn/file/imgTok1)\n",
            0,
        )
        .unwrap();

        let (_dir, mut ws, store_root) =
            test_workspace(&[("note.md", "---\ntitle: 远端文档\n---\n\n旧段\n")]);
        seed_link(
            &ws,
            &store_root,
            "note.md",
            "doxcnDiff1",
            "---\ntitle: 远端文档\n---\n\n旧段\n",
            "1",
        );
        let path = ws.resolve("note.md").unwrap();
        let doc_id = ws.open_document(&path).unwrap();

        let mut host = FeishuHostState::with_store_root(&store_root);
        host.reload_links(&ws);
        let _ = host.run_command(FeishuCommand::Diff, None, Some(doc_id), &mut ws, &cli_path);
        assert!(host.is_busy());
        let _ = wait_host(&mut host, &mut ws, &cli_path);

        assert!(matches!(host.modal(), Some(FeishuModal::Diff { .. })));
        assert!(host.diff_state().files()[0].additions() > 0);
        assert!(!ws.root().join("assets/feishu").exists());
        let log = fake.log();
        assert!(
            !log.contains("+media-download"),
            "zero media downloads in diff: {log}"
        );
        assert!(!log.contains("+update") && !log.contains("+create"));
    }

    #[cfg(unix)]
    #[test]
    fn fake_lark_import_preview_creates_linked_note_and_localizes_media() {
        let fake = pica_lark::testing::FakeLark::new().unwrap();
        let cli_path = fake.program().to_string_lossy().into_owned();
        fake.set_media("imgImp1", "png", b"PNG-BYTES").unwrap();
        fake.set_doc(
            "doxcnImp1",
            5,
            "<title>导入笔记 🙂</title>\n\n正文\n\n![](https://fake.feishu.cn/file/imgImp1)\n",
            0,
        )
        .unwrap();

        let (_dir, mut ws, store_root) = test_workspace(&[]);
        let mut host = FeishuHostState::with_store_root(&store_root);
        let _ = host.run_command(FeishuCommand::Import, None, None, &mut ws, &cli_path);
        *host.url_edit_mut() = TextEdit::new("https://fake.feishu.cn/docx/doxcnImp1");
        let _ = host.submit_url(&mut ws, &cli_path);
        let _ = wait_host(&mut host, &mut ws, &cli_path);

        assert!(matches!(
            host.modal(),
            Some(FeishuModal::ImportPreview { .. })
        ));
        let actions = host.confirm_import(&mut ws);
        assert!(
            matches!(actions.first(), Some(FeishuHostAction::OpenNote(p)) if p == "导入笔记 🙂.md")
        );
        let path = ws.resolve("导入笔记 🙂.md").unwrap();
        let doc_id = ws.open_document(&path).unwrap();
        assert_eq!(
            host.link_status(&ws, Some(doc_id)),
            FeishuLinkStatus::Synced
        );
        assert!(ws.root().join("assets/feishu/doxcnImp1").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn fake_lark_first_link_requires_explicit_choice_and_applies_remote_with_recovery() {
        let fake = pica_lark::testing::FakeLark::new().unwrap();
        let cli_path = fake.program().to_string_lossy().into_owned();
        fake.set_doc("doxcnLink1", 3, "<title>飞书版</title>\n\n远端内容\n", 0)
            .unwrap();

        let (_dir, mut ws, store_root) = test_workspace(&[("local.md", "本地原始文本\n")]);
        let path = ws.resolve("local.md").unwrap();
        let doc_id = ws.open_document(&path).unwrap();

        let mut host = FeishuHostState::with_store_root(&store_root);
        let _ = host.run_command(FeishuCommand::Link, None, Some(doc_id), &mut ws, &cli_path);
        *host.url_edit_mut() = TextEdit::new("https://fake.feishu.cn/docx/doxcnLink1");
        let _ = host.submit_url(&mut ws, &cli_path);
        let _ = wait_host(&mut host, &mut ws, &cli_path);

        assert!(matches!(host.modal(), Some(FeishuModal::FirstLink { .. })));
        assert_eq!(ws.document(doc_id).unwrap().text(), "本地原始文本\n");

        let _ = host.choose_first_link(true, &mut ws, &cli_path);
        let actions = wait_host(&mut host, &mut ws, &cli_path);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, FeishuHostAction::ApplyPulledText { .. }))
        );
        assert!(
            ws.document(doc_id)
                .unwrap()
                .text()
                .to_string()
                .contains("远端内容")
        );
        assert_eq!(
            host.link_status(&ws, Some(doc_id)),
            FeishuLinkStatus::Synced
        );

        // Single undo restores the original local text and a private recovery copy exists.
        let store = link_store(Some(&store_root)).unwrap();
        let links = store.list().unwrap();
        assert_eq!(links.len(), 1);
        let recoveries = store.recoveries(&links[0].id).unwrap();
        assert_eq!(recoveries.len(), 1);
        assert_eq!(recoveries[0].attempted_content, "本地原始文本\n");
        ws.document_mut(doc_id).unwrap().undo(None).unwrap();
        assert_eq!(ws.document(doc_id).unwrap().text(), "本地原始文本\n");
    }

    #[cfg(unix)]
    #[test]
    fn fake_lark_push_blocks_without_loss_acknowledgment_and_pushes_after_ack() {
        let fake = pica_lark::testing::FakeLark::new().unwrap();
        let cli_path = fake.program().to_string_lossy().into_owned();
        let base = "---\ntitle: 文档\n---\n\n旧文\n";
        let local = "---\ntitle: 文档\n---\n\n新文 🙂\n";
        fake.set_doc("doxcnPush1", 1, "<title>文档</title>\n\n旧文\n", 2)
            .unwrap();
        fake.set_doc_after_update("doxcnPush1", 2, "<title>文档</title>\n\n新文 🙂\n")
            .unwrap();
        fake.set_update_reply(2).unwrap();

        let (_dir, mut ws, store_root) = test_workspace(&[("push.md", local)]);
        seed_link(&ws, &store_root, "push.md", "doxcnPush1", base, "1");
        let path = ws.resolve("push.md").unwrap();
        let doc_id = ws.open_document(&path).unwrap();

        let mut host = FeishuHostState::with_store_root(&store_root);
        host.reload_links(&ws);
        let _ = host.run_command(FeishuCommand::Sync, None, Some(doc_id), &mut ws, &cli_path);
        // `wait_host` drains `plan_docx_sync` (LocalChanges) and its chained `prepare_push`.
        let _ = wait_host(&mut host, &mut ws, &cli_path);

        assert!(matches!(
            host.modal(),
            Some(FeishuModal::Review(ReviewKind::Push { push, acknowledged: false, .. })) if !push.losses.is_empty()
        ));
        // Fail-closed: confirm without acknowledgment does nothing and sends no overwrite.
        let blocked = host.confirm_review(&ws, &cli_path);
        assert!(blocked.is_empty());
        assert!(!host.is_busy());
        assert!(!fake.log().contains("+update"));

        host.toggle_push_acknowledged();
        let _ = host.confirm_review(&ws, &cli_path);
        let actions = wait_host(&mut host, &mut ws, &cli_path);
        assert!(actions.contains(&FeishuHostAction::Toast(i18n::tr("feishu_sync.pushed"))));
        assert!(fake.log().contains("+update"));
    }

    #[cfg(unix)]
    #[test]
    fn create_rejects_stale_note_modified_while_dialog_was_open() {
        let (_dir, mut ws, store_root) = test_workspace(&[("draft.md", "初稿\n")]);
        let path = ws.resolve("draft.md").unwrap();
        let doc_id = ws.open_document(&path).unwrap();
        let mut host = FeishuHostState::with_store_root(&store_root);
        let _ = host.run_command(FeishuCommand::Create, None, Some(doc_id), &mut ws, "");
        host.preview_create();
        assert!(matches!(
            host.modal(),
            Some(FeishuModal::Create {
                upload: Some(_),
                ..
            })
        ));

        // Edit the note while the confirmation dialog is open.
        let session = ws.document_mut(doc_id).unwrap();
        let end = session.text().end();
        session
            .commit(
                None,
                &Transaction::new(vec![BufferEdit::replace(end..end, "改过\n".to_owned())]),
                None,
                Timestamp::from_millis(2),
            )
            .unwrap();

        let actions = host.confirm_create(&ws, "");
        assert!(actions.is_empty());
        assert!(!host.is_busy());
        assert!(matches!(
            host.modal(),
            Some(FeishuModal::Create {
                upload: None,
                error: Some(_),
                ..
            })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn connection_probe_verifies_fake_cli_and_supports_cancel_reset() {
        let fake = pica_lark::testing::FakeLark::new().unwrap();
        let cli_path = fake.program().to_string_lossy().into_owned();
        let mut probe = FeishuConnectionProbe::new();
        assert_eq!(probe.state(), &ProbeState::Idle);
        assert!(probe.start("relative/path").is_err());
        assert_eq!(probe.state(), &ProbeState::Idle);

        probe.start(&cli_path).unwrap();
        assert!(probe.is_checking());
        for _ in 0..500 {
            if probe.drain() && !probe.is_checking() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        match probe.state() {
            ProbeState::Verified(info) => {
                assert_eq!(info.version, "1.0.100");
                assert_eq!(info.account.as_str(), "feishu:cli_fake:ou_fake");
            }
            other => panic!("expected Verified probe, got {other:?}"),
        }
        assert!(probe.status_text().contains("1.0.100"));

        probe.reset();
        assert_eq!(probe.state(), &ProbeState::Idle);
    }
}
