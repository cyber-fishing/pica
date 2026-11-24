//! Delivering decoded local images back to the editor view.

use gpui::Context;

use super::store::{MediaError, MediaImage, MediaKey, load};
use crate::editor::{DirtyFlags, EditorView};

impl EditorView {
    /// Starts every requested load on the background executor. Layout only
    /// queues work; neither prepaint nor paint reads or decodes a file.
    pub(crate) fn spawn_media(&mut self, cx: &mut Context<Self>) {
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

    fn media_ready(
        &mut self,
        key: MediaKey,
        outcome: Result<MediaImage, MediaError>,
        cx: &mut Context<Self>,
    ) {
        self.media.complete(key.clone(), outcome);
        self.cache.evict_where(|layout| layout.waits_on_media(&key));
        self.invalidate(DirtyFlags::LAYOUT, cx);
    }
}
