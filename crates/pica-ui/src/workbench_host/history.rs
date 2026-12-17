//! Local versions and restore operations bound to the reviewed revision.
use super::*;
use crate::local_history::{HistoryAction, HistoryReason, commit_restore};

/// Opens the Local History Timeline & Three-View Editorial Diff modal for the active document.
pub(crate) fn open_local_history_dialog(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let Some(doc_id) = state.active_doc_id(window_key) else {
        return;
    };
    let Some(rel_path) = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.as_str().to_owned())
    else {
        return;
    };
    let Some(live_rope) = state.workspace.document(doc_id).map(|d| d.text().clone()) else {
        return;
    };
    state.with_window_ctx(window_key, |ctx| {
        let window = &mut *ctx.window;
        window.cancel_composition_in(ctx.workspace);
        if !window.sub.history_ui.open {
            crate::window::shortcuts::capture_overlay_origin(window, tx);
        }
        let _ = window.sub.local_history.drain_updates();
        if window.sub.local_history.is_disk_backed() {
            window
                .sub
                .local_history
                .ensure_baseline_rope_async(&rel_path, live_rope.clone());
            window.sub.local_history.request_load_async(&rel_path);
        } else if live_rope.len() <= crate::local_history::MAX_SNAPSHOT_BYTES
            && window.sub.local_history.snapshots(&rel_path).is_empty()
        {
            let live_text = live_rope.to_string();
            window
                .sub
                .local_history
                .ensure_baseline(&rel_path, &live_text);
        }
        let selected = window
            .sub
            .local_history
            .initial_selection(&rel_path, &live_rope);
        window.sub.history_ui.open_for(doc_id, rel_path, selected);
        if let Some(doc) = ctx.workspace.document(doc_id) {
            window
                .sub
                .history_ui
                .refresh(&window.sub.local_history, doc_id, doc);
        }
    });
}

fn record_history_rope(
    window: &mut crate::state::WindowState,
    rel_path: &str,
    rope: pica_buffer::Rope,
    reason: crate::local_history::HistoryReason,
    select_new: bool,
) -> bool {
    if rope.len() > crate::local_history::MAX_SNAPSHOT_BYTES {
        return false;
    }
    if window.sub.local_history.is_disk_backed() {
        return window
            .sub
            .local_history
            .record_rope_async(rel_path, rope, reason, select_new);
    }
    if let Some(id) = window
        .sub
        .local_history
        .record(rel_path, &rope.to_string(), reason)
        && select_new
    {
        window.sub.history_ui.selected_id = Some(id);
    }
    true
}

/// Resolve the byte ranges against the exact document, selection and revision
/// that supplied the visible card. No text from a previous preview is trusted.
fn restore(
    state: &mut WorkbenchState,
    k: &str,
    target: crate::local_history::HistoryTarget,
    hunk: Option<usize>,
    tx: &mut Tx,
) -> Option<()> {
    let win = state.windows.get(k)?;
    let id = win.active_document_id()?;
    let doc = state.workspace.document(id)?;
    let pane = win.active_pane_id(id)?;
    let path = state.workspace.document_path(id)?.as_str().to_owned();
    let ui = &win.sub.history_ui;
    if !ui.is_for(id, &path) || doc.pane(pane)?.projection().is_read_only() {
        return None;
    }
    let comparison = ui.ready(id, doc.revision())?.clone();
    if comparison.target != target || comparison.hunks.is_empty() {
        return None;
    }
    let (range, replacement) = if let Some(idx) = hunk {
        let change = comparison.hunks.get(idx)?;
        (change.live_range.clone(), change.before.as_str())
    } else {
        (0..doc.text().len(), comparison.snapshot.content.as_str())
    };
    let prior = doc.text().clone();
    let committed = commit_restore(
        state.workspace.document_mut(id)?,
        Some(pane),
        range,
        replacement,
    );
    if !committed {
        return None;
    }
    state.with_window_mut(k, |w| {
        record_history_rope(w, &path, prior, HistoryReason::BeforeRestore, false);
        if hunk.is_none() {
            w.sub.history_ui.dismiss();
        }
    });
    sync_windows_after_inline_review(state, &[id]);
    state.notify_document_mutated(k, id);
    if hunk.is_none() {
        tx.focus(crate::view::EDITOR_KEY, false);
    }
    Some(())
}

/// Handles user actions inside the Local History Timeline modal.
pub(crate) fn handle_history_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: crate::local_history::HistoryAction,
    tx: &mut Tx,
) {
    match action {
        HistoryAction::Close => {
            state.with_window_mut(window_key, |w| {
                w.sub.history_ui.dismiss();
                crate::window::shortcuts::restore_surface_focus(w, tx);
            });
        }
        HistoryAction::Select(id) => {
            tx.scroll_to_instant("history-diff-scroll", 0., 0.);
            state.with_window_ctx(window_key, |ctx| {
                let w = &mut *ctx.window;
                w.sub.local_history.preview(id);
                w.sub.history_ui.selected_id = Some(id);
                if let Some(doc_id) = w.active_document_id()
                    && let Some(doc) = ctx.workspace.document(doc_id)
                {
                    w.sub.history_ui.refresh(&w.sub.local_history, doc_id, doc);
                }
            });
        }
        HistoryAction::SetMode(mode) => {
            tx.scroll_to_instant("history-diff-scroll", 0., 0.);
            state.with_window_mut(window_key, |w| w.sub.history_ui.diff_mode = mode);
        }
        HistoryAction::SaveManualSnapshot => {
            let Some(doc_id) = state.active_doc_id(window_key) else {
                return;
            };
            let Some(rel_path) = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned())
            else {
                return;
            };
            let Some(rope) = state.workspace.document(doc_id).map(|d| d.text().clone()) else {
                return;
            };
            if !state.windows[window_key]
                .sub
                .history_ui
                .is_for(doc_id, &rel_path)
            {
                return;
            }
            if rope.len() > crate::local_history::MAX_SNAPSHOT_BYTES {
                state.toast_info(window_key, crate::i18n::tr("history.too_large"), tx);
            } else if state.with_window_mut(window_key, |w| {
                record_history_rope(w, &rel_path, rope, HistoryReason::Manual, true)
            }) == Some(false)
            {
                state.toast_error(
                    window_key,
                    crate::i18n::tr_fmt!("history.write_failed",path=>rel_path),
                    tx,
                );
            }
        }
        HistoryAction::Restore { target, hunk } => {
            if restore(state, window_key, target, hunk, tx).is_none() {
                state.toast_info(window_key, crate::i18n::tr("history.changed"), tx);
            }
        }
    }
}
