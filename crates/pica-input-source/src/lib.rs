//! Isolated low-latency native OS input-source sensing leaf crate for Pica
//! (`#612` / `#582`).
//!
//! All other workspace crates maintain `unsafe_code = "forbid"`. Only the
//! platform-specific `macos` and `windows` submodules inside this zero-dependency
//! leaf crate permit minimal, audited FFI calls against public OS APIs
//! requiring zero system permissions.

mod classify;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(test)]
mod tests;

use std::sync::Arc;

pub use crate::classify::{
    ConversionMode, InputMethodKind, InputSourceSnapshot, classify_engine_id,
    parse_macos_hitoolbox_sources, snapshot_from_macos, snapshot_from_windows,
};

/// Callback invoked whenever the native OS input source changes.
pub type SnapshotCallback = Arc<dyn Fn(InputSourceSnapshot) + Send + Sync>;

/// Reads the active OS input-source snapshot synchronously when called on the
/// platform UI thread (`macOS` main thread or `Windows` UI thread).
///
/// Returns `None` on unsupported platforms, off-main threads, or when the OS
/// API does not yield a current input source.
#[must_use]
pub fn current_snapshot() -> Option<InputSourceSnapshot> {
    #[cfg(target_os = "macos")]
    {
        macos::current_snapshot()
    }
    #[cfg(target_os = "windows")]
    {
        windows::current_snapshot()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Active native OS input-source watcher handle. Dropping the handle unregisters
/// this subscriber cleanly (and removes the OS observer when the last watcher
/// drops).
pub struct NativeWatcher {
    #[cfg(target_os = "macos")]
    _inner: macos::MacOsWatcher,
    #[cfg(target_os = "windows")]
    _inner: windows::WindowsWatcher,
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    _inner: (),
}

impl NativeWatcher {
    /// Registers an event-driven native OS input-source observer on the current
    /// UI thread. Returns `None` on Linux (handled by `rune-dbus` in `pica-ui`)
    /// or if called off the platform main thread.
    #[must_use]
    pub fn start(on_change: SnapshotCallback) -> Option<Self> {
        #[cfg(target_os = "macos")]
        {
            macos::MacOsWatcher::start(on_change).map(|_inner| Self { _inner })
        }
        #[cfg(target_os = "windows")]
        {
            windows::WindowsWatcher::start(on_change).map(|_inner| Self { _inner })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = on_change;
            None
        }
    }
}
