//! RPC bridge translating Unix IPC and local HTTP/SSE requests into zero-redraw
//! read-only `AppHandle::update_if` probes or coalesced mutating commands.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pica_ipc::{
    HttpHandler, HttpRpcRequest, Response, TokenScope, redact_sensitive_json,
    required_scope_for_command,
};

use super::{CoalescedIpcQueue, IpcEvent, PendingMutatingCmd, notify_ipc_event};

#[derive(Clone)]
pub(super) struct DesktopRpcBridge {
    pub(super) tx: Sender<IpcEvent>,
    pub(super) waker: Arc<Mutex<Option<rune::Waker>>>,
    pub(super) has_queued: Arc<AtomicBool>,
    pub(super) shutdown: Arc<AtomicBool>,
    pub(super) app_handle: Arc<Mutex<Option<rune::AppHandle<crate::state::WorkbenchState>>>>,
    pub(super) coalesced: CoalescedIpcQueue,
}

impl DesktopRpcBridge {
    pub(super) fn cloned_app_handle(
        &self,
    ) -> Option<rune::AppHandle<crate::state::WorkbenchState>> {
        self.app_handle.lock().ok().and_then(|slot| slot.clone())
    }

    pub(super) fn probe_status(&self, scope: Option<TokenScope>) -> serde_json::Value {
        if let Some(handle) = self.cloned_app_handle() {
            let (reply_tx, reply_rx) = mpsc::sync_channel::<serde_json::Value>(1);
            handle.update_if(move |state, _tx| {
                let target_key = state.focused_or_main_window_key();
                let mut snap = crate::workbench_host::read_only_status_snapshot(state, &target_key);
                if let Some(scope) = scope
                    && let Some(obj) = snap.as_object_mut()
                {
                    obj.insert("scope".to_owned(), serde_json::json!(scope.as_str()));
                }
                let _ = reply_tx.send(redact_sensitive_json(&snap));
                // Strictly return `false`: probing live UI status triggers ZERO extra redraws.
                false
            });
            if let Some(val) = recv_with_shutdown(&reply_rx, &self.shutdown, Duration::from_secs(5))
            {
                return val;
            }
        }

        // Fallback when `AppHandle` is not yet registered (e.g. direct non-App unit tests).
        match self.dispatch_via_poll_channel(
            None,
            "ui_status".to_owned(),
            serde_json::json!({}),
            Some("pica-http".to_owned()),
            Some("read-only".to_owned()),
            Duration::from_secs(5),
        ) {
            Response::CommandResult { mut data } => {
                if let Some(scope) = scope
                    && let Some(obj) = data.as_object_mut()
                {
                    obj.insert("scope".to_owned(), serde_json::json!(scope.as_str()));
                }
                redact_sensitive_json(&data)
            }
            Response::Error {
                code,
                message,
                hint,
            } => serde_json::json!({
                "live": false,
                "error": { "code": code, "message": message, "hint": hint },
            }),
            Response::Opened | Response::Ready { .. } => serde_json::json!({ "live": true }),
        }
    }

    pub(super) fn dispatch_command(
        &self,
        workspace: Option<PathBuf>,
        command: String,
        args: serde_json::Value,
        client: Option<String>,
        mode: Option<String>,
        scope: Option<TokenScope>,
    ) -> Response {
        if let Some(actual_scope) = scope {
            let required = required_scope_for_command(&command);
            if !actual_scope.satisfies(required) {
                return Response::error(
                    "forbidden",
                    format!(
                        "scope '{}' cannot invoke '{}' (requires '{}')",
                        actual_scope.as_str(),
                        command,
                        required.as_str(),
                    ),
                );
            }
        }
        let effective_mode = if scope == Some(TokenScope::ReadOnly) {
            Some("read-only".to_owned())
        } else {
            mode
        };

        if let Some(handle) = self.cloned_app_handle() {
            let (reply_tx, reply_rx) = mpsc::sync_channel::<Response>(1);
            if crate::workbench_host::is_zero_redraw_probe_command(&command) {
                handle.update_if(move |state, _tx| {
                    let target_key = state.focused_or_main_window_key();
                    let result = crate::workbench_host::handle_zero_redraw_probe(
                        state,
                        &target_key,
                        workspace.as_deref(),
                        &command,
                        &args,
                    );
                    let response = match result {
                        Ok(data) => Response::CommandResult {
                            data: redact_sensitive_json(&data),
                        },
                        Err((code, message)) => Response::error(code, message),
                    };
                    let _ = reply_tx.send(response);
                    // Read-only probe: strictly zero view rebuilds and zero extra draws.
                    false
                });
            } else {
                self.coalesced.enqueue_and_schedule(
                    &handle,
                    PendingMutatingCmd {
                        workspace,
                        command,
                        args,
                        client,
                        mode: effective_mode,
                        reply_tx,
                    },
                );
            }
            return recv_with_shutdown(&reply_rx, &self.shutdown, Duration::from_secs(180))
                .unwrap_or_else(|| {
                    Response::error(
                        "timeout",
                        "desktop UI timed out processing control-plane request",
                    )
                });
        }

        self.dispatch_via_poll_channel(
            workspace,
            command,
            args,
            client,
            effective_mode,
            Duration::from_secs(180),
        )
    }

    pub(super) fn dispatch_via_poll_channel(
        &self,
        workspace: Option<PathBuf>,
        command: String,
        args: serde_json::Value,
        client: Option<String>,
        mode: Option<String>,
        timeout: Duration,
    ) -> Response {
        let (reply_tx, reply_rx) = mpsc::sync_channel::<Response>(1);
        let sent = notify_ipc_event(
            &self.tx,
            &self.waker,
            &self.has_queued,
            IpcEvent::CliCommand {
                workspace,
                command,
                args,
                client,
                mode,
                reply_tx,
            },
        );
        if !sent {
            return Response::error("shutting_down", "desktop host is shutting down");
        }
        recv_with_shutdown(&reply_rx, &self.shutdown, timeout).unwrap_or_else(|| {
            Response::error("timeout", "desktop UI timed out processing IPC request")
        })
    }
}

pub(super) struct DesktopHttpHandler {
    pub(super) bridge: DesktopRpcBridge,
}

impl HttpHandler for DesktopHttpHandler {
    fn status(&self, scope: TokenScope) -> serde_json::Value {
        self.bridge.probe_status(Some(scope))
    }

    fn rpc(
        &self,
        scope: TokenScope,
        request: HttpRpcRequest,
    ) -> Result<serde_json::Value, (String, String)> {
        match self.bridge.dispatch_command(
            request.workspace,
            request.command,
            request.args,
            request.client.or_else(|| Some("pica-http".to_owned())),
            request.mode,
            Some(scope),
        ) {
            Response::CommandResult { data } => Ok(redact_sensitive_json(&data)),
            Response::Error { code, message, .. } => Err((code, message)),
            Response::Opened | Response::Ready { .. } => Ok(serde_json::json!({ "opened": true })),
        }
    }
}

fn recv_with_shutdown<T>(
    rx: &mpsc::Receiver<T>,
    shutdown: &AtomicBool,
    timeout: Duration,
) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if shutdown.load(Ordering::Acquire) {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let slice = (deadline - now).min(Duration::from_millis(25));
        match rx.recv_timeout(slice) {
            Ok(val) => return Some(val),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}
