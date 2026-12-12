//! Agent identity attribution (`agent_from_env` / explicit CLI client) and
//! Live desktop authorization types.

/// Environment variable fingerprints mapped to canonical agent display names,
/// evaluated in deterministic priority order.
pub const AGENT_ENV_FINGERPRINTS: &[(&str, &str)] = &[
    ("CLAUDECODE", "Claude Code"),
    ("CODEX_SANDBOX", "Codex"),
    ("CURSOR_TRACE_ID", "Cursor"),
    ("GEMINI_CLI", "Gemini CLI"),
    ("OPENCODE", "OpenCode"),
    ("AIDER_MODEL", "Aider"),
];

/// Infers the active AI agent's display name from known environment variable
/// fingerprints (such as `CLAUDECODE`, `CODEX_SANDBOX`, `CURSOR_TRACE_ID`,
/// `GEMINI_CLI`, `OPENCODE`, and `AIDER_MODEL`).
#[must_use]
pub fn agent_from_env() -> Option<&'static str> {
    agent_from_env_lookup(|key| std::env::var(key).ok())
}

/// Pure, testable variant of [`agent_from_env`] accepting a custom lookup
/// function so callers and tests need not mutate process-wide environment state.
#[must_use]
pub fn agent_from_env_lookup<F>(lookup: F) -> Option<&'static str>
where
    F: Fn(&str) -> Option<String>,
{
    for &(var, display_name) in AGENT_ENV_FINGERPRINTS {
        if let Some(raw) = lookup(var)
            && is_truthy_env_value(&raw)
        {
            return Some(display_name);
        }
    }
    None
}

/// Resolves the caller's display name: an explicit non-empty override wins,
/// followed by [`agent_from_env`], falling back to `fallback`.
#[must_use]
pub fn resolve_client_identity(explicit: Option<&str>, fallback: &str) -> String {
    resolve_client_identity_with(explicit, fallback, |key| std::env::var(key).ok())
}

/// Pure variant of [`resolve_client_identity`] using a custom environment lookup.
#[must_use]
pub fn resolve_client_identity_with<F>(explicit: Option<&str>, fallback: &str, lookup: F) -> String
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(name) = explicit.map(str::trim).filter(|name| !name.is_empty()) {
        return name.to_owned();
    }
    agent_from_env_lookup(lookup).unwrap_or(fallback).to_owned()
}

fn is_truthy_env_value(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty() && trimmed != "0" && !trimmed.eq_ignore_ascii_case("false")
}

/// The host's current authorization of a Live connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LiveAgent {
    /// Compatibility connection with an identity scoped to this socket.
    #[default]
    Anonymous,
    /// Author bound to a registered principal.
    Author(String),
    /// Reviewer bound to a registered principal.
    Reviewer(String),
    /// A previously registered connection whose binding was revoked.
    Revoked,
}

impl LiveAgent {
    /// Returns the registered principal name, if authenticated.
    #[must_use]
    pub fn principal(&self) -> Option<&str> {
        match self {
            Self::Author(principal) | Self::Reviewer(principal) => Some(principal),
            Self::Anonymous | Self::Revoked => None,
        }
    }

    /// Whether this connection holds the Live Reviewer role.
    #[must_use]
    pub const fn is_reviewer(&self) -> bool {
        matches!(self, Self::Reviewer(_))
    }
}

/// Proposal ownership is independent of the model's display name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProposalOwner {
    pub(crate) session: Option<u64>,
    pub(crate) principal: Option<String>,
}

impl ProposalOwner {
    pub(crate) fn matches(&self, other: &Self) -> bool {
        match &self.principal {
            Some(principal) => other.principal.as_ref() == Some(principal),
            None => other.principal.is_none() && self.session == other.session,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_all_supported_agent_env_fingerprints() {
        for &(var, expected) in AGENT_ENV_FINGERPRINTS {
            let detected = agent_from_env_lookup(|key| (key == var).then(|| "1".to_owned()));
            assert_eq!(detected, Some(expected), "env var {var}");
        }
    }

    #[test]
    fn ignores_empty_zero_and_false_env_values() {
        for disabled in ["", "  ", "0", "false", "FALSE"] {
            let detected =
                agent_from_env_lookup(|key| (key == "CLAUDECODE").then(|| disabled.to_owned()));
            assert_eq!(detected, None, "value {disabled:?}");
        }
        assert_eq!(
            agent_from_env_lookup(|key| (key == "CODEX_SANDBOX").then(|| "seatbelt".to_owned())),
            Some("Codex")
        );
    }

    #[test]
    fn explicit_client_overrides_env_detection() {
        let resolved = resolve_client_identity_with(Some("  CustomBot  "), "pica-cli", |key| {
            (key == "CLAUDECODE").then(|| "1".to_owned())
        });
        assert_eq!(resolved, "CustomBot");

        let from_env = resolve_client_identity_with(None, "pica-cli", |key| {
            (key == "GEMINI_CLI").then(|| "true".to_owned())
        });
        assert_eq!(from_env, "Gemini CLI");

        let fallback = resolve_client_identity_with(Some("   "), "pica-cli", |_| None);
        assert_eq!(fallback, "pica-cli");
    }
}
