//! Why a publish step failed.

use std::time::Duration;

use pica_export::ExportError;
use pica_git::GitError;

use crate::state::StateError;
use crate::target::RemoteItem;
use crate::values::ConfigError;

/// Why a preview, plan or publish step failed.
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

/// What a host can do about a failed step, without knowing any target's own
/// errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// The destination or what the site shows changed since the plan was
    /// made: preview and compare again.
    NeedsPreview,
    /// The destination asked for a sign-in the target cannot do itself; see
    /// [`PublishTarget::sign_in_command`](crate::PublishTarget::sign_in_command).
    NeedsAuthentication,
    /// The destination refused the publish because it moved on; one-run
    /// choices should be made again.
    Rejected,
    /// Sending did not finish in time; whether it arrived is unknown, so the
    /// destination has to be compared again.
    UploadTimedOut(Duration),
    /// Reading or checking the destination did not finish in time.
    TimedOut(Duration),
    /// The destination address holds credentials, a query or a fragment.
    CredentialsInAddress,
    /// Anything else; the error's message says what happened.
    Other,
}

impl PublishError {
    /// How a host should treat this failure. A partial publish is treated as
    /// the failure that stopped it.
    #[must_use]
    pub fn kind(&self) -> FailureKind {
        match self {
            Self::Partial { source, .. } => source.kind(),
            Self::VisibilityChanged | Self::Git(GitError::StalePlan) => FailureKind::NeedsPreview,
            Self::Git(GitError::AuthenticationNeeded { .. }) => FailureKind::NeedsAuthentication,
            Self::Git(GitError::PushRejected { .. }) => FailureKind::Rejected,
            Self::PushTimeout(duration) => FailureKind::UploadTimedOut(*duration),
            Self::Git(GitError::Timeout(duration)) => FailureKind::TimedOut(*duration),
            Self::Git(GitError::CredentialsInUrl) => FailureKind::CredentialsInAddress,
            _ => FailureKind::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_classified_without_the_host_knowing_git() {
        let second = Duration::from_secs(1);
        let rejected = PublishError::Git(GitError::PushRejected {
            detail: "远端 🙂".to_owned(),
        });
        let cases = [
            (PublishError::VisibilityChanged, FailureKind::NeedsPreview),
            (
                PublishError::Git(GitError::StalePlan),
                FailureKind::NeedsPreview,
            ),
            (rejected, FailureKind::Rejected),
            (
                PublishError::Git(GitError::AuthenticationNeeded {
                    detail: String::new(),
                }),
                FailureKind::NeedsAuthentication,
            ),
            (
                PublishError::PushTimeout(second),
                FailureKind::UploadTimedOut(second),
            ),
            (
                PublishError::Git(GitError::Timeout(second)),
                FailureKind::TimedOut(second),
            ),
            (
                PublishError::Git(GitError::CredentialsInUrl),
                FailureKind::CredentialsInAddress,
            ),
            (PublishError::NoOrigin, FailureKind::Other),
            (
                PublishError::Partial {
                    done: Vec::new(),
                    source: Box::new(PublishError::VisibilityChanged),
                },
                FailureKind::NeedsPreview,
            ),
        ];
        for (error, kind) in cases {
            assert_eq!(error.kind(), kind, "{error}");
        }
    }
}
