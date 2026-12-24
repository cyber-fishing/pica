//! Frame-coalesced IPC command batching for desktop live control-plane writes (#599 L1).
//!
//! Concurrent mutating IPC commands arriving from up to 32 peer threads enqueue
//! into one shared FIFO queue; a single scheduled `AppHandle::update_if` drains
//! the entire burst in order, applies `tx.instant()` once, and dispatches every
//! caller's individual `Response` with one Rune frame commit instead of N.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

use pica_ipc::{Response, redact_sensitive_json};

pub(crate) struct PendingMutatingCmd {
    pub workspace: Option<PathBuf>,
    pub command: String,
    pub args: serde_json::Value,
    pub client: Option<String>,
    pub mode: Option<String>,
    pub reply_tx: SyncSender<Response>,
}

/// Shared coalescing queue attached to [`super::DesktopRpcBridge`].
#[derive(Clone, Default)]
pub(crate) struct CoalescedIpcQueue {
    queue: Arc<Mutex<VecDeque<PendingMutatingCmd>>>,
    scheduled: Arc<AtomicBool>,
}

impl CoalescedIpcQueue {
    /// Enqueues `cmd` without scheduling an `AppHandle` callback (used by unit tests
    /// that drive `drain_on_ui_thread` directly on a headless `Runtime`).
    #[cfg(test)]
    pub(crate) fn enqueue_for_test(&self, cmd: PendingMutatingCmd) {
        if let Ok(mut guard) = self.queue.lock() {
            guard.push_back(cmd);
        }
    }

    /// Enqueues `cmd` and schedules ONE `AppHandle::update_if` drain if none is
    /// already pending so concurrent peer commands coalesce into a single UI frame.
    pub(super) fn enqueue_and_schedule(
        &self,
        handle: &rune::AppHandle<crate::state::WorkbenchState>,
        cmd: PendingMutatingCmd,
    ) {
        if let Ok(mut guard) = self.queue.lock() {
            guard.push_back(cmd);
        }
        if !self.scheduled.swap(true, Ordering::AcqRel) {
            let batcher = self.clone();
            handle.update_if(move |state, tx| batcher.drain_on_ui_thread(state, tx));
        }
    }

    pub(crate) fn drain_on_ui_thread(
        &self,
        state: &mut crate::state::WorkbenchState,
        tx: &mut rune::Tx,
    ) -> bool {
        let mut any_mutated = false;
        let mut processed_any = false;
        loop {
            let batch: Vec<PendingMutatingCmd> = {
                let Ok(mut guard) = self.queue.lock() else {
                    self.scheduled.store(false, Ordering::Release);
                    break;
                };
                if guard.is_empty() {
                    self.scheduled.store(false, Ordering::Release);
                    break;
                }
                guard.drain(..).collect()
            };
            if batch.is_empty() {
                continue;
            }
            processed_any = true;
            let target_key = state.focused_or_main_window_key();
            for item in batch {
                let (result, ui_mutated) = crate::workbench_host::handle_cli_command_tracked(
                    state,
                    &target_key,
                    item.workspace.as_deref(),
                    &item.command,
                    item.args,
                    item.client.as_deref(),
                    item.mode.as_deref(),
                    tx,
                );
                any_mutated |= ui_mutated;
                let response = match result {
                    Ok(data) => Response::CommandResult {
                        data: redact_sensitive_json(&data),
                    },
                    Err((code, message)) => Response::error(code, message),
                };
                let _ = item.reply_tx.send(response);
            }
        }
        if processed_any {
            crate::perf_monitor::whitebox::inc_ipc_coalesced_batch();
        }
        if any_mutated {
            tx.instant();
            crate::perf_monitor::whitebox::inc_ipc_frame_commit();
        }
        any_mutated
    }
}
