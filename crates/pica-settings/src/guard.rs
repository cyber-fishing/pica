//! Debug, headless/visual-test, and automated-session profile safety guard.
//!
//! Prevents development builds, visual checks, CI runs, and automated agent
//! sessions from accidentally mounting or overwriting the user's real default
//! config or data directories unless explicitly isolated (`PICA_DATA_DIR` /
//! `PICA_CONFIG_DIR`, or a target directory outside the default user paths) or
//! deliberately opted in with `PICA_ALLOW_USER_DATA=1`.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crate::store::{default_user_config_dir_with, default_user_data_dir_with};

/// Environment variable overriding the user data directory.
pub const ENV_DATA_DIR: &str = "PICA_DATA_DIR";
/// Environment variable overriding the user config directory.
pub const ENV_CONFIG_DIR: &str = "PICA_CONFIG_DIR";
/// Explicit opt-in flag (`1` or `true`) permitting real user data access under
/// debug, headless/visual-test, or automated sessions.
pub const ENV_ALLOW_USER_DATA: &str = "PICA_ALLOW_USER_DATA";

const HEADLESS_ENV_VARS: &[&str] = &["PICA_HEADLESS", "PICA_VISUAL_CHECK", "PICA_VISUAL_TEST"];
const AUTOMATED_ENV_VARS: &[&str] = &[
    "CI",
    "GITHUB_ACTIONS",
    "PICA_AUTOMATED",
    "CLAUDECODE",
    "CODEX_CI",
    "CURSOR_AGENT",
    "ANTIGRAVITY_AGENT",
    "OPENCODE",
];

/// Reason why the profile safety guard is active for the current session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardTrigger {
    /// Compiled with debug assertions (`cfg!(debug_assertions)`).
    DebugBuild,
    /// Running in headless or visual-check test mode.
    HeadlessOrVisualTest,
    /// Running inside CI or an automated agent session.
    AutomatedSession,
}

impl GuardTrigger {
    /// Stable human-readable label included in diagnostic messages.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DebugBuild => "debug build",
            Self::HeadlessOrVisualTest => "headless/visual test",
            Self::AutomatedSession => "automated session",
        }
    }
}

/// Inputs evaluated by [`check_profile_guard`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileGuardConfig {
    /// Whether the process is running a debug build (`cfg!(debug_assertions)`).
    pub debug_build: bool,
    /// Whether headless or visual-test mode is active.
    pub headless_or_visual_test: bool,
    /// Whether an automated / CI / agent session is active.
    pub automated_session: bool,
    /// Explicit opt-in via `PICA_ALLOW_USER_DATA=1`.
    pub allow_user_data: bool,
    /// Explicit `PICA_DATA_DIR` override, when set and non-empty.
    pub data_dir_override: Option<PathBuf>,
    /// Explicit `PICA_CONFIG_DIR` override, when set and non-empty.
    pub config_dir_override: Option<PathBuf>,
    /// Platform default real user config directory (ignoring `PICA_CONFIG_DIR`).
    pub default_user_config_dir: PathBuf,
    /// Platform default real user data directory (ignoring `PICA_DATA_DIR`).
    pub default_user_data_dir: PathBuf,
    /// Optional explicit directory being mounted or written.
    ///
    /// When `Some`, the guard permits any path outside the default real user
    /// config/data directories (such as a temp dir) and rejects paths inside
    /// them unless `allow_user_data` is set. When `None`, the guard validates
    /// the process-wide `PICA_DATA_DIR` / `PICA_CONFIG_DIR` overrides.
    pub target_dir: Option<PathBuf>,
}

impl ProfileGuardConfig {
    /// Builds a configuration from the current process environment and build
    /// mode (`cfg!(debug_assertions)`).
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_env_lookup(cfg!(debug_assertions), |key| std::env::var_os(key))
    }

    /// Builds a configuration from the current process environment for one
    /// specific target directory.
    #[must_use]
    pub fn from_env_for_target(target_dir: impl Into<PathBuf>) -> Self {
        Self::from_env().with_target_dir(target_dir)
    }

    /// Deterministic constructor backed by a caller-supplied environment lookup
    /// closure (avoids mutating process-wide environment variables in tests).
    #[must_use]
    pub fn from_env_lookup<F>(debug_build: bool, lookup: F) -> Self
    where
        F: Fn(&str) -> Option<OsString>,
    {
        let non_empty = |key: &str| lookup(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let is_truthy = |key: &str| {
            lookup(key)
                .and_then(|v| v.into_string().ok())
                .is_some_and(|raw| parse_truthy(&raw))
        };

        let headless_or_visual_test = HEADLESS_ENV_VARS.iter().any(|key| is_truthy(key));
        let automated_session = AUTOMATED_ENV_VARS.iter().any(|key| is_truthy(key));
        let allow_user_data = is_truthy(ENV_ALLOW_USER_DATA);

        Self {
            debug_build,
            headless_or_visual_test,
            automated_session,
            allow_user_data,
            data_dir_override: non_empty(ENV_DATA_DIR),
            config_dir_override: non_empty(ENV_CONFIG_DIR),
            default_user_config_dir: default_user_config_dir_with(&lookup),
            default_user_data_dir: default_user_data_dir_with(&lookup),
            target_dir: None,
        }
    }

    /// Sets an explicit target directory being mounted or written.
    #[must_use]
    pub fn with_target_dir(mut self, target_dir: impl Into<PathBuf>) -> Self {
        self.target_dir = Some(target_dir.into());
        self
    }

    /// Marks the session as headless or visual-check test mode.
    #[must_use]
    pub const fn with_headless_or_visual_test(mut self, enabled: bool) -> Self {
        self.headless_or_visual_test = enabled;
        self
    }

    /// Marks the session as automated (CI or agent run).
    #[must_use]
    pub const fn with_automated_session(mut self, enabled: bool) -> Self {
        self.automated_session = enabled;
        self
    }

    /// Sets the explicit opt-in flag (`PICA_ALLOW_USER_DATA=1`).
    #[must_use]
    pub const fn with_allow_user_data(mut self, allowed: bool) -> Self {
        self.allow_user_data = allowed;
        self
    }

    /// Returns all active guard triggers for this configuration.
    #[must_use]
    pub fn active_triggers(&self) -> Vec<GuardTrigger> {
        let mut triggers = Vec::new();
        if self.debug_build {
            triggers.push(GuardTrigger::DebugBuild);
        }
        if self.headless_or_visual_test {
            triggers.push(GuardTrigger::HeadlessOrVisualTest);
        }
        if self.automated_session {
            triggers.push(GuardTrigger::AutomatedSession);
        }
        triggers
    }
}

/// Error returned when [`check_profile_guard`] blocks access to the default
/// real user config or data directories.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProfileGuardError {
    /// A protected debug, headless/visual-test, or automated session tried to
    /// mount or write a default real user profile directory without isolation
    /// or explicit opt-in.
    #[error(
        "profile safety guard blocked access to real user {kind} directory ({path}) \
         in {triggers} mode. Isolate this run by setting {ENV_DATA_DIR}=<temp-dir> \
         and/or {ENV_CONFIG_DIR}=<temp-dir> (or targeting a directory outside the \
         default user profile), or opt in explicitly with {ENV_ALLOW_USER_DATA}=1."
    )]
    ProtectedUserDirectory {
        /// Which default profile directory was matched (`"config"`, `"data"`, or `"config/data"`).
        kind: &'static str,
        /// The blocked directory path(s).
        path: String,
        /// Active guard trigger(s) that caused protection to engage.
        triggers: String,
    },
}

/// Enforces the Debug / headless / automation profile safety guard.
///
/// # Rules
///
/// 1. Release interactive sessions (no active [`GuardTrigger`]) are always allowed.
/// 2. Explicit opt-in (`allow_user_data` / `PICA_ALLOW_USER_DATA=1`) is allowed.
/// 3. When `config.target_dir` is `Some(target)`:
///    - Any directory outside `default_user_config_dir` and `default_user_data_dir`
///      (e.g., a temporary directory) is allowed.
///    - Any directory inside (or symlinked to) either default real user directory
///      is refused.
/// 4. When `config.target_dir` is `None`:
///    - Refuses unless at least one of `PICA_DATA_DIR` or `PICA_CONFIG_DIR` is
///      explicitly set, AND neither override points inside the default real user
///      config/data directories.
///
/// # Errors
///
/// Returns [`ProfileGuardError::ProtectedUserDirectory`] with clear isolation
/// and opt-in instructions when real user directories would be accessed unsafely.
pub fn check_profile_guard(config: &ProfileGuardConfig) -> Result<(), ProfileGuardError> {
    let triggers = config.active_triggers();
    if triggers.is_empty() || config.allow_user_data {
        return Ok(());
    }

    let trigger_summary = triggers
        .iter()
        .map(|trigger| trigger.as_str())
        .collect::<Vec<_>>()
        .join(", ");

    let match_protected = |candidate: &Path| -> Option<&'static str> {
        let in_config = is_path_within(candidate, &config.default_user_config_dir);
        let in_data = is_path_within(candidate, &config.default_user_data_dir);
        match (in_config, in_data) {
            (true, true) => Some("config/data"),
            (true, false) => Some("config"),
            (false, true) => Some("data"),
            (false, false) => None,
        }
    };

    if let Some(ref target) = config.target_dir {
        if let Some(kind) = match_protected(target) {
            return Err(ProfileGuardError::ProtectedUserDirectory {
                kind,
                path: target.display().to_string(),
                triggers: trigger_summary,
            });
        }
        return Ok(());
    }

    if let Some(ref data_dir) = config.data_dir_override
        && let Some(kind) = match_protected(data_dir)
    {
        return Err(ProfileGuardError::ProtectedUserDirectory {
            kind,
            path: data_dir.display().to_string(),
            triggers: trigger_summary,
        });
    }

    if let Some(ref config_dir) = config.config_dir_override
        && let Some(kind) = match_protected(config_dir)
    {
        return Err(ProfileGuardError::ProtectedUserDirectory {
            kind,
            path: config_dir.display().to_string(),
            triggers: trigger_summary,
        });
    }

    if config.data_dir_override.is_some() || config.config_dir_override.is_some() {
        return Ok(());
    }

    let path = if config.default_user_config_dir == config.default_user_data_dir {
        config.default_user_data_dir.display().to_string()
    } else {
        format!(
            "config={}, data={}",
            config.default_user_config_dir.display(),
            config.default_user_data_dir.display()
        )
    };
    Err(ProfileGuardError::ProtectedUserDirectory {
        kind: "config/data",
        path,
        triggers: trigger_summary,
    })
}

fn parse_truthy(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    !matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

fn is_path_within(candidate: &Path, root: &Path) -> bool {
    if root.as_os_str().is_empty() || candidate.as_os_str().is_empty() {
        return false;
    }
    let norm_root = resolve_with_existing_prefix(root);
    let norm_candidate = resolve_with_existing_prefix(candidate);
    if norm_root.as_os_str().is_empty() {
        return false;
    }
    norm_candidate.starts_with(&norm_root)
}

/// Anchors relative paths against the current working directory and resolves
/// symlinks component-by-component before collapsing `.` and `..`, so neither
/// relative targets (such as `.`) nor `symlink/..` traversals can bypass the
/// profile safety guard.
fn resolve_with_existing_prefix(path: &Path) -> PathBuf {
    let anchored = if path.is_relative() {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    } else {
        path.to_path_buf()
    };
    if let Ok(canon) = std::fs::canonicalize(&anchored) {
        return canon;
    }
    resolve_components_following_symlinks(&anchored, 0)
}

fn resolve_components_following_symlinks(path: &Path, depth: u8) -> PathBuf {
    const MAX_SYMLINK_DEPTH: u8 = 40;
    let mut cur = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => cur.push(prefix.as_os_str()),
            Component::RootDir => cur.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if let Ok(canon) = std::fs::canonicalize(&cur) {
                    cur = canon;
                }
                if !matches!(
                    cur.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_) | Component::ParentDir)
                ) {
                    cur.pop();
                } else if !cur.is_absolute() {
                    cur.push(comp.as_os_str());
                }
            }
            Component::Normal(seg) => {
                cur.push(seg);
                if let Ok(canon) = std::fs::canonicalize(&cur) {
                    cur = canon;
                } else if depth < MAX_SYMLINK_DEPTH
                    && let Ok(meta) = std::fs::symlink_metadata(&cur)
                    && meta.file_type().is_symlink()
                    && let Ok(link_target) = std::fs::read_link(&cur)
                {
                    let combined = if link_target.is_absolute() {
                        link_target
                    } else {
                        cur.parent()
                            .map_or_else(|| link_target.clone(), |p| p.join(&link_target))
                    };
                    cur = resolve_components_following_symlinks(&combined, depth + 1);
                }
            }
        }
    }
    cur
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env_config(debug_build: bool, pairs: &[(&str, &str)]) -> ProfileGuardConfig {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
            .collect();
        ProfileGuardConfig::from_env_lookup(debug_build, |key| map.get(key).cloned())
    }

    #[test]
    fn release_interactive_session_allows_default_user_directories() {
        let home = tempfile::tempdir().expect("home");
        let home_str = home.path().to_str().expect("utf8");
        let cfg = env_config(false, &[("HOME", home_str)]);
        assert!(cfg.active_triggers().is_empty());
        assert!(check_profile_guard(&cfg).is_ok());

        let with_real_target = cfg
            .clone()
            .with_target_dir(cfg.default_user_data_dir.clone());
        assert!(check_profile_guard(&with_real_target).is_ok());
    }

    #[test]
    fn debug_build_rejects_default_user_dir_with_actionable_instructions() {
        let home = tempfile::tempdir().expect("home");
        let home_str = home.path().to_str().expect("utf8");
        let cfg = env_config(true, &[("HOME", home_str)]);
        let err = check_profile_guard(&cfg).expect_err("debug build must refuse real user dir");
        let msg = err.to_string();
        assert!(msg.contains("PICA_DATA_DIR"), "{msg}");
        assert!(msg.contains("PICA_CONFIG_DIR"), "{msg}");
        assert!(msg.contains("PICA_ALLOW_USER_DATA=1"), "{msg}");
        assert!(msg.contains("debug build"), "{msg}");
    }

    #[test]
    fn release_headless_and_automated_sessions_reject_default_user_dir() {
        let home = tempfile::tempdir().expect("home");
        let home_str = home.path().to_str().expect("utf8");

        let headless = env_config(false, &[("HOME", home_str), ("PICA_VISUAL_CHECK", "1")]);
        let err = check_profile_guard(&headless).expect_err("visual check must be guarded");
        assert!(err.to_string().contains("headless/visual test"), "{err}");

        let ci = env_config(false, &[("HOME", home_str), ("CI", "true")]);
        let err = check_profile_guard(&ci).expect_err("CI must be guarded");
        assert!(err.to_string().contains("automated session"), "{err}");

        // Explicit `CI=false` or `PICA_ALLOW_USER_DATA=0` must not trigger/bypass falsely.
        let false_ci = env_config(false, &[("HOME", home_str), ("CI", "false")]);
        assert!(check_profile_guard(&false_ci).is_ok());

        let false_opt_in = env_config(true, &[("HOME", home_str), ("PICA_ALLOW_USER_DATA", "0")]);
        assert!(check_profile_guard(&false_opt_in).is_err());
    }

    #[test]
    fn isolated_env_overrides_and_opt_in_flag_allow_guarded_sessions() {
        let home = tempfile::tempdir().expect("home");
        let isolated = tempfile::tempdir().expect("isolated");
        let home_str = home.path().to_str().expect("utf8");
        let iso_str = isolated.path().to_str().expect("utf8");

        let with_data_override =
            env_config(true, &[("HOME", home_str), ("PICA_DATA_DIR", iso_str)]);
        assert!(check_profile_guard(&with_data_override).is_ok());

        let with_cfg_override =
            env_config(true, &[("HOME", home_str), ("PICA_CONFIG_DIR", iso_str)]);
        assert!(check_profile_guard(&with_cfg_override).is_ok());

        let with_opt_in = env_config(true, &[("HOME", home_str), ("PICA_ALLOW_USER_DATA", "1")]);
        assert!(check_profile_guard(&with_opt_in).is_ok());
    }

    #[test]
    fn explicit_target_dir_outside_real_user_dirs_is_allowed_while_inside_is_blocked() {
        let home = tempfile::tempdir().expect("home");
        let temp_target = tempfile::tempdir().expect("target");
        let home_str = home.path().to_str().expect("utf8");

        let base = env_config(true, &[("HOME", home_str)]);
        // Temp dir outside default real user dirs is allowed even in Debug mode.
        assert!(check_profile_guard(&base.clone().with_target_dir(temp_target.path())).is_ok());

        // Sibling directory with a shared string prefix (`pica-sandbox`) is outside `pica`.
        let sibling = base.default_user_data_dir.with_file_name("pica-sandbox");
        assert!(check_profile_guard(&base.clone().with_target_dir(sibling)).is_ok());

        // Default real user config/data directories and nested subpaths are rejected.
        assert!(
            check_profile_guard(&base.clone().with_target_dir(&base.default_user_config_dir))
                .is_err()
        );
        let nested_real = base.default_user_data_dir.join("drafts/../state.toml");
        assert!(check_profile_guard(&base.clone().with_target_dir(nested_real)).is_err());

        // Pointing PICA_DATA_DIR right back at the default real user dir is also rejected.
        let real_data_str = base.default_user_data_dir.to_str().expect("utf8");
        let sneaky = env_config(
            true,
            &[("HOME", home_str), ("PICA_DATA_DIR", real_data_str)],
        );
        assert!(check_profile_guard(&sneaky).is_err());

        // Explicit opt-in still permits real user target dir when deliberately requested.
        assert!(
            check_profile_guard(
                &base
                    .clone()
                    .with_target_dir(&base.default_user_data_dir)
                    .with_allow_user_data(true)
            )
            .is_ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_pointing_to_real_user_dir_is_blocked() {
        let home = tempfile::tempdir().expect("home");
        let link_root = tempfile::tempdir().expect("link");
        let home_str = home.path().to_str().expect("utf8");

        let base = env_config(true, &[("HOME", home_str)]);
        std::fs::create_dir_all(&base.default_user_data_dir).expect("mkdir");
        let link_path = link_root.path().join("sneaky-link");
        std::os::unix::fs::symlink(&base.default_user_data_dir, &link_path).expect("symlink");

        let err = check_profile_guard(&base.with_target_dir(link_path.join("state.toml")))
            .expect_err("symlink into real user data dir must be blocked");
        assert!(err.to_string().contains("PICA_ALLOW_USER_DATA=1"), "{err}");
    }
}
