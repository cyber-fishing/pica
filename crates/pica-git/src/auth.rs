//! The askpass bridge: HTTPS credentials for one git child process.
//!
//! Git asks for an HTTPS username and password through the program named by
//! `GIT_ASKPASS`. For the calls wired here that program is the `pica` CLI,
//! which prints the values this module puts into the child's environment and
//! nothing else. The values never reach the command line, the repository's
//! config, a credential helper or any file, and the user's credential helpers
//! are switched off for that child. SSH and local remotes are left alone.

use std::ffi::OsString;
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
/// answer in place of the bridge.
const NEUTRAL_CONFIG: [&str; 4] = ["-c", "credential.helper=", "-c", "core.askPass="];

/// Whether git reaches `url` over HTTPS. Git accepts the scheme in any case.
pub(crate) fn is_https(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

/// Wires `call`, which talks to `url`. Only a call with `auth` set and an
/// HTTPS `url` changes: its configuration goes ahead of the subcommand, which
/// every call starts with, and its environment gains the askpass variables.
/// Any other call comes back as it was.
pub(crate) fn apply<'a>(mut call: Call<'a>, url: &str, auth: Option<&HttpsAuth>) -> Call<'a> {
    let Some(auth) = auth.filter(|_| is_https(url)) else {
        return call;
    };
    let mut args: Vec<OsString> = NEUTRAL_CONFIG.into_iter().map(OsString::from).collect();
    args.append(&mut call.args);
    call.args = args;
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
