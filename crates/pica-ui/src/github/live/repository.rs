//! The repository calls behind the account UI: creating a repository, the docs
//! repository and GitHub Pages, and the credentials git uses for HTTPS. Each
//! call runs on the signed-in session.

use pica_git::HttpsAuth;
use pica_github::{GitHubError, NewRepo, PagesSource, Repo};

use super::LiveGitHub;
use super::errors::{other, pages_elsewhere, session_failed};
use crate::github::service::{
    AccountError, CreatedRepository, DOCS_NAME, DocsRepository, NewRepository, PAGES_BRANCH,
    RepositoryService,
};
use crate::github::session_slot::SessionError;

/// The description the docs repository is created with.
const DOCS_DESCRIPTION: &str = "Pica docs";
/// The folder of the Pages branch that Pages serves.
const PAGES_FOLDER: &str = "/";

/// The Pages source Pica publishes from: the docs branch, at its top.
fn pages_source() -> PagesSource {
    PagesSource {
        branch: PAGES_BRANCH.to_owned(),
        path: PAGES_FOLDER.to_owned(),
    }
}

impl RepositoryService for LiveGitHub {
    fn create_repository(
        &self,
        request: &NewRepository,
    ) -> Result<CreatedRepository, AccountError> {
        let new = NewRepo {
            name: request.name.clone(),
            description: request.description.clone(),
            private: request.private,
        };
        self.with_session(|client, session| client.create_repo(session, &new))
            .map(created)
    }

    fn find_docs_repository(&self) -> Result<DocsRepository, AccountError> {
        self.with_session(|client, session| {
            let owner = session.user.login.clone();
            Ok(match client.repo(session, &owner, DOCS_NAME)? {
                Some(repo) => DocsRepository::Present(created(repo)),
                None => DocsRepository::Absent { owner },
            })
        })
    }

    fn create_docs_repository(&self) -> Result<CreatedRepository, AccountError> {
        let new = NewRepo {
            name: DOCS_NAME.to_owned(),
            description: Some(DOCS_DESCRIPTION.to_owned()),
            private: false,
        };
        self.slot
            .with_session(&self.client, |client, session| {
                client.create_repo(session, &new)
            })
            .map(created)
            .map_err(|failure| match failure {
                // A name that exists but is not visible to Pica (a private
                // repository, say) is not a plain "name taken": say what to do.
                SessionError::Api(GitHubError::NameTaken) => other("github.docs_name_taken"),
                failure => session_failed(failure),
            })
    }

    fn pages_address(&self, repo: &CreatedRepository) -> Result<Option<String>, AccountError> {
        let existing =
            self.with_session(|client, session| client.pages(session, &repo.owner, &repo.name))?;
        match existing {
            // Pica has no call that changes a site's source, so a site built
            // from elsewhere is reported rather than shown in its place.
            Some(pages) if pages.source != pages_source() => Err(pages_elsewhere()),
            Some(pages) => Ok(Some(pages.html_url)),
            None => Ok(None),
        }
    }

    fn ensure_pages(&self, repo: &CreatedRepository) -> Result<String, AccountError> {
        self.ensure_pages_cancellable(repo, &pica_workspace::ScanCancel::new())
    }

    fn ensure_pages_cancellable(
        &self,
        repo: &CreatedRepository,
        cancel: &pica_workspace::ScanCancel,
    ) -> Result<String, AccountError> {
        if cancel.is_cancelled() {
            return Err(AccountError::Cancelled);
        }
        self.with_session(|client, session| {
            if cancel.is_cancelled() {
                return Ok(Err(AccountError::Cancelled));
            }
            if !session.user.login.eq_ignore_ascii_case(&repo.owner) {
                return Ok(Err(other("github.docs_pages_wrong_account")));
            }
            let source = pages_source();
            let pages = match client.pages(session, &repo.owner, &repo.name)? {
                Some(pages) => pages,
                None if cancel.is_cancelled() => return Ok(Err(AccountError::Cancelled)),
                None => client.enable_pages(session, &repo.owner, &repo.name, &source)?,
            };
            // The create request can also return an existing site (409).
            Ok(if pages.source == source {
                Ok(pages.html_url)
            } else {
                Err(pages_elsewhere())
            })
        })?
    }

    fn git_auth(&self) -> Result<Option<HttpsAuth>, AccountError> {
        let Some(askpass) = self.askpass.clone() else {
            return Ok(None);
        };
        let refreshed = self.slot.with_session(&self.client, |client, session| {
            client.ensure_fresh(session)?;
            Ok(session.access_token().clone())
        });
        match refreshed {
            Ok(token) => Ok(Some(HttpsAuth::github_token(token, askpass))),
            Err(SessionError::SignedOut) => Ok(None),
            Err(failure) => Err(session_failed(failure)),
        }
    }
}

/// The address-bearing fields of a repository GitHub returned.
fn created(repo: Repo) -> CreatedRepository {
    CreatedRepository {
        owner: repo.owner,
        name: repo.name,
        clone_url: repo.clone_url,
        html_url: repo.html_url,
    }
}
