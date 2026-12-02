//! One writer at a time per workspace.
//!
//! Every change to the state is a read-modify-write of one file. Two publishes
//! finishing together (the wizard and the GitHub docs site, or two windows of
//! the same workspace) would otherwise each write what they read and one record
//! would be lost. The app is a single process per user (single-instance IPC),
//! so a lock in the process serialises every writer of a workspace.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

type Locks = Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>;

/// The lock of the workspace at `root`, the same for every spelling of it.
pub(super) fn workspace_lock(root: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Locks> = OnceLock::new();
    let key = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut locks = LOCKS
        .get_or_init(Locks::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    Arc::clone(locks.entry(key).or_default())
}

/// Holds `lock`; a writer that panicked left the file whole (writes are
/// atomic), so a poisoned lock is still usable.
pub(super) fn hold(lock: &Mutex<()>) -> MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_spellings_of_a_workspace_share_one_lock() {
        let root = tempfile::tempdir().expect("root");
        let folder = root.path().join("工作区 🙂");
        std::fs::create_dir(&folder).expect("folder");
        let dotted = folder.join(".");
        assert!(Arc::ptr_eq(
            &workspace_lock(&folder),
            &workspace_lock(&dotted)
        ));
        let other = root.path().join("other");
        assert!(!Arc::ptr_eq(
            &workspace_lock(&folder),
            &workspace_lock(&other)
        ));
    }

    #[test]
    fn a_poisoned_lock_can_still_be_held() {
        let lock = Arc::new(Mutex::new(()));
        let poisoned = Arc::clone(&lock);
        let _ = std::thread::spawn(move || {
            let _guard = poisoned.lock();
            panic!("writer failed");
        })
        .join();
        assert!(lock.is_poisoned());
        drop(hold(&lock));
    }
}
