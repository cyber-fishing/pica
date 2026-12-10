//! Secret credential storage for `pica-sync` (OS Keychain in production,
//! strictly in-memory in tests).
//!
//! Secrets (S3 Secret Access Key, WebDAV Password, E2EE Passphrase) NEVER live
//! inside `.pica-sync.toml` or workspace files.

use std::collections::BTreeMap;
use std::sync::Mutex;

use secrecy::{ExposeSecret as _, SecretString};

use crate::error::{SyncError, SyncResult};

const KEYRING_SERVICE: &str = "pica-sync";

/// Which secret slot to read or write for a given `repo_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SecretSlot {
    /// S3 Secret Access Key.
    S3SecretKey,
    /// WebDAV password or app-specific password.
    WebDavPassword,
    /// Optional client-side E2EE passphrase.
    E2eePassphrase,
}

impl SecretSlot {
    fn account_key(self, repo_id: &str) -> String {
        let suffix = match self {
            Self::S3SecretKey => "s3-secret",
            Self::WebDavPassword => "webdav-pass",
            Self::E2eePassphrase => "e2ee-pass",
        };
        format!("{repo_id}:{suffix}")
    }
}

/// Bundle of optional secrets needed to open a configured repository.
#[derive(Clone, Debug, Default)]
pub struct RepoSecrets {
    /// S3 Secret Access Key (required for `BackendConfig::S3`).
    pub s3_secret_key: Option<SecretString>,
    /// WebDAV password/token (required for `BackendConfig::WebDav`).
    pub webdav_password: Option<SecretString>,
    /// E2EE passphrase (required when `SyncRepoConfig::encrypted == true`).
    pub e2ee_passphrase: Option<SecretString>,
}

/// Abstract secret store so desktop/CLI uses the OS Keychain while unit tests
/// remain completely isolated in memory.
pub trait SyncCredentialStore: Send + Sync {
    /// Stores `secret` under `(repo_id, slot)`.
    fn set(&self, repo_id: &str, slot: SecretSlot, secret: &SecretString) -> SyncResult<()>;

    /// Reads the secret stored at `(repo_id, slot)`, returning `Ok(None)` when absent.
    fn get(&self, repo_id: &str, slot: SecretSlot) -> SyncResult<Option<SecretString>>;

    /// Deletes the secret stored at `(repo_id, slot)` if present.
    fn delete(&self, repo_id: &str, slot: SecretSlot) -> SyncResult<()>;

    /// Loads all three secret slots for `repo_id` at once.
    fn load_all(&self, repo_id: &str) -> SyncResult<RepoSecrets> {
        Ok(RepoSecrets {
            s3_secret_key: self.get(repo_id, SecretSlot::S3SecretKey)?,
            webdav_password: self.get(repo_id, SecretSlot::WebDavPassword)?,
            e2ee_passphrase: self.get(repo_id, SecretSlot::E2eePassphrase)?,
        })
    }
}

/// OS Keychain credential store backed by the `keyring` crate (macOS Keychain,
/// Windows Credential Manager, Linux Secret Service).
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyringSyncCredentials;

impl SyncCredentialStore for KeyringSyncCredentials {
    fn set(&self, repo_id: &str, slot: SecretSlot, secret: &SecretString) -> SyncResult<()> {
        let account = slot.account_key(repo_id);
        let entry = keyring::Entry::new(KEYRING_SERVICE, &account)
            .map_err(|e| SyncError::CredentialStore(e.to_string()))?;
        entry
            .set_password(secret.expose_secret())
            .map_err(|e| SyncError::CredentialStore(e.to_string()))
    }

    fn get(&self, repo_id: &str, slot: SecretSlot) -> SyncResult<Option<SecretString>> {
        let account = slot.account_key(repo_id);
        let entry = keyring::Entry::new(KEYRING_SERVICE, &account)
            .map_err(|e| SyncError::CredentialStore(e.to_string()))?;
        match entry.get_password() {
            Ok(pw) => Ok(Some(SecretString::from(pw))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(SyncError::CredentialStore(err.to_string())),
        }
    }

    fn delete(&self, repo_id: &str, slot: SecretSlot) -> SyncResult<()> {
        let account = slot.account_key(repo_id);
        let entry = keyring::Entry::new(KEYRING_SERVICE, &account)
            .map_err(|e| SyncError::CredentialStore(e.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(SyncError::CredentialStore(err.to_string())),
        }
    }
}

/// Strictly in-memory credential store for isolated tests and headless environments.
#[derive(Debug, Default)]
pub struct MemorySyncCredentials {
    inner: Mutex<BTreeMap<String, String>>,
}

impl SyncCredentialStore for MemorySyncCredentials {
    fn set(&self, repo_id: &str, slot: SecretSlot, secret: &SecretString) -> SyncResult<()> {
        let mut map = self
            .inner
            .lock()
            .map_err(|_| SyncError::CredentialStore("memory store poisoned".into()))?;
        map.insert(slot.account_key(repo_id), secret.expose_secret().to_owned());
        Ok(())
    }

    fn get(&self, repo_id: &str, slot: SecretSlot) -> SyncResult<Option<SecretString>> {
        let map = self
            .inner
            .lock()
            .map_err(|_| SyncError::CredentialStore("memory store poisoned".into()))?;
        Ok(map
            .get(&slot.account_key(repo_id))
            .cloned()
            .map(SecretString::from))
    }

    fn delete(&self, repo_id: &str, slot: SecretSlot) -> SyncResult<()> {
        let mut map = self
            .inner
            .lock()
            .map_err(|_| SyncError::CredentialStore("memory store poisoned".into()))?;
        map.remove(&slot.account_key(repo_id));
        Ok(())
    }
}
