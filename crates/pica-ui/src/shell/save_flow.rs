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
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::future::Shared;
use gpui::{AppContext as _, Context, Task};
use pica_buffer::Revision;
use pica_workspace::{DocumentId, SaveReceipt, WorkspaceError};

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
    revision: Revision,
    done: Shared<Task<()>>,
    result: Slot,
    /// The save and conflict notices this write may clear on success.
    generations: (u64, u64),
    /// Another save was requested meanwhile; run it once this one is done.
    again: bool,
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

/// Background writes of one workbench.
#[derive(Default)]
pub(crate) struct SaveFlow {
    next: u64,
    in_flight: HashMap<DocumentId, InFlight>,
}

impl SaveFlow {
    pub(super) fn is_saving(&self, doc: DocumentId) -> bool {
        self.in_flight.contains_key(&doc)
    }

    /// Forgets every write; used when another workspace opens. The tasks
    /// finish on their own and find nothing to record.
    pub(super) fn reset(&mut self) {
        self.in_flight.clear();
    }

    /// Asks for one more write after the one in flight.
    pub(super) fn save_again(&mut self, doc: DocumentId) {
        if let Some(write) = self.in_flight.get_mut(&doc) {
            write.again = true;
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
        if self.saves.is_saving(doc) {
            return Some(DocumentSaveState::Saving);
        }
        if self.has_disk_conflict(doc) {
            return Some(DocumentSaveState::Conflict);
        }
        let failed = self.open.as_ref().is_some_and(|open| {
            open.status.read(cx).notices().iter().any(|notice| {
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
        if self.saves.is_saving(doc) {
            self.saves.save_again(doc);
            return Ok(());
        }
        let Some(open) = self.open.as_ref() else {
            return Err(WorkspaceError::UnknownDocument(doc));
        };
        let plan = open.model.read(cx).session().begin_save(doc)?;
        let revision = plan.revision();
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
        self.saves.next += 1;
        let token = self.saves.next;
        self.saves.in_flight.insert(
            doc,
            InFlight {
                token,
                origin,
                revision,
                done: done.clone(),
                result,
                generations,
                again: false,
            },
        );
        cx.notify();
        cx.spawn(async move |this, cx| {
            done.await;
            this.update(cx, |this, cx| {
                if let Some(written) = this.settle_write(doc, token, cx) {
                    this.after_write(doc, written, cx);
                }
            })
            .ok();
        })
        .detach();
        Ok(())
    }

    /// Waits for the write in flight for `doc`, if any, and records it.
    /// Blocks the caller for the rest of that write only.
    pub(super) fn wait_for_write(
        &mut self,
        doc: DocumentId,
        cx: &mut Context<Self>,
    ) -> Option<Written> {
        let (token, done) = {
            let write = self.saves.in_flight.get(&doc)?;
            (write.token, write.done.clone())
        };
        cx.foreground_executor().block_on(done);
        self.settle_write(doc, token, cx)
    }

    /// Waits for every write in flight.
    pub(super) fn wait_for_all_writes(&mut self, cx: &mut Context<Self>) {
        let docs: Vec<DocumentId> = self.saves.in_flight.keys().copied().collect();
        for doc in docs {
            if let Some(written) = self.wait_for_write(doc, cx) {
                self.after_write(doc, written, cx);
            }
        }
    }

    /// Records the finished write `token` of `doc`: marks the written revision
    /// saved and drops what the saved bytes made obsolete. `None` when the
    /// write was already recorded or replaced.
    fn settle_write(
        &mut self,
        doc: DocumentId,
        token: u64,
        cx: &mut Context<Self>,
    ) -> Option<Written> {
        if self.saves.in_flight.get(&doc)?.token != token {
            return None;
        }
        let write = self.saves.in_flight.remove(&doc)?;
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
        let result = outcome.and_then(|receipt| {
            open.model.clone().update(cx, |model, cx| {
                let result = model.session_mut().finish_save(receipt);
                cx.notify();
                result
            })
        });
        if result.is_ok() {
            self.clear_saved_notices(doc, write.generations, cx);
            self.disk_conflicts.remove(&doc);
            self.autosave.saved(doc);
            let clean = self.open.as_ref().is_some_and(|open| {
                open.model
                    .read(cx)
                    .document(doc)
                    .is_some_and(|d| !d.is_dirty())
            });
            if clean && let Some((root, path)) = identity {
                self.clear_recovery_path(doc, root, path, cx);
            }
        }
        cx.notify();
        Some(Written {
            origin: write.origin,
            again: write.again,
            result,
        })
    }

    /// The revision written by the write in flight, for tests and tooltips.
    #[must_use]
    pub fn writing_revision(&self, doc: DocumentId) -> Option<Revision> {
        self.saves.in_flight.get(&doc).map(|write| write.revision)
    }
}
