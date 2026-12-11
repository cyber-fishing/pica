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
