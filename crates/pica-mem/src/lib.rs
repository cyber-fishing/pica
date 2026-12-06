//! A process-wide byte budget for data Pica can rebuild from a document.
//!
//! Pica's caches each carry their own fixed limit today, so the process has no
//! idea how much they add up to, and a view that opens three panes can hold
//! three times the limit of every render cache. This crate is the one place
//! that knows the total.
//!
//! It is deliberately small. A [`Budget`] is a byte limit with an atomic
//! counter. A [`Meter`] is one holder's account (which cache, which document or
//! view) and is the unit of attribution: it records what that holder holds now,
//! its peak, and how often it was granted or refused. A [`Lease`] is the
//! RAII handle that keeps a value's bytes counted for exactly as long as the
//! value is alive; nothing reports its usage, because dropping the last handle
//! returns the bytes.
//!
//! # What belongs here
//!
//! Only data that can be rebuilt from a document that stays in memory: decoded
//! images, typeset formulas, rasterised PDF pages, expanded block trees,
//! diagnostics, indexes. The text itself, the compact syntax tree and anything
//! the next frame paints are not leased; they are what the budget exists to
//! protect.
//!
//! # What this does not do yet
//!
//! It does not evict, page to disk or measure access frequency. A holder that
//! is refused evicts its own least recently used entry and asks again; the
//! holder knows what it can rebuild and how expensively. [`Meter::pressure`]
//! lets it start evicting before it is refused outright.

use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Bytes every rebuildable cache of the process may hold in total.
///
/// A fixed number rather than a share of system memory: Pica's goal is a
/// footprint that does not grow with the machine. Raise it when measurements
/// show the caches thrash, not to hide a leak.
pub const DEFAULT_LIMIT: u64 = 96 * 1024 * 1024;

/// Which kind of cache holds a lease. A fixed set, so statistics stay
/// low-cardinality and comparable across runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OwnerKind {
    /// A rendered fenced-block preview (Mermaid and other renderers).
    Fence,
    /// A typeset formula.
    Math,
    /// A decoded local image.
    Media,
    /// A rasterised PDF page.
    Pdf,
    /// A syntax-highlighted code block.
    Highlight,
    /// An expanded syntax block.
    BlockTree,
    /// A document's or workspace's diagnostics.
    Diagnostics,
    /// A workspace index.
    Index,
}

/// One holder of budget: a kind of cache and the document or view it serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Owner {
    /// What the holder caches.
    pub kind: OwnerKind,
    /// The document or view the holder serves; the caller chooses the
    /// namespace as long as one `id` means one thing.
    pub id: u64,
}

impl Owner {
    /// A holder of `kind` serving `id`.
    #[must_use]
    pub const fn new(kind: OwnerKind, id: u64) -> Self {
        Self { kind, id }
    }
}

#[derive(Debug)]
struct Inner {
    limit: u64,
    used: AtomicU64,
    peak: AtomicU64,
}

impl Inner {
    /// Adds `bytes` and returns the total afterwards. Never refuses.
    fn add(&self, bytes: u64) -> u64 {
        let now = self.used.fetch_add(bytes, Ordering::AcqRel) + bytes;
        self.peak.fetch_max(now, Ordering::AcqRel);
        now
    }

    /// Adds `bytes` only if the total stays within `limit`, and returns
    /// whether it did.
    ///
    /// The check and the addition are one compare-and-swap, so concurrent
    /// callers cannot both see the same remaining room and both take it. A
    /// plain "read, compare, then add" lets every thread through at once.
    fn try_add(&self, bytes: u64, limit: u64) -> bool {
        let mut used = self.used.load(Ordering::Acquire);
        loop {
            let Some(next) = used.checked_add(bytes) else {
                return false;
            };
            if next > limit {
                return false;
            }
            match self
                .used
                .compare_exchange_weak(used, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    self.peak.fetch_max(next, Ordering::AcqRel);
                    return true;
                }
                Err(current) => used = current,
            }
        }
    }

    fn sub(&self, bytes: u64) {
        self.used.fetch_sub(bytes, Ordering::AcqRel);
    }
}

/// The process-wide limit and the total currently leased.
#[derive(Clone, Debug)]
pub struct Budget {
    inner: Arc<Inner>,
}

impl Budget {
    /// A budget of `limit` bytes.
    #[must_use]
    pub fn new(limit: u64) -> Self {
        Self {
            inner: Arc::new(Inner {
                limit,
                used: AtomicU64::new(0),
                peak: AtomicU64::new(0),
            }),
        }
    }

    /// The budget every cache of this process shares, at [`DEFAULT_LIMIT`].
    #[must_use]
    pub fn process() -> Self {
        static PROCESS: OnceLock<Budget> = OnceLock::new();
        PROCESS.get_or_init(|| Self::new(DEFAULT_LIMIT)).clone()
    }

    /// The most bytes that may be leased at once, pinned leases excepted.
    #[must_use]
    pub fn limit(&self) -> u64 {
        self.inner.limit
    }

    /// The bytes currently leased.
    #[must_use]
    pub fn used(&self) -> u64 {
        self.inner.used.load(Ordering::Acquire)
    }

    /// The most bytes ever leased at once.
    #[must_use]
    pub fn peak(&self) -> u64 {
        self.inner.peak.load(Ordering::Acquire)
    }

    /// An account for one holder. Cheap to clone and to keep for the holder's
    /// lifetime; every operation on it is a handful of atomic operations.
    #[must_use]
    pub fn meter(&self, owner: Owner) -> Arc<Meter> {
        Arc::new(Meter {
            owner,
            budget: Arc::clone(&self.inner),
            current: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            granted: AtomicU64::new(0),
            denied: AtomicU64::new(0),
        })
    }
}

/// One holder's account with a [`Budget`].
#[derive(Debug)]
pub struct Meter {
    owner: Owner,
    budget: Arc<Inner>,
    current: AtomicU64,
    peak: AtomicU64,
    granted: AtomicU64,
    denied: AtomicU64,
}

impl Meter {
    /// Who this account belongs to.
    #[must_use]
    pub fn owner(&self) -> Owner {
        self.owner
    }

    /// The bytes this holder leases now.
    #[must_use]
    pub fn current(&self) -> u64 {
        self.current.load(Ordering::Acquire)
    }

    /// The most bytes this holder ever leased at once.
    #[must_use]
    pub fn peak(&self) -> u64 {
        self.peak.load(Ordering::Acquire)
    }

    /// How many leases were granted.
    #[must_use]
    pub fn granted(&self) -> u64 {
        self.granted.load(Ordering::Acquire)
    }

    /// How many leases were refused for lack of budget.
    #[must_use]
    pub fn denied(&self) -> u64 {
        self.denied.load(Ordering::Acquire)
    }

    /// How full the budget is, from `0.0` to `1.0` and above. A holder evicts
    /// when this climbs, so it is rarely refused.
    #[must_use]
    pub fn pressure(&self) -> f64 {
        let limit = self.budget.limit;
        if limit == 0 {
            return 1.0;
        }
        self.budget.used.load(Ordering::Acquire) as f64 / limit as f64
    }

    /// Leases `value`, counting `cost` bytes against the budget.
    ///
    /// Returns `None` when the budget has no room, leaving the total
    /// unchanged. A refused holder evicts something it can rebuild and asks
    /// again, or goes without.
    #[must_use]
    pub fn lease<T>(self: &Arc<Self>, value: T, cost: u64) -> Option<Arc<Leased<T>>> {
        if !self.budget.try_add(cost, self.budget.limit) {
            self.denied.fetch_add(1, Ordering::AcqRel);
            return None;
        }
        self.granted.fetch_add(1, Ordering::AcqRel);
        Some(self.charge(value, cost))
    }

    /// Leases `value` even when the budget is full.
    ///
    /// For data the next frame paints or the next keystroke reads: evicting it
    /// would trade memory for a stall, which is the wrong trade. The bytes are
    /// still counted, so the budget knows it is over its limit.
    #[must_use]
    pub fn lease_pinned<T>(self: &Arc<Self>, value: T, cost: u64) -> Arc<Leased<T>> {
        self.granted.fetch_add(1, Ordering::AcqRel);
        self.budget.add(cost);
        self.charge(value, cost)
    }

    /// Records `cost` against this holder's own counters and wraps `value`.
    /// The budget total is already updated.
    fn charge<T>(self: &Arc<Self>, value: T, cost: u64) -> Arc<Leased<T>> {
        let now = self.current.fetch_add(cost, Ordering::AcqRel) + cost;
        self.peak.fetch_max(now, Ordering::AcqRel);
        Arc::new(Leased {
            value,
            lease: Lease {
                budget: Arc::clone(&self.budget),
                meter: Arc::clone(self),
                cost,
            },
        })
    }
}

/// The bytes of one value, returned to the budget when the last handle drops.
#[derive(Debug)]
struct Lease {
    budget: Arc<Inner>,
    meter: Arc<Meter>,
    cost: u64,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.budget.sub(self.cost);
        self.meter.current.fetch_sub(self.cost, Ordering::AcqRel);
    }
}

/// A value whose bytes are counted against a [`Budget`] for as long as any
/// handle to it lives.
///
/// Cloning the `Arc` shares the value, not a second charge: the bytes leave
/// the budget when the last clone drops, which is exactly when the allocator
/// frees them.
#[derive(Debug)]
pub struct Leased<T> {
    value: T,
    lease: Lease,
}

impl<T> Leased<T> {
    /// The bytes this value is counted as.
    #[must_use]
    pub fn cost(&self) -> u64 {
        self.lease.cost
    }
}

impl<T> Deref for Leased<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    const MIB: u64 = 1024 * 1024;

    fn owner() -> Owner {
        Owner::new(OwnerKind::Media, 1)
    }

    #[test]
    fn a_lease_counts_its_bytes_until_the_last_handle_drops() {
        let budget = Budget::new(4 * MIB);
        let meter = budget.meter(owner());
        let first = meter
            .lease(vec![0_u8; 1024], MIB)
            .expect("room for one MiB");
        let second = Arc::clone(&first);
        assert_eq!(budget.used(), MIB);
        assert_eq!(meter.current(), MIB);
        drop(first);
        assert_eq!(budget.used(), MIB, "a shared value is charged once");
        drop(second);
        assert_eq!(budget.used(), 0);
        assert_eq!(meter.current(), 0);
    }

    #[test]
    fn a_full_budget_refuses_without_changing_the_total() {
        let budget = Budget::new(2 * MIB);
        let meter = budget.meter(owner());
        let _held = meter.lease(0_u8, MIB).expect("first MiB");
        let _held = meter.lease(0_u8, MIB).expect("second MiB");
        assert!(meter.lease(0_u8, 1).is_none());
        assert_eq!(budget.used(), 2 * MIB);
        assert_eq!(meter.denied(), 1);
        assert_eq!(meter.granted(), 2);
    }

    #[test]
    fn a_value_larger_than_the_whole_budget_is_refused() {
        let budget = Budget::new(MIB);
        let meter = budget.meter(owner());
        assert!(meter.lease(0_u8, 2 * MIB).is_none());
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn a_pinned_lease_is_granted_beyond_the_limit_and_still_counted() {
        let budget = Budget::new(MIB);
        let meter = budget.meter(owner());
        let _pinned = meter.lease_pinned(0_u8, 3 * MIB);
        assert_eq!(budget.used(), 3 * MIB);
        assert_eq!(budget.peak(), 3 * MIB);
        assert!(meter.pressure() > 1.0);
        assert!(meter.lease(0_u8, 1).is_none());
    }

    #[test]
    fn dropping_a_lease_frees_room_for_the_next_one() {
        let budget = Budget::new(MIB);
        let meter = budget.meter(owner());
        let held = meter.lease(0_u8, MIB).expect("first lease");
        assert!(meter.lease(0_u8, 1).is_none());
        drop(held);
        assert!(meter.lease(0_u8, MIB).is_some());
    }

    #[test]
    fn each_holder_is_accounted_separately() {
        let budget = Budget::new(8 * MIB);
        let media = budget.meter(Owner::new(OwnerKind::Media, 1));
        let math = budget.meter(Owner::new(OwnerKind::Math, 1));
        let _image = media.lease(0_u8, 3 * MIB).expect("media lease");
        let _formula = math.lease(0_u8, MIB).expect("math lease");
        assert_eq!(media.current(), 3 * MIB);
        assert_eq!(math.current(), MIB);
        assert_eq!(budget.used(), 4 * MIB);
        assert_eq!(media.owner(), Owner::new(OwnerKind::Media, 1));
    }

    #[test]
    fn peaks_do_not_fall_when_leases_drop() {
        let budget = Budget::new(8 * MIB);
        let meter = budget.meter(owner());
        let held = meter.lease(0_u8, 5 * MIB).expect("lease");
        drop(held);
        assert_eq!(budget.used(), 0);
        assert_eq!(budget.peak(), 5 * MIB);
        assert_eq!(meter.peak(), 5 * MIB);
        assert_eq!(meter.current(), 0);
    }

    #[test]
    fn pressure_reports_how_full_the_budget_is() {
        let budget = Budget::new(4 * MIB);
        let meter = budget.meter(owner());
        assert_eq!(meter.pressure(), 0.0);
        let _half = meter.lease(0_u8, 2 * MIB).expect("half the budget");
        assert_eq!(meter.pressure(), 0.5);
    }

    #[test]
    fn concurrent_leases_never_exceed_the_limit() {
        let threads = 8;
        let per_thread = 64;
        let budget = Budget::new(MIB);
        let barrier = Arc::new(Barrier::new(threads));
        let handles: Vec<_> = (0..threads)
            .map(|index| {
                let budget = budget.clone();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    let meter = budget.meter(Owner::new(OwnerKind::Media, index as u64));
                    let mut held = Vec::new();
                    barrier.wait();
                    for _ in 0..per_thread {
                        if let Some(lease) = meter.lease(0_u8, 64 * 1024) {
                            held.push(lease);
                        }
                        assert!(budget.used() <= budget.limit());
                    }
                    held.len()
                })
            })
            .collect();
        let granted: usize = handles
            .into_iter()
            .map(|handle| handle.join().expect("lease thread finished"))
            .sum();
        // The safety property: whatever the interleaving, no thread ever sees
        // the total above the limit, and the recorded peak is the limit at
        // most. How many leases were granted in total is not a constant: a
        // thread that has been joined releases its leases, which frees room
        // for a thread that is still running.
        assert!(granted as u64 * 64 * 1024 >= budget.peak());
        assert_eq!(budget.peak(), budget.limit());
        assert_eq!(budget.used(), 0, "every lease was returned");
    }

    #[test]
    fn the_process_budget_is_shared_and_bounded() {
        let first = Budget::process();
        let second = Budget::process();
        let meter = first.meter(owner());
        let _held = meter.lease(0_u8, 1024).expect("a small lease");
        assert_eq!(second.used(), 1024);
        assert_eq!(first.limit(), DEFAULT_LIMIT);
    }
}
