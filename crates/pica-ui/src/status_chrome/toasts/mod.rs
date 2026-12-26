//! Split Sonner-style transient toast host: top-center micro-confirmations
//! (`top_stack`) and bottom-right actionable warning/error alerts (`bottom_stack`)
//! with independent hover/focus pause and OS window focus pause (`ToastPage`).

mod view;

use rune::Tx;
use rune_kit::{ToastEffect, ToastEvent, ToastPage, ToastStack};

use super::{
    ACTION_TOAST_SECS, DEFAULT_TOAST_SECS, ERROR_TOAST_SECS, TOP_CENTER_TOAST_KEY,
    TaskActionPayload,
};

pub(crate) use crate::ui_kit::ToastSeverity;

/// Screen surface determined strictly by task granularity and urgency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastPlacement {
    /// **Top-Center Micro-Toast**: instant or completed single-step confirmations.
    TopCenter,
    /// **Bottom-Right Alert / Progress Region**: actionable Errors & Warnings.
    BottomRight,
}

/// Content stored inside each entry of [`ToastHost`]'s [`rune_kit::ToastStack`]s.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToastItem {
    /// Severity tone and live-region role.
    pub severity: ToastSeverity,
    /// Primary toast headline.
    pub title: String,
    /// Optional supporting description line.
    pub description: Option<String>,
    /// Optional clickable primary action.
    pub action: Option<TaskActionPayload>,
    /// Auto-dismiss duration in seconds (`None` = persistent until dismissed).
    pub duration_secs: Option<f64>,
}

impl ToastItem {
    /// Resolves screen placement from severity/granularity.
    #[must_use]
    pub(crate) const fn placement(&self) -> ToastPlacement {
        match self.severity {
            ToastSeverity::Info | ToastSeverity::Success => ToastPlacement::TopCenter,
            ToastSeverity::Warning | ToastSeverity::Error => ToastPlacement::BottomRight,
        }
    }
}

/// Per-window split transient toast queue backed by two independent
/// [`rune_kit::ToastStack`] state machines (Top-Center vs. Bottom-Right).
#[derive(Clone, Debug)]
pub(crate) struct ToastHost {
    pub(super) top_stack: ToastStack<ToastItem>,
    pub(super) bottom_stack: ToastStack<ToastItem>,
    next_key: u64,
    last_now: f64,
    window_focused: bool,
    #[cfg(test)]
    push_seq: u64,
    #[cfg(test)]
    top_push_seq: u64,
    #[cfg(test)]
    bottom_push_seq: u64,
}

impl Default for ToastHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastHost {
    /// Creates an empty split toast host.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            top_stack: ToastStack::default(),
            bottom_stack: ToastStack::default(),
            next_key: 1,
            last_now: 0.0,
            window_focused: true,
            #[cfg(test)]
            push_seq: 0,
            #[cfg(test)]
            top_push_seq: 0,
            #[cfg(test)]
            bottom_push_seq: 0,
        }
    }

    /// Number of currently visible/queued toasts across both surfaces.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.top_stack.entries().len() + self.bottom_stack.entries().len()
    }

    /// Whether there are no active toasts on either surface.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.top_stack.entries().is_empty() && self.bottom_stack.entries().is_empty()
    }

    /// Most recently pushed toast item, for headless verification.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn latest(&self) -> Option<&ToastItem> {
        let top = self.top_stack.entries().last();
        let bottom = self.bottom_stack.entries().last();
        match (top, bottom) {
            (Some(t), Some(b)) => {
                if self.bottom_push_seq >= self.top_push_seq {
                    Some(&b.options)
                } else {
                    Some(&t.options)
                }
            }
            (Some(t), None) => Some(&t.options),
            (None, Some(b)) => Some(&b.options),
            (None, None) => None,
        }
    }

    /// Earliest next logical clock timestamp when any running toast auto-dismisses.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn next_due(&self) -> Option<f64> {
        match (self.top_stack.next_due(), self.bottom_stack.next_due()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Returns `true` when the bottom-right alert stack is expanded (hovered or focused).
    #[must_use]
    pub(crate) fn is_bottom_expanded(&self) -> bool {
        self.bottom_stack.stack().expanded()
    }

    /// Most recent logical clock observed by this host.
    #[must_use]
    pub(crate) fn last_clock(&self) -> f64 {
        self.last_now
    }

    pub(crate) fn push_info(
        &mut self,
        title: impl Into<String>,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        self.push_simple(ToastSeverity::Info, title, DEFAULT_TOAST_SECS, now, tx)
    }

    pub(crate) fn push_success(
        &mut self,
        title: impl Into<String>,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        self.push_simple(ToastSeverity::Success, title, DEFAULT_TOAST_SECS, now, tx)
    }

    pub(crate) fn push_warning(
        &mut self,
        title: impl Into<String>,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        self.push_simple(ToastSeverity::Warning, title, ACTION_TOAST_SECS, now, tx)
    }

    pub(crate) fn push_error(
        &mut self,
        title: impl Into<String>,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        self.push_simple(ToastSeverity::Error, title, ERROR_TOAST_SECS, now, tx)
    }

    pub(crate) fn push_with_action(
        &mut self,
        severity: ToastSeverity,
        title: impl Into<String>,
        description: Option<String>,
        action: TaskActionPayload,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        let secs = if severity == ToastSeverity::Error {
            ERROR_TOAST_SECS
        } else {
            ACTION_TOAST_SECS
        };
        let item = ToastItem {
            severity,
            title: title.into(),
            description,
            action: Some(action),
            duration_secs: Some(secs),
        };
        self.push(None, item, now, tx)
    }

    fn push_simple(
        &mut self,
        severity: ToastSeverity,
        title: impl Into<String>,
        secs: f64,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        self.push(
            None,
            ToastItem {
                severity,
                title: title.into(),
                description: None,
                action: None,
                duration_secs: Some(secs),
            },
            now,
            tx,
        )
    }

    #[must_use]
    pub(crate) fn has_top_center(&self) -> bool {
        !self.top_stack.entries().is_empty()
    }

    pub(crate) fn dismiss_top_center(&mut self, now: f64, tx: Option<&mut Tx>) {
        self.step_top(ToastEvent::Dismissed { id: None, now }, now, tx);
    }

    /// Pushes a custom [`ToastItem`] into its surface's independent [`ToastStack`].
    pub(crate) fn push(
        &mut self,
        key: Option<String>,
        mut item: ToastItem,
        now: f64,
        tx: Option<&mut Tx>,
    ) -> u64 {
        let is_top = item.placement() == ToastPlacement::TopCenter;
        if item.duration_secs.is_none() {
            item.duration_secs = Some(if is_top {
                if item.action.is_some() {
                    ACTION_TOAST_SECS
                } else {
                    DEFAULT_TOAST_SECS
                }
            } else if item.severity == ToastSeverity::Error {
                ERROR_TOAST_SECS
            } else {
                ACTION_TOAST_SECS
            });
        }
        let key = key.unwrap_or_else(|| {
            if is_top {
                TOP_CENTER_TOAST_KEY.to_owned()
            } else {
                let seq = self.next_key;
                self.next_key = self.next_key.saturating_add(1);
                format!("toast-{seq}")
            }
        });
        let secs = item.duration_secs;
        let ev = ToastEvent::Shown {
            key: key.clone(),
            options: item,
            secs,
            now,
        };
        #[cfg(test)]
        {
            self.push_seq = self.push_seq.saturating_add(1);
            if is_top {
                self.top_push_seq = self.push_seq;
            } else {
                self.bottom_push_seq = self.push_seq;
            }
        }
        if is_top {
            self.step_top(ev, now, tx);
            self.top_stack
                .entries()
                .iter()
                .rev()
                .find(|e| e.key == key)
                .map_or(0, |e| e.id)
        } else {
            self.step_bottom(ev, now, tx);
            self.bottom_stack
                .entries()
                .iter()
                .rev()
                .find(|e| e.key == key)
                .map_or(0, |e| e.id)
        }
    }

    pub(crate) fn dismiss(&mut self, id: u64, now: f64, mut tx: Option<&mut Tx>) {
        if self.top_stack.entries().iter().any(|e| e.id == id) {
            self.step_top(
                ToastEvent::Dismissed { id: Some(id), now },
                now,
                tx.as_deref_mut(),
            );
        }
        if self.bottom_stack.entries().iter().any(|e| e.id == id) {
            self.step_bottom(ToastEvent::Dismissed { id: Some(id), now }, now, tx);
        }
    }

    #[cfg(test)]
    pub(crate) fn dismiss_all(&mut self, now: f64, mut tx: Option<&mut Tx>) {
        self.step_top(
            ToastEvent::Dismissed { id: None, now },
            now,
            tx.as_deref_mut(),
        );
        self.step_bottom(ToastEvent::Dismissed { id: None, now }, now, tx);
    }

    pub(crate) fn set_top_hovered(&mut self, hovered: bool, now: f64, tx: Option<&mut Tx>) {
        let ev = if hovered {
            ToastEvent::PointerOver { now }
        } else {
            ToastEvent::PointerLeft { now }
        };
        self.step_top(ev, now, tx);
    }

    pub(crate) fn set_bottom_hovered(&mut self, hovered: bool, now: f64, tx: Option<&mut Tx>) {
        let ev = if hovered {
            ToastEvent::PointerOver { now }
        } else {
            ToastEvent::PointerLeft { now }
        };
        self.step_bottom(ev, now, tx);
    }

    /// Pauses or resumes both stacks when pointer hover/focus changes (test compat).
    #[cfg(test)]
    pub(crate) fn set_hovered(&mut self, hovered: bool, now: f64, mut tx: Option<&mut Tx>) {
        self.set_top_hovered(hovered, now, tx.as_deref_mut());
        self.set_bottom_hovered(hovered, now, tx);
    }

    /// Pauses auto-dismiss timers while the OS window is blurred/hidden and resumes on focus.
    pub(crate) fn set_window_focused(&mut self, focused: bool, now: f64, mut tx: Option<&mut Tx>) {
        if self.window_focused == focused {
            return;
        }
        self.window_focused = focused;
        let page = if focused {
            ToastPage::Shown
        } else {
            ToastPage::Hidden
        };
        self.step_top(ToastEvent::Page { page, now }, now, tx.as_deref_mut());
        self.step_bottom(ToastEvent::Page { page, now }, now, tx);
    }

    /// Advances toast timers at `now` across both stacks and schedules `tx.wake_at`.
    pub(crate) fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let a = self.step_top(ToastEvent::Tick { now }, now, Some(tx));
        let b = self.step_bottom(ToastEvent::Tick { now }, now, Some(tx));
        a || b
    }

    fn step_top(
        &mut self,
        event: ToastEvent<ToastItem>,
        now: f64,
        mut tx: Option<&mut Tx>,
    ) -> bool {
        self.last_now = now;
        let mut closed = false;
        for effect in self.top_stack.step(event) {
            match effect {
                ToastEffect::Closed(_) => closed = true,
                ToastEffect::WakeAt(due) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.wake_at(due);
                    }
                }
                ToastEffect::Pulse(_) => {}
            }
        }
        closed
    }

    fn step_bottom(
        &mut self,
        event: ToastEvent<ToastItem>,
        now: f64,
        mut tx: Option<&mut Tx>,
    ) -> bool {
        self.last_now = now;
        let mut closed = false;
        for effect in self.bottom_stack.step(event) {
            match effect {
                ToastEffect::Closed(_) => closed = true,
                ToastEffect::WakeAt(due) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.wake_at(due);
                    }
                }
                ToastEffect::Pulse(_) => {}
            }
        }
        closed
    }
}
