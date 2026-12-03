//! Debounced crash drafts and explicit, non-destructive startup recovery.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{Context, Window};
use pica_workspace::{
    DocumentId, RecoveryBase, RecoveryDraft, RecoveryError, RecoveryStore, WorkspacePath,
};

use super::{NoticeKind, NoticeSeverity, WorkbenchView};
use crate::task_center::{Completion, Scope, TaskKind, scan::ScanTask};

const RECOVERY_DEBOUNCE: Duration = Duration::from_millis(400);
const RECOVERY_QUEUE: usize = 256;

/// The latest scheduled generation for one document.
pub(crate) struct RecoveryState {
    latest: AtomicU64,
}

impl RecoveryState {
    fn new() -> Self {
        Self {
            latest: AtomicU64::new(0),
        }
    }
}

struct Write {
    store: RecoveryStore,
    document: Option<DocumentId>,
    /// The document's generation counter and the generation this write was
    /// scheduled at: a newer generation means a newer write for the same path
    /// follows, so this one is skipped. `None` for the removal of a path the
    /// document no longer has, which no later write replaces.
    state: Option<Arc<RecoveryState>>,
    generation: u64,
    root: std::path::PathBuf,
    path: pica_workspace::WorkspacePath,
    draft: Option<RecoveryDraft>,
}

enum RecoveryCommand {
    Write(Box<Write>),
    Flush(mpsc::SyncSender<()>),
}

#[derive(Debug)]
struct RecoveryFailure {
    document: Option<DocumentId>,
    error: String,
}

/// An ordered, bounded queue shared by related workbenches, with a dedicated thread so
/// GPUI's test executor and foreground executor never wait on a channel.
pub(crate) struct RecoveryWriter {
    sender: Option<mpsc::SyncSender<RecoveryCommand>>,
    errors: Arc<std::sync::Mutex<Vec<RecoveryFailure>>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl RecoveryWriter {
    fn start(receiver: mpsc::Receiver<RecoveryCommand>) -> Result<Self, RecoveryError> {
        let errors = Arc::new(std::sync::Mutex::new(Vec::new()));
        let worker_errors = Arc::clone(&errors);
        let worker = std::thread::Builder::new()
            .name("pica-recovery".to_owned())
            .spawn(move || {
                while let Ok(command) = receiver.recv() {
                    match command {
                        RecoveryCommand::Write(write) => {
                            let document = write.document;
                            if let Err(error) = write_snapshot(*write) {
                                worker_errors
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .push(RecoveryFailure {
                                        document,
                                        error: error.to_string(),
                                    });
                            }
                        }
                        RecoveryCommand::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .map_err(|error| {
                RecoveryError::Corrupt(format!("cannot start the crash-recovery writer: {error}"))
            })?;
        Ok(Self {
            sender: None,
            errors,
            worker: Some(worker),
        })
    }

    fn send(&self, command: RecoveryCommand) -> Result<(), RecoveryError> {
        self.sender
            .as_ref()
            .ok_or_else(|| {
                RecoveryError::Corrupt("the crash-recovery writer is closed".to_owned())
            })?
            .try_send(command)
            .map_err(|error| {
                RecoveryError::Corrupt(format!(
                    "the crash-recovery queue is full or closed: {error}"
                ))
            })
    }

    fn take_errors(&self) -> Vec<RecoveryFailure> {
        std::mem::take(
            &mut *self
                .errors
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

impl Drop for RecoveryWriter {
    fn drop(&mut self) {
        // Disconnecting lets the worker drain every already accepted command.
        // Joining here makes a normal window/application exit durable.
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn write_snapshot(write: Write) -> Result<(), RecoveryError> {
    if write
        .state
        .as_ref()
        .is_some_and(|state| state.latest.load(Ordering::Relaxed) != write.generation)
    {
        return Ok(());
    }
    match write.draft.as_ref() {
        Some(draft) => write.store.save(draft).map(|_| ()),
        None => write.store.discard(&write.root, &write.path),
    }
}

impl WorkbenchView {
    pub(super) fn report_recovery(
        &mut self,
        document: Option<DocumentId>,
        key: &'static str,
        severity: NoticeSeverity,
        error: impl std::fmt::Display,
        cx: &mut Context<Self>,
    ) {
        let detail = error.to_string();
        let summary = crate::i18n::text(
            key,
            &[("error".to_owned(), detail.clone())],
            &format!("Crash recovery: {detail}"),
        )
        .to_string();
        if let Some(document) = document {
            self.report_document(
                document,
                NoticeKind::Recovery,
                severity,
                summary,
                detail,
                cx,
            );
        } else {
            self.report_global(NoticeKind::Recovery, severity, summary, cx);
        }
    }

    fn recovery_state(&mut self, document: DocumentId) -> Arc<RecoveryState> {
        self.workspace_io
            .recovery
            .borrow_mut()
            .entry(document)
            .or_insert_with(|| Arc::new(RecoveryState::new()))
            .clone()
    }

    /// Enables crash recovery for this desktop window. Tests and embedders are
    /// inert until they provide an explicit store. Call once before opening a
    /// workspace; later calls do not create competing writers.
    pub fn enable_recovery(&mut self, store: RecoveryStore, cx: &mut Context<Self>) {
        if self.recovery_writer.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::sync_channel(RECOVERY_QUEUE);
        match RecoveryWriter::start(receiver) {
            Ok(mut writer) => {
                writer.sender = Some(sender);
                self.recovery_writer = Some(std::rc::Rc::new(writer));
                self.recovery = Some(store);
            }
            Err(error) => {
                self.report_recovery(None, "recovery.disabled", NoticeSeverity::Error, error, cx)
            }
        }
    }

    /// Waits for every recovery command accepted before this call. This blocks
    /// on the dedicated writer, not a GPUI task, and is for shutdown/tests only.
    ///
    /// # Errors
    ///
    /// Returns queue, timeout, or a previously reported background write error.
    pub fn flush_recovery(&self, timeout: Duration) -> Result<(), RecoveryError> {
        let Some(writer) = &self.recovery_writer else {
            return Ok(());
        };
        let (done, waited) = mpsc::sync_channel(0);
        writer.send(RecoveryCommand::Flush(done))?;
        waited.recv_timeout(timeout).map_err(|error| {
            RecoveryError::Corrupt(format!("could not flush crash recovery: {error}"))
        })?;
        let errors = writer.take_errors();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(RecoveryError::Corrupt(
                errors
                    .into_iter()
                    .map(|failure| failure.error)
                    .collect::<Vec<_>>()
                    .join("; "),
            ))
        }
    }

    pub(crate) fn poll_recovery_errors(&mut self, cx: &mut Context<Self>) {
        let errors = self
            .recovery_writer
            .as_ref()
            .map_or_else(Vec::new, |writer| writer.take_errors());
        for failure in errors {
            self.report_recovery(
                failure.document,
                "recovery.failed",
                NoticeSeverity::Error,
                failure.error,
                cx,
            );
        }
    }
    /// Valid recovery drafts offered for the current workspace, oldest first.
    #[must_use]
    pub fn recovery_drafts(&self) -> &[RecoveryDraft] {
        &self.recovery_drafts
    }

    /// Keeps the dirty text replaced by an explicit disk reload. Rebinding the
    /// base and BOM makes that exact local text restorable against the newly
    /// loaded file. The newer generation also cancels the clean reload's normal
    /// recovery write, which would otherwise remove this preserved copy.
    pub(crate) fn preserve_rebased_recovery(
        &mut self,
        document: DocumentId,
        mut draft: RecoveryDraft,
        base: RecoveryBase,
        has_bom: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(store) = self.recovery.clone() else {
            return false;
        };
        draft.base = base;
        draft.has_bom = has_bom;
        draft.updated_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| {
                u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
            });
        let root = draft.workspace.clone();
        let path = draft.path.clone();
        let state = self.recovery_state(document);
        let generation = state.latest.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let write = Write {
            store,
            document: Some(document),
            state: Some(state),
            generation,
            root: root.clone(),
            path: path.clone(),
            draft: Some(draft.clone()),
        };
        if let Some(writer) = &self.recovery_writer
            && let Err(error) = writer.send(RecoveryCommand::Write(Box::new(write)))
        {
            // The previous stored draft was never cleared. Keep the in-memory
            // copy offered as well, and report persistence separately from the
            // already-successful document reload.
            self.report_recovery(
                Some(document),
                "recovery.draft_not_queued",
                NoticeSeverity::Error,
                error,
                cx,
            );
        }
        if let Some(existing) = self
            .recovery_drafts
            .iter_mut()
            .find(|existing| existing.workspace == root && existing.path == path)
        {
            *existing = draft;
        } else {
            self.recovery_drafts.push(draft);
        }
        self.recovery_drafts.sort_by(|left, right| {
            (left.updated_at_ms, left.path.as_str())
                .cmp(&(right.updated_at_ms, right.path.as_str()))
        });
        cx.notify();
        true
    }

    pub(crate) fn schedule_recovery(&mut self, document: DocumentId, cx: &mut Context<Self>) {
        if self.recovery.is_none() {
            return;
        }
        let state = self.recovery_state(document);
        let generation = state.latest.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RECOVERY_DEBOUNCE).await;
            this.update(cx, |this, cx| {
                if this
                    .workspace_io
                    .recovery
                    .borrow()
                    .get(&document)
                    .is_some_and(|current| Arc::ptr_eq(current, &state))
                    && state.latest.load(Ordering::Relaxed) == generation
                {
                    this.persist_recovery(document, state.clone(), generation, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn persist_recovery(
        &mut self,
        document: DocumentId,
        state: Arc<RecoveryState>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.recovery.clone() else {
            return;
        };
        let Some(model) = self.model().cloned() else {
            return;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| {
                u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
            });
        let captured: Result<Option<_>, pica_workspace::WorkspaceError> =
            model.update(cx, |model, _| {
                let Some(path) = model.session().document_path(document).cloned() else {
                    return Ok(None);
                };
                let root = model.session().root().to_path_buf();
                let draft = RecoveryDraft::capture(model.session(), document, now)?;
                Ok(Some((root, path, draft)))
            });
        let (root, path, draft) = match captured {
            Ok(Some(value)) => value,
            Ok(None) => return,
            Err(error) => {
                self.report_recovery(
                    Some(document),
                    "recovery.draft_not_updated",
                    NoticeSeverity::Error,
                    error,
                    cx,
                );
                return;
            }
        };
        let write = Write {
            store,
            document: Some(document),
            state: Some(state),
            generation,
            root,
            path,
            draft,
        };
        if let Some(writer) = &self.recovery_writer
            && let Err(error) = writer.send(RecoveryCommand::Write(Box::new(write)))
        {
            self.report_recovery(
                Some(document),
                "recovery.draft_not_queued",
                NoticeSeverity::Error,
                error,
                cx,
            );
        }
    }

    /// Clears a known document identity even when the save/rename path has
    /// already removed its old `DocumentId` from the registry.
    pub(crate) fn clear_recovery_path(
        &mut self,
        document: DocumentId,
        root: std::path::PathBuf,
        path: pica_workspace::WorkspacePath,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.recovery.clone() else {
            return;
        };
        let state = self.recovery_state(document);
        let generation = state.latest.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.queue_removal(
            Write {
                store,
                document: Some(document),
                state: Some(state),
                generation,
                root,
                path,
                draft: None,
            },
            cx,
        );
    }

    /// Removes the draft stored under `(root, path)`, a path no open document
    /// goes by any more (the old path of a rename or Save As, or a Save As
    /// target whose draft belonged to the file it replaced). Later edits of
    /// the document cannot cancel it, and offered drafts for that identity
    /// are withdrawn.
    pub(crate) fn clear_recovery_identity(
        &mut self,
        root: std::path::PathBuf,
        path: pica_workspace::WorkspacePath,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.recovery.clone() else {
            return;
        };
        self.recovery_drafts
            .retain(|draft| draft.workspace != root || draft.path != path);
        self.queue_removal(
            Write {
                store,
                document: None,
                state: None,
                generation: 0,
                root,
                path,
                draft: None,
            },
            cx,
        );
    }

    /// Writes the draft of `document` under its current path now, without
    /// waiting for the debounce, superseding any write still scheduled.
    pub(super) fn persist_recovery_now(&mut self, document: DocumentId, cx: &mut Context<Self>) {
        if self.recovery.is_none() {
            return;
        }
        let state = self.recovery_state(document);
        let generation = state.latest.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.persist_recovery(document, state, generation, cx);
    }

    /// Moves the crash-draft identity of every open document under `to`
    /// after `from` was renamed to `to`. A document this process keeps drafts
    /// for gets its draft under the new path first and the old one removed
    /// after, in queue order, so a crash in between leaves a draft that
    /// still restores.
    pub(crate) fn migrate_recovery(
        &mut self,
        from: &pica_workspace::WorkspacePath,
        to: &pica_workspace::WorkspacePath,
        cx: &mut Context<Self>,
    ) {
        if self.recovery.is_none() {
            return;
        }
        let Some(model) = self.model().cloned() else {
            return;
        };
        let (root, moved): (std::path::PathBuf, Vec<_>) = {
            let session = model.read(cx).session();
            let moved = session
                .open_documents()
                .filter(|(document, _)| self.workspace_io.recovery.borrow().contains_key(document))
                .filter_map(|(document, path)| {
                    let old = path.rebase(to, from)?;
                    (old != *path).then_some((document, old))
                })
                .collect();
            (session.root().to_path_buf(), moved)
        };
        for (document, old) in moved {
            self.persist_recovery_now(document, cx);
            self.clear_recovery_identity(root.clone(), old, cx);
        }
    }

    fn queue_removal(&mut self, write: Write, cx: &mut Context<Self>) {
        let document = write.document;
        if let Some(writer) = &self.recovery_writer
            && let Err(error) = writer.send(RecoveryCommand::Write(Box::new(write)))
        {
            self.report_recovery(
                document,
                "recovery.cleanup_not_queued",
                NoticeSeverity::Error,
                error,
                cx,
            );
        }
    }

    pub(crate) fn scan_recovery(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.recovery.clone() else {
            return;
        };
        let Some(model) = self.model() else {
            return;
        };
        let root = model.read(cx).session().root().to_path_buf();
        let task = ScanTask::start(
            model.read(cx).task_center(),
            TaskKind::Check,
            Scope::Workspace,
            "tasks.scan_recovery",
            cx,
        );
        let model = model.downgrade();
        cx.spawn(async move |this, cx| {
            let report = task
                .run(cx, move |cancel, _| store.scan_cancellable(cancel))
                .await;
            let (outcome, message) = match &report {
                Ok(_) => (Completion::Succeeded, String::new()),
                Err(error) => (Completion::Failed, error.to_string()),
            };
            let cancelled = cx.update(|cx| task.finish(outcome, message, cx));
            if cancelled {
                return;
            }
            this.update(cx, |this, cx| {
                if this.model() != model.upgrade().as_ref() {
                    return;
                }
                match report {
                    Ok(report) => {
                        this.recovery_drafts = report
                            .drafts
                            .into_iter()
                            .filter(|draft| draft.workspace == root)
                            .collect();
                        if !report.warnings.is_empty() {
                            this.report_global(
                                NoticeKind::Recovery,
                                NoticeSeverity::Warning,
                                crate::i18n::text(
                                    "recovery.unreadable",
                                    &[("count".to_owned(), report.warnings.len().to_string())],
                                    &format!(
                                        "{} crash draft(s) were retained but could not be read.",
                                        report.warnings.len()
                                    ),
                                ),
                                cx,
                            );
                        }
                        cx.notify();
                    }
                    Err(error) => this.report_recovery(
                        None,
                        "recovery.cannot_scan",
                        NoticeSeverity::Error,
                        error,
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Restores one offered draft as a dirty, undoable in-memory transaction.
    /// The draft file is retained until a later save or explicit discard.
    ///
    /// # Errors
    ///
    /// Returns workspace/base/dirty conflicts without modifying the file.
    pub fn restore_recovery(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, super::ShellError> {
        let draft = self.recovery_drafts.get(index).cloned().ok_or_else(|| {
            RecoveryError::Corrupt("the selected recovery draft is no longer offered".to_owned())
        })?;
        let store = self
            .recovery
            .clone()
            .ok_or_else(|| RecoveryError::Corrupt("crash recovery is not enabled".to_owned()))?;
        let model = self.model().cloned().ok_or_else(|| {
            RecoveryError::Corrupt("no workspace is open for recovery".to_owned())
        })?;
        let document = model.update(cx, |model, cx| model.restore_recovery(&store, &draft, cx))?;
        self.autosave_skip_restored(document);
        self.open_file(&draft.path, None, window, cx)?;
        self.recovery_drafts.remove(index);
        cx.notify();
        Ok(document)
    }

    /// Asks before permanently deleting a draft. The callback resolves the
    /// captured identity again instead of trusting a row index that may have
    /// moved while the dialog was open.
    pub fn confirm_discard_recovery(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.recovery_drafts.get(index).cloned() else {
            return;
        };
        let previous = draft.clone();
        let back = cx.weak_entity();
        let workspace = draft.workspace.clone();
        let path: WorkspacePath = draft.path.clone();
        let this = cx.weak_entity();
        crate::components::ConfirmDialog::new(
            crate::i18n::tr("recovery.discard_title"),
            crate::i18n::text(
                "recovery.discard_confirm",
                &[("path".to_owned(), path.to_string())],
                &format!(
                    "Permanently delete the recovery draft for {path}? This cannot be undone."
                ),
            ),
        )
        .confirm_label(crate::i18n::tr("shell.discard"))
        .danger()
        .on_cancel(move |w, cx| {
            let back = back.clone();
            let previous = previous.clone();
            w.defer(cx, move |w, cx| {
                let _ = back.update(cx, |owner, cx| {
                    if let Some(i) = owner.recovery_drafts.iter().position(|d| {
                        d.workspace == previous.workspace
                            && d.path == previous.path
                            && d.updated_at_ms == previous.updated_at_ms
                            && d.revision == previous.revision
                    }) {
                        owner.compare_recovery(i, w, cx);
                    }
                });
            });
        })
        .open(window, cx, move |_, cx| {
            this.update(cx, |this, cx| {
                let index = this.recovery_drafts.iter().position(|d| {
                    d.workspace == workspace
                        && d.path == path
                        && d.updated_at_ms == draft.updated_at_ms
                        && d.revision == draft.revision
                });
                let Some(index) = index else {
                    return;
                };
                if let Err(error) = this.discard_recovery(index, cx) {
                    this.report_recovery(
                        None,
                        "recovery.cannot_discard",
                        NoticeSeverity::Error,
                        error,
                        cx,
                    );
                }
            })
            .ok();
        });
        cx.notify();
    }

    /// Synchronously abandons one offered draft for tests and internal callers.
    /// The recovery banner uses [`Self::confirm_discard_recovery`].
    ///
    /// # Errors
    ///
    /// Returns an I/O error and keeps the draft offered when removal fails.
    pub fn discard_recovery(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Result<(), RecoveryError> {
        let draft = self.recovery_drafts.get(index).ok_or_else(|| {
            RecoveryError::Corrupt("the selected recovery draft is no longer offered".to_owned())
        })?;
        let store = self
            .recovery
            .as_ref()
            .ok_or_else(|| RecoveryError::Corrupt("crash recovery is not enabled".to_owned()))?;
        store.discard(&draft.workspace, &draft.path)?;
        self.recovery_drafts.remove(index);
        cx.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    use super::*;

    #[test]
    fn stale_writes_do_not_run_and_cleanup_does_not_need_an_open_document() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("workspace");
        std::fs::create_dir(&root).expect("workspace");
        std::fs::write(root.join("note.md"), "base").expect("document");
        let mut session = WorkspaceSession::open(&root, WorkspaceConfig::default()).expect("open");
        let path = session.resolve("note.md").expect("resolve");
        let document = session.open_document(&path).expect("open document");
        let state = Arc::new(RecoveryState::new());
        let store = RecoveryStore::new(directory.path().join("recovery"));

        session
            .document_mut(document)
            .expect("document")
            .commit(
                None,
                &Transaction::new(vec![TextEdit::insert(BufferOffset::new(4), " old🙂")]),
                None,
                Timestamp::from_millis(1),
            )
            .expect("old edit");
        let old = RecoveryDraft::capture(&session, document, 1)
            .expect("capture")
            .expect("dirty");
        let end = session.document(document).expect("document").text().end();
        session
            .document_mut(document)
            .expect("document")
            .commit(
                None,
                &Transaction::new(vec![TextEdit::replace(
                    BufferOffset::new(4)..end,
                    " new中文",
                )]),
                None,
                Timestamp::from_millis(2),
            )
            .expect("new edit");
        let new = RecoveryDraft::capture(&session, document, 2)
            .expect("capture")
            .expect("dirty");

        state.latest.store(2, Ordering::Relaxed);
        write_snapshot(Write {
            store: store.clone(),
            document: Some(document),
            state: Some(Arc::clone(&state)),
            generation: 1,
            root: session.root().to_path_buf(),
            path: path.clone(),
            draft: Some(old),
        })
        .expect("stale write is skipped");
        assert!(store.scan().expect("empty").drafts.is_empty());
        write_snapshot(Write {
            store: store.clone(),
            document: Some(document),
            state: Some(Arc::clone(&state)),
            generation: 2,
            root: session.root().to_path_buf(),
            path: path.clone(),
            draft: Some(new),
        })
        .expect("new write");
        let stored = store.scan().expect("stored").drafts.remove(0);
        assert!(stored.content.contains("new中文"));
        assert!(!stored.content.contains("old🙂"));

        session.close_document(document);
        state.latest.store(3, Ordering::Relaxed);
        write_snapshot(Write {
            store: store.clone(),
            document: Some(document),
            state: Some(Arc::clone(&state)),
            generation: 3,
            root: session.root().to_path_buf(),
            path,
            draft: None,
        })
        .expect("cleanup after close");
        assert!(store.scan().expect("cleaned").drafts.is_empty());
    }

    /// Removing a path the document left (rename, Save As) is not a write
    /// for its current path, so newer edits of the document cannot cancel it.
    #[test]
    fn removing_a_left_path_ignores_newer_generations() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("workspace");
        std::fs::create_dir(&root).expect("workspace");
        std::fs::write(root.join("旧🙂.md"), "base\r\n").expect("document");
        let mut session = WorkspaceSession::open(&root, WorkspaceConfig::default()).expect("open");
        let path = session.resolve("旧🙂.md").expect("resolve");
        let document = session.open_document(&path).expect("open document");
        session
            .document_mut(document)
            .expect("document")
            .commit(
                None,
                &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "改")]),
                None,
                Timestamp::from_millis(1),
            )
            .expect("edit");
        let store = RecoveryStore::new(directory.path().join("recovery"));
        let draft = RecoveryDraft::capture(&session, document, 1)
            .expect("capture")
            .expect("dirty");
        store.save(&draft).expect("save draft");

        let state = Arc::new(RecoveryState::new());
        state.latest.store(9, Ordering::Relaxed);
        write_snapshot(Write {
            store: store.clone(),
            document: Some(document),
            state: None,
            generation: 0,
            root: session.root().to_path_buf(),
            path,
            draft: None,
        })
        .expect("removal");
        assert!(store.scan().expect("scan").drafts.is_empty());
    }
}
