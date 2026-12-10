//! Rune-native Status Bar, Task Center, Notification Center, and Toast Stack.
//!
//! All lifecycle state is backed by Pica's framework-free workbench primitives
//! (`pica_workbench::tasks::Registry`, `pica_workbench::NoticeCollection`,
//! `pica_workbench::line_column`) and rendered with Rune's native components
//! (`rune_kit::{Toast, ToastRegion, ToastStack, Spinner, Progress, Badge, Button,
//! IconButton}`, `El::anchored_fit`, and `crate::theme::frosted_surface`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;

use pica_buffer::{BufferOffset, Rope};
use pica_media::MediaKind;
use pica_settings::PluginSettings;
use pica_workbench::plugins::ids::{AGENT_REVIEW, FEISHU, MARKDOWN_CHECKS};
use pica_workbench::tasks::{
    Completion, Phase, Progress as CoreProgress, Registry, Scope, Task, TaskActor, TaskId,
    TaskKind, TaskToken,
};
use pica_workbench::{
    LineColumn, NoticeCollection, NoticeDraft, NoticeEntry, NoticeKind, NoticeSeverity, line_column,
};
use pica_workspace::DocumentId;
use rune::{
    Align, Color, Edge, El, Icon, LiveRegion, ScrollSpec, Side, Spring, SpringPair, TextStyle,
    Transition, Tx, col, el, icon, row, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit,
    Spinner, Toast, ToastEffect, ToastEntry, ToastEvent, ToastPage, ToastRegion, ToastStack,
    glyphs, scrim_tx,
};

use crate::i18n::{text as i18n_text, tr};
use crate::text_bounds::BoundedElExt;
use crate::theme::{WorkbenchTheme, frosted_surface};

/// Element key of the bottom status bar container.
pub(crate) const STATUS_BAR_KEY: &str = "status-bar";
/// Element key of the Workspace Problems status badge button.
pub(crate) const STATUS_PROBLEMS_KEY: &str = "status-problems";
/// Element key of the Agent Review status badge button.
pub(crate) const STATUS_REVIEW_KEY: &str = "status-review";
/// Element key of the Feishu sync badge button.
pub(crate) const STATUS_FEISHU_KEY: &str = "status-feishu";
/// Element key of the editor cursor position readout.
pub(crate) const STATUS_POSITION_KEY: &str = "status-position";
/// Element key of the clickable live document word count chip.
pub(crate) const STATUS_WORD_COUNT_KEY: &str = "status-word-count";
/// Element key of the clickable PDF page button.
pub(crate) const STATUS_PDF_KEY: &str = "status-pdf";
/// Element key of the clickable PDF zoom-cycle button.
pub(crate) const STATUS_PDF_ZOOM_KEY: &str = "status-pdf-zoom";
/// Element key of the standalone media kind label.
pub(crate) const STATUS_MEDIA_KEY: &str = "status-media";
/// Element key of the Notification Center summary trigger (and popover anchor).
pub(crate) const STATUS_NOTICE_KEY: &str = "status-notice";
/// Element key of the Task Center trigger button (and popover anchor).
pub(crate) const STATUS_TASKS_KEY: &str = "status-tasks";
/// Element key of the Task Center attention indicator dot.
pub(crate) const STATUS_TASKS_ATTENTION_KEY: &str = "status-tasks-attention";
/// Element key of the floating Task Center popover dialog.
pub(crate) const TASK_POPOVER_KEY: &str = "task-center-popover";
/// Element key of the floating Notification Center popover dialog.
pub(crate) const NOTICE_POPOVER_KEY: &str = "notice-center-popover";

/// Window width threshold below which status bar badges collapse to compact form.
pub(crate) const STATUS_COMPACT_WIDTH: f32 = 720.0;
/// Fixed logical height of the bottom status bar.
pub(crate) const STATUS_BAR_HEIGHT: f32 = 24.0;
/// Maximum displayed numeric count before switching to `"99+"`.
pub(crate) const BADGE_COUNT_CAP: usize = 99;
/// Default auto-dismiss duration for instant top-center informational/success toasts (seconds).
pub(crate) const DEFAULT_TOAST_SECS: f64 = 3.0;
/// Auto-dismiss duration for toasts carrying a clickable primary action (seconds).
pub(crate) const ACTION_TOAST_SECS: f64 = 5.5;
/// Auto-dismiss duration for bottom-right error alert toasts (seconds).
pub(crate) const ERROR_TOAST_SECS: f64 = 8.0;
/// Element key of the single-slot screen top-center micro-toast pill.
pub(crate) const TOP_CENTER_TOAST_KEY: &str = "toast-top-center";

static ICON_BOT: Icon = Icon {
    name: "pica-bot",
    view: 16.0,
    body: r#"<rect x="2.5" y="4.5" width="11" height="8" rx="2" stroke="currentColor"/><path d="M8 2V4.5M5.75 8.5H6.25M9.75 8.5H10.25" stroke="currentColor" stroke-linecap="round"/>"#,
};
static ICON_INBOX: Icon = Icon {
    name: "pica-inbox",
    view: 16.0,
    body: r#"<path d="M2.5 9.5L4 3.5H12L13.5 9.5V12.5H2.5V9.5Z" stroke="currentColor" stroke-linejoin="round"/><path d="M2.5 9.5H5.5L6.5 11H9.5L10.5 9.5H13.5" stroke="currentColor" stroke-linejoin="round"/>"#,
};
static ICON_REFRESH: Icon = Icon {
    name: "pica-refresh",
    view: 16.0,
    body: r#"<path d="M13 8A5 5 0 1 1 11.4 4.35M13 2.5V5.5H10" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_EXTERNAL_LINK: Icon = Icon {
    name: "pica-external-link",
    view: 16.0,
    body: r#"<path d="M9.5 2.5H13.5V6.5M13.5 2.5L7.5 8.5M11.5 9V12.5H3.5V4.5H7" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_PENCIL: Icon = Icon {
    name: "pica-pencil",
    view: 16.0,
    body: r#"<path d="M11 2.5L13.5 5L5.5 13H3V10.5L11 2.5Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};
static ICON_CLOUD_SYNC: Icon = Icon {
    name: "pica-cloud-sync",
    view: 16.0,
    body: r#"<path d="M4.2 12.2H11.6A2.6 2.6 0 0 0 11.9 7.05A3.9 3.9 0 0 0 4.4 6.1A2.9 2.9 0 0 0 4.2 12.2Z" stroke="currentColor" stroke-linejoin="round"/><path d="M6.4 9.6L8 8L9.6 9.6M8 8V11.2" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Task progress snapshot parameterized with [`ResultAction`] and stage status text.
pub(crate) type TaskProgress = CoreProgress<ResultAction, String>;
/// Active or historical task record stored inside [`TaskCenterHost`].
pub(crate) type TaskEntry = Task<ResultAction, String>;
/// Shared workbench task registry wrapped by [`TaskCenterHost`].
pub(crate) type TaskRegistry = Registry<ResultAction, String>;

// -----------------------------------------------------------------------------
// 1. ResultAction
// -----------------------------------------------------------------------------

/// Action attached to a completed task row or terminal toast notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResultAction {
    /// Reveal a local file or directory in the OS file manager via [`Tx::reveal_path`].
    RevealPath(PathBuf),
    /// Open a safe external URL (`http:`, `https:`, `mailto:`) via [`Tx::open_url`].
    OpenUrl(String),
    /// Open a workspace-relative document path in the workbench.
    OpenDocument(String),
    /// Open the Agent Review Center to inspect pending external Agent edits.
    OpenReview,
    /// Retry a task of the specified [`TaskKind`].
    RetryTask(TaskKind),
}

impl ResultAction {
    /// Default localized label for this action.
    #[must_use]
    pub(crate) fn label(&self) -> String {
        match self {
            Self::RevealPath(_) => tr("export.reveal"),
            Self::OpenUrl(_) => tr("github.docs_open_site"),
            Self::OpenDocument(_) => tr("status.notice_open_document"),
            Self::OpenReview => tr("status.review_short"),
            Self::RetryTask(_) => tr("tasks.retry"),
        }
    }

    /// Vector glyph displayed beside this action's button label.
    #[must_use]
    pub(crate) fn icon(&self) -> &'static Icon {
        match self {
            Self::RevealPath(_) => &glyphs::FOLDER,
            Self::OpenUrl(_) => &ICON_EXTERNAL_LINK,
            Self::OpenDocument(_) => &glyphs::FILE_TEXT,
            Self::OpenReview => &ICON_BOT,
            Self::RetryTask(_) => &ICON_REFRESH,
        }
    }

    /// Whether invoking this action from the Task Center should close the popover.
    #[must_use]
    pub(crate) const fn closes_task_center(&self) -> bool {
        !matches!(self, Self::RevealPath(_))
    }

    /// Executes platform-level actions directly on [`Tx`].
    ///
    /// Returns `Ok(true)` when handled on `tx` (`RevealPath` or `OpenUrl`),
    /// `Ok(false)` for workbench-routed actions (`OpenDocument`, `RetryTask`),
    /// or `Err` when the path or URL is rejected.
    pub(crate) fn execute_platform(&self, tx: &mut Tx) -> Result<bool, String> {
        match self {
            Self::RevealPath(path) => tx
                .reveal_path(path)
                .map(|()| true)
                .map_err(|e| e.to_string()),
            Self::OpenUrl(url) => {
                let trimmed = url.trim();
                if !pica_markdown::is_safe_url(trimmed, false) {
                    return Err(format!("refused unsafe external URL: {trimmed}"));
                }
                tx.open_url(trimmed)
                    .map(|()| true)
                    .map_err(|e| e.to_string())
            }
            Self::OpenDocument(_) | Self::OpenReview | Self::RetryTask(_) => Ok(false),
        }
    }
}

// -----------------------------------------------------------------------------
// 2. TaskActionPayload + TaskCenterHost
// -----------------------------------------------------------------------------

/// Clickable follow-up action attached to a completed task or toast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskActionPayload {
    /// Optional custom button label; falls back to [`ResultAction::label`] when `None`.
    pub label: Option<String>,
    /// Underlying action invoked on press.
    pub action: ResultAction,
}

impl TaskActionPayload {
    /// Creates an action payload using the default localized label for `action`.
    #[must_use]
    pub(crate) fn new(action: ResultAction) -> Self {
        Self {
            label: None,
            action,
        }
    }

    /// Creates an action payload with an explicit button label.
    #[must_use]
    pub(crate) fn with_label(label: impl Into<String>, action: ResultAction) -> Self {
        Self {
            label: Some(label.into()),
            action,
        }
    }

    /// Convenience payload for `"Reveal in file manager"`.
    #[must_use]
    pub(crate) fn reveal(path: PathBuf) -> Self {
        Self::new(ResultAction::RevealPath(path))
    }

    /// Convenience payload for opening a safe external URL.
    #[must_use]
    pub(crate) fn open_url(url: impl Into<String>) -> Self {
        Self::new(ResultAction::OpenUrl(url.into()))
    }

    /// Convenience payload for opening a workspace document.
    #[must_use]
    pub(crate) fn open_document(path: impl Into<String>) -> Self {
        Self::new(ResultAction::OpenDocument(path.into()))
    }

    /// Convenience payload for opening the Agent Review Center.
    #[must_use]
    pub(crate) fn open_review() -> Self {
        Self::new(ResultAction::OpenReview)
    }

    /// Convenience payload for retrying a failed task kind.
    #[must_use]
    pub(crate) fn retry(kind: TaskKind) -> Self {
        Self::new(ResultAction::RetryTask(kind))
    }

    /// Effective button label shown to the user.
    #[must_use]
    pub(crate) fn display_label(&self) -> String {
        self.label.clone().unwrap_or_else(|| self.action.label())
    }
}

/// Per-window Task Center controller wrapping [`pica_workbench::tasks::Registry`].
///
/// Implements a clean 3-state task lifecycle:
/// 1. **Running** (`registry.active()`) — live spinner + progress + cancel.
/// 2. **Completed · Unread** (`registry.history()` + `unread`) — finished while
///    closed; surfaces a subtle unread badge/dot until the user opens the center.
/// 3. **Reviewed → Auto-Cleaned** — opening the Task Center marks visible
///    completed tasks as reviewed for that session; closing the center (or
///    clicking a row's `×` / header Clear) automatically removes them.
pub(crate) struct TaskCenterHost {
    registry: TaskRegistry,
    cancellations: BTreeMap<u64, Box<dyn FnOnce()>>,
    results: BTreeMap<u64, Vec<TaskActionPayload>>,
    /// Whether the floating Task Center popover is currently visible.
    pub open: bool,
    attention: bool,
    /// Completed task IDs not yet seen by the user (popover was closed on finish).
    unread: BTreeSet<u64>,
    /// Completed task IDs displayed during the currently-open review session,
    /// queued for automatic cleanup as soon as the popover closes.
    reviewed_in_session: BTreeSet<u64>,
    /// Snapshot of IDs that were unread when the current open session started,
    /// used to highlight newly completed rows while reviewing.
    session_unread_badges: BTreeSet<u64>,
    expanded: BTreeSet<u64>,
}

impl Default for TaskCenterHost {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TaskCenterHost {
    fn drop(&mut self) {
        for (_, cancel) in std::mem::take(&mut self.cancellations) {
            cancel();
        }
    }
}

impl TaskCenterHost {
    /// Creates an empty, closed Task Center.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            registry: Registry::default(),
            cancellations: BTreeMap::new(),
            results: BTreeMap::new(),
            open: false,
            attention: false,
            unread: BTreeSet::new(),
            reviewed_in_session: BTreeSet::new(),
            session_unread_badges: BTreeSet::new(),
            expanded: BTreeSet::new(),
        }
    }

    /// Registers a queued task with the default actor for `kind` and returns its generation-0 [`TaskToken`].
    pub(crate) fn begin(
        &mut self,
        kind: TaskKind,
        scope: Scope,
        title: impl Into<String>,
    ) -> TaskToken {
        self.registry.begin(kind, scope, title.into())
    }

    /// Registers a queued task with an explicit [`TaskActor`] and returns its generation-0 [`TaskToken`].
    pub(crate) fn begin_with_actor(
        &mut self,
        kind: TaskKind,
        scope: Scope,
        actor: TaskActor,
        title: impl Into<String>,
    ) -> TaskToken {
        self.registry
            .begin_with_actor(kind, scope, actor, title.into())
    }

    /// Records an already-finished task with explicit [`TaskActor`] provenance into
    /// Task Center history. When `notable` is `true` and the popover is closed, marks
    /// it unread and lights the attention dot; when `false`, records quiet provenance
    /// without nagging the status bar.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_completed_with_actor(
        &mut self,
        kind: TaskKind,
        scope: Scope,
        actor: TaskActor,
        title: impl Into<String>,
        outcome: Completion,
        message: impl Into<String>,
        warnings: Vec<String>,
        actions: impl IntoIterator<Item = TaskActionPayload>,
        notable: bool,
    ) -> TaskToken {
        let tok = self.registry.record_finished_with_actor(
            kind,
            scope,
            actor,
            title.into(),
            outcome,
            message.into(),
            warnings,
        );
        if self.open {
            self.reviewed_in_session.insert(tok.id.0);
        } else if notable || outcome == Completion::Failed {
            self.unread.insert(tok.id.0);
            self.attention = true;
        }
        let actions: Vec<_> = actions.into_iter().collect();
        if !actions.is_empty() {
            self.results.insert(tok.id.0, actions);
        }
        self.prune_auxiliary_maps();
        tok
    }

    /// Advances `token` to a new [`Phase`] and replaces its cancellation hook.
    pub(crate) fn enter(
        &mut self,
        token: TaskToken,
        phase: Phase,
        progress: TaskProgress,
        cancel: Option<Box<dyn FnOnce()>>,
    ) -> Option<TaskToken> {
        let next = self
            .registry
            .enter(token, phase, progress, cancel.is_some())?;
        self.cancellations.remove(&next.id.0);
        if let Some(cb) = cancel {
            self.cancellations.insert(next.id.0, cb);
        }
        Some(next)
    }

    /// Updates progress for a running task; returns `true` when stored progress changed.
    pub(crate) fn report(&mut self, token: TaskToken, progress: TaskProgress) -> bool {
        self.registry.report(token, progress)
    }

    /// Moves `token` into bounded completion history and updates the attention dot.
    ///
    /// The attention dot lights when `Export`, `SiteExport`, `Publish`, `Import`,
    /// or any [`Completion::Failed`] task completes while the popup is closed.
    pub(crate) fn finish(
        &mut self,
        token: TaskToken,
        outcome: Completion,
        message: impl Into<String>,
        warnings: Vec<String>,
        actions: impl IntoIterator<Item = TaskActionPayload>,
    ) -> bool {
        if !self
            .registry
            .finish(token, outcome, message.into(), warnings)
        {
            return false;
        }
        self.cancellations.remove(&token.id.0);
        let notable = self.registry.history().front().is_some_and(|done| {
            outcome == Completion::Failed
                || matches!(
                    done.kind,
                    TaskKind::Export
                        | TaskKind::SiteExport
                        | TaskKind::Publish
                        | TaskKind::Import
                        | TaskKind::Sync
                        | TaskKind::Agent
                )
        });
        if self.open {
            // User is actively viewing the Task Center right now: keep the newly
            // finished row visible during this session and clean it on close.
            self.reviewed_in_session.insert(token.id.0);
        } else {
            self.unread.insert(token.id.0);
            if notable {
                self.attention = true;
            }
        }
        let actions: Vec<_> = actions.into_iter().collect();
        if !actions.is_empty() {
            self.results.insert(token.id.0, actions);
        }
        self.prune_auxiliary_maps();
        true
    }

    fn prune_auxiliary_maps(&mut self) {
        self.results
            .retain(|id, _| self.registry.history().iter().any(|t| t.token.id.0 == *id));
        self.unread
            .retain(|id| self.registry.history().iter().any(|t| t.token.id.0 == *id));
        self.reviewed_in_session
            .retain(|id| self.registry.history().iter().any(|t| t.token.id.0 == *id));
        self.session_unread_badges
            .retain(|id| self.registry.history().iter().any(|t| t.token.id.0 == *id));
        self.expanded.retain(|id| {
            self.registry.active().iter().any(|t| t.token.id.0 == *id)
                || self.registry.history().iter().any(|t| t.token.id.0 == *id)
        });
        if self.unread.is_empty() {
            self.attention = false;
        }
    }

    /// Returns the [`TaskKind`] of an active task, if still running.
    #[must_use]
    pub(crate) fn active_kind(&self, id: TaskId) -> Option<TaskKind> {
        self.registry
            .active()
            .iter()
            .find(|t| t.token.id == id)
            .map(|t| t.kind)
    }

    /// Requests cancellation of the active task identified by `id` and runs its callback once.
    pub(crate) fn cancel(&mut self, id: TaskId) -> bool {
        let Some(token) = self
            .registry
            .active()
            .iter()
            .find(|t| t.token.id == id)
            .map(|t| t.token)
        else {
            return false;
        };
        self.cancel_token(token)
    }

    /// Requests cancellation of the exact active task generation `token`.
    pub(crate) fn cancel_token(&mut self, token: TaskToken) -> bool {
        if !self.registry.request_cancel(token) {
            return false;
        }
        if let Some(cancel) = self.cancellations.remove(&token.id.0) {
            cancel();
        }
        true
    }

    /// Cancels or retires all active tasks owned by the disabled plugin `plugin_id`.
    pub(crate) fn retire_plugin(&mut self, plugin_id: &'static str) -> usize {
        self.retire_matching(Scope::Plugin(plugin_id), None)
    }

    /// Cancels or retires all active tasks matching `kind` and `scope`.
    pub(crate) fn retire_scope(&mut self, kind: TaskKind, scope: Scope) -> usize {
        self.retire_matching(scope, Some(kind))
    }

    fn retire_matching(&mut self, scope: Scope, kind: Option<TaskKind>) -> usize {
        let matching: Vec<_> = self
            .registry
            .active()
            .iter()
            .filter(|t| t.scope == scope && kind.is_none_or(|k| t.kind == k))
            .map(|t| (t.token, t.phase, t.cancellable))
            .collect();
        let mut affected = 0;
        for (token, phase, cancellable) in matching {
            let changed = if phase == Phase::WaitingForConfirmation
                || (phase == Phase::Queued && !cancellable)
            {
                self.finish(token, Completion::Cancelled, String::new(), Vec::new(), [])
            } else {
                self.cancel_token(token)
            };
            if changed {
                affected += 1;
            }
        }
        affected
    }

    /// Active tasks in creation order.
    #[must_use]
    pub(crate) fn active(&self) -> &[TaskEntry] {
        self.registry.active()
    }

    /// Completed tasks, newest first, bounded by `pica_workbench::tasks::Registry`.
    #[must_use]
    pub(crate) fn history(&self) -> &VecDeque<TaskEntry> {
        self.registry.history()
    }

    /// Number of currently active tasks.
    #[must_use]
    pub(crate) fn active_count(&self) -> usize {
        self.registry.active().len()
    }

    /// Whether an active task of `kind` and `scope` is currently registered.
    #[must_use]
    pub(crate) fn has_active(&self, kind: TaskKind, scope: Scope) -> bool {
        self.registry
            .active()
            .iter()
            .any(|t| t.kind == kind && t.scope == scope)
    }

    /// Whether the unseen-result attention indicator dot is lit.
    #[must_use]
    pub(crate) fn attention(&self) -> bool {
        self.attention
    }

    /// Number of completed tasks that have not yet been viewed by the user.
    #[must_use]
    pub(crate) fn unread_count(&self) -> usize {
        self.unread.len()
    }

    /// Whether any completed-unread task failed.
    #[must_use]
    pub(crate) fn has_unread_failed(&self) -> bool {
        self.registry.history().iter().any(|t| {
            self.unread.contains(&t.token.id.0) && t.phase == Phase::Finished(Completion::Failed)
        })
    }

    /// Whether completed task `id` is highlighted as unread in the current view.
    #[must_use]
    pub(crate) fn is_unread_in_view(&self, id: TaskId) -> bool {
        self.unread.contains(&id.0) || self.session_unread_badges.contains(&id.0)
    }

    /// Dismisses one completed task immediately (active tasks are unaffected).
    pub(crate) fn dismiss_task(&mut self, id: TaskId) -> bool {
        if !self.registry.dismiss(id) {
            return false;
        }
        self.prune_auxiliary_maps();
        true
    }

    /// Clears all completed tasks immediately (active tasks remain running).
    pub(crate) fn clear_completed(&mut self) -> usize {
        let removed = self.registry.clear_history();
        self.unread.clear();
        self.reviewed_in_session.clear();
        self.session_unread_badges.clear();
        self.attention = false;
        self.prune_auxiliary_maps();
        removed
    }

    /// Whether the floating Task Center popover is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Sets popover visibility:
    /// - Opening clears the attention/unread indicator and marks every visible
    ///   completed task as being reviewed in this session.
    /// - Closing automatically cleans up every completed task reviewed during
    ///   that session, leaving only running tasks (if any).
    pub(crate) fn set_open(&mut self, open: bool) {
        if open == self.open {
            if open {
                self.attention = false;
            }
            return;
        }
        self.open = open;
        if open {
            self.attention = false;
            self.session_unread_badges = std::mem::take(&mut self.unread);
            self.reviewed_in_session.clear();
            for task in self.registry.history() {
                self.reviewed_in_session.insert(task.token.id.0);
            }
        } else {
            let reviewed = std::mem::take(&mut self.reviewed_in_session);
            self.session_unread_badges.clear();
            if !reviewed.is_empty() {
                self.registry
                    .remove_history_matching(|t| reviewed.contains(&t.token.id.0));
                self.prune_auxiliary_maps();
            }
        }
    }

    /// Toggles popover visibility and returns the new open state.
    pub(crate) fn toggle_open(&mut self) -> bool {
        self.set_open(!self.open);
        self.open
    }

    /// Whether details for `id` are currently expanded.
    #[must_use]
    pub(crate) fn is_expanded(&self, id: TaskId) -> bool {
        self.expanded.contains(&id.0)
    }

    /// Toggles expanded error/warning details for `id`.
    pub(crate) fn toggle_expanded(&mut self, id: TaskId) -> bool {
        if self.expanded.remove(&id.0) {
            false
        } else {
            self.expanded.insert(id.0);
            true
        }
    }

    /// Follow-up actions attached to finished task `id`.
    #[must_use]
    pub(crate) fn actions_for(&self, id: TaskId) -> &[TaskActionPayload] {
        self.results.get(&id.0).map_or(&[], Vec::as_slice)
    }

    /// Formats the complete diagnostic payload copied by `"Copy details"`.
    #[must_use]
    pub(crate) fn details_clipboard_text(task: &TaskEntry) -> String {
        let mut lines = Vec::new();
        if let CoreProgress::Stage {
            label,
            step,
            total,
            status,
        } = &task.progress
        {
            lines.push(format_stage(label, *step, *total));
            if !status.is_empty() {
                lines.push(status.clone());
            }
        }
        lines.extend(
            std::iter::once(&task.message)
                .chain(&task.warnings)
                .filter(|line| !line.is_empty())
                .cloned(),
        );
        lines.join("\n")
    }
}

// -----------------------------------------------------------------------------
// 3. ToastItem + ToastHost
// -----------------------------------------------------------------------------

/// Severity level controlling toast icon, accent tint, and ARIA live politeness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastSeverity {
    /// Polite informational message (`role="status"`).
    Info,
    /// Polite completion feedback (`role="status"`).
    Success,
    /// Polite caution (`role="status"`).
    Warning,
    /// Assertive failure alert (`role="alert"`).
    Error,
}

/// Screen surface determined strictly by task granularity and urgency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastPlacement {
    /// **Top-Center Micro-Toast**: instant or completed single-step confirmations
    /// (Save, Format, Export complete, Copy, Cleanup, Moved to workspace, Quit-again).
    TopCenter,
    /// **Bottom-Right Alert / Progress Region**: actionable Errors & Warnings
    /// (and active long-running task progress cards rendered beside them).
    BottomRight,
}

/// Content stored inside each entry of [`ToastHost`]'s [`rune_kit::ToastStack`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToastItem {
    /// Severity tone and live-region role.
    pub severity: ToastSeverity,
    /// Primary toast headline.
    pub title: String,
    /// Optional supporting description line.
    pub description: Option<String>,
    /// Optional clickable primary action (e.g. `"Reveal in file manager"`).
    pub action: Option<TaskActionPayload>,
    /// Auto-dismiss duration in seconds (`None` = persistent until dismissed).
    pub duration_secs: Option<f64>,
}

impl ToastItem {
    /// Resolves screen placement from severity/granularity:
    /// - `Success` / `Info` -> compact top-center micro-toast pill.
    /// - `Warning` / `Error` -> bottom-right actionable alert stack.
    #[must_use]
    pub(crate) const fn placement(&self) -> ToastPlacement {
        match self.severity {
            ToastSeverity::Info | ToastSeverity::Success => ToastPlacement::TopCenter,
            ToastSeverity::Warning | ToastSeverity::Error => ToastPlacement::BottomRight,
        }
    }
}

/// Per-window transient toast queue backed by [`rune_kit::ToastStack`].
#[derive(Clone, Debug)]
pub(crate) struct ToastHost {
    stack: ToastStack<ToastItem>,
    next_key: u64,
    last_now: f64,
}

impl Default for ToastHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastHost {
    /// Creates an empty toast stack.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            stack: ToastStack::default(),
            next_key: 1,
            last_now: 0.0,
        }
    }

    /// Queued toasts, oldest first (last is newest/front).
    #[must_use]
    pub(crate) fn entries(&self) -> &[ToastEntry<ToastItem>] {
        self.stack.entries()
    }

    /// Number of currently visible/queued toasts.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.stack.entries().len()
    }

    /// Whether there are no active toasts.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.stack.entries().is_empty()
    }

    /// Next logical clock timestamp when a running toast auto-dismisses.
    #[must_use]
    pub(crate) fn next_due(&self) -> Option<f64> {
        self.stack.next_due()
    }

    /// Most recent logical clock observed by this host.
    #[must_use]
    pub(crate) fn last_clock(&self) -> f64 {
        self.last_now
    }

    /// Pushes an informational toast (`DEFAULT_TOAST_SECS`).
    pub(crate) fn push_info(
        &mut self,
        title: impl Into<String>,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        self.push_simple(ToastSeverity::Info, title, DEFAULT_TOAST_SECS, now, tx)
    }

    /// Pushes a success toast (`DEFAULT_TOAST_SECS`).
    pub(crate) fn push_success(
        &mut self,
        title: impl Into<String>,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        self.push_simple(ToastSeverity::Success, title, DEFAULT_TOAST_SECS, now, tx)
    }

    /// Pushes a warning toast (`ACTION_TOAST_SECS`).
    pub(crate) fn push_warning(
        &mut self,
        title: impl Into<String>,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        self.push_simple(ToastSeverity::Warning, title, ACTION_TOAST_SECS, now, tx)
    }

    /// Pushes an error alert toast (`ERROR_TOAST_SECS`).
    pub(crate) fn push_error(
        &mut self,
        title: impl Into<String>,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        self.push_simple(ToastSeverity::Error, title, ERROR_TOAST_SECS, now, tx)
    }

    /// Pushes a toast carrying a clickable primary [`ResultAction`] (for example
    /// `"Reveal in file manager"` on export completion, matching commit `acb4c88`).
    pub(crate) fn push_with_action(
        &mut self,
        severity: ToastSeverity,
        title: impl Into<String>,
        description: Option<String>,
        action: TaskActionPayload,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        let secs = if severity == ToastSeverity::Error {
            ERROR_TOAST_SECS
        } else {
            ACTION_TOAST_SECS
        };
        let item = ToastItem {
            severity,
            title: title.into(),
            description,
            action: Some(action),
            duration_secs: Some(secs),
        };
        self.push(None, item, now, tx)
    }

    fn push_simple(
        &mut self,
        severity: ToastSeverity,
        title: impl Into<String>,
        secs: f64,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        let item = ToastItem {
            severity,
            title: title.into(),
            description: None,
            action: None,
            duration_secs: Some(secs),
        };
        self.push(None, item, now, tx)
    }

    /// Whether a top-center micro-toast is currently active in this host.
    #[must_use]
    pub(crate) fn has_top_center(&self) -> bool {
        self.stack
            .entries()
            .iter()
            .any(|e| e.options.placement() == ToastPlacement::TopCenter)
    }

    /// Whether any bottom-right warning/error toast is currently active in this host.
    #[must_use]
    pub(crate) fn has_bottom_right(&self) -> bool {
        self.stack
            .entries()
            .iter()
            .any(|e| e.options.placement() == ToastPlacement::BottomRight)
    }

    /// Dismisses any currently visible top-center micro-toast (leaving bottom-right alerts intact).
    pub(crate) fn dismiss_top_center(&mut self, now: f64, tx: Option<&mut Tx>) {
        let ids: Vec<u64> = self
            .stack
            .entries()
            .iter()
            .filter(|e| e.options.placement() == ToastPlacement::TopCenter)
            .map(|e| e.id)
            .collect();
        let mut tx = tx;
        for id in ids {
            self.dismiss(id, now, tx.as_deref_mut());
        }
    }

    /// Pushes a custom [`ToastItem`] with an optional coalescing key.
    ///
    /// Instant / completed `TopCenter` confirmations always coalesce into the
    /// single [`TOP_CENTER_TOAST_KEY`] slot and auto-dismiss cleanly.
    pub(crate) fn push(
        &mut self,
        key: Option<String>,
        mut item: ToastItem,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        let is_top = item.placement() == ToastPlacement::TopCenter;
        if is_top && item.duration_secs.is_none() {
            item.duration_secs = Some(if item.action.is_some() {
                ACTION_TOAST_SECS
            } else {
                DEFAULT_TOAST_SECS
            });
        } else if !is_top && item.duration_secs.is_none() {
            item.duration_secs = Some(if item.severity == ToastSeverity::Error {
                ERROR_TOAST_SECS
            } else {
                ACTION_TOAST_SECS
            });
        }
        let key = key.unwrap_or_else(|| {
            if is_top {
                TOP_CENTER_TOAST_KEY.to_owned()
            } else {
                let seq = self.next_key;
                self.next_key = self.next_key.saturating_add(1);
                format!("toast-{seq}")
            }
        });
        let secs = item.duration_secs;
        self.step(
            ToastEvent::Shown {
                key: key.clone(),
                options: item,
                secs,
                now,
            },
            now,
            tx,
        );
        self.stack
            .entries()
            .iter()
            .rev()
            .find(|e| e.key == key)
            .map_or(0, |e| e.id)
    }

    /// Dismisses the toast with `id`.
    pub(crate) fn dismiss(&mut self, id: u64, now: f64, tx: Option<&mut Tx>) {
        self.step(ToastEvent::Dismissed { id: Some(id), now }, now, tx);
    }

    /// Dismisses every queued toast.
    pub(crate) fn dismiss_all(&mut self, now: f64, tx: Option<&mut Tx>) {
        self.step(ToastEvent::Dismissed { id: None, now }, now, tx);
    }

    /// Pauses auto-dismiss timers while pointer hover or focus is inside a toast.
    pub(crate) fn set_hovered(&mut self, hovered: bool, now: f64, tx: Option<&mut Tx>) {
        let ev = if hovered {
            ToastEvent::PointerOver { now }
        } else {
            ToastEvent::PointerLeft { now }
        };
        self.step(ev, now, tx);
    }

    /// Pauses timers when the host window is hidden/minimized and resumes on reveal.
    pub(crate) fn set_window_visible(&mut self, visible: bool, now: f64, tx: Option<&mut Tx>) {
        let page = if visible {
            ToastPage::Shown
        } else {
            ToastPage::Hidden
        };
        self.step(ToastEvent::Page { page, now }, now, tx);
    }

    /// Advances toast timers at `now` and schedules `tx.wake_at` for the next expiry.
    /// Returns `true` when at least one toast auto-dismissed.
    pub(crate) fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        self.step(ToastEvent::Tick { now }, now, Some(tx))
    }

    fn step(&mut self, event: ToastEvent<ToastItem>, now: f64, mut tx: Option<&mut Tx>) -> bool {
        self.last_now = now;
        let mut closed = false;
        for effect in self.stack.step(event) {
            match effect {
                ToastEffect::Closed(_) => closed = true,
                ToastEffect::WakeAt(due) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.wake_at(due);
                    }
                }
                ToastEffect::Pulse(_) => {}
            }
        }
        closed
    }

    /// Renders both the top-center micro-toast (instant `Info`/`Success`) and the
    /// bottom-right alert stack (`Warning`/`Error`) inside a pass-through container.
    ///
    /// Workbench overlays prefer calling [`Self::top_center_view`] and
    /// [`bottom_right_status_stack_view`] separately so active long-running task
    /// progress cards share the bottom-right stack cleanly.
    pub(crate) fn view<S: 'static>(
        &self,
        theme: WorkbenchTheme,
        now: f64,
        lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
        on_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    ) -> El {
        let mut container = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
        if let Some(top) = self.top_center_view(theme, lens.clone(), on_action.clone()) {
            container = container.child(top);
        }
        container.child(self.bottom_right_view(theme, now, lens, on_action))
    }

    /// Renders the single-slot screen upper-center micro-toast pill for instant /
    /// completed single-step confirmations (`Success` & `Info`), optionally carrying
    /// one compact inline action button (e.g. `"Reveal in file manager"` on export).
    pub(crate) fn top_center_view<S: 'static>(
        &self,
        theme: WorkbenchTheme,
        lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
        on_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    ) -> Option<El> {
        let entry = self
            .stack
            .entries()
            .iter()
            .rev()
            .find(|e| e.options.placement() == ToastPlacement::TopCenter)?;
        let id = entry.id;
        let item = &entry.options;
        let (lead_icon, tone, role) = toast_style(item.severity, theme);
        let pill_icon = if item.severity == ToastSeverity::Success {
            &glyphs::CHECK
        } else {
            lead_icon
        };
        let hover_lens = lens.clone();
        let focus_lens = lens.clone();
        let dismiss_lens = lens.clone();

        let label = match &item.description {
            Some(desc) if !desc.is_empty() => format!("{} · {desc}", item.title),
            _ => item.title.clone(),
        };

        let mut pill_row = row()
            .key(entry.key.clone())
            .role(role)
            .label(label.clone())
            .live_region(LiveRegion::Polite)
            .cursor(rune::Cursor::Pointer)
            .min_h(30.0)
            .max_w(460.0)
            .min_w(0.0)
            .pl(12.0)
            .pr(if item.action.is_some() { 6.0 } else { 12.0 })
            .py(4.0)
            .gap(8.0)
            .items_center()
            .hover_fill(theme.raised.alpha(if theme.dark { 0.96 } else { 0.98 }))
            .on_hover_change(move |s: &mut S, over, tx| {
                hover_lens(s).set_hovered(over, tx.clock(), Some(tx));
                tx.live_only();
            })
            .on_focus_within_change(move |s: &mut S, focused, tx| {
                focus_lens(s).set_hovered(focused, tx.clock(), Some(tx));
                tx.live_only();
            })
            .on_press_tx(move |s: &mut S, tx| {
                let clock = tx.clock();
                dismiss_lens(s).dismiss(id, clock, Some(tx));
            })
            .child(icon(pill_icon, 13.0).color(tone).shrink_by(0.0))
            .child(
                text(label)
                    .key("title")
                    .font(TextStyle::new(12.0, 520.0).lh(16.0))
                    .color(theme.ink)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            );

        if let Some(payload) = &item.action {
            let action_lens = lens;
            let cb = on_action;
            let action = payload.action.clone();
            let btn_label = payload.display_label();
            pill_row = pill_row.child(
                row()
                    .key("toast-inline-action")
                    .role("button")
                    .label(btn_label.clone())
                    .focusable(true)
                    .shrink_by(0.0)
                    .h(22.0)
                    .px(8.0)
                    .items_center()
                    .radius(999.0)
                    .cursor(rune::Cursor::Pointer)
                    .fill(theme.accent.alpha(if theme.dark { 0.20 } else { 0.12 }))
                    .hover(theme.accent.alpha(if theme.dark { 0.30 } else { 0.20 }))
                    .on_press_tx(move |s: &mut S, tx| {
                        let clock = tx.clock();
                        action_lens(s).dismiss(id, clock, Some(tx));
                        cb(s, action.clone(), tx);
                    })
                    .child(
                        text(btn_label)
                            .font(TextStyle::new(11.0, 580.0).lh(14.0))
                            .color(theme.accent)
                            .shrink_by(0.0),
                    ),
            );
        }

        let pill = frosted_surface(pill_row, theme, 999.0).transition(
            Transition::move_edge(Edge::Top)
                .combined(Transition::opacity())
                .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH)),
        );

        Some(
            row()
                .key("top-center-toast-anchor")
                .pin(
                    Some(0.0),
                    Some(crate::window::TITLEBAR_HEIGHT + 10.0),
                    Some(0.0),
                    None,
                )
                .justify_center()
                .wheel_passes_below()
                .child(pill),
        )
    }

    /// Renders only the bottom-right alert toasts (`Warning` & `Error`).
    pub(crate) fn bottom_right_view<S: 'static>(
        &self,
        theme: WorkbenchTheme,
        now: f64,
        lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
        on_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    ) -> El {
        let kit = theme.kit();
        let mut region = ToastRegion::new()
            .pin(None, None, Some(16.0), Some(STATUS_BAR_HEIGHT + 12.0))
            .gap(8.0);
        for toast_el in self.build_bottom_right_alert_cards(theme, &kit, now, lens, on_action) {
            region = region.toast(toast_el);
        }
        region.build(&kit)
    }

    fn build_bottom_right_alert_cards<S: 'static>(
        &self,
        theme: WorkbenchTheme,
        kit: &Kit,
        now: f64,
        lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
        on_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    ) -> Vec<El> {
        const TOAST_WIDTH: f32 = 316.0;
        const TOAST_RADIUS: f32 = 8.0;
        const TOAST_PROGRESS_H: f32 = 2.5;

        let mut cards = Vec::new();
        for entry in self
            .stack
            .entries()
            .iter()
            .filter(|e| e.options.placement() == ToastPlacement::BottomRight)
        {
            let id = entry.id;
            let item = &entry.options;
            let (lead_icon, tone, role) = toast_style(item.severity, theme);
            let live = if role == "alert" {
                LiveRegion::Assertive
            } else {
                LiveRegion::Polite
            };
            let hover_lens = lens.clone();
            let focus_lens = lens.clone();
            let close_lens = lens.clone();

            let mut content = col()
                .key("content")
                .contain_flex()
                .gap(3.0)
                .a11y_hidden()
                .child(
                    text(item.title.clone())
                        .key("title")
                        .font(TextStyle::new(12.5, 540.0).lh(17.0))
                        .color(kit.c.text_base)
                        .wrap_in_box(),
                );
            if let Some(description) = &item.description {
                content = content.child(
                    text(description.clone())
                        .key("description")
                        .font(TextStyle::new(11.5, 400.0).lh(15.5))
                        .color(kit.c.text_muted)
                        .wrap_in_box(),
                );
            }

            let close_btn = IconButton::new(kit.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(rune::labels::label(rune::Label::Close))
                .on_press(move |s: &mut S| {
                    let host = close_lens(s);
                    let clock = host.last_clock();
                    host.dismiss(id, clock, None);
                })
                .build(kit)
                .key("close")
                .shrink_by(0.0);

            let top = row()
                .key("top")
                .w_full()
                .min_w(0.0)
                .gap(9.0)
                .items_start()
                .child(
                    el().key("icon")
                        .size(16.0, 18.0)
                        .shrink_by(0.0)
                        .center()
                        .a11y_hidden()
                        .child(icon(lead_icon, 14.5).color(tone)),
                )
                .child(content)
                .child(close_btn);

            let mut inner = col()
                .key("toast-inner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(9.0)
                .gap(8.0)
                .clip_rounded(TOAST_RADIUS)
                .child(top);

            if let Some(payload) = &item.action {
                let action_lens = lens.clone();
                let cb = on_action.clone();
                let action = payload.action.clone();
                let btn = Button::new(payload.display_label())
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |s: &mut S, tx| {
                        let clock = tx.clock();
                        action_lens(s).dismiss(id, clock, Some(tx));
                        cb(s, action.clone(), tx);
                    })
                    .build(kit);
                inner = inner.child(
                    row()
                        .key("actions")
                        .w_full()
                        .min_w(0.0)
                        .pl(25.0)
                        .gap(6.0)
                        .flex_wrap()
                        .child(btn),
                );
            }

            let mut surface = kit
                .elevate(
                    col()
                        .w(TOAST_WIDTH)
                        .max_w(TOAST_WIDTH)
                        .min_w(0.0)
                        .radius(TOAST_RADIUS)
                        .fill(kit.c.layer_01),
                    &kit.elevation.floating,
                )
                .child(inner);

            if let Some(total) = item.duration_secs
                && let Some(fraction) = Toast::countdown_fraction(entry.timer, total, now)
            {
                let track = row()
                    .key("progress")
                    .pin(Some(0.0), None, Some(0.0), Some(0.0))
                    .h(TOAST_PROGRESS_H)
                    .fill(kit.c.surface_base)
                    .a11y_hidden()
                    .child(
                        el().key("progress-fill")
                            .h_full()
                            .w_frac(fraction)
                            .fill(tone)
                            .a11y_hidden(),
                    );
                surface = surface.child(
                    el().key("progress-clip")
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .clip_rounded(TOAST_RADIUS)
                        .a11y_hidden()
                        .child(track),
                );
            }

            let mut toast_el = el()
                .key(entry.key.clone())
                .role(role)
                .label(item.title.clone())
                .live_region(live)
                .on_hover_change(move |s: &mut S, over, tx| {
                    hover_lens(s).set_hovered(over, tx.clock(), Some(tx));
                    tx.live_only();
                })
                .on_focus_within_change(move |s: &mut S, focused, tx| {
                    focus_lens(s).set_hovered(focused, tx.clock(), Some(tx));
                    tx.live_only();
                })
                .child(surface)
                .transition(Transition::move_edge(Edge::Bottom))
                .motion(Spring::new(0.28, 0.0));
            if let Some(description) = &item.description {
                toast_el = toast_el.description(description.clone());
            }
            cards.push(toast_el);
        }
        cards
    }
}

fn toast_style(
    severity: ToastSeverity,
    theme: WorkbenchTheme,
) -> (&'static Icon, Color, &'static str) {
    match severity {
        ToastSeverity::Info => (&glyphs::INFO, theme.info, "status"),
        ToastSeverity::Success => (&glyphs::CIRCLE_CHECK, theme.saved, "status"),
        ToastSeverity::Warning => (&glyphs::WARNING, theme.warning, "status"),
        ToastSeverity::Error => (&glyphs::CIRCLE_X, theme.error, "alert"),
    }
}

// -----------------------------------------------------------------------------
// 4. NotificationCenterHost
// -----------------------------------------------------------------------------

/// Per-window persistent Notification Center wrapping [`NoticeCollection<DocumentId>`].
#[derive(Clone, Debug, Default)]
pub(crate) struct NotificationCenterHost {
    notices: NoticeCollection<DocumentId>,
    /// Whether the floating Notification Center popover is open (`Mod+Shift+N`).
    pub open: bool,
}

impl NotificationCenterHost {
    /// Creates an empty, closed Notification Center.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Upserts a general informational notice.
    pub(crate) fn show_notice(&mut self, text: impl Into<String>) -> u64 {
        let message = text.into();
        self.upsert(NoticeDraft::general(
            NoticeSeverity::Info,
            message.clone(),
            message,
        ))
    }

    /// Upserts a global notice of `kind` and `severity`.
    pub(crate) fn show_global(
        &mut self,
        kind: NoticeKind,
        severity: NoticeSeverity,
        summary: impl Into<String>,
        detail: impl Into<String>,
    ) -> u64 {
        self.upsert(NoticeDraft {
            document: None,
            kind,
            severity,
            path: None,
            summary: summary.into(),
            detail: detail.into(),
        })
    }

    /// Upserts a structured document notice, deduplicated by `(Option<DocumentId>, NoticeKind)`.
    pub(crate) fn show_document(&mut self, draft: NoticeDraft<DocumentId>) -> u64 {
        self.upsert(draft)
    }

    /// Upserts any [`NoticeDraft`] and returns its generation token.
    pub(crate) fn upsert(&mut self, draft: NoticeDraft<DocumentId>) -> u64 {
        self.notices.upsert(draft)
    }

    /// Captures the current generation for `(document, kind)` before an operation begins.
    #[must_use]
    pub(crate) fn generation(&self, document: DocumentId, kind: NoticeKind) -> u64 {
        self.notices.generation(document, kind)
    }

    /// Clears `(document, kind)` only if its generation still matches `generation`.
    pub(crate) fn clear_for(
        &mut self,
        document: DocumentId,
        kind: NoticeKind,
        generation: u64,
    ) -> bool {
        let cleared = self.notices.clear_for(document, kind, generation);
        if cleared && self.notices.is_empty() {
            self.open = false;
        }
        cleared
    }

    /// Clears every notice of `kind` associated with `document`.
    pub(crate) fn clear_kind(&mut self, document: DocumentId, kind: NoticeKind) -> bool {
        let cleared = self.notices.clear_kind(document, kind);
        if cleared && self.notices.is_empty() {
            self.open = false;
        }
        cleared
    }

    /// Dismisses the single entry identified by `generation`; auto-closes when empty.
    pub(crate) fn dismiss(&mut self, generation: u64) -> bool {
        let removed = self.notices.dismiss(generation);
        if removed && self.notices.is_empty() {
            self.open = false;
        }
        removed
    }

    /// Dismisses all entries and closes the popover; returns `true` if any existed.
    pub(crate) fn clear_all(&mut self) -> bool {
        let had = !self.notices.is_empty();
        self.notices.clear_all();
        self.open = false;
        had
    }

    /// All retained notices in chronological order.
    #[must_use]
    pub(crate) fn entries(&self) -> &[NoticeEntry<DocumentId>] {
        self.notices.entries()
    }

    /// Most recently added or updated notice.
    #[must_use]
    pub(crate) fn latest(&self) -> Option<&NoticeEntry<DocumentId>> {
        self.notices.latest()
    }

    /// Highest-severity notice (breaking ties by newest generation) shown in the status bar.
    #[must_use]
    pub(crate) fn prominent(&self) -> Option<&NoticeEntry<DocumentId>> {
        self.notices.entries().iter().max_by_key(|notice| {
            let rank = match notice.severity() {
                NoticeSeverity::Error => 2_u8,
                NoticeSeverity::Warning => 1,
                NoticeSeverity::Info => 0,
            };
            (rank, notice.generation())
        })
    }

    /// Number of retained notices.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.notices.entries().len()
    }

    /// Whether no notices are retained.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.notices.is_empty()
    }

    /// Whether the floating Notification Center popover is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Sets popover visibility (closing automatically if no notices exist).
    pub(crate) fn set_open(&mut self, open: bool) {
        self.open = open && !self.notices.is_empty();
    }

    /// Toggles popover visibility (`Mod+Shift+N`); stays closed when empty.
    pub(crate) fn toggle(&mut self) -> bool {
        if self.open {
            self.open = false;
        } else if !self.notices.is_empty() {
            self.open = true;
        }
        self.open
    }
}

// -----------------------------------------------------------------------------
// 5. StatusBarProps + StatusAction + status_bar_view + Floating Popovers
// -----------------------------------------------------------------------------

/// Feishu sync status badge displayed for linked notes (`feishu` plugin).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeishuSyncBadge {
    /// Local note matches base and no remote change is known.
    Synced,
    /// Local edits differ from base.
    LocalChanges,
    /// Last check found newer remote changes.
    RemoteUpdated,
    /// Both local and remote sides changed.
    Conflict,
}

/// PDF zoom label shown in the status bar's clickable page/zoom readout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PdfZoomDisplay {
    /// Fit page width to viewport.
    FitWidth,
    /// Fit whole page inside viewport.
    FitPage,
    /// Explicit zoom percentage (e.g. `125` → `"125%"`).
    Percent(u16),
}

/// Read-only PDF status shown when a PDF tab is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PdfStatusInfo {
    /// 1-based active page index.
    pub page: usize,
    /// Total number of pages.
    pub page_count: usize,
    /// Current zoom display mode or percentage.
    pub zoom: PdfZoomDisplay,
}

impl PdfStatusInfo {
    /// Localized page label (e.g. `"Page 2 / 10"`).
    #[must_use]
    pub(crate) fn page_label(&self) -> String {
        i18n_text(
            "pdf.page_status",
            &[
                ("page".to_owned(), self.page.to_string()),
                ("count".to_owned(), self.page_count.to_string()),
            ],
            &format!("Page {} / {}", self.page, self.page_count),
        )
    }

    /// Localized zoom label (e.g. `"Fit width"` or `"125%"`).
    #[must_use]
    pub(crate) fn zoom_label(&self) -> String {
        match self.zoom {
            PdfZoomDisplay::FitWidth => tr("pdf.zoom_fit_width"),
            PdfZoomDisplay::FitPage => tr("pdf.zoom_fit_page"),
            PdfZoomDisplay::Percent(percent) => i18n_text(
                "pdf.zoom_percent",
                &[("percent".to_owned(), percent.to_string())],
                &format!("{percent}%"),
            ),
        }
    }

    /// Formats the localized `Page X / Y · Z%` status button label.
    #[must_use]
    #[allow(dead_code)]
    pub(crate) fn label(&self) -> String {
        format!("{} · {}", self.page_label(), self.zoom_label())
    }
}

/// Active tab indicator rendered on the right half of the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveTargetStatus {
    /// Editable text or Markdown document with 1-based cursor coordinates.
    Editor {
        /// 1-based scalar line and column via [`pica_workbench::line_column`].
        position: LineColumn,
        /// Live cached word/character/reading-time count for the active document.
        word_count: Option<crate::usage_stats::ActiveDocWordCount>,
    },
    /// Read-only PDF tab (`pdf_reader` plugin).
    Pdf(PdfStatusInfo),
    /// Read-only image, audio, or video tab (`media_preview` plugin).
    Media(MediaKind),
}

impl ActiveTargetStatus {
    /// Computes an editor status directly from `rope` and `caret` using [`line_column`].
    #[must_use]
    pub(crate) fn from_editor_rope(rope: &Rope, caret: BufferOffset) -> Self {
        Self::Editor {
            position: line_column(rope, caret),
            word_count: None,
        }
    }

    /// Attaches live document word count statistics to an editor status readout.
    #[must_use]
    pub(crate) fn with_word_count(mut self, wc: crate::usage_stats::ActiveDocWordCount) -> Self {
        if let Self::Editor { word_count, .. } = &mut self {
            *word_count = Some(wc);
        }
        self
    }
}

/// Read-only snapshot rendered by [`status_bar_view`].
#[derive(Clone, Debug)]
pub(crate) struct StatusBarProps {
    /// Window width in logical points (`< 720.0` enables compact badge layout).
    pub viewport_width: f32,
    /// Active official plugin settings (`markdown_checks`, `agent_review`, `feishu`).
    pub plugins: PluginSettings,
    /// Workspace diagnostic count (`markdown_checks`).
    pub problem_count: usize,
    /// Pending Agent Review proposal count (`agent_review`).
    pub review_pending_count: usize,
    /// Feishu sync status for the active linked note (`feishu`).
    pub feishu_status: Option<FeishuSyncBadge>,
    /// Active target readout (editor cursor/projection, PDF page/zoom, or Media kind).
    pub target: Option<ActiveTargetStatus>,
}

impl Default for StatusBarProps {
    fn default() -> Self {
        Self {
            viewport_width: 1200.0,
            plugins: PluginSettings::new(),
            problem_count: 0,
            review_pending_count: 0,
            feishu_status: None,
            target: None,
        }
    }
}

/// User interactions emitted by the status bar and its floating popovers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StatusAction {
    /// Toggle left sidebar visibility (`Mod+Shift+B`).
    ToggleSidebar,
    /// Open or focus the Workspace Problems page.
    ShowProblems,
    /// Open or focus the Agent Review Center page.
    ShowReview,
    /// Open Settings directly to the Usage & Workspace Statistics section.
    OpenStatistics,
    /// Trigger Feishu sync for the active linked note.
    SyncFeishu,
    /// Open the PDF Go-to-Page dialog.
    OpenPdfGoToPage,
    /// Cycle the active PDF viewer's zoom preset (`FitWidth → 100% → 125% → 150% → FitPage`).
    CyclePdfZoom,
    /// Toggle the floating Notification Center popover (`Mod+Shift+N`).
    ToggleNotificationCenter,
    /// Close the floating Notification Center popover.
    CloseNotificationCenter,
    /// Open the document linked to a notice entry.
    OpenNoticeDocument(DocumentId),
    /// Dismiss one notice entry by its generation.
    DismissNotice(u64),
    /// Clear all notice entries.
    ClearAllNotices,
    /// Toggle the floating Task Center popover.
    ToggleTaskCenter,
    /// Close the floating Task Center popover.
    CloseTaskCenter,
    /// Request cancellation of an active task.
    CancelTask(TaskId),
    /// Dismiss one completed task from the Task Center.
    DismissTask(TaskId),
    /// Clear all completed tasks from the Task Center.
    ClearCompletedTasks,
    /// Expand or collapse error/warning details for a task row.
    ToggleTaskDetails(TaskId),
    /// Execute a completed task's or toast's [`ResultAction`].
    RunResultAction(ResultAction),
}

/// Formats a badge count with the `99+` upper cap.
#[must_use]
pub(crate) fn format_badge_count(count: usize) -> String {
    if count > BADGE_COUNT_CAP {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

/// Whether `viewport_width` falls into the compact `< 720px` status bar layout.
#[must_use]
pub(crate) fn is_compact_status_bar(viewport_width: f32) -> bool {
    viewport_width < STATUS_COMPACT_WIDTH
}

/// Renders the bottom status bar and appends any open frosted popovers
/// (anchored above the bar via [`El::anchored_fit`]) to `overlays`.
pub(crate) fn status_bar_view<S: 'static>(
    props: &StatusBarProps,
    tasks: &TaskCenterHost,
    notices: &NotificationCenterHost,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let compact = is_compact_status_bar(props.viewport_width);

    // Single Source of Truth status bar: sidebar toggle lives in the titlebar,
    // document path lives in the location bar, and dirty state lives on the tab.
    let mut bar = row()
        .key(STATUS_BAR_KEY)
        .role("status")
        .w_full()
        .h(STATUS_BAR_HEIGHT)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .fill(theme.canvas)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.45));

    if props.plugins.enabled(FEISHU)
        && let Some(feishu_state) = props.feishu_status
    {
        bar = bar.child(feishu_badge_button(
            feishu_state,
            compact,
            &kit,
            on_action.clone(),
        ));
    }

    bar = bar.child(notice_summary_slot(notices, theme, &kit, on_action.clone()));

    if let Some(target) = props.target {
        bar = append_target_controls(bar, target, compact, theme, &kit, on_action.clone());
    }

    if props.plugins.enabled(MARKDOWN_CHECKS) {
        let summary = count_summary(
            &tr("status.workspace_problems"),
            props.problem_count,
            "status.workspace_problems_count",
        );
        let cb = on_action.clone();
        bar = bar.child(status_badge_button(
            STATUS_PROBLEMS_KEY,
            &glyphs::CIRCLE_X,
            tr("panels.problems"),
            summary,
            props.problem_count,
            BadgeVariant::Danger,
            compact,
            &kit,
            move |s: &mut S, tx| cb(s, StatusAction::ShowProblems, tx),
        ));
    }

    if props.plugins.enabled(AGENT_REVIEW) {
        let summary = count_summary(
            &tr("status.agent_review"),
            props.review_pending_count,
            "workbench.pending",
        );
        let cb = on_action.clone();
        bar = bar.child(status_badge_button(
            STATUS_REVIEW_KEY,
            &ICON_BOT,
            tr("status.review_short"),
            summary,
            props.review_pending_count,
            BadgeVariant::Accent,
            compact,
            &kit,
            move |s: &mut S, tx| cb(s, StatusAction::ShowReview, tx),
        ));
    }

    bar = bar.child(task_center_trigger(tasks, theme, &kit, on_action.clone()));

    if notices.is_open() {
        let close_cb = on_action.clone();
        overlays.push(
            scrim_tx("notice-center-scrim", move |s: &mut S, tx| {
                close_cb(s, StatusAction::CloseNotificationCenter, tx);
            })
            .anchored_backdrop(STATUS_NOTICE_KEY),
        );
        overlays.push(notification_center_popover_view(
            notices,
            STATUS_NOTICE_KEY,
            theme,
            on_action.clone(),
        ));
    }

    if tasks.is_open() {
        let close_cb = on_action.clone();
        overlays.push(
            scrim_tx("task-center-scrim", move |s: &mut S, tx| {
                close_cb(s, StatusAction::CloseTaskCenter, tx);
            })
            .anchored_backdrop(STATUS_TASKS_KEY),
        );
        overlays.push(task_center_popover_view(
            tasks,
            STATUS_TASKS_KEY,
            theme,
            on_action,
        ));
    }

    bar
}

fn small_ghost_button(label: impl Into<String>) -> Button {
    Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
}

fn small_icon_button(glyph: &'static Icon, label: String) -> IconButton {
    IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(label.clone())
        .help(label)
}

fn feishu_badge_button<S: 'static>(
    state: FeishuSyncBadge,
    compact: bool,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    let (key, badge_icon, variant) = match state {
        FeishuSyncBadge::Synced => (
            "feishu_sync.state_synced",
            &glyphs::CHECK,
            BadgeVariant::Success,
        ),
        FeishuSyncBadge::LocalChanges => (
            "feishu_sync.state_local",
            &ICON_PENCIL,
            BadgeVariant::Warning,
        ),
        FeishuSyncBadge::RemoteUpdated => (
            "feishu_sync.state_remote",
            &ICON_REFRESH,
            BadgeVariant::Accent,
        ),
        FeishuSyncBadge::Conflict => (
            "feishu_sync.state_conflict",
            &glyphs::WARNING,
            BadgeVariant::Danger,
        ),
    };
    let label = tr(key);
    let tip = format!("{} · {label}", tr("feishu_sync.sync_title"));
    if compact {
        IconButton::new(badge_icon)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label(label)
            .help(tip)
            .on_press_tx(move |s: &mut S, tx| on_action(s, StatusAction::SyncFeishu, tx))
            .build(kit)
            .key(STATUS_FEISHU_KEY)
    } else {
        let badge = Badge::new(label.clone())
            .variant(variant)
            .icon(badge_icon)
            .build(kit);
        small_ghost_button(label)
            .label_with(move |_, _| badge)
            .help(tip)
            .on_press_tx(move |s: &mut S, tx| on_action(s, StatusAction::SyncFeishu, tx))
            .build(kit)
            .key(STATUS_FEISHU_KEY)
    }
}

fn notice_summary_slot<S: 'static>(
    notices: &NotificationCenterHost,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    let Some(notice) = notices.prominent() else {
        return el().key(STATUS_NOTICE_KEY).grow(1.0).min_w(0.0);
    };
    let (sev_icon, tone) = notice_severity_style(notice.severity(), theme);
    let summary = notice.summary().to_owned();
    let count = notices.len();
    let tip = format!("{summary} ({})", tr("menu.view_notifications"));
    let count_badge = (count > 1).then(|| {
        Badge::new(format_badge_count(count))
            .variant(match notice.severity() {
                NoticeSeverity::Error => BadgeVariant::Danger,
                NoticeSeverity::Warning => BadgeVariant::Warning,
                NoticeSeverity::Info => BadgeVariant::Subtle,
            })
            .mono()
            .build(kit)
    });
    let label_text = summary.clone();
    row().grow(1.0).min_w(0.0).items_center().child(
        small_ghost_button(summary)
            .expanded(notices.is_open())
            .leading(icon(sev_icon, 13.0).color(tone))
            .label_with(move |font, ink| {
                let mut inner = row().items_center().gap(6.0).min_w(0.0).shrink().child(
                    text(label_text)
                        .font(font)
                        .color(if tone == theme.error { tone } else { ink })
                        .truncate()
                        .shrink(),
                );
                if let Some(badge) = count_badge {
                    inner = inner.child(badge);
                }
                inner
            })
            .help(tip)
            .on_press_tx(move |s: &mut S, tx| {
                on_action(s, StatusAction::ToggleNotificationCenter, tx)
            })
            .build(kit)
            .key(STATUS_NOTICE_KEY)
            .max_w(420.0),
    )
}

fn append_target_controls<S: 'static>(
    mut bar: El,
    target: ActiveTargetStatus,
    compact: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    match target {
        ActiveTargetStatus::Editor {
            position,
            word_count,
        } => {
            if let Some(wc) = word_count {
                bar = bar.child(crate::usage_stats::status_word_count_chip(
                    STATUS_WORD_COUNT_KEY,
                    wc,
                    compact,
                    theme,
                    move |s: &mut S, tx| on_action(s, StatusAction::OpenStatistics, tx),
                ));
            }
            let pos_label = i18n_text(
                "status.position",
                &[
                    ("line".to_owned(), position.line.to_string()),
                    ("column".to_owned(), position.column.to_string()),
                ],
                &format!("Ln {}, Col {}", position.line, position.column),
            );
            bar = bar.child(
                text(pos_label)
                    .key(STATUS_POSITION_KEY)
                    .font(rune::TextStyle::new(11.5, 420.0).lh(15.0))
                    .color(theme.muted.alpha(0.82))
                    .shrink_by(0.0),
            );
        }
        ActiveTargetStatus::Pdf(pdf) => {
            let shared = std::rc::Rc::new(on_action);
            let on_goto = std::rc::Rc::clone(&shared);
            let on_zoom = shared;
            bar = bar
                .child(
                    small_ghost_button(pdf.page_label())
                        .help(tr("pdf.goto_title"))
                        .on_press_tx(move |s: &mut S, tx| {
                            on_goto(s, StatusAction::OpenPdfGoToPage, tx)
                        })
                        .build(kit)
                        .key(STATUS_PDF_KEY),
                )
                .child(
                    small_ghost_button(pdf.zoom_label())
                        .help(tr("pdf.zoom_cycle_tip"))
                        .on_press_tx(move |s: &mut S, tx| {
                            on_zoom(s, StatusAction::CyclePdfZoom, tx)
                        })
                        .build(kit)
                        .key(STATUS_PDF_ZOOM_KEY),
                );
        }
        ActiveTargetStatus::Media(kind) => {
            let label = tr(match kind {
                MediaKind::Audio => "resource.audio",
                MediaKind::Video => "resource.video",
                MediaKind::Image => "resource.image",
            });
            bar = bar.child(
                Badge::new(label)
                    .variant(BadgeVariant::Subtle)
                    .build(kit)
                    .key(STATUS_MEDIA_KEY),
            );
        }
    }
    bar
}

fn count_summary(title: &str, count: usize, count_key: &str) -> String {
    if count == 0 {
        return title.to_owned();
    }
    let detail = i18n_text(
        count_key,
        &[("count".to_owned(), count.to_string())],
        &count.to_string(),
    );
    format!("{title} · {detail}")
}

#[allow(clippy::too_many_arguments)]
fn status_badge_button<S: 'static>(
    key: &'static str,
    glyph: &'static Icon,
    short: String,
    summary: String,
    count: usize,
    variant: BadgeVariant,
    compact: bool,
    kit: &Kit,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    if count == 0 {
        return if compact {
            small_icon_button(glyph, summary)
                .on_press_tx(on_press)
                .build(kit)
                .key(key)
        } else {
            small_ghost_button(short)
                .icon(glyph)
                .help(summary)
                .on_press_tx(on_press)
                .build(kit)
                .key(key)
        };
    }
    let capped = format_badge_count(count);
    let a11y_label = format!("{short} {capped}");
    let badge = Badge::new(capped).variant(variant).mono().build(kit);
    let btn = small_ghost_button(a11y_label)
        .icon(glyph)
        .help(summary)
        .on_press_tx(on_press);
    let btn = if compact {
        btn.label_with(move |_, _| badge)
    } else {
        btn.label_with(move |font, ink| {
            row()
                .items_center()
                .gap(4.0)
                .child(text(short).font(font).color(ink))
                .child(badge)
        })
    };
    btn.build(kit).key(key)
}

fn task_center_trigger<S: 'static>(
    tasks: &TaskCenterHost,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    let active = tasks.active();
    let count = active.len();
    let unread = tasks.unread_count();
    let tip = active.last().map_or_else(
        || {
            if unread > 0 {
                i18n_text(
                    "tasks.unread_label",
                    &[("count".to_owned(), unread.to_string())],
                    &format!("Task Center · {unread} completed"),
                )
            } else if tasks.attention() {
                tr("tasks.new_results")
            } else {
                tr("tasks.title")
            }
        },
        |task| {
            i18n_text(
                "tasks.active_label",
                &[
                    ("count".to_owned(), count.to_string()),
                    ("status".to_owned(), task_activity_summary(task)),
                ],
                "Active tasks",
            )
        },
    );

    if count > 0 {
        // State 1: Running tasks — live spinner + count.
        let count_text = format_badge_count(count);
        let spinner = Spinner::new().size(13.0).color(theme.accent).build(kit);
        small_ghost_button(format!("{} {count_text}", tr("tasks.title")))
            .expanded(tasks.is_open())
            .leading(spinner)
            .label_with(move |font, ink| text(count_text).font(font).color(ink))
            .help(tip)
            .on_press_tx(move |s: &mut S, tx| on_action(s, StatusAction::ToggleTaskCenter, tx))
            .build(kit)
            .key(STATUS_TASKS_KEY)
    } else if unread > 0 || tasks.attention() {
        // State 2: Completed & Unread — inbox icon + attention dot + unread count.
        let dot_color = if tasks.has_unread_failed() {
            theme.error
        } else if tasks.attention() {
            theme.accent
        } else {
            theme.saved
        };
        let glyph_el = el()
            .size(16.0, 16.0)
            .center()
            .child(icon(&ICON_INBOX, 14.0).color(theme.ink))
            .child(
                el().key(STATUS_TASKS_ATTENTION_KEY)
                    .pin(None, Some(0.0), Some(0.0), None)
                    .size(6.0, 6.0)
                    .radius(3.0)
                    .fill(dot_color),
            );
        if unread > 0 {
            let count_text = format_badge_count(unread);
            small_ghost_button(format!("{} {count_text}", tr("tasks.title")))
                .expanded(tasks.is_open())
                .leading(glyph_el)
                .label_with(move |font, _| text(count_text).font(font).color(dot_color))
                .help(tip)
                .on_press_tx(move |s: &mut S, tx| on_action(s, StatusAction::ToggleTaskCenter, tx))
                .build(kit)
                .key(STATUS_TASKS_KEY)
        } else {
            IconButton::from_el(glyph_el)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .expanded(tasks.is_open())
                .label(tip.clone())
                .help(tip)
                .on_press_tx(move |s: &mut S, tx| on_action(s, StatusAction::ToggleTaskCenter, tx))
                .build(kit)
                .key(STATUS_TASKS_KEY)
        }
    } else {
        // State 3 / Idle: Quiet muted inbox icon.
        let glyph_el = el()
            .size(16.0, 16.0)
            .center()
            .child(icon(&ICON_INBOX, 14.0).color(theme.muted));
        IconButton::from_el(glyph_el)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .expanded(tasks.is_open())
            .label(tip.clone())
            .help(tip)
            .on_press_tx(move |s: &mut S, tx| on_action(s, StatusAction::ToggleTaskCenter, tx))
            .build(kit)
            .key(STATUS_TASKS_KEY)
    }
}

/// Renders the unified bottom-right region:
/// 1. Live progress cards for currently active long-running tasks (hidden whenever
///    the Task Center popover is open to maintain Single Source of Truth), and
/// 2. Actionable Warning / Error alerts from [`ToastHost`].
pub(crate) fn bottom_right_status_stack_view<S: 'static>(
    toasts: &ToastHost,
    tasks: &TaskCenterHost,
    theme: WorkbenchTheme,
    now: f64,
    toast_lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
    on_result_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    on_status_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let mut region = ToastRegion::new()
        .pin(None, None, Some(16.0), Some(STATUS_BAR_HEIGHT + 12.0))
        .gap(7.0);

    // 1. Active long-running tasks with live progress bars (only while Task Center is closed).
    if !tasks.is_open() {
        let active_long: Vec<&TaskEntry> = tasks
            .active()
            .iter()
            .filter(|t| t.kind.is_long_running())
            .collect();
        const MAX_LIVE_CARDS: usize = 2;
        for task in active_long.iter().take(MAX_LIVE_CARDS) {
            region = region.toast(live_task_progress_card_view(
                task,
                theme,
                on_status_action.clone(),
            ));
        }
        if active_long.len() > MAX_LIVE_CARDS {
            let extra = active_long.len() - MAX_LIVE_CARDS;
            let open_cb = on_status_action;
            let more_label = i18n_text(
                "tasks.running_background_more",
                &[("count".to_owned(), extra.to_string())],
                &format!("+{extra} more running"),
            );
            let chip = frosted_surface(
                row()
                    .key("live-task-more")
                    .role("button")
                    .label(more_label.clone())
                    .focusable(true)
                    .px(10.0)
                    .py(5.0)
                    .gap(6.0)
                    .items_center()
                    .cursor(rune::Cursor::Pointer)
                    .hover(theme.hover)
                    .on_press_tx(move |s: &mut S, tx| {
                        open_cb(s, StatusAction::ToggleTaskCenter, tx);
                    })
                    .child(el().size(6.0, 6.0).radius(3.0).fill(theme.accent))
                    .child(
                        text(more_label)
                            .font(TextStyle::new(11.0, 500.0).lh(14.0))
                            .color(theme.muted),
                    ),
                theme,
                8.0,
            );
            region = region.toast(chip);
        }
    }

    // 2. Bottom-right Warning / Error alerts.
    for alert_el in
        toasts.build_bottom_right_alert_cards(theme, &kit, now, toast_lens, on_result_action)
    {
        region = region.toast(alert_el);
    }

    region.build(&kit)
}

fn live_task_progress_card_view<S: 'static>(
    task: &TaskEntry,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let id = task.token.id;
    let frac = task_progress_fraction(task);
    let summary = task_activity_summary(task);
    let open_cb = on_action.clone();

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(5.0)
                .child(task_actor_badge(&task.actor, theme, None))
                .child(
                    text(task.title.as_str())
                        .font(TextStyle::new(12.0, 540.0).lh(15.5))
                        .color(theme.ink)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );

    if task.cancellable {
        let cancel_cb = on_action;
        header = header.child(
            row()
                .key(format!("live-task-cancel-{}", id.0))
                .role("button")
                .label(tr("tasks.cancel"))
                .focusable(true)
                .shrink_by(0.0)
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .cursor(rune::Cursor::Pointer)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut S, tx| cancel_cb(s, StatusAction::CancelTask(id), tx))
                .child(
                    text(tr("tasks.cancel"))
                        .font(TextStyle::new(10.5, 500.0).lh(13.0))
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );
    }

    let pct_text = frac.map(|f| format!("{}%", (f.clamp(0.0, 1.0) * 100.0).round() as u32));
    let bar_fill_frac = frac.unwrap_or(0.35).clamp(0.06, 1.0);
    let bar_track = row()
        .w_full()
        .h(3.5)
        .radius(999.0)
        .clip_rounded(999.0)
        .fill(theme.hover)
        .child(el().h_full().w_frac(bar_fill_frac).radius(999.0).fill(
            if task.phase == Phase::Cancelling {
                theme.warning
            } else {
                theme.accent
            },
        ));

    let mut meta_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            text(summary)
                .font(TextStyle::new(10.5, 450.0).lh(13.5))
                .color(theme.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if let Some(pct) = pct_text {
        meta_row = meta_row.child(
            text(pct)
                .font(TextStyle::new(10.5, 560.0).lh(13.5))
                .color(theme.muted)
                .shrink_by(0.0),
        );
    }

    let card_inner = col()
        .key(format!("live-task-card-{}", id.0))
        .role("status")
        .label(task.title.clone())
        .live_region(LiveRegion::Polite)
        .w(316.0)
        .max_w(316.0)
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(5.0)
        .cursor(rune::Cursor::Pointer)
        .on_press_tx(move |s: &mut S, tx| {
            open_cb(s, StatusAction::ToggleTaskCenter, tx);
        })
        .child(header)
        .child(bar_track)
        .child(meta_row);

    frosted_surface(card_inner, theme, 9.0)
        .transition(Transition::move_edge(Edge::Bottom).combined(Transition::opacity()))
        .motion(Spring::new(0.26, 0.0))
}

fn task_progress_fraction(task: &TaskEntry) -> Option<f32> {
    match &task.progress {
        CoreProgress::Count { done, total, .. } if *total > 0 => {
            Some(((*done).min(*total) as f32) / (*total as f32))
        }
        CoreProgress::Stage { step, total, .. } if *total > 0 => {
            Some(f32::from((*step).min(*total)) / f32::from(*total))
        }
        CoreProgress::Import {
            bytes_done,
            bytes_total,
            ..
        } => import_percent(*bytes_done, *bytes_total).map(|p| f32::from(p) / 100.0),
        _ => None,
    }
}

/// Formats the concise localized actor/origin label for a task.
pub(crate) fn task_actor_label(actor: &TaskActor) -> String {
    match actor {
        TaskActor::Core => tr("tasks.actor_core"),
        TaskActor::Formatter => tr("tasks.actor_formatter"),
        TaskActor::Exporter => tr("tasks.actor_exporter"),
        TaskActor::Publisher => tr("tasks.actor_publisher"),
        TaskActor::Backup => tr("tasks.actor_backup"),
        TaskActor::Media => tr("tasks.actor_media"),
        TaskActor::Feishu => tr("tasks.actor_feishu"),
        TaskActor::Agent(Some(name)) if !name.trim().is_empty() => {
            let clean = name.trim();
            let short: String = clean.chars().take(14).collect();
            format!("{} · {short}", tr("tasks.actor_agent"))
        }
        TaskActor::Agent(_) => tr("tasks.actor_agent"),
    }
}

fn task_actor_badge(actor: &TaskActor, theme: WorkbenchTheme, key: Option<String>) -> El {
    let label = task_actor_label(actor);
    let is_agent = matches!(actor, TaskActor::Agent(_));
    let (bg, fg) = if is_agent {
        (
            theme.accent.alpha(if theme.dark { 0.18 } else { 0.11 }),
            theme.accent,
        )
    } else {
        (theme.hover, theme.muted)
    };
    let mut badge = row()
        .shrink_by(0.0)
        .px(5.0)
        .py(1.0)
        .radius(4.0)
        .items_center()
        .fill(bg)
        .child(
            text(label)
                .font(TextStyle::new(10.0, 580.0).lh(13.0))
                .color(fg),
        );
    if let Some(k) = key {
        badge = badge.key(k);
    }
    badge
}

/// Renders the compact, actor-attributed floating Task Center popover anchored above
/// `anchor_key` via [`El::anchored_fit`].
pub(crate) fn task_center_popover_view<S: 'static>(
    tasks: &TaskCenterHost,
    anchor_key: &str,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let close_cb = on_action.clone();
    let esc_cb = on_action.clone();
    let (active, history) = (tasks.active(), tasks.history());

    let mut header_actions = row().items_center().gap(4.0);
    if !history.is_empty() {
        let clear_cb = on_action.clone();
        header_actions = header_actions.child(
            row()
                .key("task-center-clear-completed")
                .role("button")
                .label(tr("tasks.clear_completed"))
                .focusable(true)
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .cursor(rune::Cursor::Pointer)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut S, tx| {
                    clear_cb(s, StatusAction::ClearCompletedTasks, tx)
                })
                .child(
                    text(tr("tasks.clear_completed"))
                        .font(TextStyle::new(11.0, 480.0).lh(14.0))
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );
    }
    header_actions = header_actions.child(
        small_icon_button(&glyphs::CLOSE, tr("tasks.close"))
            .on_press_tx(move |s: &mut S, tx| close_cb(s, StatusAction::CloseTaskCenter, tx))
            .build(&kit)
            .key("task-center-close"),
    );

    let header = row()
        .key("task-center-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(tr("tasks.title"))
                .font(TextStyle::new(12.5, 600.0).lh(16.0))
                .color(theme.ink)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(header_actions.shrink_by(0.0));

    let mut list = col()
        .key("task-center-entries")
        .w_full()
        .min_w(0.0)
        .shrink()
        .min_h(0.0)
        .max_h(360.0)
        .pr(10.0)
        .gap(6.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    if active.is_empty() && history.is_empty() {
        list = list.child(
            row()
                .key("task-center-empty")
                .w_full()
                .py(14.0)
                .center()
                .gap(6.0)
                .child(icon(&ICON_INBOX, 13.5).color(theme.muted))
                .child(
                    text(tr("tasks.empty"))
                        .font(TextStyle::new(11.5, 450.0).lh(15.0))
                        .color(theme.muted),
                ),
        );
    } else {
        if !active.is_empty() {
            let rows = active
                .iter()
                .enumerate()
                .map(|(i, t)| task_row_view(t, tasks, &[], i != 0, theme, on_action.clone()));
            list = list.child(task_section(
                "task-center-active",
                "tasks.active",
                true,
                theme,
                rows,
            ));
        }
        if !history.is_empty() {
            let any_unread = history.iter().any(|t| tasks.is_unread_in_view(t.token.id));
            let rows = history.iter().enumerate().map(|(i, t)| {
                task_row_view(
                    t,
                    tasks,
                    tasks.actions_for(t.token.id),
                    i != 0,
                    theme,
                    on_action.clone(),
                )
            });
            list = list.child(task_section(
                "task-center-recent",
                if any_unread {
                    "tasks.completed_unread"
                } else {
                    "tasks.recent"
                },
                false,
                theme,
                rows,
            ));
            list = list.child(
                text(tr("tasks.auto_clean_hint"))
                    .key("task-center-auto-clean-hint")
                    .font(TextStyle::new(10.5, 400.0).lh(14.0))
                    .color(theme.muted.alpha(0.7))
                    .px(2.0)
                    .wrap_in_box(),
            );
        }
    }

    let panel = col()
        .key(TASK_POPOVER_KEY)
        .role("dialog")
        .label(tr("tasks.title"))
        .w(360.0)
        .min_h(0.0)
        .padding(9.0)
        .gap(6.0)
        .focus_return(anchor_key)
        .on_escape(move |s: &mut S, tx| esc_cb(s, StatusAction::CloseTaskCenter, tx))
        .child(header)
        .child(list);

    frosted_surface(panel, theme, 10.0)
        .transition(popover_transition())
        .anchored_fit(anchor_key, Side::Top, Align::End, 6.0)
        .anchored_margin(8.0)
}

fn task_section(
    key: &'static str,
    title_key: &'static str,
    boxed: bool,
    theme: WorkbenchTheme,
    rows: impl IntoIterator<Item = El>,
) -> El {
    let mut body = col().w_full().children(rows);
    if boxed {
        body = body.radius(7.0).fill(theme.sunken);
    }
    col()
        .key(key)
        .w_full()
        .gap(3.0)
        .child(
            text(tr(title_key))
                .font(TextStyle::new(10.5, 600.0).lh(14.0))
                .color(theme.muted)
                .px(2.0),
        )
        .child(body)
}

#[allow(clippy::too_many_arguments)]
fn compact_task_chip_button<S: 'static>(
    key: String,
    label: String,
    glyph: Option<&'static Icon>,
    tone: Color,
    bg: Color,
    hover: Color,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let mut btn = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .shrink_by(0.0)
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .radius(4.0)
        .cursor(rune::Cursor::Pointer)
        .fill(bg)
        .hover(hover)
        .on_press_tx(on_press);
    if let Some(g) = glyph {
        btn = btn.child(icon(g, 10.5).color(tone).shrink_by(0.0).a11y_hidden());
    }
    btn.child(
        text(label)
            .font(TextStyle::new(10.5, 500.0).lh(13.0))
            .color(tone)
            .a11y_hidden(),
    )
}

fn task_row_view<S: 'static>(
    task: &TaskEntry,
    host: &TaskCenterHost,
    actions: &[TaskActionPayload],
    divider: bool,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let id = task.token.id;
    let expanded = host.is_expanded(id);
    let is_finished = matches!(task.phase, Phase::Finished(_));
    let is_unread = is_finished && host.is_unread_in_view(id);
    let failed = task.phase == Phase::Finished(Completion::Failed);
    let can_expand = (failed && !task.message.is_empty()) || !task.warnings.is_empty();
    let (phase_key, tone) = task_phase_style(task.phase, theme);

    let mut right_meta = row().items_center().gap(4.0).shrink_by(0.0);
    if is_unread {
        right_meta = right_meta.child(el().size(5.0, 5.0).radius(2.5).fill(if failed {
            theme.error
        } else {
            theme.accent
        }));
    } else {
        right_meta = right_meta.child(el().size(5.0, 5.0).radius(2.5).fill(tone));
    }
    right_meta = right_meta.child(
        text(tr(phase_key))
            .font(TextStyle::new(10.5, 480.0).lh(13.5))
            .color(if failed { theme.error } else { theme.muted }),
    );
    if task.cancellable {
        let cb = on_action.clone();
        right_meta = right_meta.child(compact_task_chip_button(
            format!("task-cancel-{}", id.0),
            tr("tasks.cancel"),
            None,
            theme.muted,
            theme.hover,
            theme.rule,
            move |s: &mut S, tx| cb(s, StatusAction::CancelTask(id), tx),
        ));
    }
    if is_finished {
        let dismiss_cb = on_action.clone();
        right_meta = right_meta.child(
            row()
                .key(format!("task-dismiss-{}", id.0))
                .role("button")
                .label(tr("tasks.dismiss"))
                .focusable(true)
                .size(18.0, 18.0)
                .center()
                .radius(4.0)
                .cursor(rune::Cursor::Pointer)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut S, tx| dismiss_cb(s, StatusAction::DismissTask(id), tx))
                .child(icon(&glyphs::CLOSE, 10.0).color(theme.muted).a11y_hidden()),
        );
    }

    let headline = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(5.0)
                .child(task_actor_badge(
                    &task.actor,
                    theme,
                    Some(format!("task-actor-{}", id.0)),
                ))
                .child(
                    text(task.title.as_str())
                        .key(format!("task-title-{}", id.0))
                        .font(TextStyle::new(12.0, 520.0).lh(15.5))
                        .color(theme.ink)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        )
        .child(right_meta);

    let mut body = col()
        .grow(1.0)
        .min_w(0.0)
        .shrink()
        .gap(3.0)
        .child(headline)
        .children(task_progress_view(task, theme))
        .children(task_details_view(task, expanded, failed, theme));

    if !actions.is_empty() || can_expand {
        let mut bar = row().w_full().flex_wrap().items_center().gap(4.0).pt(1.0);
        for (idx, payload) in actions.iter().enumerate() {
            let cb = on_action.clone();
            let action = payload.action.clone();
            let should_close = action.closes_task_center();
            bar = bar.child(compact_task_chip_button(
                format!("task-result-{}-{idx}", id.0),
                payload.display_label(),
                Some(action.icon()),
                theme.ink,
                theme.hover,
                theme.rule,
                move |s: &mut S, tx| {
                    if should_close {
                        cb(s, StatusAction::CloseTaskCenter, tx);
                    }
                    cb(s, StatusAction::RunResultAction(action.clone()), tx);
                },
            ));
        }
        if can_expand {
            let cb = on_action.clone();
            bar = bar.child(compact_task_chip_button(
                format!("task-details-toggle-{}", id.0),
                tr(if expanded {
                    "tasks.hide_details"
                } else {
                    "tasks.show_details"
                }),
                Some(if expanded {
                    &glyphs::CHEVRON_DOWN
                } else {
                    &glyphs::CHEVRON_RIGHT
                }),
                theme.muted,
                Color::TRANSPARENT,
                theme.hover,
                move |s: &mut S, tx| cb(s, StatusAction::ToggleTaskDetails(id), tx),
            ));
        }
        if can_expand && expanded {
            let copied = TaskCenterHost::details_clipboard_text(task);
            bar = bar.child(compact_task_chip_button(
                format!("task-copy-details-{}", id.0),
                tr("tasks.copy_details"),
                Some(&glyphs::COPY),
                theme.muted,
                Color::TRANSPARENT,
                theme.hover,
                move |_s: &mut S, tx| tx.copy(copied.clone()),
            ));
        }
        body = body.child(bar);
    }

    let mut item = row()
        .key(format!("task-row-{}", id.0))
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(7.0)
        .px(7.0)
        .py(5.0);
    if divider {
        item = item.border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.55));
    }
    item.child(
        el().size(18.0, 18.0)
            .center()
            .radius(5.0)
            .shrink_by(0.0)
            .fill(theme.hover)
            .child(icon(task_kind_icon(task.kind, task.scope), 11.5).color(theme.muted)),
    )
    .child(body)
}

fn compact_progress_row(
    key: String,
    label: String,
    frac: Option<f32>,
    theme: WorkbenchTheme,
) -> El {
    let pct = frac.map(|f| format!("{}%", (f.clamp(0.0, 1.0) * 100.0).round() as u32));
    let fill_frac = frac.unwrap_or(0.32).clamp(0.06, 1.0);
    let mut meta = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            text(label)
                .font(TextStyle::new(10.5, 450.0).lh(13.5))
                .color(theme.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if let Some(p) = pct {
        meta = meta.child(
            text(p)
                .font(TextStyle::new(10.5, 560.0).lh(13.5))
                .color(theme.muted)
                .shrink_by(0.0),
        );
    }
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(2.5)
        .child(
            row()
                .w_full()
                .h(3.5)
                .radius(999.0)
                .clip_rounded(999.0)
                .fill(theme.hover)
                .child(
                    el().h_full()
                        .w_frac(fill_frac)
                        .radius(999.0)
                        .fill(theme.accent),
                ),
        )
        .child(meta)
}

fn task_progress_view(task: &TaskEntry, theme: WorkbenchTheme) -> Option<El> {
    match &task.progress {
        CoreProgress::Label(key) if task.phase == Phase::Running => Some(
            text(tr(key))
                .font(TextStyle::new(10.5, 450.0).lh(13.5))
                .color(theme.muted)
                .truncate(),
        ),
        CoreProgress::Operation(action) if task.phase == Phase::Running => Some(
            text(action.label())
                .font(TextStyle::new(10.5, 450.0).lh(13.5))
                .color(theme.muted)
                .truncate(),
        ),
        CoreProgress::Count { label, done, total } if task.phase == Phase::Running => {
            let frac = (*total > 0).then(|| ((*done).min(*total) as f32) / (*total as f32));
            Some(compact_progress_row(
                format!("task-progress-{}", task.token.id.0),
                format_count(label, *done, *total),
                frac,
                theme,
            ))
        }
        CoreProgress::Stage {
            label,
            step,
            total,
            status,
        } if task.phase != Phase::Finished(Completion::Succeeded) => {
            let frac = (*total > 0).then(|| f32::from((*step).min(*total)) / f32::from(*total));
            let mut block = col()
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(compact_progress_row(
                    format!("task-stage-{}", task.token.id.0),
                    format_stage(label, *step, *total),
                    frac,
                    theme,
                ));
            if task.phase != Phase::WaitingForConfirmation && !status.is_empty() {
                block = block.child(
                    text(status.as_str())
                        .font(TextStyle::new(10.5, 400.0).lh(13.5))
                        .color(theme.muted)
                        .truncate(),
                );
            }
            Some(block)
        }
        CoreProgress::Import {
            file,
            files_done,
            files_total,
            bytes_done,
            bytes_total,
        } if task.phase == Phase::Running => {
            let frac = import_percent(*bytes_done, *bytes_total).map(|p| f32::from(p) / 100.0);
            Some(compact_progress_row(
                format!("task-import-progress-{}", task.token.id.0),
                format_import_file(*files_done, *files_total, file),
                frac,
                theme,
            ))
        }
        CoreProgress::Indeterminate if task.phase == Phase::Running => Some(compact_progress_row(
            format!("task-progress-{}", task.token.id.0),
            tr("tasks.running"),
            None,
            theme,
        )),
        _ => None,
    }
}

fn task_details_view(
    task: &TaskEntry,
    expanded: bool,
    failed: bool,
    theme: WorkbenchTheme,
) -> Option<El> {
    let trimmed_msg = task.message.trim();
    let redundant_ok = task.phase == Phase::Finished(Completion::Succeeded)
        && (trimmed_msg.is_empty() || trimmed_msg == tr("tasks.succeeded"));
    let show_message = !trimmed_msg.is_empty() && !redundant_ok;
    if !show_message && task.warnings.is_empty() {
        return None;
    }
    let mut box_el = col().w_full().min_w(0.0).gap(3.0);
    if failed {
        box_el = box_el
            .px(6.0)
            .py(4.0)
            .radius(5.0)
            .fill(theme.error.alpha(if theme.dark { 0.14 } else { 0.08 }))
            .clip_rounded(5.0);
    }
    if show_message {
        let mut msg = text(trimmed_msg)
            .key(format!("task-message-{}", task.token.id.0))
            .font(TextStyle::new(10.5, 420.0).lh(14.0))
            .color(if failed { theme.ink } else { theme.muted })
            .wrap_in_box();
        if !expanded {
            msg = msg.max_lines(1);
        }
        box_el = box_el.child(msg);
    }
    if !task.warnings.is_empty() {
        let count_label = i18n_text(
            "tasks.warnings",
            &[("count".to_owned(), task.warnings.len().to_string())],
            "Warnings",
        );
        box_el = box_el.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(icon(&glyphs::WARNING, 11.5).color(theme.warning))
                .child(
                    text(count_label)
                        .font(TextStyle::new(10.5, 450.0).lh(13.5))
                        .color(theme.muted)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        );
    }
    if expanded && !task.warnings.is_empty() {
        let mut warn_list = col().w_full().min_w(0.0).gap(2.0);
        for (idx, warning) in task.warnings.iter().enumerate() {
            warn_list = warn_list.child(
                text(warning.as_str())
                    .key(format!("task-warning-{}-{idx}", task.token.id.0))
                    .font(TextStyle::new(10.5, 400.0).lh(13.5))
                    .color(theme.muted)
                    .wrap_in_box(),
            );
        }
        box_el = box_el.child(warn_list);
    }
    Some(box_el)
}

/// Renders the floating frosted Notification Center popover anchored above `anchor_key`
/// via [`El::anchored_fit`].
pub(crate) fn notification_center_popover_view<S: 'static>(
    notices: &NotificationCenterHost,
    anchor_key: &str,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let title = i18n_text(
        "status.notice_center",
        &[("count".to_owned(), notices.len().to_string())],
        &format!("Notifications ({})", notices.len()),
    );
    let close_cb = on_action.clone();
    let esc_cb = on_action.clone();

    let mut header_actions = row().items_center().gap(6.0);
    if !notices.is_empty() {
        let clear_cb = on_action.clone();
        header_actions = header_actions.child(
            small_ghost_button(tr("status.notice_dismiss"))
                .on_press_tx(move |s: &mut S, tx| clear_cb(s, StatusAction::ClearAllNotices, tx))
                .build(&kit)
                .key("notice-center-clear-all"),
        );
    }
    header_actions = header_actions.child(
        small_icon_button(&glyphs::CLOSE, tr("status.notice_close"))
            .on_press_tx(move |s: &mut S, tx| {
                close_cb(s, StatusAction::CloseNotificationCenter, tx)
            })
            .build(&kit)
            .key("notice-center-close"),
    );

    let header = row()
        .key("notice-center-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(title.clone())
                .font(theme.ui)
                .color(theme.ink)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(header_actions.shrink_by(0.0));

    let mut list = col()
        .key("notice-list")
        .w_full()
        .min_w(0.0)
        .shrink()
        .min_h(0.0)
        .max_h(380.0)
        .pr(10.0)
        .gap(8.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for notice in notices.entries().iter().rev() {
        list = list.child(notice_card_view(notice, theme, &kit, on_action.clone()));
    }

    let panel = col()
        .key(NOTICE_POPOVER_KEY)
        .role("dialog")
        .label(title)
        .w(420.0)
        .min_h(0.0)
        .padding(12.0)
        .gap(10.0)
        .focus_return(anchor_key)
        .on_escape(move |s: &mut S, tx| esc_cb(s, StatusAction::CloseNotificationCenter, tx))
        .child(header)
        .child(list);

    frosted_surface(panel, theme, 10.0)
        .transition(popover_transition())
        .anchored_fit(anchor_key, Side::Top, Align::Start, 6.0)
        .anchored_margin(8.0)
}

fn notice_card_view<S: 'static>(
    notice: &NoticeEntry<DocumentId>,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let gen_id = notice.generation();
    let (sev_icon, tone) = notice_severity_style(notice.severity(), theme);
    let kind_label = tr(match notice.kind() {
        NoticeKind::General => "status.notice_kind_general",
        NoticeKind::Save => "status.notice_kind_save",
        NoticeKind::Conflict => "status.notice_kind_conflict",
        NoticeKind::Compare => "status.notice_kind_compare",
        NoticeKind::Recovery => "status.notice_kind_recovery",
        NoticeKind::Watch => "status.notice_kind_watch",
    });

    let mut card = col()
        .key(format!("notice-card-{gen_id}"))
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(5.0)
        .radius(8.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule)
        .clip_rounded(8.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .child(icon(sev_icon, 14.0).color(tone))
                .child(
                    text(kind_label)
                        .font(theme.detail)
                        .color(tone)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        )
        .child(
            text(notice.summary())
                .key(format!("notice-summary-{gen_id}"))
                .font(theme.ui)
                .color(theme.ink)
                .wrap_in_box(),
        );

    if let Some(path) = notice.path() {
        card = card.child(
            text(path)
                .key(format!("notice-path-{gen_id}"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_in_box(),
        );
    }
    if notice.detail() != notice.summary() {
        card = card.child(
            text(notice.detail())
                .key(format!("notice-detail-{gen_id}"))
                .font(theme.detail)
                .color(theme.ink)
                .wrap_in_box(),
        );
    }

    let mut actions = row().w_full().flex_wrap().items_center().gap(6.0).pt(2.0);
    if let Some(&doc_id) = notice.document() {
        let cb = on_action.clone();
        actions = actions.child(
            small_ghost_button(tr("status.notice_open_document"))
                .icon(&glyphs::FILE_TEXT)
                .on_press_tx(move |s: &mut S, tx| {
                    cb(s, StatusAction::CloseNotificationCenter, tx);
                    cb(s, StatusAction::OpenNoticeDocument(doc_id), tx);
                })
                .build(kit)
                .key(format!("notice-open-{gen_id}")),
        );
    }
    let copied = notice.clipboard_text();
    actions = actions
        .child(
            small_ghost_button(tr("status.notice_copy"))
                .icon(&glyphs::COPY)
                .on_press_tx(move |_s: &mut S, tx| tx.copy(copied.clone()))
                .build(kit)
                .key(format!("notice-copy-{gen_id}")),
        )
        .child(
            small_ghost_button(tr("status.notice_dismiss"))
                .icon(&glyphs::CLOSE)
                .on_press_tx(move |s: &mut S, tx| {
                    on_action(s, StatusAction::DismissNotice(gen_id), tx)
                })
                .build(kit)
                .key(format!("notice-dismiss-{gen_id}")),
        );
    card.child(actions)
}

fn popover_transition() -> Transition {
    Transition::scale(0.97)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH))
}

fn notice_severity_style(
    severity: NoticeSeverity,
    theme: WorkbenchTheme,
) -> (&'static Icon, Color) {
    match severity {
        NoticeSeverity::Info => (&glyphs::INFO, theme.info),
        NoticeSeverity::Warning => (&glyphs::WARNING, theme.warning),
        NoticeSeverity::Error => (&glyphs::CIRCLE_X, theme.error),
    }
}

fn task_phase_style(phase: Phase, theme: WorkbenchTheme) -> (&'static str, Color) {
    match phase {
        Phase::Queued => ("tasks.queued", theme.muted),
        Phase::Running => ("tasks.running", theme.accent),
        Phase::WaitingForConfirmation => ("tasks.waiting", theme.warning),
        Phase::Cancelling => ("tasks.cancelling", theme.warning),
        Phase::Finished(Completion::Succeeded) => ("tasks.succeeded", theme.saved),
        Phase::Finished(Completion::Failed) => ("tasks.failed", theme.error),
        Phase::Finished(Completion::Cancelled) => ("tasks.cancelled", theme.muted),
    }
}

fn task_kind_icon(kind: TaskKind, scope: Scope) -> &'static Icon {
    match (kind, scope) {
        (TaskKind::Export, Scope::Workspace | Scope::Plugin(_))
        | (TaskKind::SiteExport | TaskKind::Index, _) => &glyphs::FOLDER_OPEN,
        (TaskKind::Export, Scope::Document(_)) | (TaskKind::Open | TaskKind::Save, _) => {
            &glyphs::FILE_TEXT
        }
        (TaskKind::Format, _) => &ICON_PENCIL,
        (TaskKind::Agent, _) => &ICON_BOT,
        (TaskKind::Publish, _) => &ICON_EXTERNAL_LINK,
        (TaskKind::Import, _) => &glyphs::PLUS,
        (TaskKind::Search, _) => &glyphs::SEARCH,
        (TaskKind::Check, _) => &glyphs::WARNING,
        (TaskKind::Sync, _) => &ICON_CLOUD_SYNC,
    }
}

fn task_activity_summary(task: &TaskEntry) -> String {
    if task.phase != Phase::Running {
        return tr(match task.phase {
            Phase::Queued => "tasks.queued",
            Phase::Running => "tasks.running",
            Phase::WaitingForConfirmation => "tasks.waiting",
            Phase::Cancelling => "tasks.cancelling",
            Phase::Finished(Completion::Succeeded) => "tasks.succeeded",
            Phase::Finished(Completion::Failed) => "tasks.failed",
            Phase::Finished(Completion::Cancelled) => "tasks.cancelled",
        });
    }
    match &task.progress {
        CoreProgress::Label(key) => tr(key),
        CoreProgress::Operation(action) => action.label(),
        CoreProgress::Count { label, done, total } => format_count(label, *done, *total),
        CoreProgress::Stage {
            label, step, total, ..
        } => format_stage(label, *step, *total),
        CoreProgress::Import {
            file,
            files_done,
            files_total,
            bytes_done,
            bytes_total,
        } => {
            let file_str = format_import_file(*files_done, *files_total, file);
            import_percent(*bytes_done, *bytes_total).map_or_else(
                || file_str.clone(),
                |percent| {
                    i18n_text(
                        "tasks.status_progress",
                        &[
                            ("file".to_owned(), file_str.clone()),
                            ("percent".to_owned(), percent.to_string()),
                        ],
                        &file_str,
                    )
                },
            )
        }
        CoreProgress::Indeterminate => tr("tasks.running"),
    }
}

fn format_count(label: &str, done: usize, total: usize) -> String {
    let translated = tr(label);
    i18n_text(
        "tasks.stage",
        &[
            ("name".to_owned(), translated.clone()),
            ("step".to_owned(), done.to_string()),
            ("total".to_owned(), total.to_string()),
        ],
        &format!("{translated} ({done}/{total})"),
    )
}

fn format_stage(label: &str, step: u8, total: u8) -> String {
    i18n_text(
        "tasks.stage",
        &[
            ("name".to_owned(), tr(label)),
            ("step".to_owned(), step.to_string()),
            ("total".to_owned(), total.to_string()),
        ],
        "Working",
    )
}

fn format_import_file(done: usize, total: usize, file: &str) -> String {
    if total == 0 {
        return file.to_owned();
    }
    i18n_text(
        "tasks.import_file",
        &[
            ("file".to_owned(), file.to_owned()),
            (
                "index".to_owned(),
                done.saturating_add(1).min(total).to_string(),
            ),
            ("total".to_owned(), total.to_string()),
        ],
        "Importing media",
    )
}

fn import_percent(done: u64, total: u64) -> Option<u8> {
    (u128::from(done.min(total)) * 100)
        .checked_div(u128::from(total))
        .and_then(|percent| u8::try_from(percent).ok())
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use pica_workbench::plugins::ids::{DOCUMENT_EXPORT, SITE_PUBLISHING};
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};
    use rune::{Cx, Env, Key, KeyEvent, Mods, PathAction, PathRequest, Runtime};
    use rune_kit::root;

    use super::*;

    fn settle<S: 'static>(rt: &mut Runtime<S>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn open_test_docs() -> (tempfile::TempDir, WorkspaceSession, DocumentId, DocumentId) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("alpha.md"), "# Alpha").expect("write a");
        std::fs::write(dir.path().join("中文🙂.md"), "# 你好").expect("write b");
        let mut session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
        let p1 = session.resolve("alpha.md").expect("p1");
        let p2 = session.resolve("中文🙂.md").expect("p2");
        let d1 = session.open_document(&p1).expect("d1");
        let d2 = session.open_document(&p2).expect("d2");
        (dir, session, d1, d2)
    }

    #[test]
    fn task_lifecycle_cancel_isolation_and_drop_cleanup() {
        let cancel_import_hits = Rc::new(Cell::new(0_usize));
        let cancel_other_hits = Rc::new(Cell::new(0_usize));

        {
            let mut host = TaskCenterHost::new();
            let publish = host.begin(TaskKind::Publish, Scope::Workspace, "笔记站点 🙂");
            let import = host.begin(TaskKind::Import, Scope::Workspace, "媒体导入");
            let search = host.begin(TaskKind::Search, Scope::Workspace, "Search");

            let publish_waiting = host
                .enter(
                    publish,
                    Phase::WaitingForConfirmation,
                    TaskProgress::Indeterminate,
                    None,
                )
                .expect("publish waiting");
            let c1 = Rc::clone(&cancel_import_hits);
            let import_running = host
                .enter(
                    import,
                    Phase::Running,
                    TaskProgress::Import {
                        file: "录音.wav".to_owned(),
                        files_done: 1,
                        files_total: 2,
                        bytes_done: 768,
                        bytes_total: 1024,
                    },
                    Some(Box::new(move || c1.set(c1.get() + 1))),
                )
                .expect("import running");
            let c2 = Rc::clone(&cancel_other_hits);
            let _search_running = host
                .enter(
                    search,
                    Phase::Running,
                    TaskProgress::Label("tasks.discover"),
                    Some(Box::new(move || c2.set(c2.get() + 1))),
                )
                .expect("search running");

            assert_eq!(host.active_count(), 3);
            assert!(host.cancel(import_running.id));
            assert_eq!(cancel_import_hits.get(), 1);
            assert!(!host.cancel(import_running.id));
            assert_eq!(cancel_import_hits.get(), 1);
            assert_eq!(host.active()[0].token, publish_waiting);
            assert_eq!(host.active()[0].phase, Phase::WaitingForConfirmation);
            assert_eq!(host.active()[1].phase, Phase::Cancelling);
            assert_eq!(host.active()[2].phase, Phase::Running);
            assert_eq!(cancel_other_hits.get(), 0);

            assert!(!host.finish(import, Completion::Failed, "stale", vec![], []));
            assert!(host.finish(
                import_running,
                Completion::Cancelled,
                "已保留完成的文件",
                vec![],
                [],
            ));
            assert_eq!(host.active_count(), 2);
            assert_eq!(host.history().len(), 1);
            assert_eq!(
                host.history()[0].phase,
                Phase::Finished(Completion::Cancelled)
            );
        }

        // Dropping the host cancels any still-running background worker.
        assert_eq!(cancel_other_hits.get(), 1);
    }

    #[test]
    fn plugin_retirement_cancels_running_and_finishes_waiting_tasks_only_for_that_plugin() {
        let mut host = TaskCenterHost::new();
        let pub_cancelled = Rc::new(Cell::new(0_usize));
        let exp_cancelled = Rc::new(Cell::new(0_usize));

        let pub_confirm = host.begin(TaskKind::Publish, Scope::Plugin(SITE_PUBLISHING), "Confirm");
        let pub_confirm = host
            .enter(
                pub_confirm,
                Phase::WaitingForConfirmation,
                TaskProgress::Indeterminate,
                None,
            )
            .expect("confirm");
        let pub_run = host.begin(TaskKind::Publish, Scope::Plugin(SITE_PUBLISHING), "Upload");
        let pc = Rc::clone(&pub_cancelled);
        let pub_run = host
            .enter(
                pub_run,
                Phase::Running,
                TaskProgress::Label("publish_progress.upload"),
                Some(Box::new(move || pc.set(pc.get() + 1))),
            )
            .expect("run");

        let exp_run = host.begin(
            TaskKind::Export,
            Scope::Plugin(DOCUMENT_EXPORT),
            "Export PDF",
        );
        let ec = Rc::clone(&exp_cancelled);
        let exp_run = host
            .enter(
                exp_run,
                Phase::Running,
                TaskProgress::Label("export.task_converting"),
                Some(Box::new(move || ec.set(ec.get() + 1))),
            )
            .expect("exp");
        let ws_task = host.begin(TaskKind::Index, Scope::Workspace, "Index");

        assert_eq!(host.retire_plugin(SITE_PUBLISHING), 2);
        assert_eq!(pub_cancelled.get(), 1);
        assert_eq!(exp_cancelled.get(), 0);
        assert!(
            host.history().iter().any(
                |t| t.token == pub_confirm && t.phase == Phase::Finished(Completion::Cancelled)
            )
        );
        assert!(
            host.active()
                .iter()
                .any(|t| t.token == pub_run && t.phase == Phase::Cancelling)
        );
        assert!(
            host.active()
                .iter()
                .any(|t| t.token == exp_run && t.phase == Phase::Running)
        );
        assert!(host.active().iter().any(|t| t.token == ws_task));
    }

    #[test]
    fn attention_dot_follows_notable_and_failure_rules_and_clears_on_open() {
        let mut host = TaskCenterHost::new();

        let search = host.begin(TaskKind::Search, Scope::Workspace, "Search");
        assert!(host.finish(search, Completion::Succeeded, "", vec![], []));
        assert!(!host.attention());

        let check = host.begin(TaskKind::Check, Scope::Workspace, "Check");
        assert!(host.finish(check, Completion::Failed, "Lint crash", vec![], []));
        assert!(host.attention());

        host.set_open(true);
        assert!(!host.attention());
        let exp_open = host.begin(TaskKind::Export, Scope::Workspace, "notes.pdf");
        assert!(host.finish(
            exp_open,
            Completion::Succeeded,
            "",
            vec![],
            [TaskActionPayload::reveal(PathBuf::from("/tmp/notes.pdf"))],
        ));
        assert!(!host.attention());

        host.set_open(false);
        for kind in [
            TaskKind::Export,
            TaskKind::SiteExport,
            TaskKind::Publish,
            TaskKind::Import,
        ] {
            let tok = host.begin(kind, Scope::Workspace, "Job");
            assert!(host.finish(tok, Completion::Succeeded, "", vec![], []));
            assert!(host.attention(), "expected attention for {kind:?}");
            host.toggle_open();
            assert!(!host.attention());
            host.toggle_open();
        }
    }

    #[test]
    fn toast_stack_auto_dismisses_pauses_on_hover_and_emits_reveal_action() {
        struct App {
            toasts: ToastHost,
            now: f64,
            actions: Vec<ResultAction>,
        }

        fn view(s: &App, _: &mut Cx<App>) -> El {
            let theme = WorkbenchTheme::new(true);
            let overlay = s.toasts.view(
                theme,
                s.now,
                |app: &mut App| &mut app.toasts,
                |app: &mut App, action, tx| {
                    let _ = action.execute_platform(tx);
                    app.actions.push(action);
                },
            );
            root(col().w_full().h_full(), [overlay])
        }

        let mut rt = Runtime::new(
            App {
                toasts: ToastHost::new(),
                now: 0.0,
                actions: Vec::new(),
            },
            view,
            (800.0, 500.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);

        rt.update(|s, tx| {
            s.toasts.push_with_action(
                ToastSeverity::Success,
                "Exported revision 3 to /tmp/周报🙂.pdf",
                None,
                TaskActionPayload::reveal(PathBuf::from("/tmp/周报🙂.pdf")),
                0.0,
                Some(tx),
            );
        });
        settle(&mut rt);
        assert_eq!(rt.state.toasts.len(), 1);
        assert_eq!(rt.state.toasts.next_due(), Some(ACTION_TOAST_SECS));

        rt.update(|s, tx| {
            s.now = 2.0;
            s.toasts.set_hovered(true, 2.0, Some(tx));
            s.now = 20.0;
            assert!(!s.toasts.poll(20.0, tx));
        });
        assert_eq!(rt.state.toasts.len(), 1);

        let reveal_label = tr("export.reveal");
        let btn = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(reveal_label.as_str()))
            .expect("reveal button text");
        let cx = btn.target[0] + btn.target[2] * 0.5;
        let cy = btn.target[1] + btn.target[3] * 0.5;
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        settle(&mut rt);

        assert!(rt.state.toasts.is_empty());
        assert_eq!(
            rt.state.actions,
            vec![ResultAction::RevealPath(PathBuf::from("/tmp/周报🙂.pdf"))]
        );
        assert_eq!(
            rt.take_path_requests(),
            vec![PathRequest {
                path: PathBuf::from("/tmp/周报🙂.pdf"),
                action: PathAction::Reveal,
            }]
        );

        rt.update(|s, tx| {
            s.now = 30.0;
            s.toasts.push_info("Saved", 30.0, Some(tx));
        });
        assert_eq!(rt.state.toasts.len(), 1);
        rt.update(|s, tx| {
            s.now = 30.0 + DEFAULT_TOAST_SECS + 0.1;
            assert!(s.toasts.poll(s.now, tx));
        });
        assert!(rt.state.toasts.is_empty());
    }

    #[test]
    fn result_action_blocks_unsafe_external_urls() {
        let mut rt = Runtime::new((), |_, _| el(), (100.0, 100.0), Env::new(true, 1.0));
        rt.frame(0.0);

        let mut results = Vec::new();
        rt.update(|_, tx| {
            results.push(
                ResultAction::OpenUrl("https://example.com/docs".to_owned()).execute_platform(tx),
            );
            results
                .push(ResultAction::OpenUrl("javascript:alert(1)".to_owned()).execute_platform(tx));
            results
                .push(ResultAction::OpenUrl("file:///etc/passwd".to_owned()).execute_platform(tx));
        });
        assert_eq!(results[0], Ok(true));
        assert!(results[1].is_err());
        assert!(results[2].is_err());
        assert_eq!(rt.take_url_requests(), vec!["https://example.com/docs"]);
    }

    #[test]
    fn notification_center_dedups_guards_generations_and_prioritizes_severity() {
        let (_dir, _session, d1, d2) = open_test_docs();
        let mut center = NotificationCenterHost::new();

        assert!(!center.toggle());

        let g1 = center.show_document(NoticeDraft::document(
            d1,
            NoticeKind::Save,
            NoticeSeverity::Error,
            "目录🚀/中文🙂.md".to_owned(),
            "保存失败：磁盘已满 🙂".to_owned(),
            "no space left on device".to_owned(),
        ));
        let g1_dup = center.show_document(NoticeDraft::document(
            d1,
            NoticeKind::Save,
            NoticeSeverity::Error,
            "目录🚀/中文🙂.md".to_owned(),
            "保存失败：磁盘已满 🙂".to_owned(),
            "no space left on device".to_owned(),
        ));
        assert_eq!(g1, g1_dup);
        assert_eq!(center.len(), 1);

        let g2 = center.show_document(NoticeDraft::document(
            d1,
            NoticeKind::Save,
            NoticeSeverity::Error,
            "目录🚀/中文🙂.md".to_owned(),
            "权限不足".to_owned(),
            "permission denied".to_owned(),
        ));
        assert_ne!(g1, g2);
        assert!(!center.clear_for(d1, NoticeKind::Save, g1));
        assert_eq!(center.len(), 1);

        let g_info = center.show_notice("Saved alpha.md");
        let _g_warn = center.show_document(NoticeDraft::document(
            d2,
            NoticeKind::Conflict,
            NoticeSeverity::Warning,
            "alpha.md".to_owned(),
            "Disk changed".to_owned(),
            "Disk changed".to_owned(),
        ));
        assert_eq!(center.prominent().expect("prominent").generation(), g2);
        assert_eq!(
            center.entries()[0].clipboard_text(),
            "权限不足\n目录🚀/中文🙂.md\npermission denied"
        );

        assert!(center.clear_for(d1, NoticeKind::Save, g2));
        assert!(center.toggle());
        assert!(center.is_open());
        assert!(center.dismiss(g_info));
        assert!(center.is_open());
        assert!(center.clear_all());
        assert!(center.is_empty());
        assert!(!center.is_open());
    }

    #[test]
    fn badge_cap_compact_threshold_and_import_percent_math() {
        assert_eq!(format_badge_count(0), "0");
        assert_eq!(format_badge_count(1), "1");
        assert_eq!(format_badge_count(99), "99");
        assert_eq!(format_badge_count(100), "99+");
        assert_eq!(format_badge_count(12_345), "99+");

        assert!(is_compact_status_bar(719.9));
        assert!(!is_compact_status_bar(720.0));
        assert!(!is_compact_status_bar(1280.0));

        assert_eq!(import_percent(768, 1024), Some(75));
        assert_eq!(import_percent(5, 0), None);
        assert_eq!(import_percent(9, 8), Some(100));
        assert_eq!(import_percent(u64::MAX / 2 + 1, u64::MAX), Some(50));
    }

    #[test]
    fn status_bar_renders_compact_wide_popovers_and_clipboard_details_in_headless_runtime() {
        let (_dir, _session, d1, _d2) = open_test_docs();
        let clip = rune::clipboard::memory();

        struct App {
            props: StatusBarProps,
            tasks: TaskCenterHost,
            notices: NotificationCenterHost,
            actions: Vec<StatusAction>,
        }

        fn view(s: &App, _: &mut Cx<App>) -> El {
            let theme = WorkbenchTheme::new(false);
            let mut overlays = Vec::new();
            let bar = status_bar_view(
                &s.props,
                &s.tasks,
                &s.notices,
                theme,
                &mut overlays,
                |app: &mut App, action, _tx| {
                    match &action {
                        StatusAction::ToggleTaskCenter => {
                            app.tasks.toggle_open();
                        }
                        StatusAction::CloseTaskCenter => {
                            app.tasks.set_open(false);
                        }
                        StatusAction::ToggleNotificationCenter => {
                            app.notices.toggle();
                        }
                        StatusAction::CloseNotificationCenter => {
                            app.notices.set_open(false);
                        }
                        StatusAction::ToggleTaskDetails(id) => {
                            app.tasks.toggle_expanded(*id);
                        }
                        StatusAction::DismissTask(id) => {
                            app.tasks.dismiss_task(*id);
                        }
                        StatusAction::ClearCompletedTasks => {
                            app.tasks.clear_completed();
                        }
                        StatusAction::DismissNotice(gen_id) => {
                            app.notices.dismiss(*gen_id);
                        }
                        StatusAction::ClearAllNotices => {
                            app.notices.clear_all();
                        }
                        _ => {}
                    }
                    app.actions.push(action);
                },
            );
            root(
                col().w_full().h_full().child(el().grow(1.0)).child(bar),
                overlays,
            )
        }

        let mut plugins = PluginSettings::new();
        plugins.set_enabled(MARKDOWN_CHECKS, true);
        plugins.set_enabled(AGENT_REVIEW, true);
        plugins.set_enabled(FEISHU, true);

        let rope = Rope::from("第一行\n你好😀世界");
        let target =
            ActiveTargetStatus::from_editor_rope(&rope, BufferOffset::new("第一行\n你好😀".len()));

        let mut tasks = TaskCenterHost::new();
        let fail_tok = tasks.begin(TaskKind::Publish, Scope::Workspace, "Docs site");
        assert!(tasks.finish(
            fail_tok,
            Completion::Failed,
            "Publish failed",
            vec!["Old site still live".to_owned()],
            [TaskActionPayload::retry(TaskKind::Publish)],
        ));

        let mut notices = NotificationCenterHost::new();
        let n_gen = notices.show_document(NoticeDraft::document(
            d1,
            NoticeKind::Save,
            NoticeSeverity::Error,
            "notes/周记.md".to_owned(),
            "Save failed".to_owned(),
            "Disk full".to_owned(),
        ));

        let mut rt = Runtime::new(
            App {
                props: StatusBarProps {
                    viewport_width: 1024.0,
                    plugins,
                    problem_count: 150,
                    review_pending_count: 120,
                    feishu_status: Some(FeishuSyncBadge::LocalChanges),
                    target: Some(target),
                },
                tasks,
                notices,
                actions: Vec::new(),
            },
            view,
            (1024.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.use_clipboard(&clip);
        settle(&mut rt);

        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == "99+"));
        assert!(texts.iter().any(|t| t == &tr("panels.problems")));
        assert!(texts.iter().any(|t| t == &tr("status.review_short")));
        assert!(texts.iter().any(|t| t.contains('2') && t.contains('4')));
        assert!(rt.find(STATUS_FEISHU_KEY).is_some());
        assert!(rt.find(STATUS_TASKS_ATTENTION_KEY).is_some());

        // Compact < 720px hides short words while keeping the 99+ badge count.
        rt.update(|s, _| s.props.viewport_width = 640.0);
        settle(&mut rt);
        let compact_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(compact_texts.iter().any(|t| t == "99+"));
        assert!(!compact_texts.iter().any(|t| t == &tr("panels.problems")));
        assert!(
            !compact_texts
                .iter()
                .any(|t| t == &tr("status.review_short"))
        );

        // Open Task Center popover, expand details, copy details, then dismiss with Escape.
        rt.click(STATUS_TASKS_KEY);
        settle(&mut rt);
        assert!(rt.state.tasks.is_open());
        assert!(!rt.state.tasks.attention());
        assert!(rt.find(TASK_POPOVER_KEY).is_some());
        rt.click(&format!("task-details-toggle-{}", fail_tok.id.0));
        settle(&mut rt);
        rt.click(&format!("task-copy-details-{}", fail_tok.id.0));
        settle(&mut rt);
        assert_eq!(
            clip.text().map(|s| s.as_str().to_owned()),
            Some("Publish failed\nOld site still live".to_owned())
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(!rt.state.tasks.is_open());

        // Open Notification Center popover, copy notice details, dismiss last notice.
        rt.click(STATUS_NOTICE_KEY);
        settle(&mut rt);
        assert!(rt.state.notices.is_open());
        assert!(rt.find(NOTICE_POPOVER_KEY).is_some());
        rt.click(&format!("notice-copy-{n_gen}"));
        settle(&mut rt);
        assert_eq!(
            clip.text().map(|s| s.as_str().to_owned()),
            Some("Save failed\nnotes/周记.md\nDisk full".to_owned())
        );
        rt.click(&format!("notice-dismiss-{n_gen}"));
        settle(&mut rt);
        assert!(rt.state.notices.is_empty());
        assert!(!rt.state.notices.is_open());

        // PDF status renders separate Page X / Y (Go to page) and Z% (Cycle zoom) buttons.
        rt.update(|s, _| {
            s.props.target = Some(ActiveTargetStatus::Pdf(PdfStatusInfo {
                page: 3,
                page_count: 12,
                zoom: PdfZoomDisplay::Percent(125),
            }));
        });
        settle(&mut rt);
        let pdf_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            pdf_texts
                .iter()
                .any(|t| t.contains('3') && t.contains("12"))
        );
        assert!(pdf_texts.iter().any(|t| t.contains("125%")));
        rt.click(STATUS_PDF_KEY);
        settle(&mut rt);
        assert!(rt.state.actions.contains(&StatusAction::OpenPdfGoToPage));
        rt.click(STATUS_PDF_ZOOM_KEY);
        settle(&mut rt);
        assert!(rt.state.actions.contains(&StatusAction::CyclePdfZoom));

        // Media target renders localized media kind badge.
        rt.update(|s, _| s.props.target = Some(ActiveTargetStatus::Media(MediaKind::Audio)));
        settle(&mut rt);
        assert!(rt.find(STATUS_MEDIA_KEY).is_some());
    }

    #[test]
    fn task_center_three_state_lifecycle_dismiss_clear_and_auto_clean_on_close() {
        let mut host = TaskCenterHost::new();

        // State 1: Running task.
        let running = host.begin(TaskKind::Export, Scope::Workspace, "Exporting PDF");
        let running = host
            .enter(
                running,
                Phase::Running,
                TaskProgress::Indeterminate,
                Some(Box::new(|| {})),
            )
            .expect("enter running");
        assert_eq!(host.active_count(), 1);
        assert_eq!(host.unread_count(), 0);
        // Active task cannot be dismissed as completed.
        assert!(!host.dismiss_task(running.id));

        // State 2: Task completes while Task Center is closed -> Completed · Unread.
        let backup = host.begin(TaskKind::Sync, Scope::Workspace, "Local backup");
        assert!(host.finish(backup, Completion::Succeeded, "Done", vec![], []));
        let pub_task = host.begin(TaskKind::Publish, Scope::Workspace, "Publish site");
        assert!(host.finish(pub_task, Completion::Failed, "Network error", vec![], []));
        assert_eq!(host.unread_count(), 2);
        assert!(host.attention());
        assert!(host.has_unread_failed());
        assert_eq!(host.history().len(), 2);

        // Opening Task Center transitions unread items into the active review session:
        // status bar indicator clears, items remain visible & flagged unread during review.
        host.set_open(true);
        assert!(!host.attention());
        assert_eq!(host.unread_count(), 0);
        assert_eq!(host.history().len(), 2);
        assert!(host.is_unread_in_view(backup.id));
        assert!(host.is_unread_in_view(pub_task.id));

        // Individual dismiss removes only that single completed task immediately.
        assert!(host.dismiss_task(backup.id));
        assert_eq!(host.history().len(), 1);
        assert_eq!(host.history()[0].token.id, pub_task.id);

        // State 3: Closing Task Center auto-cleans reviewed completed tasks while
        // preserving active running tasks.
        host.set_open(false);
        assert!(
            host.history().is_empty(),
            "reviewed completed task must be auto-cleaned when popover closes"
        );
        assert_eq!(
            host.active_count(),
            1,
            "running task must remain active when popover closes"
        );

        // Task completing while popover is ALREADY open stays visible during that
        // session and auto-cleans upon closing.
        host.set_open(true);
        assert!(host.finish(running, Completion::Succeeded, "PDF ready", vec![], []));
        assert_eq!(host.history().len(), 1);
        assert_eq!(host.unread_count(), 0);
        host.set_open(false);
        assert!(host.history().is_empty());

        // Header Clear immediately removes all completed tasks while leaving running tasks intact.
        let still_running = host.begin(TaskKind::SiteExport, Scope::Workspace, "Build site");
        let done_a = host.begin(TaskKind::Export, Scope::Workspace, "A.pdf");
        let done_b = host.begin(TaskKind::Import, Scope::Workspace, "B.png");
        assert!(host.finish(done_a, Completion::Succeeded, "", vec![], []));
        assert!(host.finish(done_b, Completion::Succeeded, "", vec![], []));
        assert_eq!(host.clear_completed(), 2);
        assert!(host.history().is_empty());
        assert_eq!(host.unread_count(), 0);
        assert!(!host.attention());
        assert_eq!(host.active_count(), 1);
        assert_eq!(host.active()[0].token.id, still_running.id);
    }

    #[test]
    fn task_center_popover_dismiss_and_clear_buttons_work_in_headless_runtime() {
        struct App {
            props: StatusBarProps,
            tasks: TaskCenterHost,
            notices: NotificationCenterHost,
        }

        fn view(s: &App, _: &mut Cx<App>) -> El {
            let theme = WorkbenchTheme::new(true);
            let mut overlays = Vec::new();
            let bar = status_bar_view(
                &s.props,
                &s.tasks,
                &s.notices,
                theme,
                &mut overlays,
                |app: &mut App, action, _tx| match action {
                    StatusAction::ToggleTaskCenter => {
                        app.tasks.toggle_open();
                    }
                    StatusAction::CloseTaskCenter => {
                        app.tasks.set_open(false);
                    }
                    StatusAction::DismissTask(id) => {
                        app.tasks.dismiss_task(id);
                    }
                    StatusAction::ClearCompletedTasks => {
                        app.tasks.clear_completed();
                    }
                    _ => {}
                },
            );
            root(
                col().w_full().h_full().child(el().grow(1.0)).child(bar),
                overlays,
            )
        }

        let mut tasks = TaskCenterHost::new();
        let t1 = tasks.begin(TaskKind::Sync, Scope::Workspace, "Backup #1");
        let t2 = tasks.begin(TaskKind::Export, Scope::Workspace, "Export #2");
        assert!(tasks.finish(t1, Completion::Succeeded, "OK", vec![], []));
        assert!(tasks.finish(t2, Completion::Succeeded, "OK", vec![], []));

        let mut rt = Runtime::new(
            App {
                props: StatusBarProps::default(),
                tasks,
                notices: NotificationCenterHost::new(),
            },
            view,
            (900.0, 500.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);

        // Unread indicator is lit before opening.
        assert!(rt.find(STATUS_TASKS_ATTENTION_KEY).is_some());
        assert_eq!(rt.state.tasks.unread_count(), 2);

        // Open Task Center -> both completed tasks visible with dismiss buttons + Clear button.
        rt.click(STATUS_TASKS_KEY);
        settle(&mut rt);
        assert!(rt.find(&format!("task-dismiss-{}", t1.id.0)).is_some());
        assert!(rt.find(&format!("task-dismiss-{}", t2.id.0)).is_some());
        assert!(rt.find("task-center-clear-completed").is_some());

        // Dismiss one task via its × button.
        rt.click(&format!("task-dismiss-{}", t1.id.0));
        settle(&mut rt);
        assert_eq!(rt.state.tasks.history().len(), 1);
        assert!(rt.find(&format!("task-dismiss-{}", t1.id.0)).is_none());
        assert!(rt.find(&format!("task-dismiss-{}", t2.id.0)).is_some());

        // Close popover via Close button -> remaining reviewed task auto-cleans.
        rt.click("task-center-close");
        settle(&mut rt);
        assert!(!rt.state.tasks.is_open());
        assert!(rt.state.tasks.history().is_empty());
        assert!(rt.find(STATUS_TASKS_ATTENTION_KEY).is_none());
    }
}
