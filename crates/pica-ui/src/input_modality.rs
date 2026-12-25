//! Editor caret input-method modality tracking (`en` / `EN` / `CAPS` / `拼` /
//! `拼·A` / `五` / `双` / `Rime` / composing) and IME preedit cursor/clause
//! projection helpers.
//!
//! Strictly pure safe Rust (`unsafe_code = "forbid"`):
//! - Tracks real-time `Caps Lock` (`KeyModifierState::caps_lock`), `Shift`
//!   (`Mods::shift`), and uppercase Pinyin letters during composition.
//! - Tracks OS input-source engines via off-thread [`TaskSlot`] probing on
//!   Linux (Fcitx5/Fcitx4/IBus) and macOS (HIToolbox `defaults`), plus
//!   cross-platform `Ime::Preedit` / `Ime::Commit` / `Key::Text` transitions.
//! - Resolves live Pinyin preedit caret positions robustly across macOS,
//!   Windows, Wayland, and X11 — advancing with Pinyin growth even when an OS
//!   IME sends a default `cursor = Some((0, 0))` while typing.

use std::ops::Range;
use std::sync::Arc;

use rune::{Color, KeyModifierState, Span, Waker};

use crate::async_slot::TaskSlot;
pub(crate) use crate::input_modality_probe::{
    InputMethodKind, InputSourceSnapshot, ProbeResult, probe_os_input_source,
};
use crate::input_modality_probe::{
    PlatformWatcher, SharedInputSourcePush, is_cjk_or_fullwidth_char, is_japanese_kana,
    is_korean_hangul, is_unambiguous_ascii_input,
};
use crate::theme::WorkbenchTheme;

/// Live letter-case modifier state shown on the editor caret.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum CaseState {
    /// Normal lowercase input.
    #[default]
    Lower,
    /// Temporary uppercase (`Shift` held).
    ShiftUpper,
    /// Persistent uppercase (`Caps Lock` active; highest priority).
    CapsLock,
}

/// Complete visual modality rendered by the active editor caret.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct CaretModality {
    /// Detected input method family (`English`, `Pinyin`, `Wubi`, `Rime`, ...).
    pub(crate) method: InputMethodKind,
    /// Live case state (`Lower`, `ShiftUpper`, `CapsLock`).
    pub(crate) case: CaseState,
    /// Whether an OS IME composition (`Ime::Preedit`) is currently active.
    pub(crate) composing: bool,
    /// Whether the active preedit text contains uppercase Latin letters.
    pub(crate) preedit_uppercase: bool,
}

impl CaretModality {
    /// Resolved input method, defaulting to `English` before any CJK signal arrives
    /// so the caret immediately communicates its active state on focus.
    #[must_use]
    pub(crate) const fn effective_method(self) -> InputMethodKind {
        match self.method {
            InputMethodKind::Unknown => InputMethodKind::English,
            other => other,
        }
    }

    /// Returns `true` when the active input method is a CJK / IME layout.
    #[must_use]
    pub(crate) const fn is_cjk(self) -> bool {
        self.effective_method().is_cjk()
    }

    /// Returns `true` when Caps Lock is engaged.
    #[must_use]
    pub(crate) const fn is_caps_lock(self) -> bool {
        matches!(self.case, CaseState::CapsLock)
    }

    /// Returns `true` when Shift-uppercase or uppercase Pinyin is active.
    #[must_use]
    pub(crate) const fn is_shift_or_upper_preedit(self) -> bool {
        matches!(self.case, CaseState::ShiftUpper) || (self.composing && self.preedit_uppercase)
    }

    /// Compact typographic badge label shown above the caret shoulder.
    ///
    /// - Idle: always indicates both active input method AND case (`en`, `EN`,
    ///   `CAPS`, `拼`, `拼⇧`, `拼·A`, `五`, `双`, `Rime`, `中`, ...).
    /// - Composing: hidden during normal lowercase Pinyin so it never crowds
    ///   typing or the OS candidate popup; displays `A` / `⇧A` when uppercase
    ///   Pinyin or Caps Lock is active.
    #[must_use]
    pub(crate) const fn tag_label(self) -> Option<&'static str> {
        if self.composing {
            return match self.case {
                CaseState::CapsLock => Some("A"),
                CaseState::ShiftUpper => Some("⇧A"),
                CaseState::Lower if self.preedit_uppercase => Some("⇧A"),
                CaseState::Lower => None,
            };
        }
        let method = self.effective_method();
        Some(match self.case {
            CaseState::CapsLock => method.caps_tag(),
            CaseState::ShiftUpper => method.shift_tag(),
            CaseState::Lower => method.lower_tag(),
        })
    }

    /// Semantic modality label used for accessibility metadata and state
    /// inspection (e.g. `en`, `EN`, `CAPS`, `拼`, `拼⇧`, `拼·A`, `拼·输入`).
    #[must_use]
    pub(crate) const fn status_label(self) -> &'static str {
        match self.tag_label() {
            Some(tag) => tag,
            None => "拼·输入",
        }
    }

    /// Thickened vertical caret shaft width calibrated to input method and case state.
    #[must_use]
    pub(crate) const fn caret_width(self) -> f32 {
        if self.is_caps_lock() || self.composing {
            3.0
        } else if self.is_cjk() || matches!(self.case, CaseState::ShiftUpper) {
            2.8
        } else {
            2.6
        }
    }

    /// Unified above-caret indicator badge dimensions `(width, height)` for the
    /// active input method and letter-case state (`None` composing -> slim accent
    /// cap; idle/uppercase -> non-clipping readable pill above the caret).
    #[must_use]
    pub(crate) fn above_badge_size(self) -> (f32, f32) {
        match self.tag_label() {
            None => (10.0, 3.0),
            Some("A") => (14.0, 12.0),
            Some("拼" | "双" | "五" | "注" | "仓" | "中" | "あ" | "한") => (16.0, 12.0),
            Some("en" | "EN") => (19.0, 12.0),
            Some("⇧A") => (22.0, 12.0),
            Some("拼⇧" | "双⇧" | "五⇧" | "注⇧" | "仓⇧" | "中⇧" | "あ⇧" | "한⇧") => {
                (24.0, 12.0)
            }
            Some("CAPS" | "Rime") => (28.0, 12.0),
            Some("拼·A" | "双·A" | "五·A" | "注·A" | "仓·A" | "中·A" | "あ·A" | "한·A") => {
                (30.0, 12.0)
            }
            Some("Rime⇧" | "Rime·A") => (38.0, 12.0),
            Some(_) => (28.0, 12.0),
        }
    }

    /// Caret vertical bar color calibrated to Pica's monochrome-ink + single-accent
    /// palette so CJK / IME mode stands out clearly from direct English input.
    #[must_use]
    pub(crate) fn caret_color(self, theme: WorkbenchTheme) -> Color {
        if self.composing || self.is_cjk() {
            theme.accent
        } else if matches!(self.case, CaseState::CapsLock | CaseState::ShiftUpper) {
            theme.strong
        } else {
            theme.ink.alpha(0.92)
        }
    }
}

/// Read-only view of an active IME preedit for leaf, trailing-line, and
/// 2D table-cell projection.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PreeditDisplay<'a> {
    /// Ephemeral composition string spliced at the caret.
    pub(crate) text: &'a str,
    /// Clamped UTF-8 byte cursor/selection `(start, end)` within `text`.
    pub(crate) cursor: Option<(usize, usize)>,
    /// Resolved UTF-8 byte offset within `text` where the visible caret sits.
    pub(crate) caret: usize,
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
            caret: text.len(),
            clauses: &[],
        }
    }

    /// UTF-8 byte offset within `self.text` where the visible caret sits.
    #[must_use]
    pub(crate) fn caret_byte(self) -> usize {
        floor_char_boundary(self.text, self.caret)
    }

    /// Appends understated preedit underline and segmented target-clause
    /// highlights for `self` spliced at byte offset `start` inside a rendered leaf.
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
        let base_ul = if self.clauses.len() > 1 { 0.42 } else { 0.62 };
        spans.push(
            Span::new(start, end)
                .color(theme.preedit)
                .underline(theme.preedit.alpha(base_ul)),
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

/// Resolves the visible caret byte offset inside `text` across macOS, Windows,
/// Wayland, and X11 IME conventions.
///
/// Many CJK IMEs (macOS Apple Pinyin/Sogou/WeType, Wayland/X11 Fcitx5/IBus,
/// Windows MS Pinyin) emit `cursor = Some((0, 0))` as an unset/default cursor
/// while Pinyin grows (`"n"` -> `"ni"` -> `"ni'hao"`). Keeping the caret at
/// byte `0` freezes the caret on the left while Pinyin piles up behind it.
/// We therefore treat `Some((0, 0))` as byte `0` ONLY when the user explicitly
/// moved left inside the exact same unchanged `text`; otherwise we advance to
/// the active target clause end (or `text.len()`).
#[must_use]
pub(crate) fn resolve_preedit_caret(
    text: &str,
    cursor: Option<(usize, usize)>,
    clauses: &[rune::Clause],
    prev_text: Option<&str>,
    prev_caret: Option<usize>,
) -> usize {
    if text.is_empty() {
        return 0;
    }
    let Some((_, end)) = clamp_preedit_cursor(text, cursor) else {
        return text.len();
    };
    if end > 0 {
        return end;
    }
    // `cursor == Some((0, 0))`: honor byte 0 only on explicit leftward motion
    // within the exact same preedit string.
    if prev_text == Some(text) && prev_caret.is_some_and(|p| p > 0) {
        return 0;
    }
    if let Some(target_end) = clauses
        .iter()
        .find(|c| c.is_target() && c.range().end > 0)
        .map(|c| floor_char_boundary(text, c.range().end))
        .filter(|&e| e > 0)
    {
        return target_end;
    }
    text.len()
}

const DELAYED_REPROBE_SECS: f64 = 0.16;
const ACTIVE_OS_POLL_SECS: f64 = 0.55;

/// Per-window input-method modality state machine and event-driven OS input-source watcher.
#[derive(Default)]
pub(crate) struct InputModalityTracker {
    method: InputMethodKind,
    caps_lock: bool,
    shift_held: bool,
    probe_slot: TaskSlot<ProbeResult>,
    push: Arc<SharedInputSourcePush>,
    watcher: Option<PlatformWatcher>,
    watcher_attempted: bool,
    #[cfg(test)]
    force_event_driven_for_test: bool,
    probe_unavailable: bool,
    reprobe_at: Option<f64>,
    next_active_poll_at: Option<f64>,
}

impl InputModalityTracker {
    /// Creates a fresh tracker ready to subscribe to the OS input source.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Installs the Rune host waker and starts the platform event-driven watcher.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.probe_slot.install_waker(waker.clone());
        self.push.set_waker(waker);
        self.ensure_watcher_started();
    }

    fn ensure_watcher_started(&mut self) {
        if self.watcher_attempted || rune::is_headless() || cfg!(test) {
            return;
        }
        self.watcher_attempted = true;
        let push = Arc::clone(&self.push);
        self.watcher = PlatformWatcher::start(Arc::new(move |snap| push.push(snap)));
        if let Some(snap) = pica_input_source::current_snapshot() {
            let _ = self.apply_os_source(&snap);
        }
    }

    /// Returns `true` when a zero-timer event-driven watcher is active.
    #[must_use]
    pub(crate) fn has_event_driven_watcher(&self) -> bool {
        #[cfg(test)]
        if self.force_event_driven_for_test {
            return true;
        }
        self.watcher.is_some()
    }

    /// Updates focus gating for push wakeups and immediately reconciles input
    /// source state on refocus (or clears transient Shift on blur).
    pub(crate) fn on_window_focus(&mut self, focused: bool) -> bool {
        self.push.set_focused(focused);
        if focused {
            self.ensure_watcher_started();
            let mut changed = false;
            if let Some(snap) = self.push.latest_snapshot() {
                changed |= self.apply_os_source(&snap);
            }
            if !rune::is_headless()
                && !cfg!(test)
                && let Some(snap) = pica_input_source::current_snapshot()
            {
                changed |= self.apply_os_source(&snap);
            } else {
                self.request_os_probe();
            }
            changed
        } else {
            self.sync_shift(false)
        }
    }

    /// Resolves the complete [`CaretModality`] for the current composition state.
    #[must_use]
    pub(crate) fn modality(&self, preedit_text: Option<&str>) -> CaretModality {
        let composing = preedit_text.is_some_and(|t| !t.is_empty());
        let preedit_uppercase =
            preedit_text.is_some_and(|t| t.chars().any(|c| c.is_ascii_uppercase()));
        let case = if self.caps_lock {
            CaseState::CapsLock
        } else if self.shift_held {
            CaseState::ShiftUpper
        } else {
            CaseState::Lower
        };
        CaretModality {
            method: self.method,
            case,
            composing,
            preedit_uppercase,
        }
    }

    /// Synchronizes Caps Lock state from Rune's [`KeyModifierState`].
    pub(crate) fn sync_modifier_state(&mut self, state: KeyModifierState) -> bool {
        let next = state.caps_lock();
        let changed = self.caps_lock != next;
        self.caps_lock = next;
        changed
    }

    /// Synchronizes live `Shift` held state from Rune's [`rune::Mods`].
    pub(crate) fn sync_shift(&mut self, shift: bool) -> bool {
        let changed = self.shift_held != shift;
        self.shift_held = shift;
        changed
    }

    /// Synchronizes both `Caps Lock` and `Shift` in one call.
    pub(crate) fn sync_modifiers(&mut self, state: KeyModifierState, mods: rune::Mods) -> bool {
        let a = self.sync_modifier_state(state);
        let b = self.sync_shift(mods.shift);
        a || b
    }

    /// Synchronizes modifier state for a logical key event and schedules an OS
    /// probe on layout/mode toggle keys.
    pub(crate) fn on_key_event(&mut self, mods: KeyModifierState, key: &rune::Key, now: f64) {
        self.sync_modifier_state(mods);
        if matches!(
            key,
            rune::Key::CapsLock | rune::Key::ModeChange | rune::Key::GroupNext
        ) {
            self.schedule_os_probe(now);
        }
    }

    /// Observes a physical input event on the editor surface so standalone
    /// `Caps Lock`, `Shift`, and OS input-source switch chords update the caret
    /// immediately (even when `App::on_modifiers` does not fire).
    /// Returns `true` when visible modifier/case state changed immediately.
    pub(crate) fn on_physical_input(
        &mut self,
        event: &rune::PhysicalInput,
        state: KeyModifierState,
        mods: rune::Mods,
        now: f64,
    ) -> bool {
        use rune::{PhysicalInput, PhysicalKeyCode as Code};
        let mut changed = self.sync_modifiers(state, mods);
        match event {
            PhysicalInput::Key { key, .. } => {
                let is_switch_key = matches!(
                    key,
                    Code::CapsLock
                        | Code::ShiftLeft
                        | Code::ShiftRight
                        | Code::Lang1
                        | Code::Lang2
                        | Code::Lang3
                        | Code::Lang4
                        | Code::Lang5
                        | Code::Convert
                        | Code::NonConvert
                        | Code::KanaMode
                ) || (matches!(key, Code::Space)
                    && (mods.ctrl || mods.cmd || mods.logo || mods.alt));
                if is_switch_key {
                    self.schedule_os_probe(now);
                }
            }
            PhysicalInput::Modifiers(m) => {
                changed |= self.sync_shift(m.shift);
                self.schedule_os_probe(now);
            }
            PhysicalInput::FocusLost => {
                changed |= self.sync_shift(false);
            }
        }
        changed
    }

    /// Records a non-empty IME preedit update, latching the matching CJK family
    /// while preserving a more specific engine detected from the OS (e.g. Rime/Wubi).
    pub(crate) fn on_ime_preedit(&mut self, text: &str) -> bool {
        let before = self.method;
        if !text.is_empty() {
            if text.chars().any(is_japanese_kana) {
                self.method = InputMethodKind::Japanese;
            } else if text.chars().any(is_korean_hangul) {
                self.method = InputMethodKind::Korean;
            } else if !self.method.is_cjk()
                && (text.chars().any(is_cjk_or_fullwidth_char)
                    || text.chars().any(|c| c.is_ascii_alphabetic()))
            {
                self.method = InputMethodKind::Pinyin;
            }
        }
        self.method != before
    }

    /// Records an IME commit event, updating CJK vs English heuristics.
    pub(crate) fn on_ime_commit(&mut self, text: &str, was_composing: bool) -> bool {
        let before = self.method;
        if text.chars().any(is_japanese_kana) {
            self.method = InputMethodKind::Japanese;
        } else if text.chars().any(is_korean_hangul) {
            self.method = InputMethodKind::Korean;
        } else if text.chars().any(is_cjk_or_fullwidth_char) {
            if !self.method.is_cjk() {
                self.method = InputMethodKind::Pinyin;
            }
        } else if !was_composing && text.chars().any(is_unambiguous_ascii_input) {
            self.method = InputMethodKind::English;
        }
        self.method != before
    }

    /// Records a direct non-IME `Key::Text` character press.
    pub(crate) fn on_key_text(&mut self, text: &str) -> bool {
        let before = self.method;
        if text.chars().any(is_japanese_kana) {
            self.method = InputMethodKind::Japanese;
        } else if text.chars().any(is_korean_hangul) {
            self.method = InputMethodKind::Korean;
        } else if text.chars().any(is_cjk_or_fullwidth_char) {
            if !self.method.is_cjk() {
                self.method = InputMethodKind::Pinyin;
            }
        } else if text.chars().any(is_unambiguous_ascii_input) {
            self.method = InputMethodKind::English;
        }
        self.method != before
    }

    /// Applies an authoritative OS input-source snapshot (from native TIS/IMM32,
    /// Linux `rune-dbus`, CLI fallback, or future Rune `#11131` `InputSourceState`).
    pub(crate) fn apply_os_source(&mut self, source: &InputSourceSnapshot) -> bool {
        let before = self.method;
        let kind = source.kind();
        if kind != InputMethodKind::Unknown {
            self.method = kind;
        }
        self.method != before
    }

    /// Triggers an immediate OS refresh (synchronous on macOS/Windows, persistent
    /// D-Bus RPC on Linux, off-thread CLI fallback when no watcher is active).
    pub(crate) fn schedule_os_probe(&mut self, now: f64) {
        self.request_os_probe();
        if !self.has_event_driven_watcher()
            && !self.probe_unavailable
            && cfg!(any(target_os = "linux", target_os = "macos"))
            && !rune::is_headless()
            && !cfg!(test)
            && now.is_finite()
        {
            self.reprobe_at = Some(now + DELAYED_REPROBE_SECS);
        }
    }

    /// Requests an immediate OS input-source refresh without forking when a native
    /// reader or event-driven watcher is available.
    pub(crate) fn request_os_probe(&mut self) {
        if rune::is_headless() || cfg!(test) {
            return;
        }
        if let Some(snap) = pica_input_source::current_snapshot() {
            let _ = self.apply_os_source(&snap);
            return;
        }
        if let Some(watcher) = &self.watcher {
            watcher.request_refresh();
            return;
        }
        if !cfg!(any(target_os = "linux", target_os = "macos")) || self.probe_unavailable {
            return;
        }
        let _ = self
            .probe_slot
            .start_if_idle("pica-ime-probe", probe_os_input_source);
    }

    /// Fires any armed one-shot delayed OS re-probe or schedules a wake at its deadline.
    pub(crate) fn poll_delayed_probe(&mut self, now: f64, tx: &mut rune::Tx) {
        let Some(deadline) = self.reprobe_at else {
            return;
        };
        if self.has_event_driven_watcher() {
            self.reprobe_at = None;
            return;
        }
        if now >= deadline {
            self.reprobe_at = None;
            self.request_os_probe();
        } else {
            tx.wake_at(deadline);
        }
    }

    /// Refreshes OS input-source state while the window is focused and no
    /// event-driven watcher is active; zero timers and 0% idle CPU when event-driven.
    pub(crate) fn poll_active_os_probe(&mut self, active: bool, now: f64, tx: &mut rune::Tx) {
        if self.has_event_driven_watcher()
            || !active
            || self.probe_unavailable
            || !cfg!(any(target_os = "linux", target_os = "macos"))
            || rune::is_headless()
            || cfg!(test)
            || !now.is_finite()
        {
            self.next_active_poll_at = None;
            return;
        }
        match self.next_active_poll_at {
            Some(deadline) if now >= deadline => {
                self.next_active_poll_at = Some(now + ACTIVE_OS_POLL_SECS);
                self.request_os_probe();
                tx.wake_at(now + ACTIVE_OS_POLL_SECS);
            }
            Some(deadline) => tx.wake_at(deadline),
            None => {
                let next = now + ACTIVE_OS_POLL_SECS;
                self.next_active_poll_at = Some(next);
                tx.wake_at(next);
            }
        }
    }

    /// Drains any pushed OS snapshot and completed fallback probe on the UI thread.
    /// Returns `true` when the active input method changed.
    pub(crate) fn poll_os_probe(&mut self) -> bool {
        let mut changed = false;
        if let Some(source) = self.push.take_pending() {
            changed |= self.apply_os_source(&source);
        }
        if let Some(result) = self.probe_slot.poll() {
            if result.backend_missing {
                self.probe_unavailable = true;
                self.reprobe_at = None;
            } else if let Some(source) = result.source {
                changed |= self.apply_os_source(&source);
            }
        }
        changed
    }

    #[cfg(test)]
    pub(crate) fn test_push_handle(&self) -> Arc<SharedInputSourcePush> {
        Arc::clone(&self.push)
    }

    #[cfg(test)]
    pub(crate) fn mark_event_driven_for_test(&mut self) {
        self.force_event_driven_for_test = true;
    }
}
