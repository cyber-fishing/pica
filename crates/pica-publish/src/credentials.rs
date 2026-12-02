//! Where a target's secrets live.
//!
//! Secrets belong in the operating system's credential store (macOS Keychain,
//! Windows Credential Manager, Linux Secret Service) and nowhere else: never in
//! the workspace, the settings file or a log (#212). Where no such store exists
//! the fallback is [`MemoryCredentials`]: the host asks once per session, the
//! secret stays in memory and disappears when the app quits. There is no file
//! or "encrypted file" store, because its key could only sit on the same
//! machine.
//!
//! Git targets keep using the user's own SSH agent or credential helper and the
//! GitHub sign-in's askpass bridge; they hold no secret in this layer.

use std::collections::HashMap;
use std::sync::Mutex;

use secrecy::SecretString;

/// Why a credential could not be read or stored.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    /// The store cannot be used right now (locked, not installed, denied).
    #[error("the credential store is unavailable: {0}")]
    Unavailable(String),
}

/// A place that keeps secrets by service and account.
pub trait CredentialStore: Send + Sync {
    /// The secret of `account` at `service`, if there is one.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Unavailable`].
    fn get(&self, service: &str, account: &str) -> Result<Option<SecretString>, CredentialError>;

    /// Stores or replaces a secret.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Unavailable`].
    fn set(
        &self,
        service: &str,
        account: &str,
        secret: SecretString,
    ) -> Result<(), CredentialError>;

    /// Removes a secret; removing a missing one is not an error.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Unavailable`].
    fn delete(&self, service: &str, account: &str) -> Result<(), CredentialError>;
}

/// Secrets held in memory for the life of the process.
#[derive(Default)]
pub struct MemoryCredentials {
    secrets: Mutex<HashMap<(String, String), SecretString>>,
}

impl MemoryCredentials {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn secrets(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), SecretString>> {
        self.secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl CredentialStore for MemoryCredentials {
    fn get(&self, service: &str, account: &str) -> Result<Option<SecretString>, CredentialError> {
        Ok(self
            .secrets()
            .get(&(service.to_owned(), account.to_owned()))
            .cloned())
    }

    fn set(
        &self,
        service: &str,
        account: &str,
        secret: SecretString,
    ) -> Result<(), CredentialError> {
        self.secrets()
            .insert((service.to_owned(), account.to_owned()), secret);
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), CredentialError> {
        self.secrets()
            .remove(&(service.to_owned(), account.to_owned()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    #[test]
    fn a_secret_is_kept_replaced_and_deleted_by_service_and_account() {
        let store = MemoryCredentials::new();
        assert!(store.get("博客 🙂", "me").expect("get").is_none());
        store
            .set("博客 🙂", "me", SecretString::from("one"))
            .expect("set");
        store
            .set("other", "me", SecretString::from("two"))
            .expect("set");
        store
            .set("博客 🙂", "me", SecretString::from("three"))
            .expect("replace");
        let kept = store.get("博客 🙂", "me").expect("get").expect("present");
        assert_eq!(kept.expose_secret(), "three");
        store.delete("博客 🙂", "me").expect("delete");
        store
            .delete("博客 🙂", "me")
            .expect("deleting twice is fine");
        assert!(store.get("博客 🙂", "me").expect("get").is_none());
        assert!(store.get("other", "me").expect("get").is_some());
    }

    #[test]
    fn debug_output_never_shows_the_secret() {
        let secret = SecretString::from("example-secret-value");
        assert!(!format!("{secret:?}").contains("example-secret-value"));
    }
}
