//! A byte-bounded cache of extracted page text, oldest first.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::PageText;

/// Approximate bytes of page text kept per document.
const BUDGET_BYTES: usize = 48 * 1024 * 1024;

#[derive(Default)]
struct Entries {
    pages: HashMap<usize, Arc<PageText>>,
    order: VecDeque<usize>,
    bytes: usize,
    budget: usize,
}

/// Shared between clones of a document and across worker threads.
#[derive(Clone)]
pub(crate) struct TextCache(Arc<Mutex<Entries>>);

/// A locked view of the cache.
pub(crate) struct Locked<'a>(MutexGuard<'a, Entries>);

impl TextCache {
    pub(crate) fn new() -> Self {
        Self::with_budget(BUDGET_BYTES)
    }

    fn with_budget(budget: usize) -> Self {
        Self(Arc::new(Mutex::new(Entries {
            budget,
            ..Entries::default()
        })))
    }

    pub(crate) fn lock(&self) -> Locked<'_> {
        Locked(self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Locked<'_> {
    pub(crate) fn get(&self, page: usize) -> Option<Arc<PageText>> {
        self.0.pages.get(&page).cloned()
    }

    /// Stores `text`, evicting the oldest pages until the budget holds; the
    /// page just stored is always kept.
    pub(crate) fn insert(&mut self, page: usize, text: Arc<PageText>) {
        let entries = &mut *self.0;
        if let Some(old) = entries.pages.insert(page, Arc::clone(&text)) {
            entries.bytes -= old.cost();
            entries.order.retain(|&p| p != page);
        }
        entries.bytes += text.cost();
        entries.order.push_back(page);
        while entries.bytes > entries.budget && entries.order.len() > 1 {
            let Some(oldest) = entries.order.pop_front() else {
                break;
            };
            if let Some(evicted) = entries.pages.remove(&oldest) {
                entries.bytes -= evicted.cost();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{TextChar, TextRect};
    use super::*;

    fn page(chars: usize) -> Arc<PageText> {
        let rect = TextRect {
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
        };
        Arc::new(PageText::new(
            vec![TextChar { ch: 'a', rect }; chars],
            Vec::new(),
        ))
    }

    #[test]
    fn the_oldest_pages_are_evicted_but_the_newest_always_stays() {
        let one = page(100).cost();
        let cache = TextCache::with_budget(one * 2 + one / 2);
        for index in 0..4 {
            cache.lock().insert(index, page(100));
        }
        assert!(cache.lock().get(0).is_none());
        assert!(cache.lock().get(1).is_none());
        assert!(cache.lock().get(2).is_some());
        assert!(cache.lock().get(3).is_some());
        let tiny = TextCache::with_budget(1);
        tiny.lock().insert(7, page(100));
        assert!(tiny.lock().get(7).is_some());
    }

    #[test]
    fn replacing_a_page_does_not_double_count_it() {
        let one = page(100).cost();
        let cache = TextCache::with_budget(one * 2);
        for _ in 0..5 {
            cache.lock().insert(1, page(100));
        }
        cache.lock().insert(2, page(100));
        assert!(cache.lock().get(1).is_some());
    }
}
