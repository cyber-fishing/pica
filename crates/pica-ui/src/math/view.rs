//! Delivering finished renders back to the editor view.

use gpui::Context;

use super::render::MathError;
use super::store::{MathImage, MathKey};
use crate::editor::{DirtyFlags, EditorView};
use crate::render_queue::{Job, RETRY_DELAY};
use std::rc::Rc;

impl EditorView {
    /// Tells the math and fence queues which theme epoch the coming layout
    /// belongs to. It must run before layout asks for renders: a change
    /// cancels the waiting requests and stales the running ones of the old
    /// epoch, never those the new layout is about to make.
    pub(crate) fn sync_render_epoch(&mut self, epoch: u64) {
        if let Some(store) = &self.math {
            store.renders.sync_epoch(epoch);
        }
        if let Some(store) = &self.fences {
            store.renders.sync_epoch(epoch);
        }
    }

    /// Starts background renders for the waiting formulas, as many as the
    /// concurrency limits admit, newest request first. Nothing here waits:
    /// each result returns through [`EditorView::math_ready`], which starts
    /// the next one.
    pub(crate) fn spawn_math(&mut self, cx: &mut Context<Self>) {
        if self.hold_math_for_test {
            return;
        }
        let Some(store) = self.math.clone() else {
            return;
        };
        let cancelled = store.renders.take_cancelled();
        if !cancelled.is_empty() {
            self.evict_waiting(|layout| cancelled.iter().any(|key| layout.waits_on(key)));
        }
        while let Some(job) = store.renders.start_next() {
            let Job {
                key,
                generation,
                permit,
            } = job;
            let owner = Rc::downgrade(&store);
            let render = store.render;
            cx.spawn(async move |this, cx| {
                let work = key.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move { render(&work) })
                    .await;
                drop(permit);
                this.update(cx, |this, cx| {
                    if let Some(store) = owner.upgrade()
                        && store.renders.finish_job(&key, generation)
                    {
                        this.math_ready(key, outcome, cx);
                    }
                    this.spawn_math(cx);
                })
                .ok();
            })
            .detach();
        }
        if store.renders.needs_retry() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RETRY_DELAY).await;
                this.update(cx, |this, cx| this.spawn_math(cx)).ok();
            })
            .detach();
        }
    }

    /// Test seam: the renders layout queued, then not started.
    #[doc(hidden)]
    #[must_use]
    pub fn take_pending_math_for_test(&self) -> Vec<MathKey> {
        self.math
            .as_deref()
            .map_or_else(Vec::new, super::MathStore::take_requests)
    }

    /// Test seam: delivers a render outcome exactly as the background task
    /// does, so a test controls when it completes.
    #[doc(hidden)]
    pub fn complete_math_for_test(
        &mut self,
        key: MathKey,
        outcome: Result<MathImage, MathError>,
        cx: &mut Context<Self>,
    ) {
        self.math_ready(key, outcome, cx);
    }

    /// Stores a finished render and lays out again only the blocks that were
    /// waiting for it; the usual measured-height path then moves the blocks
    /// below without jumping the viewport.
    fn math_ready(
        &mut self,
        key: MathKey,
        outcome: Result<MathImage, MathError>,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = &self.math else { return };
        store.complete(key.clone(), outcome);
        self.evict_waiting(|layout| layout.waits_on(&key));
        self.invalidate(DirtyFlags::LAYOUT, cx);
    }
}
