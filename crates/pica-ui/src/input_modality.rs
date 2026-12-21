//! Editor caret input-method modality tracking (`En` / `中` / `A` / composing)
//! and IME preedit cursor/clause projection helpers.
//!
//! Strictly pure safe Rust (`unsafe_code = "forbid"`):
//! - Observes real-time `Caps Lock` via Rune's [`rune::KeyModifierState`].
//! - Observes IME composition (`Ime::Preedit` / `Ime::Commit` / `Ime::Disabled`)
//!   and direct CJK vs Latin `Key::Text` transitions across all platforms.
//! - On Linux desktop sessions, performs coalesced off-thread Fcitx5 / IBus
//!   engine probing through [`crate::async_slot::TaskSlot`] without ever
//!   blocking the UI thread or triggering self-wake spins (Invariant C-9).
//! - Exposes [`InputModalityTracker::apply_os_source`] matching the `#582`
//!   `InputSourceState` contract so macOS / Windows native input-source events
//!   plug in directly once surfaced by upstream Rune.

use std::ops::Range;

use rune::{Color, KeyModifierState, Span, Waker};

use crate::async_slot::TaskSlot;
use crate::theme::WorkbenchTheme;

/// Underlying language mode when neither Caps Lock nor active preedit overrides it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum BaseInputLanguage {
    /// No input modality signal has been observed yet.
    #[default]
    Unknown,
    /// Direct Latin / ASCII keyboard input.
    English,
    /// CJK / native IME input mode.
    Chinese,
}

/// Visual modality rendered by the active editor caret.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum InputModality {
    /// No modality signal yet: draw a quiet bare caret.
    #[default]
    Unknown,
    /// Direct Latin / ASCII mode (`En`).
    English,
    /// CJK / IME mode idle between compositions (`中`).
    Chinese,
    /// Active IME preedit composition: steady caret tracking preedit, tag hidden
    /// so it never collides with the OS candidate popup.
    Composing,
    /// Caps Lock toggled on (`A`): highest visual priority.
    CapsLock,
}

impl InputModality {
    /// Compact typographic label shown above the caret tip, or `None` when
    /// hidden (unknown or actively composing).
    #[must_use]
    pub(crate) const fn tag_label(self) -> Option<&'static str> {
        match self {
            Self::CapsLock => Some("A"),
            Self::Chinese => Some("中"),
            Self::English => Some("En"),
            Self::Composing | Self::Unknown => None,
        }
    }

    /// Caret vertical bar color calibrated to Pica's monochrome-ink + single
    /// slate-blue accent palette.
    #[must_use]
    pub(crate) fn caret_color(self, theme: WorkbenchTheme) -> Color {
        match self {
            Self::CapsLock => theme.strong,
            Self::Composing => theme.preedit,
            Self::Chinese => theme.syntax.link,
            Self::English | Self::Unknown => theme.ink.alpha(0.86),
        }
    }
}

/// Platform input-source snapshot (forward-compatible with Rune `#582`
/// `InputSourceState` and produced today by off-thread Linux Fcitx5/IBus probes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OsInputSource {
    /// Platform source/engine ID (e.g. `"pinyin"`, `"keyboard-us"`, `"com.apple.inputmethod.SCIM.ITABC"`).
    pub(crate) id: String,
    /// Whether an IME engine is active (as opposed to a direct keyboard layout).
    pub(crate) is_ime: bool,
    /// Whether the active IME is currently in native CJK conversion mode.
    pub(crate) native_mode: bool,
}

impl OsInputSource {
    /// Classifies an OS input-source snapshot into a [`BaseInputLanguage`].
    #[must_use]
    pub(crate) fn language(&self) -> BaseInputLanguage {
        if self.is_ime && self.native_mode {
            return BaseInputLanguage::Chinese;
        }
        if self.is_ime && !self.native_mode {
            return BaseInputLanguage::English;
        }
        classify_engine_id(&self.id)
    }
}

/// Classifies a platform keyboard layout or IME engine identifier into
/// [`BaseInputLanguage`].
#[must_use]
pub(crate) fn classify_engine_id(raw: &str) -> BaseInputLanguage {
    let id = raw.trim().to_ascii_lowercase();
    if id.is_empty() {
        return BaseInputLanguage::Unknown;
    }
    if id.starts_with("keyboard-")
        || id.starts_with("xkb:")
        || id.contains(".keylayout.")
        || matches!(
            id.as_str(),
            "abc" | "us" | "en" | "eng" | "english" | "british" | "roman"
        )
    {
        return BaseInputLanguage::English;
    }
    const CJK_MARKERS: [&str; 17] = [
        "pinyin",
        "shuangpin",
        "rime",
        "squirrel",
        "wubi",
        "sogou",
        "wetype",
        "baidu",
        "scim",
        "tcim",
        "zhuyin",
        "cangjie",
        "chewing",
        "chinese",
        "kotoeri",
        "mozc",
        "hangul",
    ];
    if CJK_MARKERS.iter().any(|marker| id.contains(marker)) {
        return BaseInputLanguage::Chinese;
    }
    BaseInputLanguage::Unknown
}

/// Read-only view of an active IME preedit for leaf, trailing-line, and
/// 2D table-cell projection.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PreeditDisplay<'a> {
    /// Ephemeral composition string spliced at the caret.
    pub(crate) text: &'a str,
    /// Clamped UTF-8 byte cursor/selection `(start, end)` within `text`.
    pub(crate) cursor: Option<(usize, usize)>,
    /// Active conversion clauses within `text` as reported by the OS IME.
    pub(crate) clauses: &'a [rune::Clause],
}

impl<'a> PreeditDisplay<'a> {
    /// Wraps plain preedit text with no explicit sub-cursor or clause metadata.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn plain(text: &'a str) -> Self {
        Self {
            text,
            cursor: None,
            clauses: &[],
        }
    }

    /// UTF-8 byte offset within `self.text` where the visible caret should sit.
    ///
    /// Tracks the OS IME's reported cursor end when present (clamped to a valid
    /// UTF-8 character boundary), otherwise advances to `self.text.len()` so
    /// Pinyin typing moves the caret forward on every keystroke.
    #[must_use]
    pub(crate) fn caret_byte(self) -> usize {
        match self.cursor {
            Some((_, end)) => floor_char_boundary(self.text, end),
            None => self.text.len(),
        }
    }

    /// Appends understated preedit underline and target-clause highlight spans
    /// for `self` spliced at byte offset `start` inside a rendered leaf.
    pub(crate) fn push_styled_spans(
        self,
        start: usize,
        theme: WorkbenchTheme,
        spans: &mut Vec<Span>,
        highlights: &mut Vec<(Range<usize>, Color)>,
    ) {
        let len = self.text.len();
        if len == 0 {
            return;
        }
        let end = start + len;
        spans.push(
            Span::new(start, end)
                .color(theme.preedit)
                .underline(theme.preedit.alpha(0.62)),
        );
        let target_wash = theme.preedit.alpha(if theme.dark { 0.14 } else { 0.09 });
        let mut drew_target_clause = false;
        for clause in self.clauses {
            let r = clause.range();
            let a = floor_char_boundary(self.text, r.start);
            let b = floor_char_boundary(self.text, r.end);
            if a < b && clause.is_target() {
                drew_target_clause = true;
                spans.push(
                    Span::new(start + a, start + b)
                        .color(theme.preedit)
                        .underline(theme.preedit),
                );
                highlights.push(((start + a)..(start + b), target_wash));
            }
        }
        if !drew_target_clause && let Some((raw_a, raw_b)) = self.cursor {
            let a = floor_char_boundary(self.text, raw_a.min(raw_b));
            let b = floor_char_boundary(self.text, raw_a.max(raw_b));
            if a < b {
                spans.push(
                    Span::new(start + a, start + b)
                        .color(theme.preedit)
                        .underline(theme.preedit),
                );
                highlights.push(((start + a)..(start + b), target_wash));
            }
        }
    }
}

/// Floors `byte` down to the nearest valid UTF-8 character boundary within `text`.
#[must_use]
pub(crate) fn floor_char_boundary(text: &str, byte: usize) -> usize {
    let mut i = byte.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Clamps and orders an OS-supplied IME preedit cursor/selection pair to valid
/// UTF-8 character boundaries within `text`.
#[must_use]
pub(crate) fn clamp_preedit_cursor(
    text: &str,
    cursor: Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let (raw_a, raw_b) = cursor?;
    let a = floor_char_boundary(text, raw_a);
    let b = floor_char_boundary(text, raw_b);
    Some((a.min(b), a.max(b)))
}

fn is_cjk_or_fullwidth_char(ch: char) -> bool {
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

fn is_unambiguous_ascii_input(ch: char) -> bool {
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

/// Per-window input-method modality state machine and optional background OS
/// input-source probe.
#[derive(Default)]
pub(crate) struct InputModalityTracker {
    base: BaseInputLanguage,
    caps_lock: bool,
    probe_slot: TaskSlot<Option<OsInputSource>>,
    #[cfg(target_os = "linux")]
    probe_unavailable: bool,
}

impl InputModalityTracker {
    /// Creates a fresh tracker in the [`InputModality::Unknown`] state.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Installs the Rune host waker used by background OS input-source probes.
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.probe_slot.install_waker(waker);
    }

    /// Returns the resolved caret modality given whether an IME composition is
    /// currently active in `WindowState::composition`.
    #[must_use]
    pub(crate) const fn modality(&self, composing: bool) -> InputModality {
        if self.caps_lock {
            InputModality::CapsLock
        } else if composing {
            InputModality::Composing
        } else {
            match self.base {
                BaseInputLanguage::Chinese => InputModality::Chinese,
                BaseInputLanguage::English => InputModality::English,
                BaseInputLanguage::Unknown => InputModality::Unknown,
            }
        }
    }

    /// Synchronizes Caps Lock state from Rune's [`KeyModifierState`].
    /// Returns `true` if Caps Lock changed.
    pub(crate) fn sync_modifier_state(&mut self, state: KeyModifierState) -> bool {
        let next = state.caps_lock();
        let changed = self.caps_lock != next;
        self.caps_lock = next;
        changed
    }

    /// Synchronizes modifier state for a key event and triggers an off-thread
    /// OS input-source probe on layout/mode toggle keys.
    pub(crate) fn on_key_event(&mut self, mods: KeyModifierState, key: &rune::Key) {
        self.sync_modifier_state(mods);
        if matches!(
            key,
            rune::Key::CapsLock | rune::Key::ModeChange | rune::Key::GroupNext
        ) {
            self.request_os_probe();
        }
    }

    /// Records a non-empty IME preedit update, latching CJK language mode when
    /// Pinyin/CJK composition text is seen.
    pub(crate) fn on_ime_preedit(&mut self, text: &str) -> bool {
        let before = self.base;
        if !text.is_empty()
            && (text.chars().any(is_cjk_or_fullwidth_char)
                || text.chars().any(|c| c.is_ascii_alphabetic()))
        {
            self.base = BaseInputLanguage::Chinese;
        }
        self.base != before
    }

    /// Records an IME commit event, updating `Chinese` vs `English` heuristics.
    pub(crate) fn on_ime_commit(&mut self, text: &str, was_composing: bool) -> bool {
        let before = self.base;
        if text.chars().any(is_cjk_or_fullwidth_char) {
            self.base = BaseInputLanguage::Chinese;
        } else if !was_composing && text.chars().any(is_unambiguous_ascii_input) {
            // Some Linux IBus/Fcitx5 setups deliver plain English keys via Ime::Commit
            // without a preceding preedit session.
            self.base = BaseInputLanguage::English;
        }
        self.base != before
    }

    /// Records a direct non-IME `Key::Text` character press.
    pub(crate) fn on_key_text(&mut self, text: &str) -> bool {
        let before = self.base;
        if text.chars().any(is_cjk_or_fullwidth_char) {
            self.base = BaseInputLanguage::Chinese;
        } else if text.chars().any(is_unambiguous_ascii_input) {
            self.base = BaseInputLanguage::English;
        }
        self.base != before
    }

    /// Applies an authoritative OS input-source snapshot (from Linux Fcitx5/IBus
    /// probing or future Rune `#582` `InputSourceState`).
    pub(crate) fn apply_os_source(&mut self, source: &OsInputSource) -> bool {
        let before = self.base;
        let lang = source.language();
        if lang != BaseInputLanguage::Unknown {
            self.base = lang;
        }
        self.base != before
    }

    /// Schedules a coalesced off-thread OS input-source probe on supported
    /// native desktop targets (no-op in tests and headless runs).
    pub(crate) fn request_os_probe(&mut self) {
        #[cfg(target_os = "linux")]
        {
            if self.probe_unavailable || rune::is_headless() || cfg!(test) {
                return;
            }
            let _ = self
                .probe_slot
                .start_if_idle("pica-ime-probe", probe_linux_input_source);
        }
    }

    /// Drains any completed background OS input-source probe on the UI thread.
    /// Returns `true` when the resolved [`InputModality`] changed.
    pub(crate) fn poll_os_probe(&mut self) -> bool {
        let Some(result) = self.probe_slot.poll() else {
            return false;
        };
        match result {
            Some(source) => self.apply_os_source(&source),
            None => {
                #[cfg(target_os = "linux")]
                {
                    self.probe_unavailable = true;
                }
                false
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn probe_linux_input_source() -> Option<OsInputSource> {
    if let Some(src) = probe_fcitx5() {
        return Some(src);
    }
    probe_ibus()
}

#[cfg(target_os = "linux")]
fn probe_fcitx5() -> Option<OsInputSource> {
    let out = std::process::Command::new("fcitx5-remote")
        .arg("-n")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if id.is_empty() {
        return None;
    }
    let state_out = std::process::Command::new("fcitx5-remote").output().ok();
    let active_code = state_out
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    let lang = classify_engine_id(&id);
    let is_ime = lang == BaseInputLanguage::Chinese || active_code.as_deref() == Some("2");
    let native_mode = active_code
        .as_deref()
        .map_or(lang == BaseInputLanguage::Chinese, |code| code == "2");
    Some(OsInputSource {
        id,
        is_ime,
        native_mode,
    })
}

#[cfg(target_os = "linux")]
fn probe_ibus() -> Option<OsInputSource> {
    let out = std::process::Command::new("ibus")
        .arg("engine")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if id.is_empty() {
        return None;
    }
    let lang = classify_engine_id(&id);
    Some(OsInputSource {
        id,
        is_ime: lang == BaseInputLanguage::Chinese,
        native_mode: lang == BaseInputLanguage::Chinese,
    })
}
