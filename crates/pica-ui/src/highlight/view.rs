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
        if self.hold_highlight_for_test {
            return;
        }
        let Some(store) = &self.highlighting else {
            return;
        };
        for request in store.take_requests() {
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

    /// Test seam: the scope requests layout queued, then not started.
    #[cfg(all(test, feature = "syntax-highlighting"))]
    #[must_use]
    pub(crate) fn take_pending_highlight_for_test(&self) -> Vec<HighlightRequest> {
        self.highlighting
            .as_ref()
            .map_or_else(Vec::new, super::HighlightStore::take_requests)
    }

    /// Test seam: delivers a scope outcome exactly as the background task
    /// does, so a test controls when it completes.
    #[cfg(all(test, feature = "syntax-highlighting"))]
    pub(crate) fn complete_highlight_for_test(
        &mut self,
        request: HighlightRequest,
        outcome: ScopeResult,
        cx: &mut Context<Self>,
    ) {
        self.highlight_ready(request, outcome, cx);
    }

    fn highlight_ready(
        &mut self,
        request: HighlightRequest,
        outcome: ScopeResult,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = &self.highlighting else {
            return;
        };
        if !store.complete(&request, outcome) {
            return;
        }
        self.evict_waiting(|layout| layout.waits_on_highlight(&request.key));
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

#[cfg(all(test, feature = "syntax-highlighting"))]
mod projection_tests {
    //! A scope result that completes while Live is shown must not leave the
    //! Raw Source layout waiting for it in the inactive cache (#56).
    #![allow(clippy::expect_used, reason = "test failures should be loud")]

    use gpui::{
        AppContext as _, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
        Window, px, size,
    };
    use pica_editor::ProjectionPolicy;
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    use super::*;
    use crate::editor::EditorView;
    use crate::model::WorkspaceModel;
    use crate::official_plugins::ActivePlugins;
    use crate::theme::Theme;

    struct Root(Entity<EditorView>);

    fn enable_highlighting(cx: &mut gpui::App) {
        Theme::light().install(cx);
        let mut plugins = pica_settings::PluginSettings::new();
        plugins.set_enabled(crate::highlight::PLUGIN.id, true);
        cx.set_global(ActivePlugins(plugins));
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            gpui::div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn scopes_finishing_in_the_other_projection_drop_the_pending_layout(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("doc.md"), "```rust\nfn main() {}\n```\n").expect("doc");
        let mut session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let path = session.resolve("doc.md").expect("resolve");
        let doc = session.open_document(&path).expect("open");
        cx.update(enable_highlighting);
        let model = cx.new(|_| WorkspaceModel::new(session));
        let mut opened = None;
        let (_, visual) = cx.add_window_view(|window, cx| {
            let view = EditorView::open(&model, doc, window, cx).expect("view");
            view.update(cx, |view, _| view.hold_async_for_test(true));
            view.update(cx, |view, cx| {
                view.set_projection(ProjectionPolicy::RawSource, cx)
            });
            opened = Some(view.clone());
            Root(view)
        });
        let view = opened.expect("view");
        visual.simulate_resize(size(px(800.0), px(600.0)));
        visual.run_until_parked();
        let requests = view.read_with(visual, |view, _| view.take_pending_highlight_for_test());
        assert_eq!(requests.len(), 1, "one scope request was queued");
        assert_eq!(
            view.read_with(visual, |view, _| view.waiting_layouts_for_test()),
            (1, 0),
            "the Raw Source layout is waiting for scopes"
        );

        view.update(visual, |view, cx| {
            view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
        });
        visual.run_until_parked();
        assert_eq!(
            view.read_with(visual, |view, _| view.waiting_layouts_for_test()),
            (1, 1),
            "the pending Raw Source layout is in the inactive cache, and the Live \
             layout waits for the same scopes"
        );

        let request = requests.into_iter().next().expect("request");
        let outcome = render_request(&request);
        view.update(visual, |view, cx| {
            view.complete_highlight_for_test(request, outcome, cx);
        });
        assert_eq!(
            view.read_with(visual, |view, _| view.waiting_layouts_for_test()),
            (0, 0),
            "the finished scopes dropped the inactive pending layout"
        );

        view.update(visual, |view, cx| {
            view.set_projection(ProjectionPolicy::RawSource, cx)
        });
        visual.run_until_parked();
        assert_eq!(
            view.read_with(visual, |view, _| view.waiting_layouts_for_test()),
            (0, 0),
            "the restored Raw Source layout uses the finished scopes"
        );
    }

    #[gpui::test]
    fn live_fences_request_scopes_and_render_them_when_ready(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            dir.path().join("doc.md"),
            "```rust
fn 名() { 😀 }
```
",
        )
        .expect("doc");
        let mut session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let path = session.resolve("doc.md").expect("resolve");
        let doc = session.open_document(&path).expect("open");
        cx.update(enable_highlighting);
        let model = cx.new(|_| WorkspaceModel::new(session));
        let mut opened = None;
        let (_, visual) = cx.add_window_view(|window, cx| {
            let view = EditorView::open(&model, doc, window, cx).expect("view");
            view.update(cx, |view, _| view.hold_async_for_test(true));
            view.update(cx, |view, cx| {
                view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
            });
            opened = Some(view.clone());
            Root(view)
        });
        let view = opened.expect("view");
        visual.simulate_resize(size(px(800.0), px(600.0)));
        visual.run_until_parked();
        let requests = view.read_with(visual, |view, _| view.take_pending_highlight_for_test());
        assert_eq!(requests.len(), 1, "Live queued one scope request");
        assert_eq!(
            requests[0].source.content.as_ref(),
            "fn 名() { 😀 }",
            "only the code body is sent, not the fences"
        );
        assert_eq!(
            view.read_with(visual, |view, _| view.waiting_layouts_for_test()),
            (1, 0),
            "the Live layout waits for scopes"
        );

        let request = requests.into_iter().next().expect("request");
        let outcome = render_request(&request);
        assert!(outcome.as_ref().is_ok_and(|spans| !spans.is_empty()));
        view.update(visual, |view, cx| {
            view.complete_highlight_for_test(request, outcome, cx);
        });
        visual.run_until_parked();
        assert_eq!(
            view.read_with(visual, |view, _| view.waiting_layouts_for_test()),
            (0, 0),
            "the Live layout was rebuilt with the finished scopes"
        );
        assert_eq!(
            view.read_with(visual, |view, _| view.highlight_stats().ready),
            1
        );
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
