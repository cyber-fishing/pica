//! Why a publish step failed.

use std::time::Duration;

use pica_export::ExportError;
use pica_git::GitError;

use crate::state::StateError;
use crate::target::RemoteItem;
use crate::values::ConfigError;

/// Why a preview, plan, publish or unpublish step failed.
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    /// Git refused or failed. Its messages never hold a secret.
    #[error(transparent)]
    Git(#[from] GitError),
    /// The site could not be built.
    #[error(transparent)]
    Export(#[from] ExportError),
    /// The settings are not valid for the target.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The publish state could not be read or written.
    #[error(transparent)]
    State(#[from] StateError),
    /// The transfer deadline passed before Git acknowledged the push.
    #[error("the push exceeded its {0:?} deadline")]
    PushTimeout(Duration),
    /// A private working folder could not be made.
    #[error("could not allocate a temporary folder: {0}")]
    Temporary(#[from] std::io::Error),
    /// No remote was given and the workspace has no Git origin.
    #[error("the workspace has no Git origin")]
    NoOrigin,
    /// What the site shows changed after the plan was made.
    #[error("site visibility changed; preview the site again")]
    VisibilityChanged,
    /// The publish stopped part-way. `done` lists what already reached the
    /// destination, so that a retry updates those items instead of creating
    /// them again.
    #[error("the publish stopped after {} item(s): {source}", done.len())]
    Partial {
        /// The items that were created or updated before the failure.
        done: Vec<RemoteItem>,
        /// Why it stopped.
        source: Box<PublishError>,
    },
    /// The user stopped the step.
    #[error("the publish was cancelled")]
    Cancelled,
    /// No target of this kind is registered.
    #[error("no publish target of kind {0} is registered")]
    UnknownTarget(String),
    /// The plan was made by a different target than the one asked to publish it.
    #[error("the plan belongs to another publish target")]
    ForeignPlan,
    /// The target does not offer this operation (see its capabilities).
    #[error("{0} does not support this operation")]
    Unsupported(&'static str),
    /// The target runs as a guided flow in the app instead of these steps.
    #[error("{0} is published through its guided flow")]
    GuidedFlowOnly(&'static str),
}
