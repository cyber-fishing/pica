//! Delivering finished Mermaid renders back to the editor view.

use gpui::Context;

use super::render::MermaidError;
use super::store::{MermaidImage, MermaidKey, render_key};
use crate::editor::{DirtyFlags, EditorView};

impl EditorView {
    /// Starts every requested diagram render on the background executor.
    /// Layout only queues work; parsing and rasterization never run in paint.
    pub(crate) fn spawn_mermaid(&mut self, cx: &mut Context<Self>) {
        if self.hold_mermaid_for_test {
            return;
        }
        for key in self.mermaid.take_requests() {
            cx.spawn(async move |this, cx| {
                let work = key.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move { render_key(&work) })
                    .await;
                this.update(cx, |this, cx| this.mermaid_ready(key, outcome, cx))
                    .ok();
            })
            .detach();
        }
    }

    /// Test seam: the renders layout queued, then deliberately did not start.
    #[doc(hidden)]
    #[must_use]
    pub fn take_pending_mermaid_for_test(&self) -> Vec<MermaidKey> {
        self.mermaid.take_requests()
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
        self.mermaid.complete(key.clone(), outcome);
        self.evict_waiting(|layout| layout.waits_on_mermaid(&key));
        self.invalidate(DirtyFlags::LAYOUT, cx);
    }
}
