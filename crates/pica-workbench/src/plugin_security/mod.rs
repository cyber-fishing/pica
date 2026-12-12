//! Plugin permission trust gate, SHA-256 content-hash approval store, and
//! zero-leak `{{secret:name}}` outbound HTTP proxy (Issue #502).
//!
//! # Security Invariants
//! 1. **Manifest vs Approval separation**: a plugin's `plugin.toml` only
//!    *requests* capabilities ([`ManifestPermissionRequest`]). Effective grants
//!    live exclusively in the user's local persisted [`PluginApprovalStore`].
//! 2. **Content-hash trust gate**: every high-risk capability (`fs.read_dir`,
//!    `fs.write_dir`, `net.http`, `process.exec`, `secrets.proxy`, plus any
//!    directory, domain, command, or secret allowlist) is bound to the exact
//!    SHA-256 hash of the plugin's script/bundle. Modifying even 1 byte of the
//!    plugin automatically invalidates all prior high-risk grants and requires
//!    fresh user approval.
//! 3. **Zero-leak `{{secret:name}}` proxy**: plugins pass placeholder tokens
//!    (`{{secret:api_key}}`) in HTTPS headers or URL paths/queries. The host
//!    substitutes plaintext secrets ONLY after verifying `https://`, an exact
//!    approved domain match, an approved secret slot, and a valid content hash.
//!    Plaintext secrets NEVER enter plugin memory or `Debug` logs.

mod hash;
mod proxy;
mod record;
mod store;

pub use self::hash::{hash_plugin_bundle, hash_plugin_dir, sha256_bytes, sha256_hex};
pub use self::proxy::{
    InMemorySecretVault, OutboundHttpRequest, ResolvedHttpRequest, SecretProxy, SecretValue,
    SecretVault,
};
pub use self::record::{
    ApprovalReason, ManifestPermissionRequest, PluginApprovalRecord, TrustDecision,
};
pub use self::store::PluginApprovalStore;

/// Schema version of the persisted `plugin-approvals.json` store.
pub const APPROVAL_STORE_SCHEMA_VERSION: u32 = 1;
/// Hard size limit when loading `plugin-approvals.json` from disk (1 MiB).
const APPROVAL_STORE_MAX_BYTES: usize = 1024 * 1024;
/// Standard redaction marker emitted in `Debug` / `Display` / scrubbed outputs.
pub const REDACTED_MARKER: &str = "[REDACTED]";

/// Errors raised by plugin trust evaluation, approval persistence, or secret proxying.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PluginSecurityError {
    /// Approval store JSON or file IO failed.
    #[error("plugin approval store error: {0}")]
    Store(String),
    /// A plugin manifest or approval record contained an invalid identifier or value.
    #[error("invalid security field '{field}': {reason}")]
    InvalidField {
        /// Affected field name.
        field: &'static str,
        /// Explanation.
        reason: String,
    },
    /// A requested permission is not declared in `plugin-contract.json`.
    #[error("unknown plugin permission '{permission}'")]
    UnknownPermission {
        /// Unknown permission identifier.
        permission: String,
    },
    /// Plugin has no local user approval record.
    #[error("plugin '{plugin_id}' has no user approval for '{scope}'")]
    NotApproved {
        /// Plugin identifier.
        plugin_id: String,
        /// Denied capability or target scope.
        scope: String,
    },
    /// Plugin content SHA-256 changed since the user approved its high-risk grants.
    #[error(
        "plugin '{plugin_id}' content hash changed (approved {approved}, current {current}); re-approval required"
    )]
    ContentHashMismatch {
        /// Plugin identifier.
        plugin_id: String,
        /// Previously approved SHA-256 hex digest.
        approved: String,
        /// Current SHA-256 hex digest.
        current: String,
    },
    /// Requested filesystem path escaped an approved directory or had no approval.
    #[error("plugin '{plugin_id}' is not approved to access path '{path}'")]
    DirectoryDenied {
        /// Plugin identifier.
        plugin_id: String,
        /// Denied path display string.
        path: String,
    },
    /// Requested HTTPS domain is not in the plugin's approved domain whitelist.
    #[error("plugin '{plugin_id}' is not approved to contact domain '{domain}'")]
    DomainDenied {
        /// Plugin identifier.
        plugin_id: String,
        /// Denied host.
        domain: String,
    },
    /// Requested external binary is not in the plugin's approved command whitelist.
    #[error("plugin '{plugin_id}' is not approved to execute command '{command}'")]
    CommandDenied {
        /// Plugin identifier.
        plugin_id: String,
        /// Denied command.
        command: String,
    },
}

/// Errors raised by [`SecretProxy`] when validating or injecting `{{secret:name}}`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SecretProxyError {
    /// Outbound URL violated HTTPS-only or safe-host rules.
    #[error("unsafe outbound URL: {0}")]
    InvalidUrl(String),
    /// Malformed or unsafe `{{secret:...}}` placeholder syntax.
    #[error("invalid secret placeholder: {0}")]
    InvalidPlaceholder(String),
    /// Underlying trust, domain-whitelist, or content-hash check failed.
    #[error(transparent)]
    Security(#[from] PluginSecurityError),
    /// Secret slot was approved but is missing from the host [`SecretVault`].
    #[error("secret '{name}' is not configured in the host secret vault")]
    SecretNotFound {
        /// Secret slot name (never its value).
        name: String,
    },
}

fn validate_sha256_hex(hash: &str) -> Result<(), PluginSecurityError> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(PluginSecurityError::InvalidField {
            field: "content_hash",
            reason: "content hash must be a 64-character SHA-256 hex digest".to_owned(),
        });
    }
    Ok(())
}

fn normalize_domain(domain: &str) -> Result<String, PluginSecurityError> {
    let trimmed = domain.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || trimmed.contains("://")
        || trimmed.contains('/')
        || trimmed.contains('@')
        || trimmed.contains('*')
        || trimmed.contains("{{")
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(PluginSecurityError::InvalidField {
            field: "allowed_domains",
            reason: format!("invalid domain '{domain}' (must be an exact lowercase hostname)"),
        });
    }
    for label in trimmed.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(PluginSecurityError::InvalidField {
                field: "allowed_domains",
                reason: format!("invalid hostname label in domain '{domain}'"),
            });
        }
    }
    Ok(trimmed)
}

fn validate_secret_name(name: &str) -> Result<(), PluginSecurityError> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(PluginSecurityError::InvalidField {
            field: "secrets",
            reason: format!("invalid secret slot name '{name}'"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
