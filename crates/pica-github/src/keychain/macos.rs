use std::sync::Mutex;

use keyring::macos::decode_error;
use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};

use crate::lock_or_recover;

use super::{GitHubError, store_error};

// The login keychain's interaction flag applies to the process. Serialize all
// Pica keychain operations so a silent read cannot affect an explicit retry.
pub(super) static ACCESS: Mutex<()> = Mutex::new(());

/// Checks the same default user keychain that keyring uses. A locked item
/// leaves the keychain selected so the user can still authorize a retry.
pub(super) fn reachable() -> bool {
    without_interaction(|| {
        Ok(!matches!(
            SecKeychain::default_for_domain(SecPreferencesDomain::User).map_err(decode_error),
            Err(keyring::Error::NoStorageAccess(_))
        ))
    })
    .unwrap_or(true)
}

pub(super) fn without_interaction<T>(
    call: impl FnOnce() -> Result<T, GitHubError>,
) -> Result<T, GitHubError> {
    let _access = lock_or_recover(&ACCESS);
    let allowed = SecKeychain::user_interaction_allowed()
        .map_err(|error| store_error(&decode_error(error)))?;
    let _restore = allowed
        .then(SecKeychain::disable_user_interaction)
        .transpose()
        .map_err(|error| store_error(&decode_error(error)))?;
    call()
}
