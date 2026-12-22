//! What a push needs besides `git push`: the address git really pushes to, and
//! `git send-pack` for the machines whose security software stops `git push`.
//! Which command runs is the caller's choice ([`GitConfig::with_push`]); this
//! crate never falls back from one to the other. See
//! `docs/architecture.zh-CN.md` §6.

use crate::auth::{self, Direction, HttpsAuth};
use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::redact::redact_credentials;
use crate::repo::Repo;
use crate::run::{Kind, Output};

/// The git command that performs a push.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PushCommand {
    /// `git push`.
    #[default]
    Push,
    /// `git send-pack` for SSH, `git://` and local remotes, and
    /// `git remote-https` / `git remote-http` for HTTP(S) remotes, avoiding
    /// `git push` everywhere. Runs no pre-push hook, and leaves the
    /// remote-tracking ref to the caller.
    SendPack,
}

impl PushCommand {
    /// Whether a push with this command can reach `address`. `git push`
    /// reaches every remote; `send-pack` mode reaches SSH, `git://`, local,
    /// and HTTP(S) remotes (via `git remote-http` / `git remote-https`), and
    /// refuses FTP or external remote helpers as
    /// [`GitError::PushTransportUnsupported`] before anything is run.
    pub(crate) fn check(self, address: &str) -> Result<(), GitError> {
        match (self, transport(address)) {
            (Self::Push, _)
            | (
                Self::SendPack,
                Transport::Local
                | Transport::Ssh
                | Transport::Git
                | Transport::Http
                | Transport::Https,
            ) => Ok(()),
            (Self::SendPack, Transport::Unreachable(scheme)) => {
                Err(GitError::PushTransportUnsupported { scheme })
            }
        }
    }
}

/// How git reaches a remote address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Transport {
    /// A path, or `file://`.
    Local,
    /// `ssh://`, or `[user@]host:path`.
    Ssh,
    /// `git://`.
    Git,
    /// `http://`, pushed via `git remote-http`.
    Http,
    /// `https://`, pushed via `git remote-https`.
    Https,
    /// What `send-pack` mode has no transport for: ftp, rsync, or an external
    /// remote helper. Named by what precedes `://` or `::`.
    Unreachable(String),
}

/// How git connects to `address`, read the way git reads it. A remote helper
/// `<name>::<address>` comes first: `git send-pack` runs no helper and would
/// read such an address as the SSH host `<name>`, which is never what it
/// means. Then the scheme before `://`, in git's exact case; then
/// `[user@]host:path`, when a colon comes before any slash; else a path.
pub(crate) fn transport(address: &str) -> Transport {
    if let Some((helper, _)) = address.split_once("::")
        && is_helper_name(helper)
    {
        return Transport::Unreachable(helper.to_owned());
    }
    if let Some((scheme, _)) = address.split_once("://") {
        return match scheme {
            "file" => Transport::Local,
            "ssh" | "git+ssh" | "ssh+git" => Transport::Ssh,
            "git" => Transport::Git,
            "http" => Transport::Http,
            "https" => Transport::Https,
            _ => Transport::Unreachable(scheme.to_owned()),
        };
    }
    let host_path = !names_drive(address)
        && address
            .split_once(':')
            .is_some_and(|(host, _)| !host.contains('/'));
    if host_path {
        Transport::Ssh
    } else {
        Transport::Local
    }
}

/// Whether `name` can be a remote helper's, as git reads one: letters, digits,
/// `+`, `-`, `.` and `_`, and at least one of them.
fn is_helper_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+-._".contains(&byte))
}

/// Whether `address` starts with a Windows drive letter. There it is a path;
/// anywhere else git reads `C:/x` as the host `C`.
fn names_drive(address: &str) -> bool {
    let bytes = address.as_bytes();
    cfg!(windows)
        && bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

/// Where a push goes: a bare address.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Target<'a> {
    Url(&'a str),
}

/// What `--force-with-lease` checks: the remote branch must still be at `base`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lease<'a> {
    pub(crate) branch: &'a str,
    pub(crate) base: &'a str,
}

impl Repo {
    /// The address a push to `target` ends at, resolved as `git push` resolves
    /// it, by git's rule: the longest matching `url.<base>.pushInsteadOf`
    /// prefix; else the `insteadOf` alias git reports; else the address as
    /// given.
    pub(crate) fn push_address(
        &self,
        target: Target<'_>,
        cancel: &CancelToken,
    ) -> Result<String, GitError> {
        match target {
            Target::Url(url) => {
                if let Some(address) = alias(url, &self.rewrite_rules(".pushinsteadof", cancel)?) {
                    return Ok(address);
                }
                let mut call = self.call(Kind::Read, ["ls-remote", "--get-url", "--"]);
                call.args.push(url.into());
                let resolved = self.config.run_ok("ls-remote", &call, cancel)?.text();
                let resolved = resolved.trim();
                Ok(if resolved.is_empty() {
                    url.to_owned()
                } else {
                    resolved.to_owned()
                })
            }
        }
    }

    /// The `url.<base>.<suffix>` rules in every config file git reads for this
    /// repository, each as its base and the prefix it replaces.
    fn rewrite_rules(
        &self,
        suffix: &str,
        cancel: &CancelToken,
    ) -> Result<Vec<(String, String)>, GitError> {
        let pattern = format!(r"^url\..*\{suffix}$");
        let call = self.call(
            Kind::Read,
            ["config", "--get-regexp", "-z", pattern.as_str()],
        );
        let output = self.config.run(&call, cancel)?;
        // Exit code 1 is git's answer when there is no such setting.
        if output.code == Some(1) {
            return Ok(Vec::new());
        }
        if !output.success() {
            return Err(GitError::from_failure(
                "config",
                output.code,
                &output.stderr,
            ));
        }
        Ok(rewrite_rules(&output.stdout, suffix))
    }

    /// Pushes `refspec` (`<commit>:refs/heads/<branch>`) to `url`, running the
    /// configured [`PushCommand`] (`git push` or `git send-pack`) and never
    /// falling back from one to the other.
    pub(crate) fn push_ref(
        &self,
        url: &str,
        resolved_address: Option<&str>,
        refspec: &str,
        lease: Option<Lease<'_>>,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        match self.config.push() {
            PushCommand::Push => {
                let mut push = self.call(Kind::Network, ["push", "--quiet", "--no-verify"]);
                if let Some(lease) = lease {
                    push.args.push(
                        format!(
                            "--force-with-lease=refs/heads/{}:{}",
                            lease.branch, lease.base
                        )
                        .into(),
                    );
                }
                push.args.push("--".into());
                push.args.push(url.into());
                push.args.push(refspec.into());
                let push = self.apply_direct_auth(push, url, Direction::Push, auth, cancel)?;
                let output = self.config.run(&push, cancel)?;
                if !output.success() {
                    return Err(push_failure("push", &output));
                }
                Ok(())
            }
            PushCommand::SendPack => {
                let address = match resolved_address {
                    Some(address) => address.to_owned(),
                    None => self.push_address(Target::Url(url), cancel)?,
                };
                PushCommand::SendPack.check(&address)?;
                self.send_pack(&address, refspec, lease, auth, cancel)
            }
        }
    }

    /// Pushes `refspec` (`<commit>:refs/heads/<branch>`) to `address` without
    /// invoking `git push`: `git send-pack` for SSH, `git://` and local
    /// remotes, and `git remote-https` / `git remote-http` (speaking the
    /// documented `gitremote-helpers(7)` protocol over stdin/stdout) for
    /// HTTP(S) remotes. Runs no pre-push hook, and leaves upstream /
    /// remote-tracking bookkeeping to the caller.
    pub(crate) fn send_pack(
        &self,
        address: &str,
        refspec: &str,
        lease: Option<Lease<'_>>,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        match transport(address) {
            Transport::Http => {
                self.remote_http_push("remote-http", address, refspec, lease, auth, cancel)
            }
            Transport::Https => {
                self.remote_http_push("remote-https", address, refspec, lease, auth, cancel)
            }
            Transport::Unreachable(scheme) => Err(GitError::PushTransportUnsupported { scheme }),
            Transport::Local | Transport::Ssh | Transport::Git => {
                let mut call = self.call(Kind::Network, ["send-pack", "--quiet"]);
                if let Some(lease) = lease {
                    call.args.push(
                        format!(
                            "--force-with-lease=refs/heads/{}:{}",
                            lease.branch, lease.base
                        )
                        .into(),
                    );
                }
                call.args.push("--".into());
                call.args.push(address.into());
                call.args.push(refspec.into());
                let output = self.config.run(&call, cancel)?;
                if output.success() {
                    Ok(())
                } else {
                    Err(push_failure("send-pack", &output))
                }
            }
        }
    }

    /// Pushes `refspec` to an HTTP(S) `address` through git's built-in
    /// `remote-http` / `remote-https` helper (`gitremote-helpers(7)`), so
    /// `git push` is never invoked while HTTPS authentication (`GIT_ASKPASS`),
    /// TLS and `--force-with-lease` (`option cas`) work identically.
    fn remote_http_push(
        &self,
        subcommand: &str,
        address: &str,
        refspec: &str,
        lease: Option<Lease<'_>>,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        let mut script = String::from("option verbosity 0\noption progress false\n");
        if let Some(lease) = lease {
            script.push_str(&format!(
                "option cas refs/heads/{}:{}\n",
                lease.branch, lease.base
            ));
        }
        script.push_str(&format!("push {refspec}\n\n\n"));

        let call = self
            .call(
                Kind::Network,
                ["-c", "http.version=HTTP/1.1", subcommand, address, address],
            )
            .with_stdin(script.into_bytes());
        let call = auth::apply(call, address, auth);
        let output = self.config.run(&call, cancel)?;
        parse_remote_http_push(subcommand, refspec, &output)
    }
}

/// Interprets the `gitremote-helpers(7)` stdout protocol for a single `push`:
/// `ok <dst>` (or `ok <dst> up to date`) means the ref landed; `error <dst>
/// <reason>` means the remote refused it.
fn parse_remote_http_push(
    subcommand: &str,
    refspec: &str,
    output: &Output,
) -> Result<(), GitError> {
    let dst = refspec.split_once(':').map_or(refspec, |(_, dst)| dst);
    let ok_exact = format!("ok {dst}");
    let ok_prefix = format!("ok {dst} ");
    let err_prefix = format!("error {dst} ");
    let stdout = output.text();
    for line in stdout.lines() {
        let line = line.trim_end_matches('\r');
        if line == ok_exact || line.starts_with(&ok_prefix) {
            return Ok(());
        }
        if let Some(reason) = line.strip_prefix(&err_prefix) {
            let reason = reason.trim();
            let rejected = reason.contains("non-fast")
                || reason.contains("fetch first")
                || reason.contains("rejected")
                || reason.contains("stale info");
            return Err(if rejected {
                GitError::PushRejected {
                    detail: redact_credentials(reason),
                }
            } else {
                GitError::from_failure(subcommand, output.code, reason)
            });
        }
    }
    Err(push_failure(subcommand, output))
}

/// Reads what `git config --get-regexp -z` prints for `url.<base>.<suffix>`
/// rules: a key and its value per entry, the key in git's lower-case spelling
/// and its base as written. `None` from a lookup prints nothing.
fn rewrite_rules(raw: &[u8], suffix: &str) -> Vec<(String, String)> {
    raw.split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let newline = entry.iter().position(|byte| *byte == b'\n')?;
            let key = String::from_utf8_lossy(&entry[..newline]);
            let base = key.strip_prefix("url.")?.strip_suffix(suffix)?;
            Some((
                base.to_owned(),
                String::from_utf8_lossy(&entry[newline + 1..]).into_owned(),
            ))
        })
        .collect()
}

/// Where `url` is rewritten to by the longest rule whose prefix it starts
/// with, which is the rule git picks; `None` when no rule applies.
fn alias(url: &str, rules: &[(String, String)]) -> Option<String> {
    rules
        .iter()
        .filter(|(_, prefix)| url.starts_with(prefix.as_str()))
        .max_by_key(|(_, prefix)| prefix.len())
        .map(|(base, prefix)| format!("{base}{}", &url[prefix.len()..]))
}

/// What a failed push means: a remote that refuses it because it has commits
/// the pushed one lacks (or, for a leased force push, because it moved on) is
/// [`GitError::PushRejected`]; the rest is classified by its stderr. Both
/// commands report a refusal the same way. `command` names the git command in
/// the error, `push` or `send-pack`.
pub(crate) fn push_failure(command: &str, output: &Output) -> GitError {
    let rejected = output.stderr.contains("[rejected]")
        || output.stderr.contains("non-fast-forward")
        || output.stderr.contains("stale info");
    if rejected {
        GitError::PushRejected {
            detail: redact_credentials(output.stderr.trim()),
        }
    } else {
        GitError::from_failure(command, output.code, &output.stderr)
    }
}

#[cfg(test)]
#[path = "push_tests.rs"]
mod tests;
