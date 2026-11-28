//! The askpass bridge: HTTPS credentials for one git child process.
//!
//! Git asks for an HTTPS username and password through the program named by
//! `GIT_ASKPASS`. For the calls wired here that program is the `pica` CLI,
//! which prints the values this module puts into the child's environment and
//! nothing else. The values never reach the command line, the repository's
//! config, a credential helper or any file, and the user's credential helpers
//! are switched off for that child. SSH and local remotes are left alone, and
//! so is every HTTPS address that is not github.com: the token goes nowhere
//! else.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use secrecy::{ExposeSecret, SecretString};

use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::repo::Repo;
use crate::run::{Call, Kind};

/// Set to `1` in the askpass child's environment. The `pica` CLI then answers
/// git's prompt instead of starting its interface.
pub const ASKPASS_MODE_ENV: &str = "PICA_GIT_ASKPASS";
/// The name the askpass child prints for git's `Username` prompt.
pub const ASKPASS_USERNAME_ENV: &str = "PICA_GIT_ASKPASS_USERNAME";
/// The secret the askpass child prints for git's `Password` prompt.
pub const ASKPASS_PASSWORD_ENV: &str = "PICA_GIT_ASKPASS_PASSWORD";

/// Credentials for an https remote, handed to git only through GIT_ASKPASS and the child env.
#[derive(Debug)]
pub struct HttpsAuth {
    /// The name git asks for. GitHub token auth uses `x-access-token`.
    pub username: String,
    /// The password or token git asks for. It is never printed or logged.
    pub password: SecretString,
    /// The program git runs to answer its prompts: the `pica` CLI binary.
    pub askpass: PathBuf,
}

impl HttpsAuth {
    /// Token auth for GitHub, where the username is `x-access-token`.
    #[must_use]
    pub fn github_token(token: SecretString, askpass: PathBuf) -> Self {
        Self {
            username: "x-access-token".to_owned(),
            password: token,
            askpass,
        }
    }
}

/// Empties git's credential helper list and askpass program for one child,
/// so neither a stored credential nor a program from the user's config can
/// answer in place of the bridge. Redirects are not followed, so the token is
/// never sent to a host that a redirect names.
const NEUTRAL_CONFIG: [&str; 6] = [
    "-c",
    "credential.helper=",
    "-c",
    "core.askPass=",
    "-c",
    "http.followRedirects=false",
];

/// Which way git contacts a URL. A push can be rewritten by `pushInsteadOf`,
/// which a fetch never sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    /// `git fetch` or `git ls-remote`.
    Fetch,
    /// `git push`.
    Push,
}

/// The authority of an `https://` URL, the part between the scheme and the
/// first `/`, `?` or `#`. Git accepts the scheme in any case.
fn https_authority(url: &str) -> Option<&str> {
    let scheme = url.get(..8)?;
    if !scheme.eq_ignore_ascii_case("https://") {
        return None;
    }
    url.get(8..)?.split(['/', '?', '#']).next()
}

/// Whether `authority` is github.com, alone or with port 443, in any case.
fn is_github_authority(authority: &str) -> bool {
    authority.eq_ignore_ascii_case("github.com") || authority.eq_ignore_ascii_case("github.com:443")
}

/// Whether git contacts `url` as github.com over HTTPS, the only place the
/// token may go. The authority must be exactly `github.com`, or `github.com`
/// with port 443: userinfo, other ports and look-alike hosts never match.
pub(crate) fn is_github_https_url(url: &str) -> bool {
    https_authority(url).is_some_and(is_github_authority)
}

/// Whether the URL in one of git's prompts names github.com over HTTPS, which
/// is when the askpass helper answers. A password prompt names the username
/// git was given as `https://user@host`; that name is not part of the host, so
/// it is dropped before the same host rule applies. More than one `@` never
/// matches.
#[must_use]
pub fn is_github_prompt_url(url: &str) -> bool {
    https_authority(url).is_some_and(|authority| match authority.split_once('@') {
        None => is_github_authority(authority),
        Some((_user, host)) => !host.contains('@') && is_github_authority(host),
    })
}

/// The option that stops a subcommand from recursing into submodules, for the
/// subcommands that take one. A submodule is another URL that the host check
/// never saw, so the child must not fetch or push one.
fn submodule_option(subcommand: &OsStr) -> Option<&'static str> {
    match subcommand.to_str()? {
        "fetch" | "pull" => Some("--no-recurse-submodules"),
        "push" => Some("--recurse-submodules=no"),
        _ => None,
    }
}

/// The arguments of an authed child: the neutral configuration ahead of the
/// subcommand, and the submodule option right after the subcommand, where the
/// subcommand takes one. The rest of `args` keeps its order.
fn authed_args(args: Vec<OsString>) -> Vec<OsString> {
    let mut wired: Vec<OsString> = NEUTRAL_CONFIG.into_iter().map(OsString::from).collect();
    let mut rest = args.into_iter();
    if let Some(subcommand) = rest.next() {
        let option = submodule_option(&subcommand);
        wired.push(subcommand);
        wired.extend(option.map(OsString::from));
    }
    wired.extend(rest);
    wired
}

/// Wires `call`, which talks to `url`. Only a call with `auth` set and a
/// github.com HTTPS `url` changes: its arguments take the configuration and
/// the submodule option (see [`authed_args`]), and its environment gains the
/// askpass variables. Any other call comes back as it was.
pub(crate) fn apply<'a>(mut call: Call<'a>, url: &str, auth: Option<&HttpsAuth>) -> Call<'a> {
    let Some(auth) = auth.filter(|_| is_github_https_url(url)) else {
        return call;
    };
    call.args = authed_args(std::mem::take(&mut call.args));
    let askpass: [(OsString, OsString); 5] = [
        ("GIT_ASKPASS".into(), auth.askpass.clone().into_os_string()),
        (ASKPASS_MODE_ENV.into(), "1".into()),
        (ASKPASS_USERNAME_ENV.into(), auth.username.clone().into()),
        // The one place the password leaves the process: the git child's environment.
        (
            ASKPASS_PASSWORD_ENV.into(),
            auth.password.expose_secret().into(),
        ),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
    ];
    call.env.extend(askpass);
    call
}

impl Repo {
    /// Wires a fetch from the default remote, the branch's upstream remote as
    /// `git fetch` picks it, judged by the URL it fetches from. Without `auth`
    /// nothing is looked up.
    pub(crate) fn apply_fetch_auth<'a>(
        &'a self,
        call: Call<'a>,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<Call<'a>, GitError> {
        if auth.is_none() {
            return Ok(call);
        }
        let lookup = self.call(Kind::Read, ["ls-remote", "--get-url"]);
        Ok(match self.url_of(&lookup, cancel)? {
            Some(url) => apply(call, &url, auth),
            None => call,
        })
    }

    /// Wires a push to `remote`, judged by the URL it pushes to, so a
    /// `pushurl` and `insteadOf` rewrites count. Without `auth` nothing is
    /// looked up.
    pub(crate) fn apply_push_auth<'a>(
        &'a self,
        call: Call<'a>,
        remote: &str,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<Call<'a>, GitError> {
        if auth.is_none() {
            return Ok(call);
        }
        let mut lookup = self.call(Kind::Read, ["remote", "get-url", "--push", "--"]);
        lookup.args.push(remote.into());
        Ok(match self.url_of(&lookup, cancel)? {
            Some(url) => apply(call, &url, auth),
            None => call,
        })
    }

    /// Wires a call that contacts `url` directly, with no remote name, judged
    /// by the URL git resolves for it. Without `auth` nothing is looked up.
    pub(crate) fn apply_direct_auth<'a>(
        &'a self,
        call: Call<'a>,
        url: &str,
        direction: Direction,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<Call<'a>, GitError> {
        if auth.is_none() {
            return Ok(call);
        }
        Ok(match self.resolved_url(url, direction, cancel)? {
            Some(resolved) => apply(call, &resolved, auth),
            None => call,
        })
    }

    /// The URL git contacts for `url`, with `insteadOf` rewrites applied.
    /// `ls-remote --get-url` resolves a fetch exactly but ignores
    /// `pushInsteadOf`, so for a push a repository that has any such rule
    /// yields `None`, and the call gets no token.
    fn resolved_url(
        &self,
        url: &str,
        direction: Direction,
        cancel: &CancelToken,
    ) -> Result<Option<String>, GitError> {
        if direction == Direction::Push && self.has_push_rewrites(cancel)? {
            return Ok(None);
        }
        let mut lookup = self.call(Kind::Read, ["ls-remote", "--get-url", "--"]);
        lookup.args.push(url.into());
        self.url_of(&lookup, cancel)
    }

    /// Whether any `url.<base>.pushInsteadOf` rule applies in this repository
    /// or the user's configuration.
    fn has_push_rewrites(&self, cancel: &CancelToken) -> Result<bool, GitError> {
        let call = self.call(
            Kind::Read,
            ["config", "--get-regexp", r"^url\..*\.pushinsteadof$"],
        );
        let output = self.config.run(&call, cancel)?;
        Ok(output.success() && !output.stdout.is_empty())
    }

    /// The URL a lookup prints. `None` when git names none (no such remote,
    /// or no remote at all), and such a call is not known to be HTTPS.
    fn url_of(&self, lookup: &Call<'_>, cancel: &CancelToken) -> Result<Option<String>, GitError> {
        let output = self.config.run(lookup, cancel)?;
        Ok(output
            .success()
            .then(|| output.text().trim().to_owned())
            .filter(|url| !url.is_empty()))
    }
}

#[cfg(test)]
mod tests;
