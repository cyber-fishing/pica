//! In-memory task lifecycle. State, progress and generation checks are plain Rust.

use std::collections::VecDeque;

use pica_workspace::DocumentId;

use super::work::{Operation, WorkStatus};

const HISTORY_LIMIT: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TaskId(pub(crate) u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TaskToken {
    pub(crate) id: TaskId,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskKind {
    Export,
    SiteExport,
    Publish,
    Import,
    Search,
    Check,
    Index,
    Git,
    Open,
    Save,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Workspace,
    Plugin(&'static str),
    Document(DocumentId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Progress {
    #[default]
    Indeterminate,
    Label(&'static str),
    Count {
        label: &'static str,
        done: usize,
        total: usize,
    },
    Operation(Operation),
    Stage {
        label: &'static str,
        step: u8,
        total: u8,
        status: WorkStatus,
    },
    Import {
        file: String,
        files_done: usize,
        files_total: usize,
        bytes_done: u64,
        bytes_total: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Completion {
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Queued,
    Running,
    WaitingForConfirmation,
    Cancelling,
    Finished(Completion),
}

#[derive(Clone, Debug)]
pub(crate) struct Task {
    pub(crate) token: TaskToken,
    pub(crate) kind: TaskKind,
    pub(crate) scope: Scope,
    pub(crate) title: String,
    pub(crate) phase: Phase,
    pub(crate) progress: Progress,
    pub(crate) cancellable: bool,
    pub(crate) message: String,
    pub(crate) warnings: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Registry {
    next: u64,
    active: Vec<Task>,
    historical: VecDeque<Task>,
}

impl Registry {
    pub(crate) fn active(&self) -> &[Task] {
        &self.active
    }

    pub(crate) fn history(&self) -> &VecDeque<Task> {
        &self.historical
    }

    pub(crate) fn begin(&mut self, kind: TaskKind, scope: Scope, title: String) -> TaskToken {
        let token = TaskToken {
            id: TaskId(self.next),
            generation: 0,
        };
        self.next += 1;
        self.active.push(Task {
            token,
            kind,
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

    fn current(&mut self, token: TaskToken) -> Option<&mut Task> {
        self.active.iter_mut().find(|task| task.token == token)
    }

    pub(crate) fn enter(
        &mut self,
        token: TaskToken,
        phase: Phase,
        progress: Progress,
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

    pub(crate) fn report(&mut self, token: TaskToken, progress: Progress) -> bool {
        let Some(entry) = self.current(token) else {
            return false;
        };
        if entry.phase != Phase::Running || entry.progress == progress {
            return false;
        }
        entry.progress = progress;
        true
    }

    pub(crate) fn request_cancel(&mut self, token: TaskToken) -> bool {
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

    pub(crate) fn finish(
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_worker_cancelling_does_not_change_another_and_only_finishes_once() {
        let mut tasks = Registry::default();
        let first = tasks.begin(TaskKind::Publish, Scope::Workspace, "first".into());
        let second = tasks.begin(TaskKind::Publish, Scope::Workspace, "second".into());
        let checking = Progress::Stage {
            label: "check",
            step: 1,
            total: 6,
            status: WorkStatus::default(),
        };
        let running = tasks
            .enter(first, Phase::Running, checking.clone(), true)
            .expect("begin");
        assert!(!tasks.report(first, checking.clone()));
        assert!(tasks.request_cancel(running));
        assert_eq!(tasks.active()[0].phase, Phase::Cancelling);
        assert_eq!(tasks.active()[1].token, second);
        assert!(!tasks.request_cancel(running));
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
    fn waiting_keeps_the_id_and_history_evicts_only_finished_tasks() {
        let mut tasks = Registry::default();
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
        for _ in 0..HISTORY_LIMIT + 1 {
            let other = tasks.begin(TaskKind::Import, Scope::Workspace, String::new());
            assert!(tasks.finish(other, Completion::Succeeded, String::new(), vec![]));
        }
        assert_eq!(tasks.history().len(), HISTORY_LIMIT);
        assert_eq!(tasks.active()[0].token, waiting);
    }
}
