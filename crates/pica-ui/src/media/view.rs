//! Delivering decoded local images back to the editor view.

use gpui::Context;

use super::store::{MediaError, MediaImage, MediaKey, load};
use crate::editor::{DirtyFlags, EditorView};
use crate::render_queue::{Job, RETRY_DELAY};

impl EditorView {
    /// Starts background loads for the waiting images, as many as the
    /// concurrency limits admit, newest request first. Layout only queues
    /// work; neither prepaint nor paint reads or decodes a file.
    pub(crate) fn spawn_media(&mut self, cx: &mut Context<Self>) {
        if self.hold_media_for_test {
            return;
        }
        let cancelled = self.media.take_cancelled();
        if !cancelled.is_empty() {
            self.evict_waiting(|layout| cancelled.iter().any(|key| layout.waits_on_media(key)));
        }
        while let Some(job) = self.media.start_next() {
            let Job {
                key,
                generation,
                permit,
            } = job;
            cx.spawn(async move |this, cx| {
                let work = key.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move { load(&work) })
                    .await;
                drop(permit);
                this.update(cx, |this, cx| {
                    this.media.finish_job(generation);
                    this.media_ready(key, outcome, cx);
                    this.spawn_media(cx);
                })
                .ok();
            })
            .detach();
        }
        if self.media.needs_retry() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RETRY_DELAY).await;
                this.update(cx, |this, cx| this.spawn_media(cx)).ok();
            })
            .detach();
        }
    }

    /// Test seam: the loads layout queued, then not started.
    #[doc(hidden)]
    #[must_use]
    pub fn take_pending_media_for_test(&self) -> Vec<MediaKey> {
        self.media.take_requests()
    }

    /// Test seam: delivers a load outcome exactly as the background task
    /// does, so a test controls when it completes.
    #[doc(hidden)]
    pub fn complete_media_for_test(
        &mut self,
        key: MediaKey,
        outcome: Result<MediaImage, MediaError>,
        cx: &mut Context<Self>,
    ) {
        self.media_ready(key, outcome, cx);
    }

    fn media_ready(
        &mut self,
        key: MediaKey,
        outcome: Result<MediaImage, MediaError>,
        cx: &mut Context<Self>,
    ) {
        self.media.complete(key.clone(), outcome);
        self.evict_waiting(|layout| layout.waits_on_media(&key));
        self.invalidate(DirtyFlags::LAYOUT, cx);
    }
}
