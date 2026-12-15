//! Reopen closed tabs with the same lightweight position as session restore.
use super::super::*;
use super::{attach_capture::*, navigation::*, restore::*};
use crate::dock::{ClosedTab, PaneSlotId};
use pica_settings::TextPosition;

pub(in crate::workbench_host) fn capture_closed_tab(
    state: &WorkbenchState,
    key: &str,
    pane: PaneSlotId,
    tab: &PaneTab,
) -> Option<ClosedTab> {
    let w = state.windows.get(key)?;
    if !w.sub.dock.panes.get(&pane)?.contains(tab) {
        return None;
    }
    Some(ClosedTab {
        pane,
        tab: capture_tab(state, w, &pane, tab)?,
    })
}

pub(in crate::workbench_host) struct ReopenText {
    slot: PaneSlotId,
    position: TextPosition,
}

impl ReopenText {
    pub(in crate::workbench_host) fn attach(
        &self,
        state: &mut WorkbenchState,
        key: &str,
        id: DocumentId,
        path: &WorkspacePath,
        tx: &mut Tx,
    ) -> Result<(), WorkbenchError> {
        let Some(w) = state.windows.get_mut(key) else {
            return Ok(());
        };
        let slot = if w.sub.dock.panes.contains_key(&self.slot) {
            self.slot
        } else {
            w.sub.dock.active_pane
        };
        let tab = PaneTab::Document(id);
        if w.sub
            .dock
            .panes
            .get(&slot)
            .is_some_and(|p| p.contains(&tab))
        {
            // A surviving pane has its own newer caret. Never rewind it.
            activate_pane_tab(state, key, slot, &tab, tx);
            return Ok(());
        }
        w.focus_dock_slot(&mut state.workspace, &mut state.app.save_flow, slot, tx);
        let in_window = w.pane.tabs().contains(id);
        finish_attaching_markdown_doc(state, key, id, path, false, in_window, false, false, tx)?;
        apply_restored_text_position(state, key, slot, id, self.position);
        state.with_window_mut(key, |w| {
            restore_shown_pane_scroll(w, slot, tx);
        });
        Ok(())
    }
}

pub(in crate::workbench_host) fn reopen_closed_tab(
    state: &mut WorkbenchState,
    key: &str,
    tx: &mut Tx,
) {
    let Some(w) = state.windows.get_mut(key) else {
        return;
    };
    let closed = w.sub.dock.closed.pop_usable(|c| {
        state
            .workspace
            .resolve(&c.tab.path)
            .is_ok_and(|path| state.workspace.absolute(&path).is_file())
    });
    let Some(closed) = closed else {
        state.toast_info(key, crate::i18n::tr("command_palette.no_closed_tabs"), tx);
        return;
    };
    w.sub.begin_navigation();
    if let Err(err) = reopen(state, key, closed, tx) {
        state.toast_error(key, err.to_string(), tx);
    }
}

fn reopen(
    state: &mut WorkbenchState,
    key: &str,
    closed: ClosedTab,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let path = state.workspace.resolve(&closed.tab.path)?;
    let slot = closed.pane;
    if let ViewPosition::Text(position) = closed.tab.view {
        let request = ReopenText { slot, position };
        let id = match state.workspace.begin_open(&path)? {
            OpenStart::Ready(id) => id,
            OpenStart::Load(staged) => {
                if staged.byte_len() >= STAGED_OPEN_THRESHOLD_BYTES
                    || (!state.isolated && !rune::is_headless())
                {
                    state.with_window_mut(key, |w| {
                        w.sub.stage_document(staged, false, false, false);
                        if let Some(open) = &mut w.sub.pending_open {
                            open.reopen = Some(request);
                        }
                    });
                    return Ok(());
                }
                state.workspace.finish_open(staged.load()?)?
            }
        };
        return request.attach(state, key, id, &path, tx);
    }
    let Some(w) = state.windows.get_mut(key) else {
        return Ok(());
    };
    w.focus_dock_slot(&mut state.workspace, &mut state.app.save_flow, slot, tx);
    let destination = w.sub.dock.active_pane;
    let tab = match &closed.tab.view {
        ViewPosition::Pdf(_) => PaneTab::Pdf(path.clone()),
        _ => PaneTab::Resource(path.clone()),
    };
    if w.sub.dock.active().is_some_and(|p| p.contains(&tab)) {
        activate_pane_tab(state, key, destination, &tab, tx);
        return Ok(());
    }
    open_workspace_path_inner(state, key, path.as_str(), false, false, false, true, tx)?;
    if let Some(w) = state.windows.get_mut(key) {
        restore_viewer(w, destination, &path, &closed.tab.view, tx);
    }
    Ok(())
}

pub(super) fn restore_viewer(
    w: &mut crate::state::WindowState,
    slot: PaneSlotId,
    path: &WorkspacePath,
    position: &ViewPosition,
    tx: &mut Tx,
) {
    match position {
        ViewPosition::Pdf(pos) => {
            if let Some(pdf) = w.sub.pdf_tab_mut(slot, path) {
                let mode = match pos.zoom {
                    PdfZoom::FitWidth => PdfZoomMode::FitWidth,
                    PdfZoom::FitPage => PdfZoomMode::FitPage,
                    PdfZoom::Scale(s) => PdfZoomMode::custom(s),
                };
                pdf.set_zoom(mode, Some(tx));
                let _ = pdf.jump_to_page_tx(pos.page.max(1) as usize, tx);
            }
        }
        ViewPosition::Resource(pos) => {
            if let Some(ms) = pos.position_ms()
                && let Some(res) = w.sub.resource_tab_mut(slot, path)
            {
                res.seek_to_secs(ms as f64 / 1000., true);
            }
        }
        ViewPosition::Text(_) => {}
    }
}

#[cfg(test)]
mod tests;
