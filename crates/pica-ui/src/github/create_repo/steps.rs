//! The background work of the create dialog. Each step is one call of the
//! create-repository flow, run off the window's thread.

use std::path::Path;

use pica_git::CancelToken;

use super::super::service::{CreatedRepository, NewRepository, RepositoryService};
use super::{CreateError, create_and_link, link_folder};

/// What the dialog asks the flow to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// Create the repository from the fields. `replace_origin` says the user
    /// agreed to replace an existing `origin`.
    Create {
        repository: NewRepository,
        replace_origin: bool,
    },
    /// Link the folder to a repository that already exists, after its link failed.
    Link {
        created: CreatedRepository,
        replace_origin: bool,
    },
}

impl Step {
    /// Runs the step. It blocks, so the dialog calls it on the background executor.
    pub(super) fn run(
        &self,
        repositories: &dyn RepositoryService,
        root: &Path,
    ) -> Result<CreatedRepository, CreateError> {
        let cancel = CancelToken::new();
        match self {
            Self::Create {
                repository,
                replace_origin,
            } => create_and_link(repositories, root, repository, *replace_origin, &cancel),
            Self::Link {
                created,
                replace_origin,
            } => link_folder(root, &created.clone_url, *replace_origin, &cancel)
                .map(|()| created.clone()),
        }
    }

    /// Whether the step replaces an existing `origin`.
    pub(super) fn replaces_origin(&self) -> bool {
        match self {
            Self::Create { replace_origin, .. } | Self::Link { replace_origin, .. } => {
                *replace_origin
            }
        }
    }
}
