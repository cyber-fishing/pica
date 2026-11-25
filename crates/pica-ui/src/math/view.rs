//! Delivering finished renders back to the editor view.

use gpui::Context;

use super::render::MathError;
use super::store::{MathImage, MathKey, render_key};
use crate::editor::{DirtyFlags, EditorView};

impl EditorView {
    /// Starts a background render for every formula layout asked for. Nothing
    /// here waits: the result returns through [`EditorView::math_ready`].
    pub(crate) fn spawn_math(&mut self, cx: &mut Context<Self>) {
        if self.hold_math_for_test {
            return;
        }
        for key in self.math.take_requests() {
            cx.spawn(async move |this, cx| {
                let work = key.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move { render_key(&work) })
                    .await;
                this.update(cx, |this, cx| this.math_ready(key, outcome, cx))
                    .ok();
            })
            .detach();
        }
    }

    /// Test seam: the renders layout queued, then not started.
    #[doc(hidden)]
    #[must_use]
    pub fn take_pending_math_for_test(&self) -> Vec<MathKey> {
        self.math.take_requests()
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
        self.math.complete(key.clone(), outcome);
        self.evict_waiting(|layout| layout.waits_on(&key));
        self.invalidate(DirtyFlags::LAYOUT, cx);
    }
}
