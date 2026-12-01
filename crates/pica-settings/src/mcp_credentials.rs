//! Persisted MCP role assignments. An issued secret is only returned to the caller.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// One currently assigned role per registered principal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    /// May submit proposals under the workspace's write policy.
    Author,
    /// May review proposals subject to the host's review policy.
    Reviewer,
}

/// The durable binding for an issued credential. Only its verifier is stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisteredAgent {
    principal: String,
    role: AgentRole,
    credential_id: String,
    digest: String,
}

impl RegisteredAgent {
    /// Stable across reconnects, rotations, and role changes.
    pub fn principal(&self) -> &str {
        &self.principal
    }

    /// Current role.
    pub fn role(&self) -> AgentRole {
        self.role
    }

    /// Public identifier shown in Settings.
    pub fn fingerprint(&self) -> &str {
        &self.credential_id
    }
}

/// The OS credential generator was unavailable or a principal no longer exists.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    /// The host could not provide cryptographic randomness.
    #[error("could not get operating-system randomness")]
    Random,
    /// The selected principal was removed before its credential was changed.
    #[error("this MCP principal is no longer registered")]
    UnknownPrincipal,
}

/// The current registry of durable role bindings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct McpCredentials(Vec<RegisteredAgent>);

impl McpCredentials {
    /// The registered principals, in registration order.
    pub fn agents(&self) -> &[RegisteredAgent] {
        &self.0
    }

    /// Issues one credential, optionally replacing a principal's existing
    /// credential and role without changing its stable identity.
    ///
    /// # Errors
    ///
    /// Returns an error if randomness is unavailable or the principal is gone.
    pub fn issue(
        &mut self,
        principal: Option<&str>,
        role: AgentRole,
    ) -> Result<String, CredentialError> {
        let index = principal
            .map(|id| {
                self.0
                    .iter()
                    .position(|agent| agent.principal == id)
                    .ok_or(CredentialError::UnknownPrincipal)
            })
            .transpose()?;
        let mut random = [0_u8; 64];
        getrandom::fill(&mut random).map_err(|_| CredentialError::Random)?;
        let credential_id = hex(&random[16..32]);
        let token = format!("{credential_id}.{}", hex(&random[32..]));
        let agent = RegisteredAgent {
            principal: principal.map_or_else(|| hex(&random[..16]), str::to_owned),
            role,
            credential_id,
            digest: hex(&verifier(&token)),
        };
        if let Some(index) = index {
            self.0[index] = agent;
        } else {
            self.0.push(agent);
        }
        Ok(token)
    }

    /// Revokes the credential and invalidates bindings from existing sessions.
    pub fn revoke(&mut self, principal: &str) {
        self.0.retain(|agent| agent.principal != principal);
    }

    /// Verifies a secret received on the current-user socket.
    pub fn authenticate(&self, token: &str) -> Option<&RegisteredAgent> {
        let (id, secret) = token.split_once('.')?;
        if !is_hex(id, 32) || !is_hex(secret, 64) {
            return None;
        }
        let agent = self.0.iter().find(|agent| agent.credential_id == id)?;
        let digest = hex(&verifier(token));
        bool::from(agent.digest.as_bytes().ct_eq(digest.as_bytes())).then_some(agent)
    }

    /// Rechecks a socket binding against committed settings, including rotations.
    pub fn is_current(&self, binding: &RegisteredAgent) -> bool {
        self.0.contains(binding)
    }

    pub(crate) fn is_valid(&self) -> bool {
        let mut principals = BTreeSet::new();
        let mut credentials = BTreeSet::new();
        self.0.iter().all(|agent| {
            is_hex(&agent.principal, 32)
                && is_hex(&agent.credential_id, 32)
                && is_hex(&agent.digest, 64)
                && principals.insert(&agent.principal)
                && credentials.insert(&agent.credential_id)
        })
    }
}

fn verifier(token: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"pica:live-mcp-credential:v1\0");
    hash.update(token.as_bytes());
    hash.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}

fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn settings_persist_only_verifiers_and_rotation_and_revocation_invalidate_bindings() {
        let mut settings = Settings::default();
        let token = settings
            .mcp
            .credentials
            .issue(None, AgentRole::Author)
            .unwrap();
        let author = settings
            .mcp
            .credentials
            .authenticate(&token)
            .unwrap()
            .clone();
        let (_, secret) = token.split_once('.').unwrap();
        let contents = settings.to_toml().unwrap();
        assert!(!contents.contains(secret));
        let mut settings = Settings::from_toml(&contents).unwrap();
        let registry = &mut settings.mcp.credentials;
        assert_eq!(registry.authenticate(&token), Some(&author));
        let rotated = registry
            .issue(Some(author.principal()), AgentRole::Reviewer)
            .unwrap();
        assert!(registry.authenticate(&token).is_none());
        assert!(!registry.is_current(&author));
        let reviewer = registry.authenticate(&rotated).unwrap().clone();
        assert_eq!(reviewer.principal(), author.principal());
        assert_eq!(reviewer.role(), AgentRole::Reviewer);
        registry.revoke(reviewer.principal());
        assert!(registry.authenticate(&rotated).is_none());
        assert!(!registry.is_current(&reviewer));
    }
}
