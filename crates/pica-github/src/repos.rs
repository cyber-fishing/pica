//! Repositories: create one for the signed-in account, or look one up.

use serde::{Deserialize, Serialize};

use crate::client::Client;
use crate::endpoints::is_github_page;
use crate::error::{GitHubError, protocol};
use crate::reply::Reply;
use crate::session::Session;

/// The longest owner or repository name GitHub accepts.
const NAME_MAX: usize = 100;

/// A repository to create for the signed-in account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRepo {
    /// The repository name, such as `notes`: letters, digits, `-`, `_` and `.`.
    pub name: String,
    /// A short description. Empty means none.
    pub description: Option<String>,
    /// Whether only the owner can see the repository.
    pub private: bool,
}

/// A repository on GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The login of the owner.
    pub owner: String,
    /// The repository name.
    pub name: String,
    /// The `https://github.com/...git` address to push to.
    pub clone_url: String,
    /// The page on GitHub.
    pub html_url: String,
    /// The default branch, once the repository has one.
    pub default_branch: Option<String>,
    /// Whether only the owner can see the repository.
    pub private: bool,
}

/// The body of `POST /user/repos`.
#[derive(Serialize)]
struct CreateBody<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    private: bool,
}

/// A repository as the API describes it.
#[derive(Deserialize)]
struct RepoBody {
    name: String,
    owner: OwnerBody,
    clone_url: String,
    html_url: String,
    default_branch: Option<String>,
    private: bool,
}

#[derive(Deserialize)]
struct OwnerBody {
    login: String,
}

/// Whether `name` is an owner or repository name GitHub accepts: 1 to 100
/// ASCII letters, digits, `-`, `_` or `.`, and not `.` or `..`. Such a name is
/// also safe to put in a URL path unchanged.
pub(crate) fn valid_name(name: &str) -> bool {
    (1..=NAME_MAX).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

impl Client {
    /// Creates a repository for the signed-in account.
    ///
    /// # Errors
    ///
    /// [`GitHubError::Protocol`] for a name GitHub does not accept (checked
    /// before any request), [`GitHubError::NameTaken`] when the account already
    /// has that name, [`GitHubError::RateLimited`], [`GitHubError::Forbidden`],
    /// and the transport errors.
    pub fn create_repo(&self, session: &mut Session, new: &NewRepo) -> Result<Repo, GitHubError> {
        if !valid_name(&new.name) {
            return Err(protocol(
                "the repository name uses characters GitHub does not accept",
            ));
        }
        let body = serde_json::to_string(&CreateBody {
            name: &new.name,
            description: new.description.as_deref().filter(|text| !text.is_empty()),
            private: new.private,
        })
        .map_err(|_| protocol("the repository request cannot be encoded"))?;
        self.with_session(session, |client, token| {
            let reply = client.api_post("/user/repos", token, &body)?;
            if reply.status == 422 {
                return Err(GitHubError::NameTaken);
            }
            if !reply.is_success() {
                return Err(reply.failure());
            }
            parse_repo(&reply)
        })
    }

    /// Looks up `owner/name`. `Ok(None)` when there is no such repository.
    ///
    /// # Errors
    ///
    /// The transport errors, [`GitHubError::NeedsSignIn`] and
    /// [`GitHubError::Protocol`] for an answer Pica cannot read.
    pub fn repo(
        &self,
        session: &mut Session,
        owner: &str,
        name: &str,
    ) -> Result<Option<Repo>, GitHubError> {
        if !valid_name(owner) || !valid_name(name) {
            return Ok(None);
        }
        let path = format!("/repos/{owner}/{name}");
        self.with_session(session, |client, token| {
            let reply = client.api_get(&path, token)?;
            if reply.status == 404 {
                return Ok(None);
            }
            if !reply.is_success() {
                return Err(reply.failure());
            }
            parse_repo(&reply).map(Some)
        })
    }
}

/// The repository in a successful answer. Addresses must be on github.com, so
/// that a push can never be pointed elsewhere.
fn parse_repo(reply: &Reply) -> Result<Repo, GitHubError> {
    let body: RepoBody = reply.json()?;
    if !is_github_page(&body.clone_url) || !is_github_page(&body.html_url) {
        return Err(protocol("the repository address is not on github.com"));
    }
    Ok(Repo {
        owner: body.owner.login,
        name: body.name,
        clone_url: body.clone_url,
        html_url: body.html_url,
        default_branch: body.default_branch.filter(|branch| !branch.is_empty()),
        private: body.private,
    })
}

#[cfg(test)]
mod tests;
