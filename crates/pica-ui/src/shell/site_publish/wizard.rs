//! The publish wizard: choose a target, fill its settings form, preview the
//! saved files, review the exact changes and confirm. It is generic over
//! [`PublishTarget`](pica_publish::PublishTarget): everything target specific
//! comes from the target's schema, capabilities, preview and plan.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, Context, Entity, Window};
use pica_publish::{
    Cancellation, ConfigValues, Outcome, Preview, PublishError, PublishPlan, PublishService,
    Receipt, ReceiptNote,
};

use super::form::Form;
use crate::components;
use crate::github::links::is_site_link;
use crate::i18n;
use crate::task_center::work::{StepSink, WorkStatus};
use crate::task_center::{Completion, ResultAction, TaskCenter, TaskHandle};

/// What the wizard opens with.
pub(crate) struct Launch {
    /// The target kind to start at, or `None` to start by choosing one.
    pub kind: Option<String>,
    /// Remembered settings for `kind`; the target's defaults when `None`.
    /// They are restored through the target's schema before the form sees
    /// them, so a stored file can never pre-set a one-run or advanced choice.
    pub values: Option<ConfigValues>,
    /// Run the offline preview as soon as the form is shown.
    pub preview_now: bool,
}

/// Starts a target's own guided flow, with its kind.
pub(crate) type GuidedStart = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// What the wizard calls back into the workbench for.
#[derive(Clone)]
pub(crate) struct Hooks {
    pub(super) session: super::SiteSession,
    pub(super) tasks: Option<gpui::WeakEntity<TaskCenter>>,
    /// Starts a target's own guided flow, with its kind, once the wizard has
    /// closed.
    pub guided: GuidedStart,
    /// Refreshes whatever shows publish results after a publish.
    pub published: Rc<dyn Fn(&mut App)>,
}

pub(super) enum Step {
    Target,
    Settings,
    Preview(Box<Preview>),
    Plan(Arc<PublishPlan>),
    ConfirmReplace(Arc<PublishPlan>),
}

pub(super) struct Pending {
    pub(super) label: &'static str,
    pub(super) cancel: Cancellation,
    pub(super) status: WorkStatus,
}

pub(crate) struct PublishWizard {
    pub(super) service: PublishService,
    pub(super) hooks: Hooks,
    pub(super) kind: Option<String>,
    pub(super) form: Option<Form>,
    pub(super) step: Step,
    pub(super) pending: Option<Pending>,
    pub(super) failed_step: Option<(&'static str, WorkStatus)>,
    pub(super) error: Option<PublishError>,
    cleanup: gpui::BackgroundExecutor,
    pub(super) remembered: bool,
    pub(super) disclosed: [usize; 4],
}

impl PublishWizard {
    pub(crate) fn new(
        service: PublishService,
        launch: Launch,
        hooks: Hooks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut wizard = Self {
            service,
            hooks,
            kind: None,
            form: None,
            step: Step::Target,
            pending: None,
            failed_step: None,
            error: None,
            cleanup: cx.background_executor().clone(),
            remembered: launch.values.is_some(),
            disclosed: [0; 4],
        };
        if let Some(kind) = launch.kind {
            wizard.choose(&kind, launch.values, window, cx);
            if launch.preview_now && wizard.kind.is_some() && wizard.error.is_none() {
                wizard.preview(window, cx);
            }
        }
        wizard
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Picks a target. A guided target closes the wizard and starts its flow.
    /// Remembered `values` that no longer fit the target's form are dropped
    /// for its defaults, with the reason shown.
    pub(super) fn choose(
        &mut self,
        kind: &str,
        values: Option<ConfigValues>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.hooks.session.active() {
            return;
        }
        let Some(target) = self.service.registry().get(kind).cloned() else {
            return;
        };
        if target.capabilities().guided_flow {
            components::close_dialog(window, cx);
            (self.hooks.guided)(kind, window, cx);
            return;
        }
        let restored = values.map(|stored| self.service.registry().restore(kind, &stored));
        let values = match restored {
            Some(Ok(restored)) => restored.values,
            Some(Err(error)) => {
                self.remembered = false;
                self.error = Some(error);
                target.defaults(self.service.context())
            }
            None => target.defaults(self.service.context()),
        };
        self.form = Some(Form::new(&target.schema(), &values, window, cx));
        self.kind = Some(kind.to_owned());
        self.set_step(Step::Settings);
    }

    pub(super) fn set_step(&mut self, step: Step) {
        let previous = std::mem::replace(&mut self.step, step);
        if matches!(previous, Step::Plan(_) | Step::ConfirmReplace(_)) {
            // A plan holds a private build; release it off the UI thread.
            self.cleanup.spawn(async move { drop(previous) }).detach();
        }
    }

    pub(super) fn cancel(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel.cancel();
        }
    }

    pub(super) fn offline_preview(&self) -> bool {
        self.kind
            .as_deref()
            .and_then(|kind| self.service.registry().get(kind))
            .is_some_and(|target| target.capabilities().offline_preview)
    }

    pub(super) fn current_values(&self, cx: &App) -> ConfigValues {
        self.form
            .as_ref()
            .map(|form| form.values(cx))
            .unwrap_or_default()
    }

    pub(super) fn preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_with_notice(None, window, cx);
    }

    pub(super) fn preview_with_notice(
        &mut self,
        notice: Option<PublishError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = self.kind.clone() else {
            return;
        };
        let (service, values) = (self.service.clone(), self.current_values(cx));
        self.start(
            "site_publish.reading",
            window,
            cx,
            move |cancel, progress| {
                service.preview(&kind, &values, cancel, &StepSink(progress.clone()))
            },
            move |this, preview, task, _, cx| {
                complete_step(task, cx);
                this.set_step(Step::Preview(Box::new(preview)));
                this.error = notice;
            },
        );
    }

    pub(super) fn compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.kind.clone() else {
            return;
        };
        let values = match &self.step {
            Step::Preview(preview) => preview.values.clone(),
            _ => self.current_values(cx),
        };
        let service = self.service.clone();
        self.start(
            "site_publish.comparing",
            window,
            cx,
            move |cancel, progress| {
                service.plan(&kind, &values, cancel, &StepSink(progress.clone()))
            },
            |this, plan, task, _, cx| {
                complete_step(task, cx);
                this.set_step(Step::Plan(Arc::new(plan)));
            },
        );
    }

    pub(super) fn publish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let plan = match &self.step {
            Step::Plan(plan) if plan.replaces_history => {
                self.set_step(Step::ConfirmReplace(Arc::clone(plan)));
                cx.notify();
                return;
            }
            Step::Plan(plan) | Step::ConfirmReplace(plan) => Arc::clone(plan),
            _ => return,
        };
        let service = self.service.clone();
        self.start(
            "site_publish.pushing",
            window,
            cx,
            move |cancel, progress| service.publish(&plan, cancel, &StepSink(progress.clone())),
            |this, receipt, task, window, cx| this.published(receipt, task, window, cx),
        );
    }

    fn published(
        &mut self,
        receipt: Receipt,
        task: Option<TaskHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.hooks.published)(cx);
        if let Some(task) = task {
            let message = if receipt.outcome == Outcome::NothingToPublish {
                i18n::tr("site_publish.up_to_date").to_string()
            } else {
                String::new()
            };
            let warnings = receipt
                .notes
                .contains(&ReceiptNote::NotRemembered)
                .then(|| i18n::tr("site_publish.save_failed").to_string())
                .into_iter()
                .collect();
            let action = receipt
                .url
                .filter(|url| is_site_link(url))
                .map(|url| ResultAction::new("site_publish.open", move |_, cx| cx.open_url(&url)));
            task.finish(Completion::Succeeded, message, warnings, action, cx);
        }
        components::close_dialog(window, cx);
    }
}

fn complete_step(task: Option<TaskHandle>, cx: &mut App) {
    if let Some(task) = task {
        task.finish(Completion::Succeeded, String::new(), Vec::new(), None, cx);
    }
}

impl Drop for PublishWizard {
    fn drop(&mut self) {
        self.cancel();
        self.set_step(Step::Target);
    }
}

pub(super) fn entity_of(
    service: PublishService,
    launch: Launch,
    hooks: Hooks,
    window: &mut Window,
    cx: &mut App,
) -> Entity<PublishWizard> {
    cx.new(|cx| PublishWizard::new(service, launch, hooks, window, cx))
}
