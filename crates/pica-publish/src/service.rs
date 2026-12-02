//! Running targets and remembering what happened.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use pica_export::ExportEnvironment;
use pica_git::GitConfig;
use pica_workspace::WorkspaceConfig;

use crate::cancel::Cancellation;
use crate::credentials::CredentialStore;
use crate::error::PublishError;
use crate::registry::Registry;
use crate::state::{LastResult, NoteMap, PublishState, StateError, StateStore, TargetId};
use crate::target::{
    Outcome, Preview, ProgressSink, PublishPlan, PublishTarget, Receipt, ReceiptNote, Run,
};
use crate::values::ConfigValues;

/// The workspace and the services targets use.
#[derive(Clone)]
pub struct PublishContext {
    /// The workspace folder.
    pub root: PathBuf,
    /// The settings the workspace was opened with.
    pub config: WorkspaceConfig,
    /// The export runtime the site is built with.
    pub environment: Arc<dyn ExportEnvironment>,
    /// How git runs, push command and timeouts included.
    pub git: GitConfig,
    /// Where targets keep secrets.
    pub credentials: Arc<dyn CredentialStore>,
}

/// Runs the registered targets against one workspace and keeps their state.
///
/// Every step checks the settings against the target's schema first, so a
/// target only ever sees values that fit its own form.
#[derive(Clone)]
pub struct PublishService {
    registry: Arc<Registry>,
    context: Arc<PublishContext>,
}

impl PublishService {
    /// A service over `registry` for the workspace of `context`.
    #[must_use]
    pub fn new(registry: Arc<Registry>, context: PublishContext) -> Self {
        Self {
            registry,
            context: Arc::new(context),
        }
    }

    /// The targets.
    #[must_use]
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The workspace and services.
    #[must_use]
    pub fn context(&self) -> &PublishContext {
        &self.context
    }

    /// The publish state of the workspace.
    ///
    /// # Errors
    ///
    /// See [`StateStore::load`].
    pub fn state(&self) -> Result<PublishState, StateError> {
        self.store().load()
    }

    /// The settings of a new target of `kind`.
    ///
    /// # Errors
    ///
    /// [`PublishError::UnknownTarget`].
    pub fn defaults(&self, kind: &str) -> Result<ConfigValues, PublishError> {
        Ok(self.target(kind)?.defaults(&self.context))
    }

    /// The offline preview of `kind` with `values`.
    ///
    /// # Errors
    ///
    /// [`PublishError::UnknownTarget`], invalid settings, and the target's own
    /// errors.
    pub fn preview(
        &self,
        kind: &str,
        values: &ConfigValues,
        cancel: &Cancellation,
        progress: &dyn ProgressSink,
    ) -> Result<Preview, PublishError> {
        let (target, values, notes) = self.prepare(kind, values)?;
        target.preview(&self.run(cancel, progress, &notes), &values)
    }

    /// Plans a publish of `kind` with `values`. Nothing is written to the
    /// destination.
    ///
    /// # Errors
    ///
    /// [`PublishError::UnknownTarget`], invalid settings, and the target's own
    /// errors.
    pub fn plan(
        &self,
        kind: &str,
        values: &ConfigValues,
        cancel: &Cancellation,
        progress: &dyn ProgressSink,
    ) -> Result<PublishPlan, PublishError> {
        let (target, values, notes) = self.prepare(kind, values)?;
        target.plan(&self.run(cancel, progress, &notes), &values)
    }

    /// Carries out `plan` and remembers the target and the result. A failure to
    /// remember never turns a finished publish into an error: the receipt says
    /// [`ReceiptNote::NotRemembered`] instead.
    ///
    /// # Errors
    ///
    /// [`PublishError::UnknownTarget`] and the target's own errors. A failed
    /// publish of an already remembered target is recorded as its last result.
    pub fn publish(
        &self,
        plan: &PublishPlan,
        cancel: &Cancellation,
        progress: &dyn ProgressSink,
    ) -> Result<Receipt, PublishError> {
        let target = self.target(plan.kind)?;
        let remembered_values = target.schema().remembered(&plan.values);
        let notes = self.notes(plan.kind, &remembered_values);
        match target.publish(&self.run(cancel, progress, &notes), plan) {
            Ok(mut receipt) => {
                if self
                    .remember(target.as_ref(), &remembered_values, &receipt)
                    .is_err()
                {
                    push_once(&mut receipt.notes, ReceiptNote::NotRemembered);
                }
                Ok(receipt)
            }
            Err(error) => {
                self.remember_failure(target.as_ref(), &remembered_values, &error);
                Err(error)
            }
        }
    }

    /// Takes the items with these remote ids off the destination of the
    /// configured target `id` and forgets them.
    ///
    /// # Errors
    ///
    /// [`PublishError::UnknownTarget`] for an id that is not configured,
    /// [`PublishError::Unsupported`] for a target that cannot unpublish, and
    /// the target's own errors.
    pub fn unpublish(
        &self,
        id: &TargetId,
        remote_ids: &[String],
        cancel: &Cancellation,
        progress: &dyn ProgressSink,
    ) -> Result<Receipt, PublishError> {
        let mut state = self.state()?;
        let record = state
            .get(id)
            .cloned()
            .ok_or_else(|| PublishError::UnknownTarget(id.to_string()))?;
        let target = self.target(&record.kind)?;
        if !target.capabilities().can_unpublish {
            return Err(PublishError::Unsupported(target.kind()));
        }
        let run = self.run(cancel, progress, &record.notes);
        let mut receipt = target.unpublish(&run, remote_ids)?;
        state.forget_remote(id, remote_ids);
        state.record_result(id, last_result(&receipt), &receipt.items);
        if self.store().save(&state).is_err() {
            push_once(&mut receipt.notes, ReceiptNote::NotRemembered);
        }
        Ok(receipt)
    }

    /// Records a publish a host ran through the target's guided flow.
    ///
    /// # Errors
    ///
    /// [`PublishError::UnknownTarget`] and state errors.
    pub fn record_published(
        &self,
        kind: &str,
        values: &ConfigValues,
        url: Option<String>,
    ) -> Result<(), PublishError> {
        let target = self.target(kind)?;
        let receipt = Receipt {
            outcome: Outcome::Published,
            url,
            detail: None,
            items: Vec::new(),
            notes: Vec::new(),
        };
        let values = target.schema().remembered(values);
        Ok(self.remember(target.as_ref(), &values, &receipt)?)
    }

    /// The target of `kind`, the settings checked against its schema and what
    /// it already published.
    fn prepare(
        &self,
        kind: &str,
        values: &ConfigValues,
    ) -> Result<(&Arc<dyn PublishTarget>, ConfigValues, NoteMap), PublishError> {
        let target = self.target(kind)?;
        let schema = target.schema();
        let values = schema.validate(values)?;
        let notes = self.notes(kind, &schema.remembered(&values));
        Ok((target, values, notes))
    }

    fn run<'a>(
        &'a self,
        cancel: &'a Cancellation,
        progress: &'a dyn ProgressSink,
        notes: &'a NoteMap,
    ) -> Run<'a> {
        Run {
            context: &self.context,
            cancel,
            progress,
            notes,
        }
    }

    fn target(&self, kind: &str) -> Result<&Arc<dyn PublishTarget>, PublishError> {
        self.registry
            .get(kind)
            .ok_or_else(|| PublishError::UnknownTarget(kind.to_owned()))
    }

    fn store(&self) -> StateStore {
        StateStore::new(&self.context.root, self.context.config)
    }

    /// What is published already; empty when the state cannot be read, since a
    /// damaged state file must not stop a publish.
    fn notes(&self, kind: &str, values: &ConfigValues) -> NoteMap {
        self.state()
            .ok()
            .and_then(|state| state.find(kind, values).map(|target| target.notes.clone()))
            .unwrap_or_default()
    }

    fn remember(
        &self,
        target: &dyn PublishTarget,
        values: &ConfigValues,
        receipt: &Receipt,
    ) -> Result<(), StateError> {
        let mut state = self.state()?;
        let id = state.upsert(target.kind(), &target.describe(values), values);
        state.record_result(&id, last_result(receipt), &receipt.items);
        self.store().save(&state)
    }

    fn remember_failure(
        &self,
        target: &dyn PublishTarget,
        values: &ConfigValues,
        error: &PublishError,
    ) {
        let done = match error {
            PublishError::Partial { done, .. } => done.as_slice(),
            PublishError::Cancelled => return,
            _ => &[],
        };
        let Ok(mut state) = self.state() else {
            return;
        };
        // A target is added by its first failure only when something was
        // already sent, which the retry needs to find again.
        let known = state.find(target.kind(), values).is_some();
        if !known && done.is_empty() {
            return;
        }
        let id = state.upsert(target.kind(), &target.describe(values), values);
        let last = LastResult {
            at: now(),
            ok: false,
            url: None,
            message: error.to_string(),
        };
        state.record_result(&id, last, done);
        // Best effort: the publish error is what the caller needs.
        let _ = self.store().save(&state);
    }
}

fn last_result(receipt: &Receipt) -> LastResult {
    LastResult {
        at: now(),
        ok: true,
        url: receipt.url.clone(),
        message: receipt.detail.clone().unwrap_or_default(),
    }
}

fn push_once(notes: &mut Vec<ReceiptNote>, note: ReceiptNote) {
    if !notes.contains(&note) {
        notes.push(note);
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
