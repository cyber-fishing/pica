//! Host-level heading section fold & line-level bookmark orchestration:
//! - Automatic unfolding of enclosing folded headings/callouts/`<details>`/`:::fold`/`:::proof`
//!   when jumping via Outline, Bookmarks, or `pica open #anchor`
//! - `ToggleSectionFold` shortcut (`Mod+Alt+/`)
//! - Line bookmark CRUD (`.pica-meta` sidecar in Workspace mode; zero-disk ephemeral fallback
//!   in Single-File / Quick Note / isolated runs), jump-back with history push, and Next/Prev stepping.

use pica_buffer::{BufferOffset, TextSource as _};
use pica_workspace::{
    DocumentId, FoldBlockKind, ResolvedBookmark, build_line_bookmark_record, resolve_bookmarks,
    sha1_hex,
};
use rune::Tx;

use crate::bookmarks::{BookmarkUiAction, BookmarksPopoverState, step_bookmark_target};
use crate::section_fold::{enclosing_foldable_section, scan_heading_sections};
use crate::sidecar_host::SidecarDocRef;
use crate::state::{WindowHost as _, WindowState, WorkbenchState};

use super::navigation::record_current_nav_place;

/// Returns live drift-relocated bookmarks for `doc_id` from `.pica-meta` sidecar
/// in Workspace mode, falling back to window-local ephemeral bookmarks in
/// Single-File / Quick-Note / isolated sessions.
#[must_use]
pub(crate) fn resolved_bookmarks_for_doc(
    window: &WindowState,
    doc_id: DocumentId,
    doc: &pica_editor::DocumentSession,
) -> Vec<ResolvedBookmark> {
    if let Some(sidecar) = window.sub.sidecar.for_document(doc_id) {
        return sidecar.bookmarks.clone();
    }
    window
        .sub
        .ephemeral_bookmarks
        .get(&doc_id)
        .map_or_else(Vec::new, |records| resolve_bookmarks(records, doc.text()))
}

/// Unfolds any collapsed heading section, callout, `<details>`, or custom
/// `:::fold`/`:::proof` block enclosing `target` so explicit jumps (Outline,
/// Bookmark, `pica open #L42`) always land on visible content.
pub(crate) fn unfold_enclosing_at_offset(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    target: BufferOffset,
) {
    let is_workspace = state.is_workspace_session(window_key);
    let Some(ctx) = state.window_ctx(window_key) else {
        return;
    };
    let Some(doc) = ctx.workspace.document(doc_id) else {
        return;
    };
    let target_off = target.get();

    // 1. Enclosing heading sections whose body strictly contains `target`.
    let sections = scan_heading_sections(doc.syntax(), doc.text());
    let mut heading_keys_to_unfold: Vec<String> = Vec::new();
    for sec in &sections {
        if !sec.is_foldable() {
            continue;
        }
        if target_off >= sec.body_byte_range.start && target_off < sec.body_byte_range.end {
            let hr = BufferOffset::new(sec.heading_byte_range.start)
                ..BufferOffset::new(sec.heading_byte_range.end);
            let sidecar_lk = ctx
                .window
                .sub
                .sidecar
                .for_document(doc_id)
                .and_then(|s| s.fold_for_range(&hr, &[FoldBlockKind::HeadingSection]));
            let persisted = sidecar_lk
                .and_then(|lk| lk.presentation)
                .and_then(|p| p.folded);
            let toggled = ctx
                .window
                .sub
                .toggled_heading_sections
                .contains(&(doc_id, sec.heading_block_index));
            let is_collapsed = persisted.unwrap_or(sec.default_collapsed ^ toggled);
            if is_collapsed {
                if is_workspace && let Some(lk) = sidecar_lk {
                    heading_keys_to_unfold.push(lk.fold_key.to_owned());
                } else if sec.default_collapsed {
                    ctx.window
                        .sub
                        .toggled_heading_sections
                        .insert((doc_id, sec.heading_block_index));
                } else {
                    ctx.window
                        .sub
                        .toggled_heading_sections
                        .remove(&(doc_id, sec.heading_block_index));
                }
            }
        }
    }

    // 2. Enclosing `<details>` blocks.
    let details = crate::view::scan_html_details_blocks(doc.syntax(), doc.text());
    for d in &details {
        if target_off >= d.byte_range.start && target_off < d.byte_range.end {
            let toggled = ctx
                .window
                .sub
                .toggled_details_blocks
                .contains(&(doc_id, d.start_block_index));
            if !(d.default_open ^ toggled) {
                if d.default_open {
                    ctx.window
                        .sub
                        .toggled_details_blocks
                        .remove(&(doc_id, d.start_block_index));
                } else {
                    ctx.window
                        .sub
                        .toggled_details_blocks
                        .insert((doc_id, d.start_block_index));
                }
            }
        }
    }

    // 3. Enclosing custom `:::fold` / `:::proof` blocks.
    let applied = ctx.window.settings_panel.applied_settings();
    let effective = crate::custom_syntax::effective_custom_syntax(
        &applied.custom_syntax,
        &ctx.window.sub.workspace_custom_syntax,
    );
    let compiled = pica_markdown::CompiledSyntaxRules::compile(&effective);
    for cb in compiled.scan_blocks(doc.syntax(), doc.text()) {
        if target_off >= cb.byte_range.start && target_off < cb.byte_range.end {
            let default_collapsed = cb.effective_rule.collapsible.unwrap_or(false)
                && cb.effective_rule.default_collapsed.unwrap_or(false);
            let r = BufferOffset::new(cb.byte_range.start)..BufferOffset::new(cb.byte_range.end);
            let sidecar_lk = ctx.window.sub.sidecar.for_document(doc_id).and_then(|s| {
                s.fold_for_range(
                    &r,
                    &[
                        FoldBlockKind::CustomFold,
                        FoldBlockKind::CustomCard,
                        FoldBlockKind::CustomBlock,
                    ],
                )
            });
            let persisted = sidecar_lk
                .and_then(|lk| lk.presentation)
                .and_then(|p| p.folded);
            let toggled = ctx
                .window
                .sub
                .toggled_custom_blocks
                .contains(&(doc_id, cb.start_block_index));
            if persisted.unwrap_or(default_collapsed ^ toggled) {
                if is_workspace && let Some(lk) = sidecar_lk {
                    heading_keys_to_unfold.push(lk.fold_key.to_owned());
                } else if default_collapsed {
                    ctx.window
                        .sub
                        .toggled_custom_blocks
                        .insert((doc_id, cb.start_block_index));
                } else {
                    ctx.window
                        .sub
                        .toggled_custom_blocks
                        .remove(&(doc_id, cb.start_block_index));
                }
            }
        }
    }

    if !heading_keys_to_unfold.is_empty()
        && let Some(path) = ctx.workspace.document_path(doc_id)
    {
        let sidecar_ref = SidecarDocRef {
            doc_id,
            doc_rel: path.as_str(),
            doc,
        };
        for key in heading_keys_to_unfold {
            let _ = ctx
                .window
                .sub
                .sidecar
                .set_block_overlay(sidecar_ref, &key, None, Some(false));
        }
    }
}

/// Toggles collapse/expand on the innermost foldable heading section enclosing the caret.
pub(crate) fn toggle_current_section_fold(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let is_workspace = state.is_workspace_session(window_key);
    let plan = state.with_window_ctx(window_key, |ctx| {
        let doc_id = ctx.window.active_document_id()?;
        let pane_id = ctx.window.active_pane_id(doc_id)?;
        let doc = ctx.workspace.document(doc_id)?;
        let pane = doc.pane(pane_id)?;
        if !pane.projection().is_rendered() {
            return None;
        }
        let caret = pane.selections().primary().head;
        let sections = scan_heading_sections(doc.syntax(), doc.text());
        let sec = enclosing_foldable_section(&sections, caret.get())?;
        let hr = BufferOffset::new(sec.heading_byte_range.start)
            ..BufferOffset::new(sec.heading_byte_range.end);
        let sidecar_lk = ctx
            .window
            .sub
            .sidecar
            .for_document(doc_id)
            .and_then(|s| s.fold_for_range(&hr, &[FoldBlockKind::HeadingSection]));
        let persisted = sidecar_lk
            .and_then(|lk| lk.presentation)
            .and_then(|p| p.folded);
        let toggled = ctx
            .window
            .sub
            .toggled_heading_sections
            .contains(&(doc_id, sec.heading_block_index));
        let currently_collapsed = persisted.unwrap_or(sec.default_collapsed ^ toggled);
        let next_collapsed = !currently_collapsed;
        let heading_end_raw = doc
            .text()
            .slice(hr.clone())
            .trim_end_matches(['\r', '\n'])
            .len();
        let heading_end = BufferOffset::new(sec.heading_byte_range.start + heading_end_raw);
        let body_range = BufferOffset::new(sec.body_byte_range.start)
            ..BufferOffset::new(sec.body_byte_range.end);
        let fold_key = sidecar_lk.map(|lk| lk.fold_key.to_owned());
        Some((
            doc_id,
            sec.heading_block_index,
            next_collapsed,
            body_range,
            heading_end,
            fold_key,
        ))
    });
    let Some(Some((doc_id, blk_idx, next_collapsed, body_range, heading_end, fold_key))) = plan
    else {
        return;
    };
    if next_collapsed && !body_range.is_empty() {
        let _ = state.route(window_key, |w| {
            let inside = w.document_and_pane(doc_id).is_some_and(|(_, pane)| {
                let sel = pane.selections().primary();
                let r = sel.range();
                (sel.head >= body_range.start && sel.head < body_range.end)
                    || (!r.is_empty() && r.start < body_range.end && r.end > body_range.start)
            });
            if inside {
                w.select_buffer_range(heading_end..heading_end, false);
            }
        });
    }
    if is_workspace && let Some(key) = fold_key.as_deref() {
        state.with_window_ctx(window_key, |ctx| {
            if let (Some(path), Some(doc)) = (
                ctx.workspace.document_path(doc_id),
                ctx.workspace.document(doc_id),
            ) {
                let _ = ctx.window.sub.sidecar.set_block_overlay(
                    SidecarDocRef {
                        doc_id,
                        doc_rel: path.as_str(),
                        doc,
                    },
                    key,
                    None,
                    Some(next_collapsed),
                );
            }
        });
    } else if let Some(w) = state.windows.get_mut(window_key) {
        let pair = (doc_id, blk_idx);
        if !w.sub.toggled_heading_sections.remove(&pair) {
            w.sub.toggled_heading_sections.insert(pair);
        }
    }
    tx.instant();
}

/// Toggles a line bookmark at the active caret line (or explicit 1-based `line`).
pub(crate) fn toggle_line_bookmark(
    state: &mut WorkbenchState,
    window_key: &str,
    explicit_line: Option<usize>,
    tx: &mut Tx,
) {
    let is_workspace = state.is_workspace_session(window_key);
    let outcome = state.with_window_ctx(window_key, |ctx| {
        let doc_id = ctx.window.active_document_id()?;
        let pane_id = ctx.window.active_pane_id(doc_id)?;
        let doc = ctx.workspace.document(doc_id)?;
        let pane = doc.pane(pane_id)?;
        let target_line = explicit_line.unwrap_or_else(|| {
            let caret = pane.selections().primary().head;
            doc.text().offset_to_point(caret).row as usize + 1
        });
        let existing = resolved_bookmarks_for_doc(ctx.window, doc_id, doc);
        let matching_ids: Vec<String> = existing
            .iter()
            .filter(|b| b.line == target_line)
            .map(|b| b.record.id.clone())
            .collect();
        let use_sidecar = is_workspace && ctx.window.sub.sidecar.for_document(doc_id).is_some();

        if !matching_ids.is_empty() {
            if use_sidecar && let Some(path) = ctx.workspace.document_path(doc_id) {
                let target = SidecarDocRef {
                    doc_id,
                    doc_rel: path.as_str(),
                    doc,
                };
                for id in &matching_ids {
                    let _ = ctx.window.sub.sidecar.delete_bookmark(target, id);
                }
            } else if let Some(list) = ctx.window.sub.ephemeral_bookmarks.get_mut(&doc_id) {
                list.retain(|b| !matching_ids.iter().any(|id| id == &b.id));
            }
            if ctx
                .window
                .sub
                .last_bookmark_id
                .get(&doc_id)
                .is_some_and(|last| matching_ids.iter().any(|id| id == last))
            {
                ctx.window.sub.last_bookmark_id.remove(&doc_id);
            }
            return Some((false, target_line));
        }

        let now_ms = pica_workspace::sidecar::now_unix_ms();
        let seed = format!("{doc_id:?}:{target_line}:{now_ms}");
        let id = format!("bm-{}", &sha1_hex(seed.as_bytes())[..12]);
        let record = build_line_bookmark_record(id.clone(), target_line, doc.text(), now_ms);
        if use_sidecar && let Some(path) = ctx.workspace.document_path(doc_id) {
            let target = SidecarDocRef {
                doc_id,
                doc_rel: path.as_str(),
                doc,
            };
            let _ = ctx.window.sub.sidecar.set_bookmark(target, record);
        } else {
            ctx.window
                .sub
                .ephemeral_bookmarks
                .entry(doc_id)
                .or_default()
                .push(record);
        }
        ctx.window.sub.last_bookmark_id.insert(doc_id, id);
        Some((true, target_line))
    });

    if let Some(Some((added, line))) = outcome {
        let msg = if added {
            crate::i18n::tr_fmt!("bookmarks.added_toast", line => line)
        } else {
            crate::i18n::tr_fmt!("bookmarks.removed_toast", line => line)
        };
        state.toast_info(window_key, msg, tx);
    }
}

/// Jumps to the bookmark matching `bookmark_id` (or `fallback_line`), pushing
/// current caret position to dock history and unfolding any enclosing sections.
pub(crate) fn jump_to_bookmark(
    state: &mut WorkbenchState,
    window_key: &str,
    bookmark_id: Option<&str>,
    fallback_line: usize,
    tx: &mut Tx,
) {
    record_current_nav_place(state, window_key);
    let resolved = state.with_window_ctx(window_key, |ctx| {
        let doc_id = ctx.window.active_document_id()?;
        let doc = ctx.workspace.document(doc_id)?;
        let list = resolved_bookmarks_for_doc(ctx.window, doc_id, doc);
        let found = bookmark_id
            .and_then(|id| list.iter().find(|b| b.record.id == id))
            .or_else(|| list.iter().find(|b| b.line == fallback_line));
        let (target_line, target_off, active_id) = match found {
            Some(bm) => (
                bm.line,
                BufferOffset::new(bm.byte_offset.min(doc.text().len())),
                Some(bm.record.id.clone()),
            ),
            None => {
                let row = fallback_line
                    .saturating_sub(1)
                    .min(doc.text().line_count().saturating_sub(1));
                let off = u32::try_from(row)
                    .ok()
                    .and_then(|r| doc.text().line_range(r))
                    .map_or(BufferOffset::ZERO, |r| r.start);
                (row + 1, off, None)
            }
        };
        let line_range = u32::try_from(target_line.saturating_sub(1))
            .ok()
            .and_then(|r| doc.text().line_range(r))
            .unwrap_or(target_off..target_off);
        Some((doc_id, target_off, line_range, active_id))
    });
    let Some(Some((doc_id, target_off, line_range, active_id))) = resolved else {
        return;
    };
    unfold_enclosing_at_offset(state, window_key, doc_id, target_off);
    state.route(window_key, |w| {
        w.window.sub.bookmarks_popover = None;
        if let Some(id) = active_id {
            w.window.sub.last_bookmark_id.insert(doc_id, id);
        }
        w.select_buffer_range(target_off..target_off, false);
        if !w.window.sub.navigating_history
            && let Some(path) = w.workspace.document_path(doc_id)
        {
            w.window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Document {
                    path: path.as_str().to_owned(),
                    offset: target_off.get(),
                });
        }
    });
    if let Some(doc) = state.workspace.document_mut(doc_id)
        && let Some(window) = state.windows.get_mut(window_key)
    {
        window.sub.agent_decorations.add_ranges_for_doc(
            Some(doc_id),
            doc,
            "bookmark-jump",
            [line_range],
        );
    }
    tx.wake_at(tx.clock() + 5.05);
    crate::view::scroll_to_caret_center_always(state, window_key, tx);
    tx.focus(state.active_editor_key(window_key), false);
}

/// Steps to the next (`forward == true`) or previous (`forward == false`) bookmark
/// in the active document, wrapping around so a single bookmark acts as 1-key jump-back.
pub(crate) fn step_bookmark(
    state: &mut WorkbenchState,
    window_key: &str,
    forward: bool,
    tx: &mut Tx,
) {
    let target = state.with_window_ctx(window_key, |ctx| {
        let doc_id = ctx.window.active_document_id()?;
        let pane_id = ctx.window.active_pane_id(doc_id)?;
        let doc = ctx.workspace.document(doc_id)?;
        let pane = doc.pane(pane_id)?;
        let cur_line = doc
            .text()
            .offset_to_point(pane.selections().primary().head)
            .row as usize
            + 1;
        let list = resolved_bookmarks_for_doc(ctx.window, doc_id, doc);
        step_bookmark_target(&list, cur_line, forward).map(|bm| (bm.record.id.clone(), bm.line))
    });
    match target {
        Some(Some((id, line))) => jump_to_bookmark(state, window_key, Some(&id), line, tx),
        _ => state.toast_info(window_key, crate::i18n::tr("bookmarks.empty_title"), tx),
    }
}

/// Toggles the anchored Bookmarks popover at `anchor_key`.
pub(crate) fn toggle_bookmarks_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    anchor_key: Option<&str>,
) {
    state.with_window_mut(window_key, |w| {
        if w.active_document_id().is_none() {
            w.sub.bookmarks_popover = None;
            return;
        }
        let target_anchor = anchor_key.map_or_else(
            || format!("{}location-bookmarks-btn", w.active_pane_key_prefix()),
            str::to_owned,
        );
        if w.sub
            .bookmarks_popover
            .as_ref()
            .is_some_and(|p| p.anchor_key == target_anchor)
        {
            w.sub.bookmarks_popover = None;
        } else {
            w.sub.close_transient_popovers();
            w.sub.bookmarks_popover = Some(BookmarksPopoverState {
                anchor_key: target_anchor,
                selected: 0,
            });
        }
    });
}

/// Dispatches any [`BookmarkUiAction`] emitted from the Bookmarks popover or Outline strip.
pub(crate) fn dispatch_bookmark_ui_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: BookmarkUiAction,
    tx: &mut Tx,
) {
    match action {
        BookmarkUiAction::Jump { id, line } => {
            jump_to_bookmark(state, window_key, Some(&id), line, tx);
        }
        BookmarkUiAction::ToggleCurrentLine => {
            toggle_line_bookmark(state, window_key, None, tx);
        }
        BookmarkUiAction::Remove(id) => {
            let is_workspace = state.is_workspace_session(window_key);
            state.with_window_ctx(window_key, |ctx| {
                let Some(doc_id) = ctx.window.active_document_id() else {
                    return;
                };
                let use_sidecar =
                    is_workspace && ctx.window.sub.sidecar.for_document(doc_id).is_some();
                if use_sidecar
                    && let (Some(path), Some(doc)) = (
                        ctx.workspace.document_path(doc_id),
                        ctx.workspace.document(doc_id),
                    )
                {
                    let _ = ctx.window.sub.sidecar.delete_bookmark(
                        SidecarDocRef {
                            doc_id,
                            doc_rel: path.as_str(),
                            doc,
                        },
                        &id,
                    );
                } else if let Some(list) = ctx.window.sub.ephemeral_bookmarks.get_mut(&doc_id) {
                    list.retain(|b| b.id != id);
                }
                if ctx
                    .window
                    .sub
                    .last_bookmark_id
                    .get(&doc_id)
                    .is_some_and(|last| last == &id)
                {
                    ctx.window.sub.last_bookmark_id.remove(&doc_id);
                }
            });
        }
        BookmarkUiAction::ClearAll => {
            let is_workspace = state.is_workspace_session(window_key);
            state.with_window_ctx(window_key, |ctx| {
                let Some(doc_id) = ctx.window.active_document_id() else {
                    return;
                };
                let use_sidecar =
                    is_workspace && ctx.window.sub.sidecar.for_document(doc_id).is_some();
                if use_sidecar
                    && let (Some(path), Some(doc)) = (
                        ctx.workspace.document_path(doc_id),
                        ctx.workspace.document(doc_id),
                    )
                {
                    let _ = ctx.window.sub.sidecar.clear_bookmarks(SidecarDocRef {
                        doc_id,
                        doc_rel: path.as_str(),
                        doc,
                    });
                } else {
                    ctx.window.sub.ephemeral_bookmarks.remove(&doc_id);
                }
                ctx.window.sub.last_bookmark_id.remove(&doc_id);
            });
        }
        BookmarkUiAction::Dismiss => {
            state.with_window_mut(window_key, |w| {
                w.sub.bookmarks_popover = None;
            });
        }
    }
}
