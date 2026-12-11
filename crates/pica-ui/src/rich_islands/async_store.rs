//! Shared async-store utilities, RGBA pixel unpremultiplication, scroll-coalesced
//! completion queuing, and loading/error card shells for rich editor islands.
//!
//! # Concurrency Invariant (C-9)
//!
//! [`DeferredQueue::drain_if_allowed`] strictly never invokes a [`rune::Waker`].
//! Wakes happen exclusively on worker threads after [`DeferredQueue::push`]
//! returns `true` (and after dropping any enclosing mutex lock).

use rune::{Color, El, col};
use rune_kit::{Badge, BadgeVariant};

pub(crate) use crate::async_slot::{WakerSlot, lock_mutex as lock};
use crate::theme::WorkbenchTheme;

/// Converts `tiny-skia` premultiplied RGBA8 pixels into straight RGBA8 expected
/// by [`rune::Pixels::from_rgba`].
#[must_use]
pub(crate) fn unpremultiply_rgba(premultiplied: &[u8]) -> Vec<u8> {
    let mut straight = vec![0_u8; premultiplied.len()];
    for (src, dst) in premultiplied
        .as_chunks::<4>()
        .0
        .iter()
        .zip(straight.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = src[3];
        if a == 0 {
            continue;
        }
        if a == 255 {
            *dst = *src;
        } else {
            let af = u32::from(a);
            let half = af / 2;
            dst[0] = ((u32::from(src[0]) * 255 + half) / af).min(255) as u8;
            dst[1] = ((u32::from(src[1]) * 255 + half) / af).min(255) as u8;
            dst[2] = ((u32::from(src[2]) * 255 + half) / af).min(255) as u8;
            dst[3] = a;
        }
    }
    straight
}

/// Computes a bounded shrink target for idle collection trimming during Rune
/// window rest, returning `Some(target)` only when `cap` exceeds `max(len * 2, floor)`.
#[must_use]
pub(crate) fn shrink_capacity_target(len: usize, cap: usize, floor: usize) -> Option<usize> {
    let target = len.saturating_mul(2).max(floor);
    (cap > target).then_some(target)
}

/// Scroll-coalesced landing queue with one-shot wake debouncing.
///
/// Background workers push finished items via [`Self::push`], which returns `true`
/// only on the first push since the previous commit drain so the host wakes Rune
/// at most once per batch. UI polls drain via [`Self::drain_if_allowed`] without
/// ever invoking a waker synchronously (Invariant C-9).
pub(crate) struct DeferredQueue<T> {
    items: Vec<T>,
    waker_notified: bool,
}

impl<T> Default for DeferredQueue<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> DeferredQueue<T> {
    /// Creates an empty deferred queue.
    #[must_use]
    pub(crate) const fn new() -> Self {
        Self {
            items: Vec::new(),
            waker_notified: false,
        }
    }

    /// Pushes a finished item from a worker thread.
    ///
    /// Returns `true` when the caller should notify [`WakerSlot::wake`] after
    /// releasing the mutex lock (coalesced to at most one wake per batch).
    pub(crate) fn push(&mut self, item: T) -> bool {
        self.items.push(item);
        if !self.waker_notified {
            self.waker_notified = true;
            true
        } else {
            false
        }
    }

    /// Re-arms wake coalescing if `items` is non-empty (used when a spawn failure
    /// pushes fallback failures directly into the queue).
    pub(crate) fn take_wake_if_pending(&mut self) -> bool {
        if !self.items.is_empty() && !self.waker_notified {
            self.waker_notified = true;
            true
        } else {
            false
        }
    }

    /// Drains queued completions when `allow_commit` is `true`, re-arming the wake
    /// latch. When `allow_commit` is `false` (mid-scroll), leaves items queued
    /// untouched and returns an empty vector.
    ///
    /// Strictly obeys Invariant C-9: never calls a [`rune::Waker`].
    pub(crate) fn drain_if_allowed(&mut self, allow_commit: bool) -> Vec<T> {
        if !allow_commit {
            return Vec::new();
        }
        self.waker_notified = false;
        std::mem::take(&mut self.items)
    }

    /// Whether no deferred completions are queued.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Read-only view of queued completions awaiting commit.
    #[must_use]
    pub(crate) fn items(&self) -> &[T] {
        &self.items
    }

    /// Retains only queued completions matching `keep`, re-arming the wake latch
    /// if all pending items were removed.
    pub(crate) fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.items.retain(keep);
        if self.items.is_empty() {
            self.waker_notified = false;
        }
    }

    /// Drains every queued item unconditionally and resets the wake latch
    /// (used on epoch change or `clear()`).
    pub(crate) fn drain_all(&mut self) -> std::vec::Drain<'_, T> {
        self.waker_notified = false;
        self.items.drain(..)
    }

    /// Drops all queued items and resets the wake latch.
    pub(crate) fn clear(&mut self) {
        self.items.clear();
        self.waker_notified = false;
    }

    /// Trims excess vector capacity during Rune window rest.
    pub(crate) fn trim_idle_capacity(&mut self, floor: usize) {
        if let Some(target) = shrink_capacity_target(self.items.len(), self.items.capacity(), floor)
        {
            self.items.shrink_to(target);
        }
    }
}

/// Shared sunken card container for async rich-island loading placeholders.
#[must_use]
pub(crate) fn island_placeholder_shell(
    key: Option<String>,
    role: &'static str,
    label: String,
    radius: f32,
    theme: WorkbenchTheme,
) -> El {
    let mut card = col()
        .role(role)
        .label(label)
        .w_full()
        .fill(theme.sunken)
        .border(1.0, theme.rule)
        .radius(radius);
    if let Some(k) = key {
        card = card.key(k);
    }
    card
}

/// Shared sunken region card container for async rich-island error fallbacks.
#[must_use]
pub(crate) fn island_error_shell(
    key: Option<String>,
    label: String,
    border_color: Color,
    radius: f32,
    pad_x: f32,
    pad_y: f32,
    theme: WorkbenchTheme,
) -> El {
    let mut card = col()
        .role("region")
        .label(label)
        .w_full()
        .px(pad_x)
        .py(pad_y)
        .gap(6.0)
        .fill(theme.sunken)
        .border(1.0, border_color)
        .radius(radius);
    if let Some(k) = key {
        card = card.key(k);
    }
    card
}

/// Shared monospace warning badge (`"LaTeX"`, `"Mermaid"`, etc.) for island errors.
#[must_use]
pub(crate) fn island_warning_badge(label: &'static str, theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    Badge::new(label)
        .variant(BadgeVariant::Warning)
        .mono()
        .build(&kit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremultiply_rgba_handles_transparent_opaque_and_semi_transparent_pixels() {
        // Pixel 0: transparent (a=0) -> [0, 0, 0, 0]
        // Pixel 1: opaque (a=255) -> unchanged
        // Pixel 2: half-alpha (a=128) with premultiplied 64 -> ~128 straight
        let input = [10, 20, 30, 0, 12, 34, 56, 255, 64, 32, 0, 128];
        let out = unpremultiply_rgba(&input);
        assert_eq!(&out[0..4], &[0, 0, 0, 0]);
        assert_eq!(&out[4..8], &[12, 34, 56, 255]);
        assert_eq!(out[8], 128);
        assert_eq!(out[9], 64);
        assert_eq!(out[10], 0);
        assert_eq!(out[11], 128);
    }

    #[test]
    fn deferred_queue_coalesces_wakes_and_defers_commits_mid_scroll() {
        let mut q = DeferredQueue::new();
        assert!(q.is_empty());
        assert!(q.push(1));
        assert!(!q.push(2));
        assert!(!q.push(3));
        assert_eq!(q.items(), &[1, 2, 3]);

        // Mid-scroll: nothing drained, items retained, wake remains latched.
        assert!(q.drain_if_allowed(false).is_empty());
        assert!(!q.push(4));

        // Scroll settles: drain returns all 4 and re-arms wake latch.
        assert_eq!(q.drain_if_allowed(true), vec![1, 2, 3, 4]);
        assert!(q.is_empty());
        assert!(q.push(5));

        // Retain removing all items also re-arms wake latch.
        q.retain(|&x| x != 5);
        assert!(q.is_empty());
        assert!(q.push(6));
    }
}
