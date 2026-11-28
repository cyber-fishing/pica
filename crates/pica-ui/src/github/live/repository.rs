//! The repository calls behind the account UI: creating a repository, the docs
//! repository and GitHub Pages, and the credentials git uses for HTTPS. Each
//! call runs on the signed-in session.

use pica_git::HttpsAuth;
use pica_github::{NewRepo, PagesSource, Repo};

use super::LiveGitHub;
use super::errors::pages_elsewhere;
use crate::github::service::{AccountError, CreatedRepository, NewRepository, RepositoryService};

/// The repository that holds the published docs.
const DOCS_NAME: &str = "docs";
/// The description the docs repository is created with.
const DOCS_DESCRIPTION: &str = "Pica docs";
/// The branch the docs site is published to, and GitHub Pages builds from.
const PAGES_BRANCH: &str = "gh-pages";
/// The folder of that branch that Pages serves.
const PAGES_FOLDER: &str = "/";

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

    fn ensure_docs_repository(&self) -> Result<CreatedRepository, AccountError> {
        self.with_session(|client, session| {
            let owner = session.user.login.clone();
            if let Some(repo) = client.repo(session, &owner, DOCS_NAME)? {
                return Ok(repo);
            }
            let new = NewRepo {
                name: DOCS_NAME.to_owned(),
                description: Some(DOCS_DESCRIPTION.to_owned()),
                private: false,
            };
            client.create_repo(session, &new)
        })
        .map(created)
    }

    fn ensure_pages(&self, repo: &CreatedRepository) -> Result<String, AccountError> {
        let source = PagesSource {
            branch: PAGES_BRANCH.to_owned(),
            path: PAGES_FOLDER.to_owned(),
        };
        let existing =
            self.with_session(|client, session| client.pages(session, &repo.owner, &repo.name))?;
        match existing {
            // Pica has no call that changes a site's source, so a site built
            // from elsewhere is reported rather than shown in its place.
            Some(pages) if pages.source != source => Err(pages_elsewhere()),
            Some(pages) => Ok(pages.html_url),
            None => self
                .with_session(|client, session| {
                    client.enable_pages(session, &repo.owner, &repo.name, &source)
                })
                .map(|pages| pages.html_url),
        }
    }

    fn git_auth(&self) -> Option<HttpsAuth> {
        let askpass = self.askpass.clone()?;
        let token = super::lock(&self.session).as_ref()?.access_token().clone();
        Some(HttpsAuth::github_token(token, askpass))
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
