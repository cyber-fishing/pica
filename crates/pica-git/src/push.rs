//! What a push needs besides `git push`: the address git really pushes to, and
//! `git send-pack` for the machines whose security software stops `git push`.
//! Which command runs is the caller's choice ([`GitConfig::with_push`]); this
//! crate never falls back from one to the other. See
//! `docs/adr/0007-workspace-git.zh-CN.md`.

use crate::auth::{self, HttpsAuth};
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

/// Where a push goes: a configured remote by name, or a bare address.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Target<'a> {
    Remote(&'a str),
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
    /// it. A configured remote is resolved by git (`git remote get-url --push`),
    /// so `pushurl`, `insteadOf` and `pushInsteadOf` count. A bare address
    /// gets the rewrites applied here, by git's rule: the longest matching
    /// `url.<base>.pushInsteadOf` prefix; else the `insteadOf` alias git
    /// reports; else the address as given.
    pub(crate) fn push_address(
        &self,
        target: Target<'_>,
        cancel: &CancelToken,
    ) -> Result<String, GitError> {
        match target {
            Target::Remote(remote) => {
                let mut call = self.call(Kind::Read, ["remote", "get-url", "--push", "--"]);
                call.args.push(remote.into());
                Ok(self
                    .config
                    .run_ok("remote", &call, cancel)?
                    .text()
                    .trim()
                    .to_owned())
            }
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
        remote_name: Option<&str>,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        match transport(address) {
            Transport::Http => self.remote_http_push(
                "remote-http",
                remote_name.unwrap_or(address),
                address,
                refspec,
                lease,
                auth,
                cancel,
            ),
            Transport::Https => self.remote_http_push(
                "remote-https",
                remote_name.unwrap_or(address),
                address,
                refspec,
                lease,
                auth,
                cancel,
            ),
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
    #[allow(clippy::too_many_arguments)]
    fn remote_http_push(
        &self,
        subcommand: &str,
        remote_label: &str,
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
                [
                    "-c",
                    "http.version=HTTP/1.1",
                    subcommand,
                    remote_label,
                    address,
                ],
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
mod tests {
    use super::*;
    use crate::run::GitConfig;

    fn unreachable(address: &str) -> String {
        let Transport::Unreachable(scheme) = transport(address) else {
            panic!("{address} is reachable");
        };
        scheme
    }

    #[test]
    fn addresses_are_read_the_way_git_connects_to_them() {
        for path in [
            "/srv/site.git",
            "./x.git",
            "../x.git",
            "x.git",
            "/srv/笔记 本🙂.git",
            // A colon after a slash belongs to the path.
            "/srv/a:b.git",
            "/srv/a::b.git",
            "file:///srv/site.git",
        ] {
            assert_eq!(transport(path), Transport::Local, "{path}");
        }
        for ssh in [
            "ssh://git@example.com/o/r.git",
            "ssh://example.com:2222/o/r.git",
            "git+ssh://example.com/o/r.git",
            "ssh+git://example.com/o/r.git",
            "git@example.com:o/r.git",
            "example.com:o/r.git",
            "[::1]:o/r.git",
            ":o/r.git",
            // Without `//` this is the host `file`, as git reads it.
            "file:/srv/site.git",
            "a b::o/r.git",
        ] {
            assert_eq!(transport(ssh), Transport::Ssh, "{ssh}");
        }
        assert_eq!(transport("git://example.com/o/r.git"), Transport::Git);

        // A drive letter is a path on Windows and the host `C` anywhere else.
        for drive in ["C:/srv/x.git", r"C:\srv\x.git"] {
            assert_eq!(
                transport(drive),
                if cfg!(windows) {
                    Transport::Local
                } else {
                    Transport::Ssh
                },
                "{drive}"
            );
        }

        assert_eq!(transport("https://github.com/o/r.git"), Transport::Https);
        assert_eq!(
            transport("https://user:pw@example.com/o/r.git"),
            Transport::Https
        );
        assert_eq!(transport("http://example.com/o/r.git"), Transport::Http);

        // The scheme is matched in git's exact case.
        for (address, scheme) in [
            ("ftp://example.com/o/r.git", "ftp"),
            ("ftps://example.com/o/r.git", "ftps"),
            ("rsync://example.com/o/r.git", "rsync"),
            ("FILE:///srv/site.git", "FILE"),
            ("SSH://git@example.com/o/r.git", "SSH"),
            ("HTTPS://github.com/o/r.git", "HTTPS"),
        ] {
            assert_eq!(unreachable(address), scheme, "{address}");
        }
    }

    #[test]
    fn remote_helpers_are_recognised_before_any_other_reading() {
        for (address, helper) in [
            ("ext::sh -c curl", "ext"),
            ("gh::https://github.com/o/r.git", "gh"),
            ("ext::ssh://example.com/o/r.git", "ext"),
            ("my_helper+x.v2::address", "my_helper+x.v2"),
        ] {
            assert_eq!(unreachable(address), helper, "{address}");
        }
        // A name with a slash or a space names no helper, so the address is
        // read like any other: here a path and a host.
        assert_eq!(transport("a/b::c"), Transport::Local);
        assert_eq!(transport("x y::c"), Transport::Ssh);
    }

    #[test]
    fn send_pack_reaches_ssh_git_and_local_remotes_and_refuses_the_rest() {
        for address in [
            "/srv/site.git",
            "file:///srv/site.git",
            "git@example.com:o/r.git",
            "ssh://example.com/o/r.git",
            "git+ssh://example.com/o/r.git",
            "git://example.com/o/r.git",
            "https://github.com/o/r.git",
            "http://example.com/o/r.git",
        ] {
            PushCommand::SendPack
                .check(address)
                .unwrap_or_else(|error| panic!("{address}: {error}"));
            PushCommand::Push
                .check(address)
                .expect("git push reaches everything");
        }
        for (address, scheme) in [
            ("ftp://example.com/o/r.git", "ftp"),
            ("ftps://example.com/o/r.git", "ftps"),
            ("gh::https://github.com/o/r.git", "gh"),
            ("ext::sh -c curl", "ext"),
        ] {
            assert!(
                matches!(
                    PushCommand::SendPack.check(address),
                    Err(GitError::PushTransportUnsupported { scheme: refused }) if refused == scheme
                ),
                "{address}"
            );
            PushCommand::Push
                .check(address)
                .expect("git push reaches everything");
        }
    }

    #[test]
    fn rewrite_rules_are_read_from_git_s_keyed_output() {
        // What `git config --get-regexp -z` prints, entry by entry; the base
        // of the second one is not ASCII and its prefix is empty.
        let raw: Vec<u8> = [
            "url.ssh://git@x/.pushinsteadof\nhttps://gitlab.com/\0",
            "url./tmp/远端 🙂/.pushinsteadof\n\0",
            "url.ssh://long@x/.pushinsteadof\nhttps://gitlab.com/long/\0",
        ]
        .concat()
        .into_bytes();
        assert_eq!(
            rewrite_rules(&raw, ".pushinsteadof"),
            [
                ("ssh://git@x/".to_owned(), "https://gitlab.com/".to_owned()),
                ("/tmp/远端 🙂/".to_owned(), String::new()),
                (
                    "ssh://long@x/".to_owned(),
                    "https://gitlab.com/long/".to_owned()
                ),
            ]
        );
        assert!(rewrite_rules(b"", ".pushinsteadof").is_empty());
        // A setting of another kind is not a rule of this kind.
        assert!(rewrite_rules(b"url.x.insteadof\ny\0", ".pushinsteadof").is_empty());
    }

    #[test]
    fn the_longest_matching_rewrite_wins_as_in_git() {
        let rules = [
            ("ssh://a/".to_owned(), "https://h/".to_owned()),
            ("ssh://long/".to_owned(), "https://h/long/".to_owned()),
            ("ssh://none/".to_owned(), String::new()),
        ];
        assert_eq!(
            alias("https://h/long/x.git", &rules).as_deref(),
            Some("ssh://long/x.git")
        );
        assert_eq!(
            alias("https://h/x.git", &rules).as_deref(),
            Some("ssh://a/x.git")
        );
        // An empty prefix matches everything that nothing longer matches.
        assert_eq!(
            alias("https://other/x.git", &rules).as_deref(),
            Some("ssh://none/https://other/x.git")
        );
        assert_eq!(alias("https://h/x.git", &[]), None);
    }

    #[test]
    fn a_refusal_is_a_rejected_push_whatever_command_reported_it() {
        for stderr in [
            "To https://example.com/o/r.git\n ! [rejected]        1234..5678  main -> main (fetch first)",
            "To /srv/site.git\n ! [rejected]        1234..5678  main -> gh-pages (stale info)",
            "error: failed to push some refs (non-fast-forward)",
        ] {
            let output = Output {
                code: Some(1),
                stdout: Vec::new(),
                stderr: stderr.to_owned(),
                truncated: false,
            };
            assert!(
                matches!(
                    push_failure("send-pack", &output),
                    GitError::PushRejected { .. }
                ),
                "{stderr}"
            );
        }
        let output = Output {
            code: Some(128),
            stdout: Vec::new(),
            stderr: "fatal: 'https://u:pw@h/x' does not appear to be a git repository".to_owned(),
            truncated: false,
        };
        let GitError::Failed {
            command, stderr, ..
        } = push_failure("send-pack", &output)
        else {
            panic!("expected a failed command");
        };
        assert_eq!(command, "send-pack");
        assert!(!stderr.contains("pw@"), "{stderr}");
    }

    #[test]
    fn the_push_command_is_part_of_the_configuration() {
        assert_eq!(GitConfig::system().push(), PushCommand::Push);
        let config = GitConfig::system().with_push(PushCommand::SendPack);
        assert_eq!(config.push(), PushCommand::SendPack);
    }
}
