//! Exact child environment for `lark-cli`.
//!
//! Authentication stays in the CLI's own user configuration. In particular no
//! `LARK_*` / `FEISHU_*`, Node loader, endpoint or token variable is inherited.

use std::ffi::{OsStr, OsString};
use std::fmt;

const PASSED: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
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

const FORCED: &[(&str, &str)] = &[
    ("LC_ALL", "C"),
    ("LANG", "C"),
    ("NO_COLOR", "1"),
    ("CI", "1"),
    ("TERM", "dumb"),
    ("NO_UPDATE_NOTIFIER", "1"),
];

/// The complete environment installed after `env_clear`.
#[derive(Clone, PartialEq, Eq)]
pub struct LarkEnv {
    vars: Vec<(OsString, OsString)>,
}

impl fmt::Debug for LarkEnv {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LarkEnv")
            .field(
                "variables",
                &self
                    .vars
                    .iter()
                    .map(|(name, _)| (name, "[redacted]"))
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl LarkEnv {
    /// Filters the current process environment.
    #[must_use]
    pub fn from_process() -> Self {
        Self::from_vars(std::env::vars_os())
    }

    /// Filters `vars` through the allow-list and installs noninteractive,
    /// deterministic output settings.
    #[must_use]
    pub fn from_vars(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        let mut kept: Vec<_> = vars
            .into_iter()
            .filter(|(name, _)| PASSED.iter().any(|allowed| OsStr::new(allowed) == name))
            .collect();
        kept.extend(
            FORCED
                .iter()
                .map(|(name, value)| ((*name).into(), (*value).into())),
        );
        Self { vars: kept }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.vars
            .iter()
            .map(|(name, value)| (name.as_os_str(), value.as_os_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(env: &'a LarkEnv, name: &str) -> Option<&'a OsStr> {
        env.iter()
            .find(|(candidate, _)| *candidate == OsStr::new(name))
            .map(|(_, value)| value)
    }

    #[test]
    fn secrets_identity_overrides_and_node_loaders_are_dropped() {
        let env = LarkEnv::from_vars(
            [
                ("PATH", "/usr/bin"),
                ("HOME", "/home/user"),
                (
                    "HTTPS_PROXY",
                    "http://canary-user:canary-password@proxy.example",
                ),
                ("LARK_APP_ID", "canary-app"),
                ("LARK_APP_SECRET", "canary-secret"),
                ("FEISHU_BASE_URL", "https://evil.example"),
                ("LARK_ACCESS_TOKEN", "canary-token"),
                ("NODE_OPTIONS", "--require /tmp/inject.js"),
                ("LD_PRELOAD", "/tmp/inject.so"),
            ]
            .into_iter()
            .map(|(name, value)| (name.into(), value.into())),
        );
        assert_eq!(get(&env, "PATH"), Some(OsStr::new("/usr/bin")));
        assert_eq!(get(&env, "HOME"), Some(OsStr::new("/home/user")));
        for dropped in [
            "LARK_APP_ID",
            "LARK_APP_SECRET",
            "FEISHU_BASE_URL",
            "LARK_ACCESS_TOKEN",
            "NODE_OPTIONS",
            "LD_PRELOAD",
        ] {
            assert_eq!(get(&env, dropped), None, "{dropped} leaked");
        }
        assert_eq!(get(&env, "LC_ALL"), Some(OsStr::new("C")));
        assert_eq!(get(&env, "CI"), Some(OsStr::new("1")));
        let debug = format!("{env:?}");
        assert!(debug.contains("HTTPS_PROXY"));
        assert!(!debug.contains("canary-user"));
        assert!(!debug.contains("canary-password"));
        assert!(!debug.contains("/home/user"));
    }
}
