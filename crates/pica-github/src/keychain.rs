//! The operating system's credential store (Keychain on macOS, Credential
//! Manager on Windows, Secret Service on Linux). One JSON session is kept under
//! the service `dev.pica.github` and the account `session`.

use crate::error::GitHubError;
use crate::session::Session;
use crate::store::TokenStore;

#[cfg(target_os = "macos")]
mod macos;

const SERVICE: &str = "dev.pica.github";
const ACCOUNT: &str = "session";

/// The session in the operating system's credential store.
#[derive(Debug)]
pub struct KeychainStore;

impl KeychainStore {
    /// Whether the credential store answers. An empty store counts as reachable.
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn reachable() -> bool {
        let Ok(entry) = keyring::Entry::new(SERVICE, ACCOUNT) else {
            return false;
        };
        matches!(entry.get_password(), Ok(_) | Err(keyring::Error::NoEntry))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn reachable() -> bool {
        macos::reachable()
    }
}

impl TokenStore for KeychainStore {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        #[cfg(target_os = "macos")]
        let _access = crate::lock_or_recover(&macos::ACCESS);
        load_session()
    }

    #[cfg(target_os = "macos")]
    fn load_on_startup(&self) -> Result<Option<Session>, GitHubError> {
        macos::without_interaction(load_session)
    }

    fn save(&self, session: &Session) -> Result<(), GitHubError> {
        #[cfg(target_os = "macos")]
        let _access = crate::lock_or_recover(&macos::ACCESS);
        let json = session.encode()?;
        // The keychain write is the one place where the session leaves the process.
        entry()?
            .set_password(&json)
            .map_err(|error| store_error(&error))
    }

    fn clear(&self) -> Result<(), GitHubError> {
        #[cfg(target_os = "macos")]
        let _access = crate::lock_or_recover(&macos::ACCESS);
        match entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(store_error(&error)),
        }
    }
}

fn load_session() -> Result<Option<Session>, GitHubError> {
    match entry()?.get_password() {
        Ok(text) => Session::decode(&text).map(Some),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(store_error(&error)),
    }
}

fn entry() -> Result<keyring::Entry, GitHubError> {
    keyring::Entry::new(SERVICE, ACCOUNT).map_err(|error| store_error(&error))
}

/// The Pica error for a credential store failure. The detail never includes
/// the stored value: a bad encoding reports only that it is not text.
fn store_error(error: &keyring::Error) -> GitHubError {
    let detail = match error {
        keyring::Error::PlatformFailure(inner) | keyring::Error::NoStorageAccess(inner) => {
            format!("the platform store failed: {inner}")
        }
        keyring::Error::BadEncoding(_) => "the stored value is not text".to_owned(),
        _ => "the credential store rejected the request".to_owned(),
    };
    GitHubError::Store { detail }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_platform_failure_keeps_its_platform_words() {
        let error = store_error(&keyring::Error::PlatformFailure("no secret service".into()));
        assert!(
            matches!(&error, GitHubError::Store { detail } if detail.contains("no secret service")),
            "{error:?}"
        );
    }

    #[test]
    fn a_bad_encoding_never_shows_the_stored_bytes() {
        let secret_bytes = "gho_canary_access_7f3a".as_bytes().to_vec();
        let error = store_error(&keyring::Error::BadEncoding(secret_bytes));
        assert!(!error.to_string().contains("canary"), "{error}");
    }

    #[test]
    fn any_other_failure_is_a_generic_store_error() {
        let error = store_error(&keyring::Error::TooLong("name".into(), 3));
        assert!(matches!(error, GitHubError::Store { .. }), "{error:?}");
    }
}
