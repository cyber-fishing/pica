//! Split-borrowed [`WindowCtx`] and high-level host methods on [`WorkbenchState`].

use std::sync::Arc;

use pica_settings::Settings;
use pica_workspace::DocumentId;
use rune::Tx;

use super::{ActiveSurface, AppSubsystems, DesktopHostMode};
use crate::ipc_mcp_host::LiveWorkspace;
#[cfg(feature = "script-plugins")]
use crate::plugin_approval_ui::{APPROVAL_DENY_BTN_KEY, SettleGuard};
#[cfg(feature = "script-plugins")]
use crate::plugin_runtime::ExternalPluginRuntimeError;
use crate::state::{MAIN_WINDOW_KEY, WindowState, WorkbenchState};

/// Split-borrowed per-window host context allowing simultaneous mutable access
/// to the target window, shared workspace, and app subsystems without repeated
/// `state.windows.get_mut(window_key)` lookups.
pub(crate) struct WindowCtx<'a> {
    pub(crate) window_key: &'a str,
    pub(crate) window: &'a mut WindowState,
    pub(crate) workspace: &'a mut LiveWorkspace,
    pub(crate) app: &'a mut AppSubsystems,
    pub(crate) has_workspace: bool,
    pub(crate) isolated: bool,
}

impl WorkbenchState {
    /// Returns a split-borrowed [`WindowCtx`] for `window_key`, if open.
    pub(crate) fn window_ctx<'a>(&'a mut self, window_key: &'a str) -> Option<WindowCtx<'a>> {
        let window = self.windows.get_mut(window_key)?;
        Some(WindowCtx {
            window_key,
            window,
            workspace: &mut self.workspace,
            app: &mut self.app,
            has_workspace: self.has_workspace,
            isolated: self.isolated,
        })
    }

    /// Runs `f` with a split-borrowed [`WindowCtx`] for `window_key` when present.
    pub(crate) fn with_window_ctx<R>(
        &mut self,
        window_key: &str,
        f: impl FnOnce(&mut WindowCtx<'_>) -> R,
    ) -> Option<R> {
        let mut ctx = self.window_ctx(window_key)?;
        Some(f(&mut ctx))
    }

    /// Returns the active document tab in `window_key`, if any.
    #[must_use]
    pub(crate) fn active_doc_id(&self, window_key: &str) -> Option<DocumentId> {
        self.windows
            .get(window_key)
            .and_then(|w| w.pane.tabs().active())
    }

    /// Returns the single unified pending Agent review count for status bar badges
    /// (inline hunks + multi-agent merge conflicts + active CoW branches + staged proposals).
    #[must_use]
    pub(crate) fn unified_review_pending_count(&self, _window: &WindowState) -> usize {
        self.workspace.mcp().proposals().count()
            + self.app.inline_review.total_count()
            + self.app.inline_review.total_conflicts()
            + self.workspace.mcp().cow_branch_count()
    }

    /// Invokes a statically discovered external plugin command inside `window_key`.
    ///
    /// Opens `DecisionCard` + `SettleGuard` if high-risk permissions require
    /// approval (or if the script SHA-256 hash changed), otherwise commits edits
    /// as one atomic `TransactionOrigin::Plugin` + `UndoPolicy::Boundary` step.
    pub(crate) fn invoke_external_plugin_command(
        &mut self,
        window_key: &str,
        plugin_id: &str,
        command_id: &str,
        tx: &mut Tx,
    ) {
        let active_doc = self.active_doc_id(window_key);
        let github_owns = self.app.github.has_dialog()
            && self
                .app
                .github
                .owns_window(window_key, |k| self.windows.contains_key(k));
        let outcome = self.with_window_ctx(window_key, |ctx| {
            let surface_is_doc =
                crate::workbench_chrome::effective_surface(ctx.window) == ActiveSurface::Document;
            let read_only = active_doc.is_some_and(|id| {
                ctx.window.active_pane_id(id).is_some_and(|pane_id| {
                    ctx.workspace
                        .document(id)
                        .and_then(|d| d.pane(pane_id))
                        .is_some_and(|p| p.projection().is_read_only())
                })
            });
            let write_ctx = ctx
                .window
                .host_write_context(surface_is_doc, read_only, github_owns);
            ctx.window.sub.external_plugins.invoke_command_checked(
                plugin_id,
                command_id,
                ctx.workspace,
                active_doc,
                false,
                Some(write_ctx),
            )
        });
        match outcome {
            Some(Ok(res)) => {
                if !res.committed_docs.is_empty()
                    && let Some(doc_id) = active_doc
                {
                    self.notify_document_mutated(window_key, doc_id);
                }
            }
            #[cfg(feature = "script-plugins")]
            Some(Err(ExternalPluginRuntimeError::ApprovalRequired(mut modal))) => {
                modal.pending_command = Some(command_id.to_owned());
                modal.settle = SettleGuard::new(Some(tx.clock()));
                self.with_window_ctx(window_key, |ctx| {
                    ctx.prepare_modal_mount(
                        crate::ui_layers::ActiveModalLayer::PluginApproval,
                        ctx.window.sub.plugin_approval_modal.is_some(),
                        Some(tx),
                    );
                    ctx.window.sub.plugin_approval_modal = Some(*modal);
                    tx.focus_when_shown(APPROVAL_DENY_BTN_KEY, false);
                });
            }
            Some(Err(err)) => {
                self.toast_error(window_key, err.to_string(), tx);
            }
            None => {}
        }
    }

    /// Returns the applied [`Settings`] snapshot for `window_key`.
    #[must_use]
    pub(crate) fn applied_settings(&self, window_key: &str) -> Arc<Settings> {
        self.windows
            .get(window_key)
            .map(|w| w.settings_panel.applied_settings())
            .unwrap_or_default()
    }

    /// Pushes an info toast to `window_key`.
    pub(crate) fn toast_info(&mut self, window_key: &str, msg: String, tx: &mut Tx) {
        if let Some(w) = self.windows.get_mut(window_key) {
            w.sub.toasts.push_info(msg, tx.clock(), Some(tx));
        }
    }

    /// Pushes a success toast to `window_key`.
    pub(crate) fn toast_success(&mut self, window_key: &str, msg: String, tx: &mut Tx) {
        if let Some(w) = self.windows.get_mut(window_key) {
            w.sub.toasts.push_success(msg, tx.clock(), Some(tx));
        }
    }

    /// Pushes a warning toast to `window_key`.
    pub(crate) fn toast_warning(&mut self, window_key: &str, msg: String, tx: &mut Tx) {
        if let Some(w) = self.windows.get_mut(window_key) {
            w.sub.toasts.push_warning(msg, tx.clock(), Some(tx));
        }
    }

    /// Pushes an error toast to `window_key`.
    pub(crate) fn toast_error(&mut self, window_key: &str, msg: String, tx: &mut Tx) {
        if let Some(w) = self.windows.get_mut(window_key) {
            w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
        }
    }

    /// Returns `true` when closing the last desktop window should hide the
    /// window & macOS Dock icon and keep the single host alive in the background.
    #[must_use]
    pub(crate) fn should_keep_running_on_close(&self) -> bool {
        if self.app.force_keep_running || self.app.host_mode == DesktopHostMode::Background {
            return true;
        }
        if self.isolated {
            return false;
        }
        let session = self.settings.borrow();
        let general = &session.applied().general;
        general.keep_running_in_background || general.show_tray_icon
    }

    /// Updates macOS Dock icon visibility (no-op on other platforms) and
    /// records the logical state for telemetry and headless lifecycle tests.
    pub(crate) fn set_dock_icon_visible(&mut self, visible: bool) {
        self.app.dock_icon_visible = visible;
        if let Some(handle) = self.app.app_handle.borrow().as_ref() {
            handle.set_dock_icon(visible);
        }
    }

    /// Ensures the primary GUI window is visible, restores the macOS Dock icon
    /// if hidden in background keep-alive mode, and focuses the main window.
    pub(crate) fn ensure_primary_window_visible(&mut self, tx: &mut Tx) {
        self.ensure_primary_window_shown(tx, true);
    }

    /// Shows the primary GUI window, optionally keeping focus on the caller
    /// (`focus == false` calls non-activating `AppHandle::show()` and skips
    /// `tx.focus_window`, so CLI `pica open` never steals terminal focus).
    pub(crate) fn ensure_primary_window_shown(&mut self, tx: &mut Tx, focus: bool) {
        let was_hidden = !self.app.main_window_visible;
        self.app.main_window_visible = true;
        if focus && !self.app.dock_icon_visible {
            self.set_dock_icon_visible(true);
        }
        if was_hidden && let Some(handle) = self.app.app_handle.borrow().as_ref() {
            if focus {
                handle.open();
            } else {
                handle.show();
            }
        }
        if focus {
            tx.focus_window(MAIN_WINDOW_KEY);
        }
    }

    /// Records a host event in the ring buffer and broadcasts it to all live
    /// `/v1/events` SSE subscribers after scrubbing sensitive keys.
    pub(crate) fn publish_host_event(&mut self, event_name: &str, extra: serde_json::Value) {
        let workspace = self
            .has_workspace
            .then(|| self.workspace.root().to_path_buf());
        self.app
            .publish_host_event(workspace.as_deref(), event_name, extra);
    }
}
