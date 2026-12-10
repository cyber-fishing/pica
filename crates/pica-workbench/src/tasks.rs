//! UI-framework-free task lifecycle state.
//!
//! Hosts own execution, cancellation effects and result actions. This module
//! owns task identity, generation checks, progress snapshots and bounded
//! completion history so every host applies the same lifecycle rules.

use std::collections::VecDeque;

use pica_workspace::DocumentId;

const HISTORY_LIMIT: usize = 24;

/// Stable identity of a task across its lifecycle generations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TaskId(pub u64);

/// Identity and generation expected by the next task mutation.
///
/// Entering a new phase advances the generation. Operations carrying an older
/// token therefore cannot overwrite or finish newer work with the same ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskToken {
    /// Stable task identity.
    pub id: TaskId,
    generation: u64,
}

/// Product-level category of work represented by a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskKind {
    /// Export one document.
    Export,
    /// Build a document site.
    SiteExport,
    /// Publish a document site.
    Publish,
    /// Import or reorganize external/media content.
    Import,
    /// Search workspace content.
    Search,
    /// Check workspace content.
    Check,
    /// Index workspace content.
    Index,
    /// Run a content-addressed backup or sync operation.
    Sync,
    /// Open a resource.
    Open,
    /// Save one or more resources.
    Save,
    /// Format one or more Markdown documents.
    Format,
    /// External AI Agent edit or batch operation.
    Agent,
}

impl TaskKind {
    /// Whether this task category represents a potentially long-running background
    /// operation that warrants a live bottom-right progress card while active
    /// (as opposed to an instant single-step action surfaced at top-center).
    #[must_use]
    pub const fn is_long_running(self) -> bool {
        matches!(
            self,
            Self::Export
                | Self::SiteExport
                | Self::Publish
                | Self::Import
                | Self::Sync
                | Self::Check
                | Self::Index
                | Self::Search
                | Self::Agent
        )
    }
}

/// Who initiated or executes a tracked task (surfaced as a compact origin badge
/// in the Task Center and live progress cards).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TaskActor {
    /// Core Pica workbench runtime (open, save, search, workspace checks/indexing).
    #[default]
    Core,
    /// Built-in Markdown formatter.
    Formatter,
    /// Document or static-site export pipeline (Pandoc / Typst / HTML).
    Exporter,
    /// Static-site publisher (GitHub Pages / Git remote).
    Publisher,
    /// Built-in local backup & sync engine.
    Backup,
    /// Unified media vault (import, collect, deduplicate, GC).
    Media,
    /// Official Feishu / Lark sync integration.
    Feishu,
    /// External AI Agent (CLI / daemon / MCP), with optional client display name.
    Agent(Option<String>),
}

impl TaskActor {
    /// Returns the default actor associated with a [`TaskKind`] when the caller
    /// does not supply a more specific origin.
    #[must_use]
    pub fn default_for_kind(kind: TaskKind) -> Self {
        match kind {
            TaskKind::Format => Self::Formatter,
            TaskKind::Export | TaskKind::SiteExport => Self::Exporter,
            TaskKind::Publish => Self::Publisher,
            TaskKind::Sync => Self::Backup,
            TaskKind::Import => Self::Media,
            TaskKind::Agent => Self::Agent(None),
            TaskKind::Open
            | TaskKind::Save
            | TaskKind::Search
            | TaskKind::Check
            | TaskKind::Index => Self::Core,
        }
    }
}

/// Resource or feature that owns a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The whole workspace.
    Workspace,
    /// A named plugin.
    Plugin(&'static str),
    /// One open document.
    Document(DocumentId),
}

/// Latest user-visible progress snapshot for a task.
///
/// `O` is the host's operation type and `S` is the status attached to a
/// numbered stage. Keeping these as parameters leaves product operation and
/// presentation types in the host while the lifecycle remains shared.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Progress<O, S> {
    /// No determinate progress is available.
    #[default]
    Indeterminate,
    /// A single localizable progress label.
    Label(&'static str),
    /// A counted operation.
    Count {
        /// Localizable operation label.
        label: &'static str,
        /// Number of completed units.
        done: usize,
        /// Total units, or zero when unknown.
        total: usize,
    },
    /// A host-defined operation.
    Operation(O),
    /// A numbered stage with host-defined status.
    Stage {
        /// Localizable stage label.
        label: &'static str,
        /// Current one-based step.
        step: u8,
        /// Total number of steps.
        total: u8,
        /// Host-defined status for the stage.
        status: S,
    },
    /// Progress through a batch of imported files and their bytes.
    Import {
        /// Current file name.
        file: String,
        /// Number of completed files.
        files_done: usize,
        /// Total files, or zero when unknown.
        files_total: usize,
        /// Bytes read from the current batch.
        bytes_done: u64,
        /// Total bytes, or zero when unknown.
        bytes_total: u64,
    },
}

/// Terminal result of a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    /// The task completed successfully.
    Succeeded,
    /// The task failed.
    Failed,
    /// The task was cancelled.
    Cancelled,
}

/// Current lifecycle phase of a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The task has been registered but has not started.
    Queued,
    /// The task is running.
    Running,
    /// The task needs user confirmation before it can continue.
    WaitingForConfirmation,
    /// Cancellation has been requested and the worker has not finished.
    Cancelling,
    /// The task reached a terminal result.
    Finished(Completion),
}

/// All persistent state for one active or completed task.
#[derive(Clone, Debug)]
pub struct Task<O, S> {
    /// Current identity and generation.
    pub token: TaskToken,
    /// Product-level category of work.
    pub kind: TaskKind,
    /// Who initiated or executes this task (Core, Formatter, Exporter, Agent, etc.).
    pub actor: TaskActor,
    /// Resource or feature that owns the task.
    pub scope: Scope,
    /// User-visible task title.
    pub title: String,
    /// Current lifecycle phase.
    pub phase: Phase,
    /// Latest progress snapshot.
    pub progress: Progress<O, S>,
    /// Whether the host currently provides a cancellation effect.
    pub cancellable: bool,
    /// Terminal message, if any.
    pub message: String,
    /// Non-fatal warnings produced by the task.
    pub warnings: Vec<String>,
}

/// In-memory active tasks and newest-first bounded completion history.
pub struct Registry<O, S> {
    next: u64,
    active: Vec<Task<O, S>>,
    historical: VecDeque<Task<O, S>>,
}

impl<O, S> Default for Registry<O, S> {
    fn default() -> Self {
        Self {
            next: 0,
            active: Vec::new(),
            historical: VecDeque::new(),
        }
    }
}

impl<O, S> Registry<O, S> {
    /// Active tasks in creation order.
    pub fn active(&self) -> &[Task<O, S>] {
        &self.active
    }

    /// Completed tasks, newest first, bounded to the most recent 24 entries.
    pub fn history(&self) -> &VecDeque<Task<O, S>> {
        &self.historical
    }

    /// Registers a queued task with the default actor for `kind` and returns its initial token.
    pub fn begin(&mut self, kind: TaskKind, scope: Scope, title: String) -> TaskToken {
        self.begin_with_actor(kind, scope, TaskActor::default_for_kind(kind), title)
    }

    /// Registers a queued task with an explicit [`TaskActor`] and returns its initial token.
    pub fn begin_with_actor(
        &mut self,
        kind: TaskKind,
        scope: Scope,
        actor: TaskActor,
        title: String,
    ) -> TaskToken {
        let token = TaskToken {
            id: TaskId(self.next),
            generation: 0,
        };
        self.next += 1;
        self.active.push(Task {
            token,
            kind,
            actor,
            scope,
            title,
            phase: Phase::Queued,
            progress: Progress::Indeterminate,
            cancellable: false,
            message: String::new(),
            warnings: Vec::new(),
        });
        token
    }

    /// Records an already-completed short task directly into newest-first history
    /// with explicit [`TaskActor`] provenance, returning its [`TaskToken`].
    #[allow(clippy::too_many_arguments)]
    pub fn record_finished_with_actor(
        &mut self,
        kind: TaskKind,
        scope: Scope,
        actor: TaskActor,
        title: String,
        outcome: Completion,
        message: String,
        warnings: Vec<String>,
    ) -> TaskToken {
        let token = TaskToken {
            id: TaskId(self.next),
            generation: 1,
        };
        self.next += 1;
        self.historical.push_front(Task {
            token,
            kind,
            actor,
            scope,
            title,
            phase: Phase::Finished(outcome),
            progress: Progress::Indeterminate,
            cancellable: false,
            message,
            warnings,
        });
        self.historical.truncate(HISTORY_LIMIT);
        token
    }

    fn current(&mut self, token: TaskToken) -> Option<&mut Task<O, S>> {
        self.active.iter_mut().find(|task| task.token == token)
    }

    /// Enters a new phase and returns the next generation of the task token.
    ///
    /// Cancelling tasks and stale tokens cannot transition. The caller owns
    /// installing any cancellation effect associated with `cancellable`.
    pub fn enter(
        &mut self,
        token: TaskToken,
        phase: Phase,
        progress: Progress<O, S>,
        cancellable: bool,
    ) -> Option<TaskToken> {
        let entry = self.current(token)?;
        if entry.phase == Phase::Cancelling {
            return None;
        }
        entry.token.generation += 1;
        entry.phase = phase;
        entry.progress = progress;
        entry.cancellable = cancellable;
        Some(entry.token)
    }

    /// Replaces changed progress for a running task.
    ///
    /// Returns whether a notification-worthy change was stored. Stale tokens,
    /// tasks outside `Running`, and duplicate snapshots return `false`.
    pub fn report(&mut self, token: TaskToken, progress: Progress<O, S>) -> bool
    where
        Progress<O, S>: PartialEq,
    {
        let Some(entry) = self.current(token) else {
            return false;
        };
        if entry.phase != Phase::Running || entry.progress == progress {
            return false;
        }
        entry.progress = progress;
        true
    }

    /// Requests cancellation of the current task generation.
    ///
    /// Returns whether the task entered `Cancelling`. Cancellation is only
    /// available when the latest transition marked the task as cancellable.
    pub fn request_cancel(&mut self, token: TaskToken) -> bool {
        let Some(entry) = self.current(token) else {
            return false;
        };
        if !entry.cancellable {
            return false;
        }
        entry.phase = Phase::Cancelling;
        entry.cancellable = false;
        true
    }

    /// Moves the current task generation into newest-first bounded history.
    ///
    /// Returns `false` for stale, unknown, or already finished tokens.
    pub fn finish(
        &mut self,
        token: TaskToken,
        outcome: Completion,
        message: String,
        warnings: Vec<String>,
    ) -> bool {
        let Some(index) = self.active.iter().position(|task| task.token == token) else {
            return false;
        };
        let mut task = self.active.remove(index);
        task.phase = Phase::Finished(outcome);
        task.message = message;
        task.warnings = warnings;
        task.cancellable = false;
        self.historical.push_front(task);
        self.historical.truncate(HISTORY_LIMIT);
        true
    }

    /// Removes one completed task from completion history; never affects active tasks.
    pub fn dismiss(&mut self, id: TaskId) -> bool {
        let Some(index) = self.historical.iter().position(|task| task.token.id == id) else {
            return false;
        };
        self.historical.remove(index);
        true
    }

    /// Removes every completed task matching `predicate` from completion history.
    pub fn remove_history_matching(
        &mut self,
        mut predicate: impl FnMut(&Task<O, S>) -> bool,
    ) -> usize {
        let before = self.historical.len();
        self.historical.retain(|task| !predicate(task));
        before - self.historical.len()
    }

    /// Clears all completed tasks from history without affecting active tasks.
    pub fn clear_history(&mut self) -> usize {
        let count = self.historical.len();
        self.historical.clear();
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum TestOperation {
        Collect,
        Build,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct TestStatus {
        operation: Option<TestOperation>,
        seconds: u64,
    }

    type TestProgress = Progress<TestOperation, TestStatus>;
    type TestRegistry = Registry<TestOperation, TestStatus>;

    fn stage(step: u8) -> TestProgress {
        Progress::Stage {
            label: "check",
            step,
            total: 6,
            status: TestStatus::default(),
        }
    }

    #[test]
    fn one_worker_cancelling_does_not_change_another_and_only_finishes_once() {
        let mut tasks = TestRegistry::default();
        let first = tasks.begin(TaskKind::Publish, Scope::Workspace, "first".into());
        let second = tasks.begin(TaskKind::Publish, Scope::Workspace, "second".into());
        let checking = stage(1);
        let running = tasks
            .enter(first, Phase::Running, checking.clone(), true)
            .expect("begin");
        assert!(!tasks.report(first, checking.clone()));
        assert!(tasks.request_cancel(running));
        assert_eq!(tasks.active()[0].phase, Phase::Cancelling);
        assert_eq!(tasks.active()[1].token, second);
        assert!(!tasks.request_cancel(running));
        assert!(!tasks.report(running, stage(2)));
        assert!(
            tasks
                .enter(running, Phase::Running, checking, true)
                .is_none()
        );
        assert!(!tasks.finish(first, Completion::Failed, String::new(), vec![]));
        assert!(tasks.finish(running, Completion::Cancelled, String::new(), vec![]));
        assert!(!tasks.finish(running, Completion::Cancelled, String::new(), vec![]));
        assert_eq!(tasks.active().len(), 1);
        assert_eq!(
            tasks.history()[0].phase,
            Phase::Finished(Completion::Cancelled)
        );
    }

    #[test]
    fn every_transition_invalidates_the_previous_token() {
        let mut tasks = TestRegistry::default();
        let queued = tasks.begin(TaskKind::Export, Scope::Workspace, "export".into());
        assert_eq!(tasks.active()[0].phase, Phase::Queued);
        assert_eq!(tasks.active()[0].progress, Progress::Indeterminate);
        assert!(!tasks.active()[0].cancellable);
        assert!(!tasks.request_cancel(queued));

        let running = tasks
            .enter(
                queued,
                Phase::Running,
                Progress::Operation(TestOperation::Collect),
                true,
            )
            .expect("running");
        assert_eq!(running.id, queued.id);
        assert_ne!(running, queued);
        assert!(!tasks.report(queued, Progress::Label("stale")));
        assert!(!tasks.request_cancel(queued));
        assert!(!tasks.finish(queued, Completion::Failed, String::new(), vec![]));
        assert!(
            tasks
                .enter(queued, Phase::Running, Progress::Indeterminate, false)
                .is_none()
        );
        assert_eq!(
            tasks.active()[0].progress,
            Progress::Operation(TestOperation::Collect)
        );

        let waiting = tasks
            .enter(
                running,
                Phase::WaitingForConfirmation,
                Progress::Operation(TestOperation::Build),
                false,
            )
            .expect("waiting");
        assert_eq!(waiting.id, running.id);
        assert_ne!(waiting, running);
        assert!(!tasks.finish(running, Completion::Succeeded, String::new(), vec![]));
        assert!(tasks.finish(
            waiting,
            Completion::Succeeded,
            "done".into(),
            vec!["warning".into()]
        ));
        assert!(!tasks.report(waiting, Progress::Indeterminate));
        assert!(!tasks.request_cancel(waiting));
        assert!(!tasks.finish(waiting, Completion::Failed, String::new(), vec![]));
        assert!(tasks.active().is_empty());
        assert_eq!(tasks.history()[0].message, "done");
        assert_eq!(tasks.history()[0].warnings, ["warning"]);
        assert!(!tasks.history()[0].cancellable);
    }

    #[test]
    fn running_reports_only_changed_progress() {
        let mut tasks = TestRegistry::default();
        let queued = tasks.begin(TaskKind::Publish, Scope::Workspace, "publish".into());
        let running = tasks
            .enter(queued, Phase::Running, stage(1), true)
            .expect("running");
        assert!(!tasks.report(running, stage(1)));
        assert!(tasks.report(running, stage(2)));
        assert_eq!(tasks.active()[0].token, running);
        assert_eq!(tasks.active()[0].progress, stage(2));
    }

    #[test]
    fn waiting_keeps_the_id_and_history_evicts_only_finished_tasks() {
        let mut tasks = TestRegistry::default();
        let first = tasks.begin(TaskKind::Publish, Scope::Workspace, "first".into());
        let waiting = tasks
            .enter(
                first,
                Phase::WaitingForConfirmation,
                Progress::Indeterminate,
                false,
            )
            .expect("waiting");
        assert_eq!(waiting.id, first.id);
        assert!(!tasks.request_cancel(waiting));
        for index in 0..HISTORY_LIMIT + 1 {
            let other = tasks.begin(
                TaskKind::Import,
                Scope::Workspace,
                format!("finished {index}"),
            );
            assert!(tasks.finish(other, Completion::Succeeded, String::new(), vec![]));
        }
        assert_eq!(tasks.history().len(), HISTORY_LIMIT);
        assert_eq!(
            tasks.history().front().expect("newest").title,
            "finished 24"
        );
        assert_eq!(tasks.history().back().expect("oldest").title, "finished 1");
        assert_eq!(tasks.active().len(), 1);
        assert_eq!(tasks.active()[0].token, waiting);
    }

    #[test]
    fn dismiss_and_clear_only_remove_completed_history() {
        let mut tasks = TestRegistry::default();
        let active = tasks.begin(TaskKind::Export, Scope::Workspace, "active".into());
        let first = tasks.begin(TaskKind::Sync, Scope::Workspace, "first".into());
        let second = tasks.begin(TaskKind::Publish, Scope::Workspace, "second".into());
        assert!(tasks.finish(first, Completion::Succeeded, String::new(), vec![]));
        assert!(tasks.finish(second, Completion::Failed, "err".into(), vec![]));

        // Active task cannot be dismissed via history removal.
        assert!(!tasks.dismiss(active.id));
        assert_eq!(tasks.active().len(), 1);

        // Dismiss single completed task.
        assert!(tasks.dismiss(first.id));
        assert!(!tasks.dismiss(first.id));
        assert_eq!(tasks.history().len(), 1);
        assert_eq!(tasks.history()[0].token.id, second.id);

        // Clear remaining history leaves active task intact.
        assert_eq!(tasks.clear_history(), 1);
        assert!(tasks.history().is_empty());
        assert_eq!(tasks.active().len(), 1);
    }

    #[test]
    fn task_actor_defaults_granularity_and_explicit_provenance_work() {
        assert_eq!(
            TaskActor::default_for_kind(TaskKind::Format),
            TaskActor::Formatter
        );
        assert_eq!(
            TaskActor::default_for_kind(TaskKind::Export),
            TaskActor::Exporter
        );
        assert_eq!(
            TaskActor::default_for_kind(TaskKind::Publish),
            TaskActor::Publisher
        );
        assert_eq!(
            TaskActor::default_for_kind(TaskKind::Sync),
            TaskActor::Backup
        );
        assert_eq!(
            TaskActor::default_for_kind(TaskKind::Import),
            TaskActor::Media
        );
        assert_eq!(
            TaskActor::default_for_kind(TaskKind::Agent),
            TaskActor::Agent(None)
        );
        assert_eq!(
            TaskActor::default_for_kind(TaskKind::Check),
            TaskActor::Core
        );

        assert!(TaskKind::Export.is_long_running());
        assert!(TaskKind::Sync.is_long_running());
        assert!(TaskKind::Import.is_long_running());
        assert!(TaskKind::Agent.is_long_running());
        assert!(!TaskKind::Save.is_long_running());
        assert!(!TaskKind::Format.is_long_running());
        assert!(!TaskKind::Open.is_long_running());

        let mut tasks = TestRegistry::default();
        let active = tasks.begin_with_actor(
            TaskKind::Agent,
            Scope::Workspace,
            TaskActor::Agent(Some("antigravity".to_owned())),
            "Refactor chapter".into(),
        );
        assert_eq!(
            tasks.active()[0].actor,
            TaskActor::Agent(Some("antigravity".to_owned()))
        );
        let done = tasks.record_finished_with_actor(
            TaskKind::Format,
            Scope::Workspace,
            TaskActor::Formatter,
            "Format intro.md".into(),
            Completion::Succeeded,
            "Formatted".into(),
            vec![],
        );
        assert_eq!(tasks.history()[0].token.id, done.id);
        assert_eq!(tasks.history()[0].actor, TaskActor::Formatter);
        assert_eq!(tasks.active()[0].token.id, active.id);
    }
}
