//! Non-blocking saves and one coalesced follow-up per document.
use super::*;
use crate::async_slot::EventChannel;
use pica_workspace::{SaveOutcome, SavePlan, SaveReceipt};

/// Whether a background save was explicitly requested by the user or triggered
/// automatically in the background (`AfterDelay` / `OnFocusChange`, #540 / #542).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveTrigger {
    Manual,
    AutoSave,
}

/// Result emitted when a background atomic save finishes.
#[derive(Debug)]
pub(crate) struct SaveCompletion {
    /// Document that was written.
    pub document: DocumentId,
    /// This write was explicitly approved against a compared disk version.
    pub reviewed: bool,
    /// Origin of the save request (manual confirmation vs silent background autosave).
    pub trigger: SaveTrigger,
    /// The immutable revision requested by the user.
    pub text: pica_buffer::Rope,
    /// Outcome of `SavePlan::write`.
    pub result: Result<SaveReceipt, WorkspaceError>,
}

pub(crate) struct FinishedSave {
    pub document: DocumentId,
    pub reviewed: bool,
    pub trigger: SaveTrigger,
    pub text: pica_buffer::Rope,
    pub outcome: Result<SaveOutcome, WorkspaceError>,
}

/// Non-blocking 3-step atomic save runner (`begin_save` -> worker -> `finish_save`).
pub(crate) struct SaveFlow {
    events: EventChannel<SaveCompletion>,
    creation_errors: EventChannel<String>,
    in_flight: BTreeSet<DocumentId>,
    #[cfg(test)]
    write_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    write_gate: Arc<std::sync::Mutex<Option<Arc<std::sync::Barrier>>>>,
}

impl Default for SaveFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl SaveFlow {
    /// Creates an idle save flow.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            events: EventChannel::new(),
            creation_errors: EventChannel::new(),
            in_flight: BTreeSet::new(),
            #[cfg(test)]
            write_delay_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            #[cfg(test)]
            write_gate: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Configures an artificial delay on background save writes for tests.
    #[cfg(test)]
    pub(crate) fn set_write_delay_ms(&self, ms: u64) {
        self.write_delay_ms.store(ms, Ordering::Relaxed);
    }

    /// Configures a barrier gate inside background save writes for tests.
    #[cfg(test)]
    pub(crate) fn set_write_gate(&self, gate: Option<Arc<std::sync::Barrier>>) {
        if let Ok(mut slot) = self.write_gate.lock() {
            *slot = gate;
        }
    }

    /// Returns `true` when any background save write is currently in flight.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// Attaches the Rune waker so completed disk writes wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.creation_errors.install_waker(waker.clone());
        self.events.install_waker(waker);
    }

    /// The empty file is already reserved with create_new. Flush that handle
    /// off the input thread, without racing any subsequent save by path.
    pub(crate) fn sync_creation(&self, pending: pica_workspace::PendingNoteSync) {
        let errors = self.creation_errors.sender();
        if let Err(error) = rune::task::spawn("pica-sync-new-note", move || {
            if let Err(error) = pending.sync() {
                let _ = errors.send(error.to_string());
            }
        }) {
            let _ = self.creation_errors.sender().send(error.to_string());
        }
    }

    pub(crate) fn take_creation_error(&mut self) -> Option<String> {
        self.creation_errors.try_recv()
    }

    /// Whether a non-blocking write is currently in flight for `document`.
    #[must_use]
    pub(crate) fn is_saving(&self, document: DocumentId) -> bool {
        self.in_flight.contains(&document)
    }

    /// Starts a non-blocking manual atomic save of `document` on Rune's background pool.
    pub(crate) fn start(
        &mut self,
        workspace: &mut WorkspaceSession,
        document: DocumentId,
    ) -> Result<bool, WorkspaceError> {
        self.start_with_trigger(workspace, document, None, SaveTrigger::Manual)
    }

    /// Starts a non-blocking silent background autosave of `document` (#540 / #542).
    pub(crate) fn start_autosave(
        &mut self,
        workspace: &mut WorkspaceSession,
        document: DocumentId,
    ) -> Result<bool, WorkspaceError> {
        self.start_with_trigger(workspace, document, None, SaveTrigger::AutoSave)
    }

    /// Keep the editor responsive while resolving a comparison against a
    /// particular disk snapshot. Normal saves use the last saved version.
    pub(crate) fn start_checked(
        &mut self,
        workspace: &mut WorkspaceSession,
        document: DocumentId,
        reviewed: Option<pica_workspace::RecoveryBase>,
    ) -> Result<bool, WorkspaceError> {
        self.start_with_trigger(workspace, document, reviewed, SaveTrigger::Manual)
    }

    fn start_with_trigger(
        &mut self,
        workspace: &mut WorkspaceSession,
        document: DocumentId,
        reviewed: Option<pica_workspace::RecoveryBase>,
        trigger: SaveTrigger,
    ) -> Result<bool, WorkspaceError> {
        let plan = if reviewed.is_some() {
            workspace.begin_save(document)?
        } else if let Some(plan) = workspace.request_save(document)? {
            plan
        } else {
            return Ok(false);
        };
        self.submit(workspace, plan, reviewed, trigger)?;
        Ok(true)
    }

    fn submit(
        &mut self,
        workspace: &mut WorkspaceSession,
        plan: SavePlan,
        reviewed: Option<pica_workspace::RecoveryBase>,
        trigger: SaveTrigger,
    ) -> Result<(), WorkspaceError> {
        let document = plan.document();
        self.in_flight.insert(document);
        #[cfg(test)]
        let delay_ms = self.write_delay_ms.load(Ordering::Relaxed);
        #[cfg(test)]
        let gate = self.write_gate.lock().ok().and_then(|g| g.clone());
        let spawned = self.events.spawn_send("pica-save-document", move || {
            #[cfg(test)]
            {
                if let Some(barrier) = gate {
                    barrier.wait();
                }
                if delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
            }
            let text = plan.text().clone();
            let result = match reviewed {
                Some(base) => plan.write_if_matches(base),
                None => plan.write(),
            };
            SaveCompletion {
                document,
                reviewed: reviewed.is_some(),
                trigger,
                text,
                result,
            }
        });
        if let Err(source) = spawned {
            self.in_flight.remove(&document);
            workspace.cancel_save(document);
            let path = workspace.document_path(document).map_or_else(
                || workspace.root().to_owned(),
                |path| workspace.absolute(path),
            );
            return Err(WorkspaceError::Io { path, source });
        }
        Ok(())
    }

    fn apply_completion(
        &mut self,
        workspace: &mut WorkspaceSession,
        done: SaveCompletion,
        results: &mut Vec<FinishedSave>,
    ) {
        self.in_flight.remove(&done.document);
        let (outcome, queued) = match done.result {
            Ok(receipt) => match workspace.finish_requested_save(receipt) {
                Ok((outcome, next)) => (Ok(outcome), next),
                Err(error) => (Err(error), None),
            },
            Err(error) => {
                workspace.cancel_save(done.document);
                (Err(error), None)
            }
        };
        results.push(FinishedSave {
            document: done.document,
            reviewed: done.reviewed,
            trigger: done.trigger,
            text: done.text,
            outcome,
        });
        if let Some(plan) = queued {
            let text = plan.text().clone();
            if let Err(error) = self.submit(workspace, plan, None, done.trigger) {
                results.push(FinishedSave {
                    document: done.document,
                    reviewed: false,
                    trigger: done.trigger,
                    text,
                    outcome: Err(error),
                });
            }
        }
    }

    /// Drains finished background writes and reconciles them with `workspace`.
    pub(crate) fn drain(&mut self, workspace: &mut WorkspaceSession) -> Vec<FinishedSave> {
        let mut results = Vec::new();
        while let Some(done) = self.events.try_recv() {
            self.apply_completion(workspace, done, &mut results);
        }
        results
    }

    /// Waits for in-flight async saves targeting `docs` (or all in-flight saves when `docs`
    /// is empty) to settle so synchronous save/close/quit/switch paths never collide with
    /// `WorkspaceError::SaveInProgress` (#551).
    pub(crate) fn wait_for_documents(
        &mut self,
        workspace: &mut WorkspaceSession,
        docs: &[DocumentId],
    ) -> Vec<FinishedSave> {
        let mut results = self.drain(workspace);
        let deadline = Instant::now() + Duration::from_secs(10);
        let waiting = |in_flight: &BTreeSet<DocumentId>| {
            if docs.is_empty() {
                !in_flight.is_empty()
            } else {
                docs.iter().any(|id| in_flight.contains(id))
            }
        };
        while waiting(&self.in_flight) {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let Some(done) = self
                .events
                .recv_timeout(remaining.min(Duration::from_millis(50)))
            else {
                continue;
            };
            self.apply_completion(workspace, done, &mut results);
            while let Some(more) = self.events.try_recv() {
                self.apply_completion(workspace, more, &mut results);
            }
        }
        results
    }

    /// Synchronous save-all used prior to Git commit/pull, Site Export, or quit.
    pub(crate) fn save_all_sync(
        workspace: &mut WorkspaceSession,
    ) -> Result<usize, (DocumentId, WorkspaceError)> {
        let dirty_ids: Vec<DocumentId> = workspace
            .open_documents()
            .filter_map(|(id, _path)| {
                workspace
                    .document(id)
                    .is_some_and(pica_editor::DocumentSession::is_dirty)
                    .then_some(id)
            })
            .collect();
        let mut saved = 0;
        for id in dirty_ids {
            let plan = workspace.begin_save(id).map_err(|err| (id, err))?;
            match plan.write() {
                Ok(receipt) => {
                    workspace.finish_save(receipt).map_err(|err| (id, err))?;
                    saved += 1;
                }
                Err(error) => {
                    workspace.cancel_save(id);
                    return Err((id, error));
                }
            }
        }
        Ok(saved)
    }
}
