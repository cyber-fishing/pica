//! Background delivery and deadline enforcement for Tree-sitter requests.

use std::time::Duration;

use futures::FutureExt;
use futures::future::{Either, select};
use gpui::{BackgroundExecutor, Context};

use super::store::{CANCELLED, TIMED_OUT};
use super::{HighlightRequest, ScopeResult, render_request};
use crate::editor::{DirtyFlags, EditorView};

/// Parser plus query deadline. Expiry sets Tree-sitter's cooperative
/// cancellation flag; it does not terminate a thread or abandon running work.
const HIGHLIGHT_TIMEOUT: Duration = Duration::from_millis(50);

impl EditorView {
    /// Starts every scope request on the background executor. Layout only
    /// queues requests; neither prepaint nor paint parses code.
    pub(crate) fn spawn_highlighting(&mut self, cx: &mut Context<Self>) {
        for request in self.highlighting.take_requests() {
            let executor = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let outcome =
                    render_with_deadline(executor.clone(), request.clone(), HIGHLIGHT_TIMEOUT)
                        .await;
                this.update(cx, |this, cx| this.highlight_ready(request, outcome, cx))
                    .ok();
            })
            .detach();
        }
    }

    fn highlight_ready(
        &mut self,
        request: HighlightRequest,
        outcome: ScopeResult,
        cx: &mut Context<Self>,
    ) {
        if !self.highlighting.complete(&request, outcome) {
            return;
        }
        self.cache
            .evict_where(|layout| layout.waits_on_highlight(&request.key));
        self.invalidate(DirtyFlags::LAYOUT, cx);
    }
}

async fn render_with_deadline(
    executor: BackgroundExecutor,
    request: HighlightRequest,
    timeout: Duration,
) -> ScopeResult {
    render_with_deadline_using(executor, request, timeout, render_request).await
}

async fn render_with_deadline_using(
    executor: BackgroundExecutor,
    request: HighlightRequest,
    timeout: Duration,
    render_work: impl FnOnce(&HighlightRequest) -> ScopeResult + Send + 'static,
) -> ScopeResult {
    let work = request.clone();
    let render = executor.spawn(async move { render_work(&work) }).boxed();
    let timer = executor.timer(timeout).boxed();
    match select(render, timer).await {
        Either::Left((outcome, _)) => outcome,
        Either::Right((_, render)) => {
            request
                .cancel
                .store(TIMED_OUT, std::sync::atomic::Ordering::SeqCst);
            // Awaiting is intentional: Tree-sitter observes the flag in its
            // parse-progress callback and query iterator. No parse survives
            // this function after a deadline.
            let _ = render.await;
            if request.cancel.load(std::sync::atomic::Ordering::SeqCst) & CANCELLED != 0 {
                Err(super::HighlightError::Cancelled)
            } else {
                Err(super::HighlightError::TimedOut)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    use gpui::TestAppContext;
    use pica_buffer::Revision;

    use super::*;
    use crate::highlight::{CodeKey, CodeSource, HighlightError};

    #[gpui::test]
    fn a_deadline_cancels_and_awaits_the_worker(cx: &mut TestAppContext) {
        let source = CodeSource {
            content: Arc::from("worker waits for cancellation"),
            segments: Arc::from([]),
        };
        let request = HighlightRequest {
            id: 1,
            key: CodeKey::new(&source, Arc::from("rust")),
            revision: Revision::new(1),
            source,
            cancel: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };
        let observed = Arc::new(Mutex::new(None));
        let outcome = Arc::clone(&observed);
        let cancel = Arc::clone(&request.cancel);
        let executor = cx.background_executor.clone();
        executor
            .clone()
            .spawn(async move {
                let result = render_with_deadline_using(
                    executor.clone(),
                    request,
                    Duration::ZERO,
                    |request| {
                        while request.cancel.load(Ordering::SeqCst) == 0 {
                            std::thread::yield_now();
                        }
                        Err(HighlightError::Cancelled)
                    },
                )
                .await;
                *outcome.lock().unwrap() = Some(result);
            })
            .detach();
        for _ in 0..4 {
            cx.run_until_parked();
            if observed.lock().unwrap().is_some() {
                break;
            }
        }
        let outcome = observed.lock().unwrap().take();
        assert_eq!(outcome, Some(Err(HighlightError::TimedOut)));
        assert_eq!(cancel.load(Ordering::SeqCst), TIMED_OUT);
    }
}
