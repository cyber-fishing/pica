//! Transport trait for verified Feishu account probes.

use crate::error::LarkError;
use crate::process::CancelToken;
use crate::types::AccountId;

/// Transport operations required by the sync core.
///
/// High-level writes require a verified account. A transport that cannot
/// establish one fails closed.
pub trait LarkTransport {
    /// Returns the currently authorized stable account, not merely `identity=user`.
    fn current_account(&mut self, _cancel: &CancelToken) -> Result<AccountId, LarkError> {
        Err(LarkError::AccountUnavailable)
    }
}
