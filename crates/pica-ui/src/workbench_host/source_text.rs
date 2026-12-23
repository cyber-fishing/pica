//! Loading a known text document and accepting a newly classified source tab.

use super::*;
use crate::dock::NavPlace;
use pica_editor::ProjectionPolicy;

/// Known text shares a single staged-open path and a single pane attachment
/// with Markdown. An existing document can also be dirty in another pane.
#[allow(clippy::too_many_arguments)]
pub(super) fn open_known_text(
    state: &mut WorkbenchState,
    key: &str,
    path: &WorkspacePath,
    preview: bool,
    prefer_async: bool,
    reuse_existing_pane: bool,
    restore_scroll: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let id = match state.workspace.begin_open(path)? {
        OpenStart::Ready(id) => id,
        OpenStart::Load(staged) => {
            if staged.byte_len() >= STAGED_OPEN_THRESHOLD_BYTES || prefer_async {
                state.with_window_mut(key, |w| {
                    w.sub
                        .stage_document(staged, preview, reuse_existing_pane, restore_scroll);
                });
                return Ok(());
            }
            state.workspace.finish_open(staged.load()?)?
        }
    };
    let attached = state
        .windows
        .get(key)
        .is_some_and(|w| w.pane.tabs().contains(id));
    finish_attaching_markdown_doc(
        state,
        key,
        id,
        path,
        preview,
        attached,
        reuse_existing_pane,
        restore_scroll,
        tx,
    )
}

/// A history entry remembers a document, including source files whose
/// extension would otherwise open an asynchronous resource placeholder.
pub(super) fn revisit(
    state: &mut WorkbenchState,
    key: &str,
    relative: &str,
    offset: usize,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let target = state.workspace.resolve(relative)?;
    let already_active_doc = state
        .windows
        .get(key)
        .and_then(|w| w.active_document_id())
        .and_then(|id| state.workspace.document_path(id))
        .is_some_and(|p| p == &target);
    let has_saved_scroll = !already_active_doc
        && state
            .workspace
            .open_documents()
            .find(|(_, p)| *p == &target)
            .and_then(|(id, _)| {
                let w = state.windows.get(key)?;
                let slot = w
                    .sub
                    .dock
                    .pane_containing(&PaneTab::Document(id))
                    .unwrap_or(w.sub.dock.active_pane);
                w.sub
                    .saved_doc_scroll_anchors
                    .contains_key(&(slot, id))
                    .then_some(true)
            })
            .unwrap_or(false);
    state.with_window_mut(key, |w| w.sub.begin_navigation());
    let prefer_async = !target.is_markdown() && !state.isolated && !rune::is_headless();
    open_known_text(
        state,
        key,
        &target,
        false,
        prefer_async,
        true,
        has_saved_scroll,
        tx,
    )?;
    pending_open::after_document_open(state, key, target, tx, move |state, key, tx| {
        if let Some(doc_id) = state.windows.get(key).and_then(|w| w.active_document_id()) {
            super::unfold_enclosing_at_offset(
                state,
                key,
                doc_id,
                pica_buffer::BufferOffset::new(offset),
            );
        }
        state.route(key, |w| {
            if let Some(doc) = w.active_document().and_then(|id| w.workspace.document(id)) {
                let pos = crate::editor_motion::snap_to_grapheme(
                    doc.text(),
                    pica_buffer::BufferOffset::new(offset.min(doc.text().len())),
                );
                w.select_buffer_range(pos..pos, false);
            }
        });
        if !has_saved_scroll {
            crate::view::scroll_to_caret_center_always(state, key, tx);
        }
    });
    Ok(())
}

/// The classifier already read and parsed this text. The user may meanwhile
/// have moved the tab, split it, switched to another document or closed it.
/// Convert only surviving handles. Never let a late result start navigation.
pub(super) fn accept_classification(
    state: &mut WorkbenchState,
    key: &str,
    path: &WorkspacePath,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let Some(window) = state.windows.get_mut(key) else {
        return Ok(());
    };
    let loaded = window
        .sub
        .resource_tabs
        .iter_mut()
        .filter(|((_, p), _)| p == path)
        .find_map(|(_, tab)| tab.take_classified_text());
    let Some(loaded) = loaded else {
        return Ok(());
    };
    let resource = PaneTab::Resource(path.clone());
    let slots: Vec<_> = window
        .sub
        .dock
        .panes
        .iter()
        .filter_map(|(&slot, pane)| pane.contains(&resource).then_some(slot))
        .collect();
    if slots.is_empty() {
        window.sub.resource_tabs.retain(|(_, p), _| p != path);
        return Ok(());
    }
    let focused = window.sub.dock.active_tab() == Some(&resource)
        && matches!(&window.sub.active_surface, ActiveSurface::Resource(active) if active == path);
    let slot = window.sub.dock.active_pane;
    // finish_open rechecks file identity and the disk fingerprint and reuses
    // any live document another window opened during classification.
    let id = state.workspace.finish_open(loaded)?;
    let previous = window.pane.tabs().active();
    let mut first = if window.pane.pane(id).is_none() {
        window.pane.attach_open_document(&mut state.workspace, id)?;
        window.pane.pane(id)
    } else {
        None
    };
    let doc = state
        .workspace
        .document_mut(id)
        .ok_or(pica_workspace::WorkspaceError::UnknownDocument(id))?;
    for slot in slots {
        let Some(pane) = window.sub.dock.panes.get_mut(&slot) else {
            continue;
        };
        if let std::collections::btree_map::Entry::Vacant(entry) = pane.editor_panes.entry(id) {
            let pid = first.take().unwrap_or_else(|| doc.attach_pane());
            if let Some(editor) = doc.pane_mut(pid) {
                editor.set_projection(ProjectionPolicy::RawSource);
            }
            entry.insert(pid);
            pane.projections.insert(id, ProjectionPolicy::RawSource);
        }
        pane.accept_source(path, id);
    }
    if !focused && let Some(prev) = previous {
        window.pane.activate(prev);
    }
    window.sub.resource_tabs.retain(|(_, p), _| p != path);
    window.sub.dock.history.edit_places(|place| {
        if matches!(place, NavPlace::Resource {path: name} if name == path.as_str()) {
            *place = NavPlace::Document {
                path: path.as_str().to_owned(),
                offset: 0,
            };
        }
    });
    window.sub.files_panel.sync_open_documents(&state.workspace);
    if focused {
        window.sub.active_surface = ActiveSurface::Document;
        window
            .sub
            .files_panel
            .follow_active(Some(path), &state.workspace);
        window.sub.sync_visibility(&mut state.workspace);
        state.route(key, |w| w.activate(id));
        restore_incoming_doc_scroll(state, key, slot, id, tx);
        tx.focus(state.active_editor_key(key), false);
    }
    mark_session_dirty(state, key);
    Ok(())
}
