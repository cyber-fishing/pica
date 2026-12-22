//! Running targets and remembering what happened.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use pica_export::ExportEnvironment;
use pica_git::GitConfig;
use pica_settings::CustomSyntaxSettings;
use pica_workspace::WorkspaceConfig;

use crate::cancel::Cancellation;
use crate::error::PublishError;
use crate::registry::Registry;
use crate::state::{LastResult, PublishState, StateError, StateStore};
use crate::target::{Outcome, Preview, ProgressSink, PublishPlan, PublishTarget, Receipt, Run};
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
    /// CSS of the styles the user chose in Pica; empty when there is none.
    pub note_css: String,
    /// The user's global custom syntax rules.
    pub custom_syntax: CustomSyntaxSettings,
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
        let (target, values) = self.prepare(kind, values)?;
        target.preview(&self.run(cancel, progress), &values)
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
        let (target, values) = self.prepare(kind, values)?;
        target.plan(&self.run(cancel, progress), &values)
    }

    /// Carries out `plan` and remembers the target and the result. A failure to
    /// remember never turns a finished publish into an error: the receipt sets
    /// `not_remembered` instead.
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
        match target.publish(&self.run(cancel, progress), plan) {
            Ok(mut receipt) => {
                if self
                    .remember(target.as_ref(), &remembered_values, &receipt)
                    .is_err()
                {
                    receipt.not_remembered = true;
                }
                Ok(receipt)
            }
            Err(error) => {
                self.remember_failure(target.as_ref(), &remembered_values, &error);
                Err(error)
            }
        }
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
        let (target, values) = self.prepare(kind, values)?;
        let receipt = Receipt {
            outcome: Outcome::Published,
            url,
            detail: None,
            not_remembered: false,
        };
        let values = target.schema().remembered(&values);
        Ok(self.remember(target.as_ref(), &values, &receipt)?)
    }

    /// The target of `kind` and the settings checked against its schema.
    fn prepare(
        &self,
        kind: &str,
        values: &ConfigValues,
    ) -> Result<(&Arc<dyn PublishTarget>, ConfigValues), PublishError> {
        let target = self.target(kind)?;
        let values = target.schema().validate(values)?;
        Ok((target, values))
    }

    fn run<'a>(&'a self, cancel: &'a Cancellation, progress: &'a dyn ProgressSink) -> Run<'a> {
        Run {
            context: &self.context,
            cancel,
            progress,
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

    fn remember(
        &self,
        target: &dyn PublishTarget,
        values: &ConfigValues,
        receipt: &Receipt,
    ) -> Result<(), StateError> {
        self.store().update(|state| {
            let id = state.upsert(target.kind(), &target.describe(values), values);
            state.record_result(&id, last_result(receipt));
        })
    }

    fn remember_failure(
        &self,
        target: &dyn PublishTarget,
        values: &ConfigValues,
        error: &PublishError,
    ) {
        if matches!(
            error,
            PublishError::Cancelled
                | PublishError::Git(pica_git::GitError::Cancelled)
                | PublishError::Export(pica_export::ExportError::Cancelled)
        ) {
            return;
        }
        let last = LastResult {
            at: now(),
            ok: false,
            url: None,
            message: error.to_string(),
        };
        // Best effort: the publish error is what the caller needs.
        let _ = self.store().update(|state| {
            if state.find(target.kind(), values).is_none() {
                return;
            }
            let id = state.upsert(target.kind(), &target.describe(values), values);
            state.record_result(&id, last);
        });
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

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
