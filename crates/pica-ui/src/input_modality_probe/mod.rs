//! Cross-platform OS input-source classification, low-latency event-driven
//! platform watcher (`macOS` HIToolbox TIS / `Windows` IMM32 hook / `Linux`
//! `rune-dbus`), and fallback CLI probe.
//!
//! Strictly `unsafe_code = "forbid"` in `pica-ui`: platform FFI is isolated in
//! `crates/pica-input-source`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rune::Waker;

#[cfg(any(target_os = "linux", test))]
pub(crate) mod linux_dbus;

#[cfg(any(target_os = "macos", test))]
pub(crate) use pica_input_source::parse_macos_hitoolbox_sources;
#[cfg(test)]
pub(crate) use pica_input_source::{ConversionMode, classify_engine_id};
pub(crate) use pica_input_source::{InputMethodKind, InputSourceSnapshot};

/// Result of one background OS input-source probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProbeResult {
    /// Detected input source, when available.
    pub(crate) source: Option<InputSourceSnapshot>,
    /// `true` only when no OS probing backend exists on this machine.
    pub(crate) backend_missing: bool,
}

/// Thread-safe coalescing mailbox shared between OS push watchers and the UI thread.
///
/// Wakes Rune strictly from the watcher callback/thread (never from `poll()`),
/// preserving `pica-ui` Invariant C-9.
pub(crate) struct SharedInputSourcePush {
    latest: Mutex<Option<InputSourceSnapshot>>,
    pending: AtomicBool,
    focused: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl Default for SharedInputSourcePush {
    fn default() -> Self {
        Self {
            latest: Mutex::new(None),
            pending: AtomicBool::new(false),
            focused: AtomicBool::new(true),
            waker: Mutex::new(None),
        }
    }
}

impl SharedInputSourcePush {
    pub(crate) fn set_waker(&self, waker: Waker) {
        if let Ok(mut guard) = self.waker.lock() {
            *guard = Some(waker);
        }
    }

    pub(crate) fn set_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::Release);
    }

    pub(crate) fn push(&self, snapshot: InputSourceSnapshot) {
        let changed = match self.latest.lock() {
            Ok(mut guard) => {
                if guard.as_ref() == Some(&snapshot) {
                    false
                } else {
                    *guard = Some(snapshot);
                    true
                }
            }
            Err(_) => return,
        };
        if !changed {
            return;
        }
        self.pending.store(true, Ordering::Release);
        if self.focused.load(Ordering::Acquire)
            && let Ok(guard) = self.waker.lock()
            && let Some(waker) = guard.as_ref()
        {
            waker();
        }
    }

    pub(crate) fn take_pending(&self) -> Option<InputSourceSnapshot> {
        if !self.pending.swap(false, Ordering::AcqRel) {
            return None;
        }
        self.latest_snapshot()
    }

    pub(crate) fn latest_snapshot(&self) -> Option<InputSourceSnapshot> {
        self.pending.store(false, Ordering::Release);
        self.latest.lock().ok().and_then(|g| g.clone())
    }
}

pub(crate) fn is_cjk_or_fullwidth_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FE10}'..='\u{FE6F}'
            | '\u{FF01}'..='\u{FF60}'
    )
}

pub(crate) fn is_japanese_kana(ch: char) -> bool {
    matches!(ch, '\u{3040}'..='\u{30FF}')
}

pub(crate) fn is_korean_hangul(ch: char) -> bool {
    matches!(ch, '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}')
}

pub(crate) fn is_unambiguous_ascii_input(ch: char) -> bool {
    ch.is_ascii_alphabetic()
        || matches!(
            ch,
            '!' | '"'
                | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '('
                | ')'
                | '*'
                | '+'
                | ','
                | '-'
                | '.'
                | '/'
                | ':'
                | ';'
                | '<'
                | '='
                | '>'
                | '?'
                | '@'
                | '['
                | '\\'
                | ']'
                | '^'
                | '_'
                | '`'
                | '{'
                | '|'
                | '}'
                | '~'
        )
}

/// Active event-driven OS input-source watcher (zero idle polling timers).
pub(crate) enum PlatformWatcher {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    Native {
        _watcher: pica_input_source::NativeWatcher,
    },
    #[cfg(target_os = "linux")]
    LinuxDbus(linux_dbus::LinuxDbusWatcher),
}

impl PlatformWatcher {
    /// Starts the platform's event-driven input-source watcher when available.
    pub(crate) fn start(on_change: Arc<dyn Fn(InputSourceSnapshot) + Send + Sync>) -> Option<Self> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            pica_input_source::NativeWatcher::start(on_change)
                .map(|_watcher| Self::Native { _watcher })
        }
        #[cfg(target_os = "linux")]
        {
            linux_dbus::LinuxDbusWatcher::start(on_change).map(Self::LinuxDbus)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = on_change;
            None
        }
    }

    /// Requests a non-blocking refresh over the persistent watcher channel
    /// (instant RPC on Linux D-Bus; no-op on push-only native hooks).
    pub(crate) fn request_refresh(&self) {
        match self {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            Self::Native { .. } => {}
            #[cfg(target_os = "linux")]
            Self::LinuxDbus(watcher) => watcher.request_refresh(),
        }
    }
}

/// Probes the current OS input source off-thread. Never panics and never blocks
/// the UI thread.
#[must_use]
pub(crate) fn probe_os_input_source() -> ProbeResult {
    #[cfg(target_os = "linux")]
    {
        probe_linux_input_source()
    }
    #[cfg(target_os = "macos")]
    {
        probe_macos_input_source()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        ProbeResult {
            source: None,
            backend_missing: true,
        }
    }
}

#[cfg(target_os = "macos")]
fn probe_macos_input_source() -> ProbeResult {
    match std::process::Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.HIToolbox", "AppleSelectedInputSources"])
        .output()
    {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            ProbeResult {
                source: parse_macos_hitoolbox_sources(&text),
                backend_missing: false,
            }
        }
        Ok(_) => ProbeResult {
            source: None,
            backend_missing: false,
        },
        Err(err) => ProbeResult {
            source: None,
            backend_missing: err.kind() == std::io::ErrorKind::NotFound,
        },
    }
}

#[cfg(target_os = "linux")]
fn probe_linux_input_source() -> ProbeResult {
    let mut found_backend = false;
    for binary in ["fcitx5-remote", "fcitx-remote"] {
        match probe_fcitx_binary(binary) {
            FcitxAttempt::Detected(src) => {
                return ProbeResult {
                    source: Some(src),
                    backend_missing: false,
                };
            }
            FcitxAttempt::PresentNoAnswer => found_backend = true,
            FcitxAttempt::NotFound => {}
        }
    }
    match probe_ibus() {
        FcitxAttempt::Detected(src) => ProbeResult {
            source: Some(src),
            backend_missing: false,
        },
        FcitxAttempt::PresentNoAnswer => ProbeResult {
            source: None,
            backend_missing: false,
        },
        FcitxAttempt::NotFound => ProbeResult {
            source: None,
            backend_missing: !found_backend,
        },
    }
}

#[cfg(target_os = "linux")]
enum FcitxAttempt {
    Detected(InputSourceSnapshot),
    PresentNoAnswer,
    NotFound,
}

#[cfg(target_os = "linux")]
fn probe_fcitx_binary(binary: &str) -> FcitxAttempt {
    let name_out = match std::process::Command::new(binary).arg("-n").output() {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return FcitxAttempt::NotFound,
        Err(_) => return FcitxAttempt::PresentNoAnswer,
    };
    if !name_out.status.success() {
        return FcitxAttempt::PresentNoAnswer;
    }
    let id = String::from_utf8_lossy(&name_out.stdout).trim().to_owned();
    if id.is_empty() {
        return FcitxAttempt::PresentNoAnswer;
    }
    let state_out = std::process::Command::new(binary).output().ok();
    let active_code = state_out.filter(|o| o.status.success()).and_then(|o| {
        String::from_utf8_lossy(&o.stdout)
            .trim()
            .parse::<i32>()
            .ok()
    });
    FcitxAttempt::Detected(linux_dbus::fcitx_state_to_snapshot(id, active_code))
}

#[cfg(target_os = "linux")]
fn probe_ibus() -> FcitxAttempt {
    let out = match std::process::Command::new("ibus").arg("engine").output() {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return FcitxAttempt::NotFound,
        Err(_) => return FcitxAttempt::PresentNoAnswer,
    };
    if !out.status.success() {
        return FcitxAttempt::PresentNoAnswer;
    }
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if id.is_empty() {
        return FcitxAttempt::PresentNoAnswer;
    }
    FcitxAttempt::Detected(linux_dbus::ibus_engine_to_snapshot(id))
}
