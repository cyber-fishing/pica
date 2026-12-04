//! Delivering finished Mermaid renders back to the editor view.

use std::rc::Rc;

use gpui::Context;

use super::render::MermaidError;
use super::store::{MermaidImage, MermaidKey, render_key};
use crate::editor::{DirtyFlags, EditorView};
use crate::render_queue::{Job, RETRY_DELAY};

impl EditorView {
    /// Starts background renders for the waiting diagrams, as many as the
    /// concurrency limits admit, newest request first. Layout only queues
    /// work; parsing and rasterization never run in paint.
    pub(crate) fn spawn_mermaid(&mut self, cx: &mut Context<Self>) {
        if self.hold_mermaid_for_test {
            return;
        }
        let Some(store) = self.mermaid.clone() else {
            return;
        };
        let cancelled = store.renders.take_cancelled();
        if !cancelled.is_empty() {
            self.evict_waiting(|layout| cancelled.iter().any(|key| layout.waits_on_mermaid(key)));
        }
        while let Some(job) = store.renders.start_next() {
            let Job {
                key,
                generation,
                permit,
            } = job;
            let store = Rc::downgrade(&store);
            cx.spawn(async move |this, cx| {
                let work = key.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move { render_key(&work) })
                    .await;
                drop(permit);
                this.update(cx, |this, cx| {
                    if let Some(store) = store.upgrade()
                        && store.renders.finish_job(&key, generation)
                    {
                        this.mermaid_ready(key, outcome, cx);
                    }
                    this.spawn_mermaid(cx);
                })
                .ok();
            })
            .detach();
        }
        if store.renders.needs_retry() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RETRY_DELAY).await;
                this.update(cx, |this, cx| this.spawn_mermaid(cx)).ok();
            })
            .detach();
        }
    }

    /// Test seam: the renders layout queued, then deliberately did not start.
    #[doc(hidden)]
    #[must_use]
    pub fn take_pending_mermaid_for_test(&self) -> Vec<MermaidKey> {
        self.mermaid
            .as_ref()
            .map_or_else(Vec::new, |store| store.renders.take_requests())
    }

    /// Test seam: delivers an outcome exactly as the background task does.
    #[doc(hidden)]
    pub fn complete_mermaid_for_test(
        &mut self,
        key: MermaidKey,
        outcome: Result<MermaidImage, MermaidError>,
        cx: &mut Context<Self>,
    ) {
        self.mermaid_ready(key, outcome, cx);
    }

    /// Only blocks waiting for this key are reshaped. The usual measured-height
    /// passes compensate the scroll anchor as the placeholder changes height.
    fn mermaid_ready(
        &mut self,
        key: MermaidKey,
        outcome: Result<MermaidImage, MermaidError>,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = &self.mermaid else {
            return;
        };
        store.complete(key.clone(), outcome);
        self.evict_waiting(|layout| layout.waits_on_mermaid(&key));
        self.invalidate(DirtyFlags::LAYOUT, cx);
    }
}
