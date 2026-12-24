//! Per-window Task Center lifecycle state machine and task formatting helpers.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use pica_workbench::tasks::{
    Completion, Phase, Progress as CoreProgress, Registry, Scope, Task, TaskActor, TaskId,
    TaskKind, TaskToken,
};
use rune::{Color, Icon};
use rune_kit::glyphs;

use super::{
    ICON_BOT, ICON_CLOUD_SYNC, ICON_EXTERNAL_LINK, ICON_PENCIL, ResultAction, TaskActionPayload,
};
use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;

/// Task progress snapshot parameterized with [`ResultAction`] and stage status text.
pub(crate) type TaskProgress = CoreProgress<ResultAction, String>;
/// Active or historical task record stored inside [`TaskCenterHost`].
pub(crate) type TaskEntry = Task<ResultAction, String>;
/// Shared workbench task registry wrapped by [`TaskCenterHost`].
pub(crate) type TaskRegistry = Registry<ResultAction, String>;

/// Single-row quick filter category for the Task Center tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum TaskFilter {
    /// Show every active and historical task.
    #[default]
    All,
    /// Agent / MCP driven edits and operations.
    Agent,
    /// Single-document export, static site export, and publishing tasks.
    Export,
    /// Sync, backup, workspace checks, search, indexing, media import, and formatting.
    SyncScan,
    /// Failed tasks, finished tasks carrying warnings, or tasks waiting for confirmation.
    Attention,
}

impl TaskFilter {
    /// Quick-filter tabs in display order.
    pub(crate) const ALL: [Self; 5] = [
        Self::All,
        Self::Agent,
        Self::Export,
        Self::SyncScan,
        Self::Attention,
    ];

    /// Stable element key for this quick-filter tab.
    #[must_use]
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::All => "task-filter-all",
            Self::Agent => "task-filter-agent",
            Self::Export => "task-filter-export",
            Self::SyncScan => "task-filter-sync",
            Self::Attention => "task-filter-attention",
        }
    }

    /// Localization key for this filter's concise label.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::All => "tasks.filter_all",
            Self::Agent => "tasks.filter_agent",
            Self::Export => "tasks.filter_export",
            Self::SyncScan => "tasks.filter_sync_scan",
            Self::Attention => "tasks.filter_attention",
        }
    }

    /// Whether `task` belongs to this quick-filter bucket.
    #[must_use]
    pub(crate) fn matches(self, task: &TaskEntry) -> bool {
        match self {
            Self::All => true,
            Self::Agent => {
                task.kind == TaskKind::Agent || matches!(task.actor, TaskActor::Agent(_))
            }
            Self::Export => matches!(
                task.kind,
                TaskKind::Export | TaskKind::SiteExport | TaskKind::Publish
            ),
            Self::SyncScan => matches!(
                task.kind,
                TaskKind::Sync
                    | TaskKind::Check
                    | TaskKind::Search
                    | TaskKind::Index
                    | TaskKind::Import
                    | TaskKind::Format
                    | TaskKind::Open
                    | TaskKind::Save
            ),
            Self::Attention => {
                task.phase == Phase::Finished(Completion::Failed)
                    || task.phase == Phase::WaitingForConfirmation
                    || (matches!(task.phase, Phase::Finished(_)) && !task.warnings.is_empty())
            }
        }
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
    /// Whether the Task Center tab is currently visible.
    open: bool,
    attention: bool,
    /// Completed task IDs not yet seen by the user (tab was closed on finish).
    unread: BTreeSet<u64>,
    /// Completed task IDs displayed during the currently-open review session,
    /// queued for automatic cleanup as soon as the tab closes.
    reviewed_in_session: BTreeSet<u64>,
    /// Snapshot of IDs that were unread when the current open session started,
    /// used to highlight newly completed rows while reviewing.
    session_unread_badges: BTreeSet<u64>,
    expanded: BTreeSet<u64>,
    filter: TaskFilter,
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
            filter: TaskFilter::All,
        }
    }

    /// Currently active quick filter in the Task Center tab.
    #[must_use]
    pub(crate) const fn filter(&self) -> TaskFilter {
        self.filter
    }

    /// Switches the active quick filter in the Task Center tab.
    pub(crate) fn set_filter(&mut self, filter: TaskFilter) {
        self.filter = filter;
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
    /// Task Center history. When `notable` is `true` and the tab is closed, marks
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
    /// or any [`Completion::Failed`] task completes while the tab is closed.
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
    #[cfg(test)]
    #[must_use]
    pub(crate) fn active_count(&self) -> usize {
        self.registry.active().len()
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

    /// Whether the Task Center tab is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Only explicit tab closure retires results the user has already seen.
    pub(crate) fn set_open(&mut self, open: bool) {
        self.set_page_visible(open);
        if !open {
            let reviewed = std::mem::take(&mut self.reviewed_in_session);
            self.session_unread_badges.clear();
            if !reviewed.is_empty() {
                self.registry
                    .remove_history_matching(|t| reviewed.contains(&t.token.id.0));
                self.prune_auxiliary_maps();
            }
        }
    }

    /// Switching away keeps the tab's results and expanded rows. Only closing
    /// the tab ends the review session and retires completed entries.
    pub(crate) fn set_page_visible(&mut self, visible: bool) {
        if !visible {
            self.open = false;
        } else if !self.open {
            self.open = true;
            self.attention = false;
            self.session_unread_badges.append(&mut self.unread);
            self.reviewed_in_session
                .extend(self.registry.history().iter().map(|t| t.token.id.0));
        }
    }

    #[cfg(test)]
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
            let normalized =
                pica_workbench::review_engine::AgentAttribution::from_client(name).display_name;
            let short: String = normalized.chars().take(20).collect();
            format!("{} · {short}", tr("tasks.actor_agent"))
        }
        TaskActor::Agent(_) => tr("tasks.actor_agent"),
    }
}

pub(super) fn task_progress_fraction(task: &TaskEntry) -> Option<f32> {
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

/// Computes an aggregate average completion fraction (`0.0..=1.0`) across multiple
/// concurrent active tasks when at least one reports determinate progress.
pub(super) fn aggregate_progress_fraction(tasks: &[&TaskEntry]) -> Option<f32> {
    let mut sum = 0.0f32;
    let mut counted = 0usize;
    for task in tasks {
        if let Some(frac) = task_progress_fraction(task) {
            sum += frac.clamp(0.0, 1.0);
            counted += 1;
        }
    }
    (counted > 0).then(|| (sum / counted as f32).clamp(0.0, 1.0))
}

pub(super) fn task_phase_style(phase: Phase, theme: WorkbenchTheme) -> (&'static str, Color) {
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

pub(super) fn task_kind_icon(kind: TaskKind, scope: Scope) -> &'static Icon {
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

pub(super) fn task_activity_summary(task: &TaskEntry) -> String {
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
                    tr_fmt!("tasks.status_progress", file => file_str.clone(), percent => percent)
                },
            )
        }
        CoreProgress::Indeterminate => tr("tasks.running"),
    }
}

pub(super) fn format_count(label: &str, done: usize, total: usize) -> String {
    let translated = tr(label);
    tr_fmt!("tasks.stage", name => translated.clone(), step => done, total => total)
}

pub(super) fn format_stage(label: &str, step: u8, total: u8) -> String {
    tr_fmt!("tasks.stage", name => tr(label), step => step, total => total)
}

pub(super) fn format_import_file(done: usize, total: usize, file: &str) -> String {
    if total == 0 {
        return file.to_owned();
    }
    tr_fmt!("tasks.import_file", file => file, index => done.saturating_add(1).min(total), total => total)
}

pub(super) fn import_percent(done: u64, total: u64) -> Option<u8> {
    (u128::from(done.min(total)) * 100)
        .checked_div(u128::from(total))
        .and_then(|percent| u8::try_from(percent).ok())
}
