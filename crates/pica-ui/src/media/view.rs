//! Delivering decoded local images back to the editor view.

use gpui::Context;

use super::store::{MediaError, MediaImage, MediaKey, load};
use crate::editor::{DirtyFlags, EditorView};

impl EditorView {
    /// Starts every requested load on the background executor. Layout only
    /// queues work; neither prepaint nor paint reads or decodes a file.
    pub(crate) fn spawn_media(&mut self, cx: &mut Context<Self>) {
        if self.hold_media_for_test {
            return;
        }
        for key in self.media.take_requests() {
            cx.spawn(async move |this, cx| {
                let work = key.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move { load(&work) })
                    .await;
                this.update(cx, |this, cx| this.media_ready(key, outcome, cx))
                    .ok();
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
