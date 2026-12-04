//! Writing documents without blocking the window.
//!
//! One write is three steps through `pica-workspace`: the foreground captures
//! an immutable snapshot ([`pica_workspace::SavePlan`]), a background task
//! encodes and atomically writes it, and the foreground records the receipt,
//! which marks exactly the written revision saved. Edits made while the task
//! runs stay unsaved. At most one write per document is in flight, so two
//! atomic replaces of the same file never race.
//!
//! Callers that must have the result before they go on (a close or quit
//! prompt, an explicit save they answer to) wait for the same task instead of
//! starting another one.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::future::Shared;
use gpui::{AppContext as _, Context, Task};
use pica_workspace::{DocumentId, SaveOutcome, SaveReceipt, WorkspaceError};

use super::WorkbenchView;

type Slot = Arc<Mutex<Option<Result<SaveReceipt, WorkspaceError>>>>;

/// Who asked for a write; it decides how a failure is reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Autosave,
    Explicit,
}

/// A write running in the background.
struct InFlight {
    token: u64,
    origin: Origin,
    done: Shared<Task<()>>,
    result: Slot,
    /// The save and conflict notices this write may clear on success.
    generations: (u64, u64),
    /// Another save was requested meanwhile; run it once this one is done.
    again: bool,
    /// The file was compared with the document meanwhile, which waits for
    /// the write to be recorded: compare again then.
    recheck: bool,
}

/// The per-document state shown on a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentSaveState {
    /// A write is in progress.
    Saving,
    /// The last write failed; the edits are kept.
    Failed,
    /// The file changed on disk while there are unsaved edits.
    Conflict,
}

/// Background writes shared by every workbench showing the workspace.
#[derive(Default)]
pub(crate) struct SaveFlow {
    next: u64,
    in_flight: HashMap<DocumentId, InFlight>,
}

impl SaveFlow {
    pub(super) fn is_saving(&self, doc: DocumentId) -> bool {
        self.in_flight.contains_key(&doc)
    }

    /// Asks for one more write after the one in flight. An explicit request
    /// makes the whole write explicit, so a failure is reported as one.
    pub(super) fn save_again(&mut self, doc: DocumentId, origin: Origin) {
        if let Some(write) = self.in_flight.get_mut(&doc) {
            write.again = true;
            if origin == Origin::Explicit {
                write.origin = Origin::Explicit;
            }
        }
    }

    /// Asks for the document to be compared with its file once the write in
    /// flight is recorded.
    pub(super) fn recheck(&mut self, doc: DocumentId) {
        if let Some(write) = self.in_flight.get_mut(&doc) {
            write.recheck = true;
        }
    }
}

/// What a finished write turned out to be.
pub(super) struct Written {
    pub(super) origin: Origin,
    pub(super) again: bool,
    pub(super) result: Result<(), WorkspaceError>,
}

impl WorkbenchView {
    /// What the tab of `doc` should show about saving, if anything.
    #[must_use]
    pub fn document_save_state(
        &self,
        doc: DocumentId,
        cx: &gpui::App,
    ) -> Option<DocumentSaveState> {
        if self.workspace_io.saves.borrow().is_saving(doc) {
            return Some(DocumentSaveState::Saving);
        }
        // A hidden notice still leaves both versions to compare or copy.
        if self.disk_conflicts.contains_key(&doc) {
            return Some(DocumentSaveState::Conflict);
        }
        let failed = self.open.as_ref().is_some_and(|open| {
            (self.autosave.has_failure(doc)
                && open
                    .model
                    .read(cx)
                    .document(doc)
                    .is_some_and(|doc| doc.is_dirty()))
                || open.status.read(cx).notices().iter().any(|notice| {
                    notice.document == Some(doc) && notice.kind == super::NoticeKind::Save
                })
        });
        failed.then_some(DocumentSaveState::Failed)
    }

    /// Captures `doc` and starts writing it in the background. The write is
    /// reported when it finishes, through [`WorkbenchView::after_write`].
    /// While one is in flight another request only schedules a follow-up.
    pub(super) fn launch_write(
        &mut self,
        doc: DocumentId,
        origin: Origin,
        cx: &mut Context<Self>,
    ) -> Result<(), WorkspaceError> {
        if self.workspace_io.saves.borrow().is_saving(doc) {
            self.workspace_io.saves.borrow_mut().save_again(doc, origin);
            return Ok(());
        }
        let Some(open) = self.open.as_ref() else {
            return Err(WorkspaceError::UnknownDocument(doc));
        };
        let plan = open
            .model
            .update(cx, |model, _| model.session_mut().begin_save(doc))?;
        let generations = self.save_notice_generations(doc, cx);
        let result: Slot = Arc::default();
        let slot = result.clone();
        let write = cx.background_spawn(async move {
            let outcome = plan.write();
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(outcome);
            }
        });
        let done = write.shared();
        let token = {
            let mut saves = self.workspace_io.saves.borrow_mut();
            saves.next += 1;
            let token = saves.next;
            saves.in_flight.insert(
                doc,
                InFlight {
                    token,
                    origin,
                    done: done.clone(),
                    result,
                    generations,
                    again: false,
                    recheck: false,
                },
            );
            token
        };
        let writes = Rc::downgrade(&self.workspace_io);
        cx.notify();
        cx.spawn(async move |this, cx| {
            done.await;
            this.update(cx, |this, cx| {
                if Rc::ptr_eq(&writes.upgrade()?, &this.workspace_io)
                    && let Some(written) = this.settle_write(doc, token, cx)
                {
                    this.after_write(doc, written, cx);
                }
                Some(())
            })
            .ok();
        })
        .detach();
        Ok(())
    }

    pub(super) fn write_ticket(&self, doc: DocumentId) -> Option<(u64, Shared<Task<()>>)> {
        let saves = self.workspace_io.saves.borrow();
        let write = saves.in_flight.get(&doc)?;
        Some((write.token, write.done.clone()))
    }

    /// Waits for the write in flight for `doc`, if any, and records it.
    /// Blocks the caller for the rest of that write only.
    pub(super) fn wait_for_write(
        &mut self,
        doc: DocumentId,
        cx: &mut Context<Self>,
    ) -> Option<Written> {
        let (token, done) = self.write_ticket(doc)?;
        cx.foreground_executor().block_on(done);
        self.settle_write(doc, token, cx)
    }

    /// Waits for every write in flight.
    pub(super) fn wait_for_all_writes(&mut self, cx: &mut Context<Self>) {
        let docs: Vec<DocumentId> = self
            .workspace_io
            .saves
            .borrow()
            .in_flight
            .keys()
            .copied()
            .collect();
        for doc in docs {
            if let Some(written) = self.wait_for_write(doc, cx) {
                self.after_write(doc, written, cx);
            }
        }
    }

    /// Records the finished write `token` of `doc`: marks the written revision
    /// saved and drops what the saved bytes made obsolete. `None` when the
    /// write was already recorded or replaced.
    pub(super) fn settle_write(
        &mut self,
        doc: DocumentId,
        token: u64,
        cx: &mut Context<Self>,
    ) -> Option<Written> {
        let write = {
            let mut saves = self.workspace_io.saves.borrow_mut();
            if saves.in_flight.get(&doc)?.token != token {
                return None;
            }
            saves.in_flight.remove(&doc)?
        };
        let outcome = write.result.lock().ok()?.take()?;
        let open = self.open.as_ref()?;
        let identity = open
            .model
            .read(cx)
            .session()
            .document_path(doc)
            .map(|path| {
                (
                    open.model.read(cx).session().root().to_path_buf(),
                    path.clone(),
                )
            });
        let recorded = open.model.clone().update(cx, |model, cx| {
            let session = model.session_mut();
            let recorded = match outcome {
                Ok(receipt) => session.finish_save(receipt),
                Err(error) => {
                    session.cancel_save(doc);
                    Err(error)
                }
            };
            cx.notify();
            recorded
        });
        let mut recheck = write.recheck;
        let result = match recorded {
            Ok(SaveOutcome::Saved) => {
                self.saved(doc, write.generations, identity, cx);
                Ok(())
            }
            Ok(SaveOutcome::Superseded) => {
                recheck = true;
                Ok(())
            }
            Err(error) => Err(error),
        };
        if recheck {
            self.refresh_document(doc, cx);
        }
        cx.notify();
        Some(Written {
            origin: write.origin,
            again: write.again,
            result,
        })
    }

    /// What a recorded write changes around the document: its failure and
    /// conflict marks go, and the crash draft either goes (nothing unsaved
    /// is left) or is rewritten against the file as it is now, so a crash
    /// after a write with edits made during it still restores.
    fn saved(
        &mut self,
        doc: DocumentId,
        generations: (u64, u64),
        identity: Option<(std::path::PathBuf, pica_workspace::WorkspacePath)>,
        cx: &mut Context<Self>,
    ) {
        self.clear_saved_notices(doc, generations, cx);
        self.disk_conflicts.remove(&doc);
        self.autosave.saved(doc);
        let clean = self.open.as_ref().is_some_and(|open| {
            open.model
                .read(cx)
                .document(doc)
                .is_some_and(|d| !d.is_dirty())
        });
        if !clean {
            self.persist_recovery_now(doc, cx);
        } else if let Some((root, path)) = identity {
            self.clear_recovery_path(doc, root, path, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real id; they can only come from a session.
    fn document() -> (tempfile::TempDir, DocumentId) {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("a.md"), "a\n").expect("note");
        let mut session = pica_workspace::WorkspaceSession::open(
            dir.path(),
            pica_workspace::WorkspaceConfig::default(),
        )
        .expect("session");
        let path = session.resolve("a.md").expect("path");
        let id = session.open_document(&path).expect("document");
        (dir, id)
    }

    fn in_flight(origin: Origin) -> InFlight {
        InFlight {
            token: 1,
            origin,
            done: Task::ready(()).shared(),
            result: Slot::default(),
            generations: (0, 0),
            again: false,
            recheck: false,
        }
    }

    #[test]
    fn an_explicit_save_queued_behind_an_autosave_makes_the_write_explicit() {
        let (_dir, doc) = document();
        let mut flow = SaveFlow::default();
        flow.in_flight.insert(doc, in_flight(Origin::Autosave));
        flow.save_again(doc, Origin::Autosave);
        assert_eq!(flow.in_flight[&doc].origin, Origin::Autosave);
        flow.save_again(doc, Origin::Explicit);
        let write = &flow.in_flight[&doc];
        assert_eq!(write.origin, Origin::Explicit, "a failure is reported");
        assert!(write.again);
        flow.save_again(doc, Origin::Autosave);
        assert_eq!(
            flow.in_flight[&doc].origin,
            Origin::Explicit,
            "never downgraded"
        );
    }

    #[test]
    fn a_comparison_during_a_write_is_remembered_for_the_end_of_it() {
        let (_dir, doc) = document();
        let mut flow = SaveFlow::default();
        flow.in_flight.insert(doc, in_flight(Origin::Explicit));
        assert!(!flow.in_flight[&doc].recheck);
        flow.recheck(doc);
        assert!(flow.in_flight[&doc].recheck);
    }
}
