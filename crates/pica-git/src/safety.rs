//! Refusing repositories whose own config would make git run a program.
//!
//! Hooks, the fsmonitor and signing are switched off on the command line of
//! every call. What remains are settings that name a program for one
//! feature (a clean filter, a credential helper, an ssh command, ...). They
//! are read from the repository-local config only, so the user's global
//! helpers keep working, and any of them makes the repository unusable here
//! rather than silently run.

use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::repo::Repo;
use crate::run::Kind;

/// The first key in `listing` (`git config --list -z` output) that names a
/// program, or that includes another file which could.
///
/// Parses ASCII section and variable names directly from raw bytes so a
/// non-UTF-8 subsection name (e.g. `[filter "\xff"] clean = ...`) can never
/// hide a dangerous config key.
pub(crate) fn dangerous_key(listing: &[u8]) -> Option<String> {
    listing
        .split(|byte| *byte == 0)
        .filter_map(|record| {
            let key = record.split(|byte| *byte == b'\n').next()?;
            (!key.is_empty()).then_some(key)
        })
        .find(|key| is_dangerous_bytes(key))
        .map(|key| String::from_utf8_lossy(key).into_owned())
}

fn is_dangerous_bytes(key: &[u8]) -> bool {
    let Some(last_dot) = key.iter().rposition(|&b| b == b'.') else {
        return false;
    };
    let head = &key[..last_dot];
    let variable = &key[last_dot + 1..];
    let first_dot = head.iter().position(|&b| b == b'.');
    let has_subsection = first_dot.is_some();
    let section = first_dot.map_or(head, |idx| &head[..idx]);

    let Ok(section_str) = std::str::from_utf8(section) else {
        return true;
    };
    let Ok(var_str) = std::str::from_utf8(variable) else {
        return true;
    };
    let section_lower = section_str.to_ascii_lowercase();
    let var_lower = var_str.to_ascii_lowercase();
    match (section_lower.as_str(), var_lower.as_str()) {
        ("filter", "clean" | "smudge" | "process")
        | ("remote", "uploadpack" | "receivepack" | "vcs")
        | ("diff", "command" | "textconv")
        | ("merge", "driver") => has_subsection,
        ("credential", "helper") | ("gpg", "program" | "defaultkeycommand") => true,
        ("diff", "external")
        | ("core", "gitproxy" | "sshcommand" | "askpass" | "alternaterefscommand") => {
            !has_subsection
        }
        ("include" | "includeif", "path") => true,
        _ => false,
    }
}

impl Repo {
    /// Fails with [`GitError::UnsafeRepoConfig`] when the repository-local
    /// config (and its per-worktree config, when enabled) names a program.
    pub(crate) fn ensure_safe_config(&self, cancel: &CancelToken) -> Result<(), GitError> {
        let local = self.call(Kind::Read, ["config", "--local", "--list", "-z"]);
        let local_output = self.config.run_ok("config", &local, cancel)?;
        if local_output.truncated {
            return Err(GitError::UnsafeRepoConfig {
                key: "<local config exceeded safety inspection limit>".to_owned(),
            });
        }
        let listing = local_output.stdout;
        if let Some(key) = dangerous_key(&listing) {
            return Err(GitError::UnsafeRepoConfig { key });
        }
        let worktree_config = listing
            .split(|byte| *byte == 0)
            .any(|record| record.starts_with(b"extensions.worktreeconfig"));
        if worktree_config {
            let call = self.call(Kind::Read, ["config", "--worktree", "--list", "-z"]);
            let output = self.config.run(&call, cancel)?;
            if output.truncated {
                return Err(GitError::UnsafeRepoConfig {
                    key: "<worktree config exceeded safety inspection limit>".to_owned(),
                });
            }
            if let Some(key) = dangerous_key(&output.stdout) {
                return Err(GitError::UnsafeRepoConfig { key });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(entries: &[&str]) -> Vec<u8> {
        let mut raw = Vec::new();
        for entry in entries {
            raw.extend_from_slice(entry.as_bytes());
            raw.push(0);
        }
        raw
    }

    #[test]
    fn program_naming_keys_are_found_whatever_their_case_or_subsection() {
        for key in [
            "filter.lfs.clean",
            "filter.笔记 🙂.smudge",
            "FILTER.x.Process",
            "credential.helper",
            "credential.https://h.example.helper",
            "remote.origin.uploadpack",
            "remote.o.receivepack",
            "core.gitProxy",
            "core.sshCommand",
            "diff.x.command",
            "diff.x.textconv",
            "diff.external",
            "gpg.program",
            "gpg.ssh.program",
            "core.askPass",
            "include.path",
            "includeIf.gitdir:/x/.path",
            "merge.x.driver",
        ] {
            let raw = listing(&[&format!("{key}\n!touch /tmp/x")]);
            assert_eq!(dangerous_key(&raw).as_deref(), Some(key), "{key}");
        }
    }

    #[test]
    fn ordinary_keys_and_neutralised_ones_pass() {
        let raw = listing(&[
            "core.repositoryformatversion\n0",
            "core.hookspath\n/somewhere",
            "core.fsmonitor\nwatchman",
            "user.name\nC+V",
            "remote.origin.url\nhttps://h/r.git",
            "filter.x.required\ntrue",
            "branch.main.remote\norigin",
            "remote.origin.fetch\n+refs/heads/*:refs/remotes/origin/*",
        ]);
        assert_eq!(dangerous_key(&raw), None);
    }

    #[test]
    fn a_value_that_looks_like_a_key_is_not_one() {
        let raw = listing(&["user.name\ncredential.helper"]);
        assert_eq!(dangerous_key(&raw), None);
    }
}
