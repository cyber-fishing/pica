//! Workbench task lifecycle and status-bar indicator.

mod model;
pub(crate) mod scan;
mod view;
pub(crate) mod work;

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{App, Context, Entity, FocusHandle, WeakEntity, Window};

pub(crate) use model::{Completion, Phase, Progress, Scope, TaskKind};
use model::{Registry, TaskId, TaskToken};

type Cancel = Box<dyn Fn()>;
type ResultCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type ResultAvailability = Rc<dyn Fn(&App) -> bool>;

#[derive(Clone)]
pub(crate) struct ResultAction {
    pub(crate) label: &'static str,
    pub(crate) run: ResultCallback,
    availability: Option<ResultAvailability>,
}

impl ResultAction {
    pub(crate) fn new(label: &'static str, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            label,
            run: Rc::new(run),
            availability: None,
        }
    }

    pub(crate) fn requiring(mut self, available: impl Fn(&App) -> bool + 'static) -> Self {
        self.availability = Some(Rc::new(available));
        self
    }

    fn available(&self, cx: &App) -> bool {
        self.availability.as_ref().is_none_or(|check| check(cx))
    }

    pub(crate) fn reveal(path: PathBuf) -> Self {
        Self::new("export.reveal", move |_, cx| cx.reveal_path(&path))
    }
}

pub(crate) struct TaskCenter {
    focus: FocusHandle,
    list: Option<Entity<view::TaskList>>,
    new_results: bool,
    tasks: Registry,
    cancellations: HashMap<TaskId, Cancel>,
    results: HashMap<TaskId, Vec<ResultAction>>,
}

impl Drop for TaskCenter {
    fn drop(&mut self) {
        for cancel in self.cancellations.values() {
            cancel();
        }
    }
}

#[derive(Clone)]
pub(crate) struct TaskHandle {
    center: WeakEntity<TaskCenter>,
    token: TaskToken,
}

impl TaskCenter {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            list: None,
            new_results: false,
            tasks: Registry::default(),
            cancellations: HashMap::new(),
            results: HashMap::new(),
        }
    }

    pub(crate) fn has_active(&self, kind: TaskKind, scope: Scope) -> bool {
        self.tasks
            .active()
            .iter()
            .any(|task| task.kind == kind && task.scope == scope)
    }

    /// Retires work owned by a disabled feature. Running workers report their
    /// own terminal result after cancellation. Confirmation rows have no worker.
    pub(crate) fn retire_scope(&mut self, kind: TaskKind, scope: Scope, cx: &mut Context<Self>) {
        self.retire_matching(scope, Some(kind), cx);
    }

    pub(crate) fn retire_plugin(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.retire_matching(Scope::Plugin(id), None, cx);
    }

    fn retire_matching(&mut self, scope: Scope, kind: Option<TaskKind>, cx: &mut Context<Self>) {
        let tasks: Vec<_> = self
            .tasks
            .active()
            .iter()
            .filter(|task| task.scope == scope && kind.is_none_or(|kind| task.kind == kind))
            .map(|task| (task.token, task.phase))
            .collect();
        for (token, phase) in tasks {
            if phase == Phase::WaitingForConfirmation {
                self.finish(
                    token,
                    Completion::Cancelled,
                    String::new(),
                    Vec::new(),
                    None,
                    cx,
                );
            } else {
                self.cancel(token, cx);
            }
        }
    }

    pub(crate) fn begin(
        &mut self,
        kind: TaskKind,
        scope: Scope,
        title: String,
        cx: &mut Context<Self>,
    ) -> TaskHandle {
        let token = self.tasks.begin(kind, scope, title);
        cx.notify();
        TaskHandle {
            center: cx.weak_entity(),
            token,
        }
    }

    fn finish(
        &mut self,
        token: TaskToken,
        outcome: Completion,
        message: String,
        warnings: Vec<String>,
        actions: impl IntoIterator<Item = ResultAction>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.tasks.finish(token, outcome, message, warnings) {
            return false;
        }
        self.cancellations.remove(&token.id);
        let attention = self.tasks.history().front().is_some_and(|completed| {
            outcome == Completion::Failed
                || matches!(
                    completed.kind,
                    TaskKind::Export | TaskKind::SiteExport | TaskKind::Publish | TaskKind::Import
                )
        });
        self.new_results |= self.list.is_none() && attention;
        let actions: Vec<_> = actions.into_iter().collect();
        if !actions.is_empty() {
            self.results.insert(token.id, actions);
        }
        self.results
            .retain(|id, _| self.tasks.history().iter().any(|task| task.token.id == *id));
        cx.notify();
        true
    }

    fn cancel(&mut self, token: TaskToken, cx: &mut Context<Self>) {
        if self.tasks.request_cancel(token)
            && let Some(cancel) = self.cancellations.remove(&token.id)
        {
            cancel();
            cx.notify();
        }
    }
}

impl TaskHandle {
    pub(crate) fn start(
        center: Option<Entity<TaskCenter>>,
        kind: TaskKind,
        scope: Scope,
        title: String,
        progress: Progress,
        cancel: impl Fn() + 'static,
        cx: &mut App,
    ) -> Option<Self> {
        let mut task = center?.update(cx, |center, cx| center.begin(kind, scope, title, cx));
        task.enter(Phase::Running, progress, Some(Box::new(cancel)), cx);
        Some(task)
    }

    pub(crate) fn finish_simple(self, outcome: Completion, message: String, cx: &mut App) {
        self.finish(outcome, message, Vec::new(), None, cx);
    }

    pub(crate) fn cancel(&self, cx: &mut App) {
        let _ = self
            .center
            .update(cx, |center, cx| center.cancel(self.token, cx));
    }

    pub(crate) fn enter(
        &mut self,
        phase: Phase,
        progress: Progress,
        cancel: Option<Cancel>,
        cx: &mut App,
    ) -> bool {
        self.center
            .update(cx, |center, cx| {
                let Some(token) = center
                    .tasks
                    .enter(self.token, phase, progress, cancel.is_some())
                else {
                    return false;
                };
                center.cancellations.remove(&token.id);
                if let Some(cancel) = cancel {
                    center.cancellations.insert(token.id, cancel);
                }
                self.token = token;
                cx.notify();
                true
            })
            .unwrap_or(false)
    }

    pub(crate) fn report(&self, progress: Progress, cx: &mut App) {
        let _ = self.center.update(cx, |center, cx| {
            if center.tasks.report(self.token, progress) {
                cx.notify();
            }
        });
    }

    pub(crate) fn is_cancelling(&self, cx: &App) -> bool {
        self.center.upgrade().is_some_and(|center| {
            center
                .read(cx)
                .tasks
                .active()
                .iter()
                .any(|task| task.token == self.token && task.phase == Phase::Cancelling)
        })
    }

    pub(crate) fn finish(
        self,
        outcome: Completion,
        message: String,
        warnings: Vec<String>,
        actions: impl IntoIterator<Item = ResultAction>,
        cx: &mut App,
    ) -> bool {
        self.center
            .update(cx, |center, cx| {
                center.finish(self.token, outcome, message, warnings, actions, cx)
            })
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext, px, size};
    use std::cell::Cell;

    use crate::components::TestWindowExt as _;

    #[gpui::test]
    fn cancelling_an_import_leaves_a_publish_waiting_for_confirmation(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::init(cx);
            crate::theme::Theme::dark().install(cx);
        });
        let center = cx.new(TaskCenter::new);
        let entity = center.clone();
        let (_, visual) = cx
            .add_window_view(move |window, cx| crate::components::window_root(entity, window, cx));
        visual.simulate_resize(size(px(520.0), px(500.0)));
        let cancelled = Rc::new(Cell::new(0));
        let mut publish = center.update(visual, |center, cx| {
            center.begin(TaskKind::Publish, Scope::Workspace, "笔记 🙂".into(), cx)
        });
        let mut import = center.update(visual, |center, cx| {
            center.begin(TaskKind::Import, Scope::Workspace, "媒体".into(), cx)
        });
        visual.update(|_, cx| {
            assert!(publish.enter(
                Phase::WaitingForConfirmation,
                Progress::Indeterminate,
                None,
                cx
            ));
            let cancel = cancelled.clone();
            let progress = Progress::Import {
                file: "录音.wav".into(),
                files_done: 1,
                files_total: 2,
                bytes_done: 768,
                bytes_total: 1024,
            };
            assert!(import.enter(
                Phase::Running,
                progress,
                Some(Box::new(move || cancel.set(cancel.get() + 1))),
                cx
            ));
        });
        visual.run_until_parked();
        let focus = center.read_with(visual, |center, _| center.focus.clone());
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.focus(&focus, cx);
            window.draw(cx).clear(cx);
            assert!(focus.is_focused(window));
        });
        let keystroke = Keystroke::parse("enter").expect("key");
        visual.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        visual.simulate_event(KeyUpEvent { keystroke });
        visual.run_until_parked();
        assert!(center.read_with(visual, |center, _| center.list.is_some()));
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.click(("task-cancel", import.token.id.0), cx);
        });
        center.update(visual, |center, cx| {
            center.cancel(import.token, cx);
            assert_eq!(cancelled.get(), 1);
            assert_eq!(center.tasks.active()[0].token, publish.token);
            assert_eq!(
                center.tasks.active()[0].phase,
                Phase::WaitingForConfirmation
            );
            assert_eq!(center.tasks.active()[1].phase, Phase::Cancelling);
        });
        visual.update(|_, cx| {
            assert!(import.finish(
                Completion::Cancelled,
                "已保留完成的文件".into(),
                Vec::new(),
                None,
                cx
            ));
        });
        center.read_with(visual, |center, _| {
            assert_eq!(center.tasks.active().len(), 1);
            assert_eq!(center.tasks.history().len(), 1);
            assert_eq!(
                center.tasks.history()[0].phase,
                Phase::Finished(Completion::Cancelled)
            );
        });
    }

    #[gpui::test]
    fn recent_failure_exposes_details_and_result_action(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::init(cx);
            crate::theme::Theme::light().install(cx);
        });
        let center = cx.new(TaskCenter::new);
        let entity = center.clone();
        let (_, visual) = cx
            .add_window_view(move |window, cx| crate::components::window_root(entity, window, cx));
        visual.simulate_resize(size(px(430.0), px(480.0)));
        let task = center.update(visual, |center, cx| {
            center.begin(TaskKind::Publish, Scope::Workspace, "Notes site".into(), cx)
        });
        let id = task.token.id.0;
        let retried = Rc::new(Cell::new(false));
        let error = "Could not publish. Check your repository access.";
        let warning = "The existing site is still available.";
        visual.update(|window, cx| {
            let called = retried.clone();
            assert!(task.finish(
                Completion::Failed,
                error.into(),
                vec![warning.into()],
                Some(ResultAction::new("tasks.retry", move |_, _| {
                    called.set(true)
                })),
                cx,
            ));
            window.draw(cx).clear(cx);
            window.click("task-center-button", cx);
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.find("task-center-recent").visible());
            assert!(window.find("task-center-close").visible());
            assert_eq!(window.find(("task-message", id)).label(), Some(error));
            assert!(window.find_all(("task-copy-details", id)).is_empty());
            window.click(("task-details-toggle", id), cx);
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.click(("task-copy-details", id), cx);
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(format!("{error}\n{warning}"))
            );
            window.click(("task-result", id), cx);
            assert!(retried.get());
        });
        let keystroke = Keystroke::parse("escape").expect("key");
        visual.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        visual.simulate_event(KeyUpEvent { keystroke });
        visual.run_until_parked();
        assert!(center.read_with(visual, |center, _| center.list.is_none()));
    }
}
