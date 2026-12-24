//! Bounded LRU cache for [`VisualBlockDiffPlan`] so scroll, hover, and
//! unrelated block frames perform zero redundant `SyntaxTree::parse` or Patience diffs (#599 L3).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use super::block_diff::VisualBlockDiffPlan;

const VISUAL_DIFF_CACHE_CAP: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct VisualDiffCacheKey {
    before_hash: u64,
    before_len: usize,
    after_hash: u64,
    after_len: usize,
}

struct CachedDiffEntry {
    before_md: String,
    after_md: String,
    plan: Arc<VisualBlockDiffPlan>,
}

#[derive(Default)]
struct VisualDiffPlanCache {
    entries: HashMap<VisualDiffCacheKey, CachedDiffEntry>,
    order: VecDeque<VisualDiffCacheKey>,
}

fn fnv1a_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

thread_local! {
    static VISUAL_DIFF_CACHE: RefCell<VisualDiffPlanCache> =
        RefCell::new(VisualDiffPlanCache::default());
}

pub(super) fn get_or_compute(
    before_md: &str,
    after_md: &str,
    compute: impl FnOnce() -> VisualBlockDiffPlan,
) -> Arc<VisualBlockDiffPlan> {
    let key = VisualDiffCacheKey {
        before_hash: fnv1a_str(before_md),
        before_len: before_md.len(),
        after_hash: fnv1a_str(after_md),
        after_len: after_md.len(),
    };
    let hit = VISUAL_DIFF_CACHE.with(|cell| {
        let cache = cell.borrow();
        cache
            .entries
            .get(&key)
            .filter(|e| e.before_md == before_md && e.after_md == after_md)
            .map(|e| Arc::clone(&e.plan))
    });
    if let Some(plan) = hit {
        return plan;
    }

    crate::perf_monitor::whitebox::inc_visual_diff_compute();
    crate::perf_monitor::whitebox::inc_full_syntax_parse(2);
    let plan = Arc::new(compute());
    VISUAL_DIFF_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if !cache.entries.contains_key(&key) {
            if cache.order.len() >= VISUAL_DIFF_CACHE_CAP
                && let Some(evict) = cache.order.pop_front()
            {
                cache.entries.remove(&evict);
            }
            cache.order.push_back(key);
        }
        cache.entries.insert(
            key,
            CachedDiffEntry {
                before_md: before_md.to_owned(),
                after_md: after_md.to_owned(),
                plan: Arc::clone(&plan),
            },
        );
    });
    plan
}
