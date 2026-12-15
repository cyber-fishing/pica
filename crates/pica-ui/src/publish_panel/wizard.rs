use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pica_publish::{
    Cancellation, ConfigValues, FailureKind, GITHUB_PAGES_KIND, Outcome, Preview, ProgressSink,
    PublishError, PublishPlan, PublishService, Receipt, Step,
};
use rune::task::spawn;
use rune::{TextEdit, Tx, Waker};
use rune_kit::CopyButtonState;

use crate::async_slot::{TaskSlot, WakerSlot, lock_mutex as lock_or_recover};
use crate::i18n;

use super::form::SchemaFormState;
use super::format::{PublishHostAction, PublishNotice, PublishNoticeKind, format_step_progress};
use super::is_site_link;

// ---------------------------------------------------------------------------
// 5-Step Schema-Driven Publish Wizard (`PublishWizardState`)
// ---------------------------------------------------------------------------

/// How the wizard should open.
#[derive(Clone, Debug, Default)]
pub(crate) struct WizardLaunch {
    pub kind: Option<String>,
    pub values: Option<ConfigValues>,
    pub preview_now: bool,
}

/// The 5 logical steps of [`PublishWizardState`].
pub(crate) enum WizardStep {
    /// Step 1: pick a target (`GIT_REMOTE_KIND` or guided handoff to `GITHUB_PAGES_KIND`).
    SelectTarget,
    /// Step 2: schema-driven form (`Text`, `Url`, `Secret`, `Choice`, `Flag`).
    ConfigureForm,
    /// Step 3: offline preview (pages/assets/hidden/unmatched/issues + "Manage…" visibility).
    OfflinePreview(Box<Preview>),
    /// Step 4: read-only plan showing destination & remote diff summary before writing.
    ReviewPlan {
        plan: Arc<PublishPlan>,
        confirm_replace: bool,
    },
    /// Step 5: confirmed publish finished with receipt & live URL.
    Completed(Box<Receipt>),
}

pub(super) struct SharedProgress {
    step: Mutex<Option<Step>>,
    started: Instant,
    waker: WakerSlot,
}

impl SharedProgress {
    fn new(waker: WakerSlot) -> Arc<Self> {
        Arc::new(Self {
            step: Mutex::new(None),
            started: Instant::now(),
            waker,
        })
    }

    pub(super) fn snapshot(&self) -> (String, Option<f32>) {
        let elapsed = self.started.elapsed().as_secs();
        let (base, frac) = lock_or_recover(&self.step)
            .map(format_step_progress)
            .unwrap_or_else(|| (String::new(), None));
        if elapsed >= 2 {
            let elapsed_str = i18n::tr_fmt!("publish_progress.elapsed", seconds => elapsed);
            let detail = if base.is_empty() {
                elapsed_str
            } else {
                format!("{base} · {elapsed_str}")
            };
            (detail, frac)
        } else {
            (base, frac)
        }
    }
}

impl ProgressSink for SharedProgress {
    fn report(&self, step: Step) {
        *lock_or_recover(&self.step) = Some(step);
        self.waker.wake();
    }
}

pub(super) struct PendingWork {
    pub(super) label_key: &'static str,
    pub(super) cancel: Cancellation,
    pub(super) progress: Arc<SharedProgress>,
}

#[allow(clippy::enum_variant_names)]
pub(super) enum WizardEvent {
    PreviewFinished {
        notice: Option<PublishError>,
        result: Result<Box<Preview>, PublishError>,
    },
    PlanFinished {
        result: Result<Box<PublishPlan>, PublishError>,
    },
    PublishFinished {
        kind: String,
        result: Result<Box<Receipt>, PublishError>,
    },
}

/// 5-step schema-driven Publish Wizard state with busy close-guard & cancellation.
pub(crate) struct PublishWizardState {
    pub(super) service: Option<PublishService>,
    pub(super) open: bool,
    pub(super) kind: Option<String>,
    pub(super) form: Option<SchemaFormState>,
    pub(super) step: WizardStep,
    pub(super) remembered: bool,
    pub(super) pending: Option<PendingWork>,
    pub(super) error: Option<PublishError>,
    pub(super) disclosed: [usize; 4],
    pub(super) fallback_edit: TextEdit,
    pub(super) auth_copy_btn: CopyButtonState,
    pub(super) url_copy_btn: CopyButtonState,
    pub(super) waker: WakerSlot,
    pub(super) work_task: TaskSlot<WizardEvent>,
    pub(super) actions: Vec<PublishHostAction>,
    pub(super) notices: Vec<PublishNotice>,
}

impl Default for PublishWizardState {
    fn default() -> Self {
        Self::new()
    }
}

impl PublishWizardState {
    /// Creates a closed wizard state.
    #[must_use]
    pub(crate) fn new() -> Self {
        let waker = WakerSlot::new();
        Self {
            service: None,
            open: false,
            kind: None,
            form: None,
            step: WizardStep::SelectTarget,
            remembered: false,
            pending: None,
            error: None,
            disclosed: [0; 4],
            fallback_edit: TextEdit::default(),
            auth_copy_btn: CopyButtonState::new(),
            url_copy_btn: CopyButtonState::new(),
            work_task: TaskSlot::with_waker(waker.clone()),
            waker,
            actions: Vec::new(),
            notices: Vec::new(),
        }
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.waker.install(waker);
    }

    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// True while preview, plan, or publish is running on a background thread.
    #[must_use]
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Busy close-guard: returns `false` while background work is in flight.
    #[must_use]
    pub(crate) fn can_close(&self) -> bool {
        !self.is_busy()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn step(&self) -> &WizardStep {
        &self.step
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn form_mut(&mut self) -> Option<&mut SchemaFormState> {
        self.form.as_mut()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn error(&self) -> Option<&PublishError> {
        self.error.as_ref()
    }

    pub(crate) fn take_actions(&mut self) -> Vec<PublishHostAction> {
        std::mem::take(&mut self.actions)
    }

    pub(crate) fn take_notices(&mut self) -> Vec<PublishNotice> {
        std::mem::take(&mut self.notices)
    }

    /// Opens the wizard against `service` using `launch`.
    /// Guided targets (`GITHUB_PAGES_KIND`) immediately hand off via [`PublishHostAction::LaunchGitHubDocsSite`].
    pub(crate) fn open(&mut self, service: PublishService, launch: WizardLaunch) {
        self.cancel_work();
        self.set_step(WizardStep::SelectTarget);
        self.service = Some(service);
        self.kind = None;
        self.form = None;
        self.error = None;
        self.remembered = launch.values.is_some();
        self.disclosed = [0; 4];
        self.open = true;

        if let Some(kind) = launch.kind {
            self.choose_target(&kind, launch.values);
            if self.open && launch.preview_now && self.kind.is_some() && self.error.is_none() {
                self.start_preview(None);
            }
        }
    }

    /// Attempts to close the wizard; blocked while [`Self::is_busy`] is true (busy close-guard).
    pub(crate) fn request_close(&mut self) -> bool {
        if !self.can_close() {
            return false;
        }
        self.force_close();
        true
    }

    /// Cancels any active operation and closes the wizard (used by Cancel button or plugin teardown).
    pub(crate) fn cancel_and_close(&mut self) {
        self.cancel_work();
        self.force_close();
    }

    fn force_close(&mut self) {
        self.open = false;
        self.error = None;
        self.disclosed = [0; 4];
        self.set_step(WizardStep::SelectTarget);
    }

    /// Cancels in-flight preview/plan/publish work without closing the wizard.
    pub(crate) fn cancel_work(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel.cancel();
            self.work_task.cancel();
        }
    }

    /// Step 1 -> Step 2 (or guided flow handoff for `GITHUB_PAGES_KIND`).
    pub(crate) fn choose_target(&mut self, kind: &str, stored: Option<ConfigValues>) {
        let Some(service) = self.service.as_ref() else {
            return;
        };
        let Some(target) = service.registry().get(kind).cloned() else {
            self.error = Some(PublishError::UnknownTarget(kind.to_owned()));
            return;
        };
        if target.capabilities().guided_flow {
            self.force_close();
            if kind == GITHUB_PAGES_KIND {
                self.actions.push(PublishHostAction::LaunchGitHubDocsSite);
            }
            return;
        }
        self.error = None;
        let values = match stored.map(|s| service.registry().restore(kind, &s)) {
            Some(Ok(restored)) => restored.values,
            Some(Err(err)) => {
                self.remembered = false;
                self.error = Some(err);
                target.defaults(service.context())
            }
            None => target.defaults(service.context()),
        };
        self.form = Some(SchemaFormState::new(&target.schema(), &values));
        self.kind = Some(kind.to_owned());
        self.disclosed = [0; 4];
        self.set_step(WizardStep::ConfigureForm);
    }

    /// Step 2 -> Step 3: validates schema + secrets, then runs offline preview off-thread.
    pub(crate) fn start_preview(&mut self, notice: Option<PublishError>) {
        let (Some(service), Some(kind)) = (self.service.clone(), self.kind.clone()) else {
            return;
        };
        let values = match self.prepare_form_submission() {
            Ok(values) => values,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        let (cancel, progress) = self.begin_pending("site_publish.reading");
        if !self.work_task.spawn("publish-wizard-preview", move || {
            let result = service
                .preview(&kind, &values, &cancel, progress.as_ref())
                .map(Box::new);
            WizardEvent::PreviewFinished { notice, result }
        }) {
            self.pending = None;
            self.error = Some(PublishError::Temporary(std::io::Error::other(
                "could not start background preview task",
            )));
        }
    }

    /// Step 3 (or Step 2 without offline preview) -> Step 4: read-only remote plan.
    pub(crate) fn start_plan(&mut self) {
        let (Some(service), Some(kind)) = (self.service.clone(), self.kind.clone()) else {
            return;
        };
        let values = match &self.step {
            WizardStep::OfflinePreview(preview) => preview.values.clone(),
            _ => match self.prepare_form_submission() {
                Ok(values) => values,
                Err(err) => {
                    self.error = Some(err);
                    return;
                }
            },
        };
        let (cancel, progress) = self.begin_pending("site_publish.comparing");
        if !self.work_task.spawn("publish-wizard-plan", move || {
            let result = service
                .plan(&kind, &values, &cancel, progress.as_ref())
                .map(Box::new);
            WizardEvent::PlanFinished { result }
        }) {
            self.pending = None;
            self.error = Some(PublishError::Temporary(std::io::Error::other(
                "could not start background plan task",
            )));
        }
    }

    /// Step 4 -> Step 5: confirms replacement if needed, then runs `PublishService::publish`.
    pub(crate) fn confirm_publish(&mut self) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let plan = match &mut self.step {
            WizardStep::ReviewPlan {
                plan,
                confirm_replace,
            } => {
                if plan.changes.is_empty() {
                    return;
                }
                if plan.replaces_history && !*confirm_replace {
                    *confirm_replace = true;
                    return;
                }
                Arc::clone(plan)
            }
            _ => return,
        };
        let kind = plan.kind.to_owned();
        let (cancel, progress) = self.begin_pending("site_publish.pushing");
        if !self.work_task.spawn("publish-wizard-publish", move || {
            let result = service
                .publish(&plan, &cancel, progress.as_ref())
                .map(Box::new);
            WizardEvent::PublishFinished { kind, result }
        }) {
            self.pending = None;
            self.error = Some(PublishError::Temporary(std::io::Error::other(
                "could not start background publish task",
            )));
        }
    }

    fn prepare_form_submission(&self) -> Result<ConfigValues, PublishError> {
        let Some(form) = self.form.as_ref() else {
            return Ok(ConfigValues::new());
        };
        Ok(form.validate()?)
    }

    fn begin_pending(&mut self, label_key: &'static str) -> (Cancellation, Arc<SharedProgress>) {
        self.cancel_work();
        self.error = None;
        let cancel = Cancellation::new();
        let progress = SharedProgress::new(self.waker.clone());
        self.pending = Some(PendingWork {
            label_key,
            cancel: cancel.clone(),
            progress: Arc::clone(&progress),
        });
        (cancel, progress)
    }

    pub(super) fn set_step(&mut self, next: WizardStep) {
        let prev = std::mem::replace(&mut self.step, next);
        if matches!(prev, WizardStep::ReviewPlan { .. }) {
            let _ = spawn("publish-plan-cleanup".to_owned(), move || drop(prev));
        }
    }

    pub(super) fn offline_preview_supported(&self) -> bool {
        let (Some(service), Some(kind)) = (&self.service, self.kind.as_deref()) else {
            return false;
        };
        service
            .registry()
            .get(kind)
            .is_some_and(|t| t.capabilities().offline_preview)
    }

    pub(super) fn auth_command(&self) -> Option<String> {
        if self.error.as_ref()?.kind() != FailureKind::NeedsAuthentication {
            return None;
        }
        let values = match &self.step {
            WizardStep::ReviewPlan { plan, .. } => &plan.values,
            WizardStep::OfflinePreview(preview) => &preview.values,
            _ => return None,
        };
        let target = self
            .service
            .as_ref()?
            .registry()
            .get(self.kind.as_deref()?)?;
        target.sign_in_command(values)
    }

    pub(super) fn field_edit_mut(&mut self, key: &'static str) -> &mut TextEdit {
        if let Some(form) = self.form.as_mut()
            && let Some(edit) = form.edit_mut(key)
        {
            return edit;
        }
        &mut self.fallback_edit
    }

    /// Polls background wizard outcomes and transient copy/progress timers.
    pub(crate) fn poll(&mut self, now: f64, tx: Option<&mut Tx>) -> bool {
        let mut changed = false;
        if self.auth_copy_btn.poll(now) {
            changed = true;
        }
        if self.url_copy_btn.poll(now) {
            changed = true;
        }
        if let Some(event) = self.work_task.poll() {
            self.apply_event(event);
            changed = true;
        }
        if self.pending.is_some()
            && let Some(tx) = tx
        {
            tx.wake_after(Duration::from_secs(1));
        }
        changed
    }

    fn apply_event(&mut self, event: WizardEvent) {
        if self.pending.is_none() {
            return;
        }
        self.pending = None;
        match event {
            WizardEvent::PreviewFinished { notice, result } => match result {
                Ok(preview) => {
                    self.disclosed = [0; 4];
                    self.set_step(WizardStep::OfflinePreview(preview));
                    self.error = notice;
                }
                Err(PublishError::Cancelled) => {}
                Err(err) => self.error = Some(err),
            },
            WizardEvent::PlanFinished { result } => match result {
                Ok(plan) => {
                    self.disclosed = [0; 4];
                    self.error = None;
                    self.set_step(WizardStep::ReviewPlan {
                        plan: Arc::from(plan),
                        confirm_replace: false,
                    });
                }
                Err(PublishError::Cancelled) => {}
                Err(err) => self.handle_step_error(err),
            },
            WizardEvent::PublishFinished { kind, result } => match result {
                Ok(receipt) => {
                    self.error = None;
                    if let Some(form) = self.form.as_mut() {
                        form.clear_one_shots();
                    }
                    let valid_url = receipt.url.clone().filter(|u| is_site_link(u));
                    let msg = if receipt.outcome == Outcome::NothingToPublish {
                        i18n::tr("site_publish.up_to_date")
                    } else if receipt.not_remembered {
                        i18n::tr("site_publish.save_failed")
                    } else {
                        valid_url
                            .clone()
                            .unwrap_or_else(|| i18n::tr("tasks.succeeded"))
                    };
                    self.notices.push(PublishNotice {
                        kind: if receipt.not_remembered {
                            PublishNoticeKind::Warning
                        } else {
                            PublishNoticeKind::Success
                        },
                        message: msg,
                        action: valid_url.clone(),
                    });
                    self.actions.push(PublishHostAction::TargetPublished {
                        kind,
                        url: valid_url,
                    });
                    self.set_step(WizardStep::Completed(receipt));
                }
                Err(PublishError::Cancelled) => {}
                Err(err) => self.handle_step_error(err),
            },
        }
    }

    fn handle_step_error(&mut self, error: PublishError) {
        match error.kind() {
            FailureKind::NeedsPreview if self.offline_preview_supported() => {
                self.set_step(WizardStep::ConfigureForm);
                self.start_preview(Some(error));
            }
            FailureKind::Rejected => {
                if let Some(form) = self.form.as_mut() {
                    form.clear_one_shots();
                }
                self.set_step(WizardStep::ConfigureForm);
                self.error = Some(error);
            }
            _ => self.error = Some(error),
        }
    }

    // -----------------------------------------------------------------------
    // Desktop UI rendering
    // -----------------------------------------------------------------------
}
