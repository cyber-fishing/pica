//! One module per subcommand.

use std::path::Path;
use std::process::ExitCode;

use pica_settings::SettingsStore;

/// Opens `settings.toml` from `config_dir`, or the user's default config location
/// (falling back to in-memory defaults when a guarded debug/automated session did
/// not isolate or opt into real user profile access).
pub(crate) fn open_settings_store(config_dir: Option<&Path>) -> SettingsStore {
    match config_dir {
        Some(dir) => SettingsStore::load(dir.join("settings.toml")),
        None => open_user_settings_if_allowed(),
    }
}

/// Loads `SettingsStore::user()` only when the profile safety guard permits
/// reading the default user profile; otherwise returns an isolated in-memory
/// default store so workspace-scoped commands in debug/automated sessions never
/// silently depend on real user settings.
pub(crate) fn open_user_settings_if_allowed() -> SettingsStore {
    if pica_settings::check_profile_guard(&pica_settings::ProfileGuardConfig::from_env()).is_ok() {
        SettingsStore::user()
    } else {
        SettingsStore::in_memory()
    }
}

pub mod artifact;
pub mod backup;
pub mod check;
mod check_output;
pub mod clean;
pub mod comment;
pub mod control;
mod control_verify;
pub mod daemon;
pub mod export;
pub mod export_site;
pub mod format;
pub mod glossary;
pub mod media;
pub mod op;
mod op_mock;
mod op_scenario;
pub mod open_cmd;
pub mod plugins;
pub mod prompt;
pub mod publish_site;
pub mod search;
#[cfg(feature = "dev-tools")]
pub mod state_graph;
pub mod style;
pub mod update;
pub mod verify;
pub mod watch;

/// How a command that ran to completion ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing to report: exit code 0.
    Success,
    /// The command found diagnostic errors or formatting differences: exit code 1.
    Problems,
    /// The command finished but could not look at every file it was given
    /// (`check` only): exit code 2.
    Skipped,
    /// The command finished but its result is partial (`search` only): hits
    /// were cut off at `--limit` or some files could not be searched. The hits
    /// and the skipped paths are still printed. Exit code 3.
    Incomplete,
}

impl Outcome {
    /// The process exit code.
    pub fn exit_code(self) -> ExitCode {
        match self {
            Self::Success => ExitCode::SUCCESS,
            Self::Problems => ExitCode::from(1),
            Self::Skipped => ExitCode::from(2),
            Self::Incomplete => ExitCode::from(3),
        }
    }
}
