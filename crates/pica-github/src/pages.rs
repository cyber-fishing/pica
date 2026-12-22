//! GitHub Pages: whether a repository publishes a site, and turning it on for a
//! branch. Pages can only be built from a branch that already exists on GitHub,
//! so the caller pushes first.

use serde::{Deserialize, Serialize};

use crate::client::Client;
use crate::error::{GitHubError, protocol};
use crate::reply::Reply;
use crate::repos::valid_name;
use crate::session::Session;

/// The longest branch name Pica sends to GitHub, in bytes.
const BRANCH_MAX: usize = 255;

/// Where a Pages site is built from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PagesSource {
    /// The branch, such as `gh-pages`.
    pub branch: String,
    /// The folder of the branch: `/` or `/docs`.
    pub path: String,
}

/// A repository's Pages site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pages {
    /// The address the site is served from.
    pub html_url: String,
    /// What the site is built from. Empty when a workflow builds it.
    pub source: PagesSource,
}

/// The Pages answer.
#[derive(Deserialize)]
struct PagesBody {
    html_url: Option<String>,
    source: Option<SourceBody>,
}

#[derive(Deserialize)]
struct SourceBody {
    branch: Option<String>,
    path: Option<String>,
}

/// The body of `POST .../pages`.
#[derive(Serialize)]
struct EnableBody<'a> {
    source: SourceRef<'a>,
}

#[derive(Serialize)]
struct SourceRef<'a> {
    branch: &'a str,
    path: &'a str,
}

impl Client {
    /// The Pages site of `owner/name`, or `Ok(None)` when Pages is off.
    ///
    /// # Errors
    ///
    /// The transport errors, [`GitHubError::NeedsSignIn`] and
    /// [`GitHubError::Protocol`] for an answer Pica cannot read.
    pub fn pages(
        &self,
        session: &mut Session,
        owner: &str,
        name: &str,
    ) -> Result<Option<Pages>, GitHubError> {
        if !valid_name(owner) || !valid_name(name) {
            return Ok(None);
        }
        let path = format!("/repos/{owner}/{name}/pages");
        self.with_session(session, |client, token| {
            let reply = client.api_get(&path, token)?;
            if reply.status == 404 {
                return Ok(None);
            }
            if !reply.is_success() {
                return Err(reply.failure());
            }
            parse_pages(&reply, owner, name).map(Some)
        })
    }

    /// Turns Pages on for `owner/name`, built from `source`.
    ///
    /// # Errors
    ///
    /// [`GitHubError::NotFound`] for an unknown repository (checked before any
    /// request), [`GitHubError::Protocol`] for a source Pica does not offer, and
    /// the errors of the REST call.
    pub fn enable_pages(
        &self,
        session: &mut Session,
        owner: &str,
        name: &str,
        source: &PagesSource,
    ) -> Result<Pages, GitHubError> {
        if !valid_name(owner) || !valid_name(name) {
            return Err(GitHubError::NotFound);
        }
        if !valid_source(source) {
            return Err(protocol(
                "Pages needs a branch name and the folder / or /docs",
            ));
        }
        let body = serde_json::to_string(&EnableBody {
            source: SourceRef {
                branch: &source.branch,
                path: &source.path,
            },
        })
        .map_err(|_| protocol("the Pages request cannot be encoded"))?;
        let path = format!("/repos/{owner}/{name}/pages");
        self.with_session(session, |client, token| {
            let reply = client.api_post(&path, token, &body)?;
            if reply.status == 409 {
                // Pages is already on: GitHub turns it on by itself after a push to
                // `gh-pages`. Read what it serves.
                let current = client.api_get(&path, token)?;
                if current.status == 404 {
                    return Ok(Pages {
                        html_url: default_address(owner, name),
                        source: source.clone(),
                    });
                }
                if !current.is_success() {
                    return Err(current.failure());
                }
                return parse_pages(&current, owner, name);
            }
            if !reply.is_success() {
                return Err(reply.failure());
            }
            parse_pages(&reply, owner, name)
        })
    }

    /// Turns Pages off for `owner/name`. Returns `Ok(())` when Pages is already
    /// off (`404`).
    ///
    /// # Errors
    ///
    /// [`GitHubError::NotFound`] for an unknown repository (checked before any
    /// request), and the errors of the REST call.
    pub fn disable_pages(
        &self,
        session: &mut Session,
        owner: &str,
        name: &str,
    ) -> Result<(), GitHubError> {
        if !valid_name(owner) || !valid_name(name) {
            return Err(GitHubError::NotFound);
        }
        let path = format!("/repos/{owner}/{name}/pages");
        self.with_session(session, |client, token| {
            let reply = client.api_delete(&path, token, None)?;
            if reply.status == 404 || reply.is_success() {
                return Ok(());
            }
            Err(reply.failure())
        })
    }
}

/// Whether `source` names a branch and a folder that Pica offers.
fn valid_source(source: &PagesSource) -> bool {
    !source.branch.is_empty()
        && source.branch.len() <= BRANCH_MAX
        && !source.branch.starts_with('-')
        && !source.branch.chars().any(char::is_control)
        && matches!(source.path.as_str(), "/" | "/docs")
}

/// The usual project-site address.
fn default_address(owner: &str, name: &str) -> String {
    format!("https://{}.github.io/{name}/", owner.to_ascii_lowercase())
}

/// The site in a successful answer. When GitHub leaves out the address, or gives
/// one that is neither http nor https, the usual project-site address is used.
/// An `http` github.io address is upgraded to https; an `http` custom domain is
/// kept: the docs-site "Open site" button accepts http and https.
fn parse_pages(reply: &Reply, owner: &str, name: &str) -> Result<Pages, GitHubError> {
    let body: PagesBody = reply.json()?;
    let html_url = body
        .html_url
        .as_deref()
        .and_then(sanitize_pages_url)
        .unwrap_or_else(|| default_address(owner, name));
    let source = match body.source {
        Some(source) => PagesSource {
            branch: source.branch.unwrap_or_default(),
            path: source.path.unwrap_or_default(),
        },
        None => PagesSource {
            branch: String::new(),
            path: String::new(),
        },
    };
    Ok(Pages { html_url, source })
}

fn sanitize_pages_url(url: &str) -> Option<String> {
    if url.contains('\\') || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let uri = ureq::http::Uri::try_from(url).ok()?;
    let scheme = uri.scheme_str()?;
    if !matches!(scheme, "https" | "http") {
        return None;
    }
    let authority = uri.authority()?;
    if authority.as_str().contains('@') || authority.host().is_empty() {
        return None;
    }
    if scheme == "http"
        && authority
            .host()
            .to_ascii_lowercase()
            .ends_with(".github.io")
    {
        let host = authority.host();
        let port = match authority.port_u16() {
            None | Some(80) => String::new(),
            Some(p) => format!(":{p}"),
        };
        let path_and_query = uri.path_and_query().map_or("/", |pq| pq.as_str());
        Some(format!("https://{host}{port}{path_and_query}"))
    } else {
        Some(url.to_owned())
    }
}

#[cfg(test)]
mod tests;
