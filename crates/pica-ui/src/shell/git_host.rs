//! The workbench side of the Git panel: saving documents before a commit or
//! pull, reconciling them after a pull, and opening files from its rows.

use gpui::{Context, Window};

use super::WorkbenchView;
use crate::git::{GitAction, GitEvent};

impl WorkbenchView {
    pub(super) fn on_git_event(
        &mut self,
        event: &GitEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            GitEvent::SaveThen(action) if crate::git::PLUGIN.enabled(cx) => {
                self.save_then(*action, window, cx)
            }
            GitEvent::SaveThen(_) => {}
            GitEvent::Pulled => self.refresh_from_disk(window, cx),
            GitEvent::OpenFile(path) => {
                let resolved = self.open.as_ref().and_then(|open| {
                    let name = path.to_string_lossy().replace('\\', "/");
                    open.model.read(cx).session().resolve(&name).ok()
                });
                if let Some(path) = resolved {
                    self.open_or_report(&path, None, window, cx);
                }
            }
        }
    }

    /// Writes every document with unsaved edits through the normal save path
    /// (conflict checks included), then lets the Git panel run `action`. If
    /// any save fails, nothing is committed or pulled.
    fn save_then(&mut self, action: GitAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(git) = self.open.as_ref().map(|open| open.git.clone()) else {
            return;
        };
        let epoch = git.read(cx).activation_epoch;
        let save = self.save_all(cx);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = save.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.open.as_ref().is_some_and(|open| open.git == git)
                    && git.read(cx).activation_epoch == epoch
                {
                    let clean = this.dirty_documents(cx).is_empty();
                    git.update(cx, |git, cx| match outcome {
                        super::save_batch::BatchOutcome::Saved if clean => {
                            git.proceed(action, window, cx)
                        }
                        super::save_batch::BatchOutcome::Saved
                        | super::save_batch::BatchOutcome::Incomplete => git.save_failed(cx),
                        super::save_batch::BatchOutcome::Cancelled => {}
                    });
                }
            });
        })
        .detach();
    }
}
