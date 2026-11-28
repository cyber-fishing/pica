//! The words of the create dialog: the toast after a repository was created, and
//! what a step that stopped short says.

use gpui::SharedString;

use super::CreateError;
use crate::git;
use crate::github::service::CreatedRepository;
use crate::github::text;
use crate::i18n;

/// The toast after a repository was created: its full name and what to do next.
pub(super) fn created_message(created: &CreatedRepository) -> SharedString {
    i18n::text(
        "github.repository_created",
        &[(
            "repository".to_owned(),
            format!("{}/{}", created.owner, created.name),
        )],
        "Created the repository. Commit and push from the Git panel.",
    )
}

/// What a step that stopped short says in the dialog.
pub(super) fn failure_message(error: &CreateError) -> SharedString {
    match error {
        CreateError::Account(error) => text::explain(error),
        CreateError::Git(error) => git::describe(error),
        CreateError::InsideRepository => i18n::tr("github.inside_repository"),
        CreateError::OriginExists { url } => i18n::text(
            "github.origin_exists",
            &[("url".to_owned(), url.clone())],
            "This folder already has an origin, %{url}. Replace it to link the new repository.",
        ),
        CreateError::Linking(failure) => i18n::text(
            "github.linking_failed",
            &[
                ("url".to_owned(), failure.created.html_url.clone()),
                (
                    "message".to_owned(),
                    git::describe(&failure.error).to_string(),
                ),
            ],
            "The repository was created at %{url}, but this folder could not be linked to it. %{message}",
        ),
    }
}
