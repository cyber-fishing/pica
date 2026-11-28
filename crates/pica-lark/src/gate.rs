//! Process-local single-writer gate for remote file tokens.
//!
//! A desktop WorkspaceModel must share one gate across every window. The gate
//! deliberately rejects re-entry instead of queueing an unbounded number of
//! stale plans. Pica's single-instance host supplies the cross-window scope.

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard};

use crate::error::LarkError;
use crate::types::FileToken;

/// Active remote tokens in one shared application/workspace instance.
#[derive(Debug, Default)]
pub struct SyncGate {
    active: Mutex<BTreeSet<FileToken>>,
}

impl SyncGate {
    /// Creates an empty gate.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires exclusive ownership of `token`, or reports `AlreadySyncing`
    /// without changing either task. The permit releases ownership on drop.
    pub fn try_begin(&self, token: &FileToken) -> Result<SyncPermit<'_>, LarkError> {
        let mut active = lock(&self.active);
        if !active.insert(token.clone()) {
            return Err(LarkError::AlreadySyncing);
        }
        Ok(SyncPermit {
            gate: self,
            token: token.clone(),
        })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A previous caller bug must not permanently open the write gate. The set
    // itself remains structurally valid because every mutation is one insert
    // or remove while this mutex is held.
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// RAII ownership of one remote token. Debug does not expose the token.
pub struct SyncPermit<'a> {
    gate: &'a SyncGate,
    token: FileToken,
}

impl std::fmt::Debug for SyncPermit<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SyncPermit([remote token redacted])")
    }
}

impl Drop for SyncPermit<'_> {
    fn drop(&mut self) {
        lock(&self.gate.active).remove(&self.token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_token_has_one_writer_and_drop_releases_it() {
        let gate = SyncGate::new();
        let token = FileToken::parse("boxcnexample").expect("token");
        let other = FileToken::parse("boxcnother").expect("token");
        let permit = gate.try_begin(&token).expect("first writer");
        assert!(matches!(
            gate.try_begin(&token),
            Err(LarkError::AlreadySyncing)
        ));
        let other_permit = gate.try_begin(&other).expect("independent token");
        drop(permit);
        let _next = gate.try_begin(&token).expect("released token");
        drop(other_permit);
        let _next_other = gate.try_begin(&other).expect("released other token");
    }

    #[test]
    fn debug_does_not_expose_the_file_token() {
        let gate = SyncGate::new();
        let token = FileToken::parse("boxcnsecret").expect("token");
        let permit = gate.try_begin(&token).expect("permit");
        assert!(!format!("{permit:?}").contains("boxcnsecret"));
    }
}
