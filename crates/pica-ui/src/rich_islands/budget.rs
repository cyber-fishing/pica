//! Process-wide memory budget coordinator shared across rich island caches
//! (local media images, RaTeX math rasters, async Mermaid diagrams, and PDF pages).
//!
//! Each cache keeps its own local LRU policy and entry caps, while registering a
//! [`BudgetAccount`] against one shared [`RichIslandMemoryBudget`] (default 160 MiB).
//! Whenever the combined resident bytes across all active caches exceed the shared
//! cap, caches dynamically tighten their effective byte ceiling and evict their
//! oldest unpinned/non-visible entries in LRU order. Dropping an account (for
//! example when a PDF tab closes) immediately returns its bytes to the budget.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Default process-wide memory ceiling across media, math, Mermaid, and PDF
/// raster caches (160 MiB).
pub(crate) const DEFAULT_RICH_ISLAND_MEMORY_BUDGET_BYTES: usize = 160 * 1024 * 1024;

/// Subsystem bucket tracked by [`RichIslandMemoryBudget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CacheKind {
    /// Decoded local images and SVG previews in `MediaIslandStore`.
    Media,
    /// Rasterized RaTeX math formulas in `MathStore`.
    Math,
    /// Rasterized Mermaid diagrams in `MermaidStore`.
    Mermaid,
    /// Rasterized PDF pages across open `PdfPageCache` instances.
    Pdf,
    /// Syntax highlight spans retained in `HighlightStore`.
    Highlight,
}

/// Point-in-time breakdown of resident bytes accounted under a [`RichIslandMemoryBudget`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BudgetSnapshot {
    /// Configured process-wide ceiling in bytes.
    pub limit_bytes: usize,
    /// Total resident bytes across all subsystems.
    pub total_bytes: usize,
    /// Resident bytes attributed to decoded media images.
    pub media_bytes: usize,
    /// Resident bytes attributed to rasterized math formulas.
    pub math_bytes: usize,
    /// Resident bytes attributed to rasterized Mermaid diagrams.
    pub mermaid_bytes: usize,
    /// Resident bytes attributed to rasterized PDF pages.
    pub pdf_bytes: usize,
    /// Resident bytes attributed to syntax highlight spans.
    pub highlight_bytes: usize,
}

struct AccountSlot {
    id: u64,
    kind: CacheKind,
    bytes: usize,
}

struct BudgetInner {
    limit_bytes: AtomicUsize,
    total_bytes: AtomicUsize,
    next_id: AtomicU64,
    accounts: Mutex<Vec<AccountSlot>>,
}

/// Thread-safe, cheap-to-clone memory budget coordinator shared by every
/// rich island cache and PDF viewer tab in the process.
#[derive(Clone)]
pub(crate) struct RichIslandMemoryBudget {
    inner: Arc<BudgetInner>,
}

impl Default for RichIslandMemoryBudget {
    fn default() -> Self {
        Self::new(DEFAULT_RICH_ISLAND_MEMORY_BUDGET_BYTES)
    }
}

impl RichIslandMemoryBudget {
    /// Creates a new coordinator with `limit_bytes` as the combined byte ceiling.
    #[must_use]
    pub(crate) fn new(limit_bytes: usize) -> Self {
        Self {
            inner: Arc::new(BudgetInner {
                limit_bytes: AtomicUsize::new(limit_bytes),
                total_bytes: AtomicUsize::new(0),
                next_id: AtomicU64::new(1),
                accounts: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Registers a new cache account belonging to `kind` with zero initial bytes.
    #[must_use]
    pub(crate) fn register(&self, kind: CacheKind) -> BudgetAccount {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let mut accounts = self
            .inner
            .accounts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        accounts.push(AccountSlot { id, kind, bytes: 0 });
        BudgetAccount {
            budget: self.clone(),
            id,
        }
    }

    /// Returns the configured process-wide memory ceiling in bytes.
    #[must_use]
    pub(crate) fn limit_bytes(&self) -> usize {
        self.inner.limit_bytes.load(Ordering::Acquire)
    }

    /// Returns the current total resident bytes across all registered caches.
    #[must_use]
    pub(crate) fn total_bytes(&self) -> usize {
        self.inner.total_bytes.load(Ordering::Acquire)
    }

    /// Returns how many bytes the combined caches currently exceed [`Self::limit_bytes`].
    #[must_use]
    pub(crate) fn over_budget_bytes(&self) -> usize {
        self.total_bytes().saturating_sub(self.limit_bytes())
    }

    /// Returns a consistent per-subsystem snapshot of resident bytes.
    #[must_use]
    pub(crate) fn snapshot(&self) -> BudgetSnapshot {
        let accounts = self
            .inner
            .accounts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut snap = BudgetSnapshot {
            limit_bytes: self.limit_bytes(),
            ..BudgetSnapshot::default()
        };
        for slot in accounts.iter() {
            snap.total_bytes = snap.total_bytes.saturating_add(slot.bytes);
            match slot.kind {
                CacheKind::Media => snap.media_bytes = snap.media_bytes.saturating_add(slot.bytes),
                CacheKind::Math => snap.math_bytes = snap.math_bytes.saturating_add(slot.bytes),
                CacheKind::Mermaid => {
                    snap.mermaid_bytes = snap.mermaid_bytes.saturating_add(slot.bytes);
                }
                CacheKind::Pdf => snap.pdf_bytes = snap.pdf_bytes.saturating_add(slot.bytes),
                CacheKind::Highlight => {
                    snap.highlight_bytes = snap.highlight_bytes.saturating_add(slot.bytes);
                }
            }
        }
        snap
    }

    fn set_account_bytes(&self, id: u64, bytes: usize) {
        let mut accounts = self
            .inner
            .accounts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut total = 0_usize;
        for slot in accounts.iter_mut() {
            if slot.id == id {
                slot.bytes = bytes;
            }
            total = total.saturating_add(slot.bytes);
        }
        self.inner.total_bytes.store(total, Ordering::Release);
    }

    fn account_bytes(&self, id: u64) -> usize {
        let accounts = self
            .inner
            .accounts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        accounts
            .iter()
            .find(|slot| slot.id == id)
            .map_or(0, |slot| slot.bytes)
    }

    fn unregister(&self, id: u64) {
        let mut accounts = self
            .inner
            .accounts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        accounts.retain(|slot| slot.id != id);
        let total = accounts
            .iter()
            .fold(0_usize, |acc, slot| acc.saturating_add(slot.bytes));
        self.inner.total_bytes.store(total, Ordering::Release);
    }
}

/// RAII accounting handle for one cache instance inside a [`RichIslandMemoryBudget`].
///
/// Dropping the handle automatically removes its slot and releases its bytes back
/// to the coordinator.
pub(crate) struct BudgetAccount {
    budget: RichIslandMemoryBudget,
    id: u64,
}

impl BudgetAccount {
    /// Updates this cache's current resident byte usage.
    pub(crate) fn set_bytes(&self, bytes: usize) {
        self.budget.set_account_bytes(self.id, bytes);
    }

    /// Returns this account's last reported resident byte usage.
    #[must_use]
    pub(crate) fn bytes(&self) -> usize {
        self.budget.account_bytes(self.id)
    }

    /// Returns the effective byte cap for this cache given its own `local_limit`:
    /// `min(local_limit, global_limit.saturating_sub(other_caches_bytes))`.
    #[must_use]
    pub(crate) fn effective_limit(&self, local_limit: usize) -> usize {
        let self_bytes = self.bytes();
        let total = self.budget.total_bytes();
        let other_bytes = total.saturating_sub(self_bytes);
        let remaining = self.budget.limit_bytes().saturating_sub(other_bytes);
        local_limit.min(remaining)
    }
}

impl Drop for BudgetAccount {
    fn drop(&mut self) {
        self.budget.unregister(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_coordinates_subsystems_and_releases_on_drop() {
        let budget = RichIslandMemoryBudget::new(100);
        let media = budget.register(CacheKind::Media);
        let math = budget.register(CacheKind::Math);
        let mermaid = budget.register(CacheKind::Mermaid);
        let pdf = budget.register(CacheKind::Pdf);
        let highlight = budget.register(CacheKind::Highlight);

        media.set_bytes(45);
        math.set_bytes(25);
        mermaid.set_bytes(10);
        pdf.set_bytes(35);
        highlight.set_bytes(5);

        let snap = budget.snapshot();
        assert_eq!(snap.limit_bytes, 100);
        assert_eq!(snap.total_bytes, 120);
        assert_eq!(snap.media_bytes, 45);
        assert_eq!(snap.math_bytes, 25);
        assert_eq!(snap.mermaid_bytes, 10);
        assert_eq!(snap.pdf_bytes, 35);
        assert_eq!(snap.highlight_bytes, 5);
        assert_eq!(budget.over_budget_bytes(), 20);

        // Other caches hold 75 bytes (25 + 10 + 35 + 5), so media's effective cap shrinks to 25.
        assert_eq!(media.effective_limit(64), 25);

        // Closing the PDF tab drops its account and immediately frees 35 bytes.
        drop(pdf);
        drop(highlight);
        assert_eq!(budget.total_bytes(), 80);
        assert_eq!(budget.over_budget_bytes(), 0);
        assert_eq!(media.effective_limit(64), 64);
    }
}
