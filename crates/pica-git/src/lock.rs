//! Locking through a poisoned mutex. A panic on another thread leaves the values
//! behind the lock as they were when that thread stopped, and every value kept
//! here is valid in that state, so the lock is taken anyway.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks `mutex`, reading through a poisoned lock.
pub(crate) fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
