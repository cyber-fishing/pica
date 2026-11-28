//! The environment a git child process gets: an allow-list, never the whole
//! parent environment.
//!
//! Authentication is left to what the user already set up: the SSH agent
//! (`SSH_AUTH_SOCK`) and git's credential helpers (found through `HOME` and
//! the git config variables). Variables that would redirect git to another
//! repository or prompt for a secret (`GIT_DIR`, `GIT_ASKPASS`,
//! `SSH_ASKPASS`, tokens, ...) are not passed on. The askpass bridge adds its
//! own variables to one HTTPS call, per call and never from the parent.

use std::ffi::{OsStr, OsString};

/// Variables copied from the parent when present.
const PASSED: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
];

/// Set on every invocation. `LC_ALL=C` keeps stderr classifiable; the prompt
/// switches make a missing credential an error instead of a hang.
const FORCED: &[(&str, &str)] = &[
    ("LC_ALL", "C"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GCM_INTERACTIVE", "never"),
    ("GIT_PAGER", "cat"),
];

const DEFAULT_SSH: &str = "ssh -o BatchMode=yes";

/// The complete environment of a git child process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitEnv {
    vars: Vec<(OsString, OsString)>,
}

impl GitEnv {
    /// Filters the current process environment through the allow-list.
    #[must_use]
    pub fn from_process() -> Self {
        Self::from_vars(std::env::vars_os())
    }

    /// Filters `vars` through the allow-list, then adds the forced settings.
    /// Without an explicit `GIT_SSH` or `GIT_SSH_COMMAND`, ssh runs in batch
    /// mode so a passphrase or host-key question fails instead of waiting.
    #[must_use]
    pub fn from_vars(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        let mut kept: Vec<(OsString, OsString)> = vars
            .into_iter()
            .filter(|(name, _)| PASSED.iter().any(|allowed| OsStr::new(allowed) == name))
            .collect();
        let has_ssh = kept
            .iter()
            .any(|(name, _)| name == "GIT_SSH" || name == "GIT_SSH_COMMAND");
        if !has_ssh {
            kept.push(("GIT_SSH_COMMAND".into(), DEFAULT_SSH.into()));
        }
        kept.extend(
            FORCED
                .iter()
                .map(|(name, value)| ((*name).into(), (*value).into())),
        );
        Self { vars: kept }
    }

    /// The variables to set after clearing the child's environment.
    pub fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.vars
            .iter()
            .map(|(name, value)| (name.as_os_str(), value.as_os_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).into(), (*value).into()))
            .collect()
    }

    fn get<'a>(env: &'a GitEnv, name: &str) -> Option<&'a OsStr> {
        env.iter()
            .find(|(candidate, _)| *candidate == OsStr::new(name))
            .map(|(_, value)| value)
    }

    #[test]
    fn secrets_and_redirections_are_dropped() {
        let env = GitEnv::from_vars(vars(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/user"),
            ("SSH_AUTH_SOCK", "/tmp/agent"),
            ("GITHUB_TOKEN", "canary-token"),
            ("GIT_ASKPASS", "/bin/askpass"),
            ("SSH_ASKPASS", "/bin/askpass"),
            ("GIT_DIR", "/elsewhere"),
            ("GIT_WORK_TREE", "/elsewhere"),
            ("GIT_INDEX_FILE", "/elsewhere"),
            ("AWS_SECRET_ACCESS_KEY", "canary"),
            ("PICA_GIT_ASKPASS", "1"),
            ("PICA_GIT_ASKPASS_USERNAME", "canary-user"),
            ("PICA_GIT_ASKPASS_PASSWORD", "canary-password"),
        ]));
        for dropped in [
            "GITHUB_TOKEN",
            "GIT_ASKPASS",
            "SSH_ASKPASS",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "AWS_SECRET_ACCESS_KEY",
            "PICA_GIT_ASKPASS",
            "PICA_GIT_ASKPASS_USERNAME",
            "PICA_GIT_ASKPASS_PASSWORD",
        ] {
            assert!(get(&env, dropped).is_none(), "{dropped} leaked");
        }
        assert_eq!(get(&env, "PATH"), Some(OsStr::new("/usr/bin")));
        assert_eq!(get(&env, "SSH_AUTH_SOCK"), Some(OsStr::new("/tmp/agent")));
    }

    #[test]
    fn prompts_are_disabled_and_output_is_untranslated() {
        let env = GitEnv::from_vars(vars(&[("LC_ALL", "zh_CN.UTF-8")]));
        assert_eq!(get(&env, "LC_ALL"), Some(OsStr::new("C")));
        assert_eq!(get(&env, "GIT_TERMINAL_PROMPT"), Some(OsStr::new("0")));
        assert_eq!(get(&env, "GCM_INTERACTIVE"), Some(OsStr::new("never")));
    }

    #[test]
    fn ssh_defaults_to_batch_mode_unless_the_user_chose_one() {
        let default = GitEnv::from_vars(vars(&[]));
        assert_eq!(
            get(&default, "GIT_SSH_COMMAND"),
            Some(OsStr::new("ssh -o BatchMode=yes"))
        );
        let chosen = GitEnv::from_vars(vars(&[("GIT_SSH_COMMAND", "ssh -i /k")]));
        assert_eq!(
            get(&chosen, "GIT_SSH_COMMAND"),
            Some(OsStr::new("ssh -i /k"))
        );
        let program = GitEnv::from_vars(vars(&[("GIT_SSH", "/usr/bin/ssh")]));
        assert!(get(&program, "GIT_SSH_COMMAND").is_none());
    }
}
