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
            GitEvent::SaveThen(action) => self.save_then(*action, window, cx),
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
        let saved = self.save_all(window, cx);
        let Some(open) = self.open.as_ref() else {
            return;
        };
        open.git.update(cx, |git, cx| {
            if saved {
                git.proceed(action, window, cx);
            } else {
                git.save_failed(cx);
            }
        });
    }
}
