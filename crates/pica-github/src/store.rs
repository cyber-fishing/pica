//! Where the signed-in session is kept between runs: the operating system's
//! credential store when it can be reached, and memory otherwise.

use std::sync::{Mutex, MutexGuard};

use crate::error::GitHubError;
use crate::keychain::KeychainStore;
use crate::lock_or_recover;
use crate::session::Session;

/// Where the one signed-in session is kept.
pub trait TokenStore: Send + Sync {
    /// The stored session, if there is one.
    ///
    /// # Errors
    ///
    /// [`GitHubError::Store`] when the store cannot be read.
    fn load(&self) -> Result<Option<Session>, GitHubError>;

    /// Restores the stored session on startup. On macOS the keychain must
    /// answer without showing an authorization dialog.
    ///
    /// # Errors
    ///
    /// [`GitHubError::Store`] when the store cannot be read.
    fn load_on_startup(&self) -> Result<Option<Session>, GitHubError> {
        self.load()
    }

    /// Replaces the stored session.
    ///
    /// # Errors
    ///
    /// [`GitHubError::Store`] when the store cannot be written.
    fn save(&self, session: &Session) -> Result<(), GitHubError>;

    /// Removes the stored session. Removing nothing succeeds.
    ///
    /// # Errors
    ///
    /// [`GitHubError::Store`] when the store cannot be written.
    fn clear(&self) -> Result<(), GitHubError>;
}

/// A session kept in memory only: it is gone when the process exits.
#[derive(Debug, Default)]
pub struct MemoryStore {
    slot: Mutex<Option<Session>>,
}

impl MemoryStore {
    fn slot(&self) -> MutexGuard<'_, Option<Session>> {
        lock_or_recover(&self.slot)
    }
}

impl TokenStore for MemoryStore {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        Ok(self.slot().clone())
    }

    fn save(&self, session: &Session) -> Result<(), GitHubError> {
        *self.slot() = Some(session.clone());
        Ok(())
    }

    fn clear(&self) -> Result<(), GitHubError> {
        *self.slot() = None;
        Ok(())
    }
}

/// The store to use: the keychain when it answers, otherwise memory. The flag
/// is `true` when the store keeps the session across runs.
///
/// Store discovery can block. Call this off the main thread. On macOS,
/// discovery checks for the user's keychain without prompting or reading a secret.
#[must_use]
pub fn default_store() -> (Box<dyn TokenStore>, bool) {
    choose(KeychainStore::reachable())
}

/// The store for a keychain that is, or is not, reachable.
fn choose(keychain_reachable: bool) -> (Box<dyn TokenStore>, bool) {
    if keychain_reachable {
        (Box::new(KeychainStore), true)
    } else {
        (Box::new(MemoryStore::default()), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::TokenSet;
    use crate::testing::ACCESS;
    use crate::user::User;
    use secrecy::{ExposeSecret, SecretString};
    use std::time::SystemTime;

    fn session(login: &str) -> Session {
        Session::new(
            User {
                id: 1,
                login: login.to_owned(),
                name: None,
            },
            TokenSet {
                access: SecretString::from(ACCESS.to_owned()),
                refresh: None,
                expires_in: None,
                refresh_expires_in: None,
            },
            SystemTime::now(),
        )
    }

    #[test]
    fn memory_keeps_one_session_until_it_is_cleared() {
        let store = MemoryStore::default();
        assert!(store.load().unwrap().is_none());
        store.save(&session("用户🙂")).unwrap();
        let loaded = store.load().unwrap().expect("a session");
        assert_eq!(loaded.user.login, "用户🙂");
        assert_eq!(loaded.access_token().expose_secret(), ACCESS);
        store.save(&session("second")).unwrap();
        assert_eq!(store.load().unwrap().unwrap().user.login, "second");
        store.clear().unwrap();
        store.clear().unwrap();
        assert!(store.load().unwrap().is_none());
    }

    #[test]
    fn without_a_reachable_keychain_the_session_is_not_persistent() {
        let (store, persistent) = choose(false);
        assert!(!persistent);
        store.save(&session("memory")).unwrap();
        assert_eq!(store.load().unwrap().unwrap().user.login, "memory");
    }

    #[test]
    fn with_a_reachable_keychain_the_session_is_persistent() {
        let (_store, persistent) = choose(true);
        assert!(persistent);
    }
}
