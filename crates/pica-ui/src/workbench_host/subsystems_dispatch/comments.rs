//! Comments belong to the active Markdown document, independently of editor focus.
use super::*;
use pica_buffer::TextSource as _;

/// Toggles the right-dock W3C Comments sidebar (switching from Outline to Comments if needed).
pub(crate) fn toggle_comments_inspector(
    state: &mut WorkbenchState,
    window_key: &str,
    _tx: &mut Tx,
) {
    state.with_window_mut(window_key, |w| {
        let showing_comments = w.outline_inspector_open
            && w.right_inspector_tab == crate::state::RightInspectorTab::Comments;
        if showing_comments {
            w.outline_inspector_open = false;
        } else {
            crate::workbench_chrome::actions::show(w, crate::state::RightInspectorTab::Comments);
            if w.sub.session_mode.is_workspace() {
                w.sub.sidecar.mark_disk_dirty();
            }
        }
    });
}

fn resume_comment_draft(state: &mut WorkbenchState, key: &str, tx: &mut Tx) -> bool {
    let Some(input) = state
        .with_window_mut(key, |w| {
            let comments = &mut w.sub.comments_panel;
            let input = comments.writing()?;
            if comments.replying_thread.is_some() {
                comments.filter = crate::comments_panel::CommentFilter::All;
            }
            Some(input)
        })
        .flatten()
    else {
        return false;
    };
    tx.focus_when_shown(input, false);
    tx.scroll_into_view(input);
    state.toast_info(key, crate::i18n::tr("comments.draft_pending"), tx);
    true
}

/// Opens the Comments sidebar and captures a W3C `TextQuoteSelector` from the current
/// editor selection (or current line when the caret is collapsed), strictly without
/// touching disk or creating sidecar directories outside Workspace mode.
pub(crate) fn start_new_comment_from_selection(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    state.with_window_mut(window_key, |w| {
        crate::workbench_chrome::actions::show(w, crate::state::RightInspectorTab::Comments);
    });
    if !state.is_workspace_session(window_key) {
        return;
    }

    if resume_comment_draft(state, window_key, tx) {
        return;
    }
    let captured = state
        .with_window(window_key, |w| {
            let doc_id = w.active_document_id()?;
            let pane_id = w.active_pane_id(doc_id)?;
            let doc = state.workspace.document(doc_id)?;
            let pane = doc.pane(pane_id)?;
            let text = doc.text();
            let primary = pane.selections().primary();
            let mut range = primary.start()..primary.end();
            if range.is_empty() {
                let line = text.line_range(text.offset_to_point(range.start).row)?;
                let source = text.slice(line.clone());
                let start = line.start + (source.len() - source.trim_start().len());
                range = start..start + source.trim().len();
            }
            if range.is_empty() {
                return None;
            }
            let block_path = crate::sidecar_host::compute_block_path(doc, range.start);
            let selector = pica_workspace::TextQuoteSelector::from_rope(text, range, block_path)?;
            if selector.exact.trim().is_empty() {
                return None;
            }
            Some(crate::comments_panel::CapturedCommentAnchor { doc_id, selector })
        })
        .flatten();

    if let Some(anchor) = captured {
        state.with_window_mut(window_key, |w| {
            w.sub.comments_panel.open_composer(anchor);
        });
        tx.scroll_to_instant("comments-scroll-list", 0., 0.);
        tx.focus_when_shown(crate::comments_panel::COMMENTS_COMPOSER_INPUT_KEY, false);
    } else {
        state.toast_info(
            window_key,
            crate::i18n::tr("comments.no_selection_hint"),
            tx,
        );
    }
}

/// Dispatches all user interactions from the right-dock Comments sidebar.
pub(crate) fn dispatch_comment_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: crate::comments_panel::CommentPanelAction,
    tx: &mut Tx,
) {
    use crate::comments_panel::{CommentFilter, CommentPanelAction};
    use crate::sidecar_host::{SidecarDocRef, default_comment_author};

    match action {
        CommentPanelAction::StartNewFromSelection => {
            start_new_comment_from_selection(state, window_key, tx);
        }
        CommentPanelAction::CancelComposer => {
            state.with_window_mut(window_key, |w| w.sub.comments_panel.close_composer());
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        CommentPanelAction::SetFilter(filter) => {
            state.with_window_mut(window_key, |w| {
                w.sub.comments_panel.filter = filter;
                w.sub.comments_panel.confirming_delete = None;
            });
            tx.scroll_to_instant("comments-scroll-list", 0., 0.);
        }
        CommentPanelAction::SelectThread(tid) => {
            state.with_window_mut(window_key, |w| {
                w.sub.comments_panel.selected_thread = Some(tid);
            });
        }
        CommentPanelAction::StartReply(tid) => {
            if resume_comment_draft(state, window_key, tx) {
                return;
            }
            tx.scroll_into_view("comments-reply-input");
            state.with_window_mut(window_key, |w| w.sub.comments_panel.start_reply(tid));
            tx.focus_when_shown("comments-reply-input", false);
        }
        CommentPanelAction::CancelReply => {
            state.with_window_mut(window_key, |w| w.sub.comments_panel.close_reply());
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        CommentPanelAction::JumpToThread(tid) => {
            let jump_range = state
                .with_window_mut(window_key, |w| {
                    w.sub.comments_panel.selected_thread = Some(tid.clone());
                    w.sub.sidecar.active().and_then(|active| {
                        active
                            .resolved
                            .comments
                            .iter()
                            .find(|c| c.thread.id == tid)
                            .and_then(|c| c.anchor.range())
                            .map(|r| {
                                pica_buffer::BufferOffset::new(r.start)
                                    ..pica_buffer::BufferOffset::new(r.end)
                            })
                    })
                })
                .flatten();
            if let Some(buf_range) = jump_range {
                state.route(window_key, |w| {
                    w.select_buffer_range(buf_range, false);
                });
                tx.focus(crate::view::EDITOR_KEY, false);
                tx.scroll_into_view(crate::view::EDITOR_CARET);
            }
        }
        CommentPanelAction::Refresh => {
            if !state.is_workspace_session(window_key) {
                return;
            }
            let _ = state.with_window_ctx(window_key, |ctx| {
                if let Some(doc_id) = ctx.window.active_document_id()
                    && let Some(rel) = ctx
                        .workspace
                        .document_path(doc_id)
                        .map(|p| p.as_str().to_owned())
                    && let Some(doc) = ctx.workspace.document(doc_id)
                {
                    let _ = ctx.window.sub.sidecar.reload_now(SidecarDocRef {
                        doc_id,
                        doc_rel: &rel,
                        doc,
                    });
                }
            });
        }
        CommentPanelAction::SubmitNewComment => {
            if !state.is_workspace_session(window_key) {
                return;
            }
            let outcome = state
                .with_window_ctx(window_key, |ctx| {
                    let body = ctx
                        .window
                        .sub
                        .comments_panel
                        .composer_body
                        .text
                        .trim()
                        .to_owned();
                    if body.is_empty() {
                        return None;
                    }
                    let anchor = ctx.window.sub.comments_panel.composer_anchor.clone()?;
                    let doc_id = anchor.doc_id;
                    let rel = ctx.workspace.document_path(doc_id)?.as_str().to_owned();
                    let doc = ctx.workspace.document(doc_id)?;
                    let res = ctx.window.sub.sidecar.add_comment(
                        SidecarDocRef {
                            doc_id,
                            doc_rel: &rel,
                            doc,
                        },
                        pica_workspace::NewCommentInput {
                            id: None,
                            selector: anchor.selector,
                            author: default_comment_author(),
                            agent: None,
                            body,
                        },
                    );
                    match res {
                        Ok(created) => {
                            ctx.window.sub.comments_panel.close_composer();
                            ctx.window.sub.comments_panel.selected_thread = Some(created.id);
                            if ctx.window.sub.comments_panel.filter == CommentFilter::Resolved {
                                ctx.window.sub.comments_panel.filter = CommentFilter::Open;
                            }
                            Some(Ok(()))
                        }
                        Err(e) => Some(Err(e.to_string())),
                    }
                })
                .flatten();
            match outcome {
                Some(Ok(())) => {
                    tx.focus(crate::view::EDITOR_KEY, false);
                    state.toast_success(window_key, crate::i18n::tr("comments.added_toast"), tx);
                }
                Some(Err(err)) => state.toast_error(window_key, err, tx),
                None => {}
            }
        }
        CommentPanelAction::SubmitReply(tid) => {
            if !state.is_workspace_session(window_key) {
                return;
            }
            let err_opt = state
                .with_window_ctx(window_key, |ctx| {
                    let body = ctx
                        .window
                        .sub
                        .comments_panel
                        .reply_body
                        .text
                        .trim()
                        .to_owned();
                    if body.is_empty() {
                        return None;
                    }
                    let doc_id = ctx.window.active_document_id()?;
                    let rel = ctx.workspace.document_path(doc_id)?.as_str().to_owned();
                    let doc = ctx.workspace.document(doc_id)?;
                    match ctx.window.sub.sidecar.reply_comment(
                        SidecarDocRef {
                            doc_id,
                            doc_rel: &rel,
                            doc,
                        },
                        &tid,
                        pica_workspace::NewReplyInput {
                            id: None,
                            author: default_comment_author(),
                            agent: None,
                            body,
                        },
                    ) {
                        Ok(_) => {
                            ctx.window.sub.comments_panel.close_reply();
                            tx.focus(crate::view::EDITOR_KEY, false);
                            None
                        }
                        Err(e) => Some(e.to_string()),
                    }
                })
                .flatten();
            if let Some(err) = err_opt {
                state.toast_error(window_key, err, tx);
            }
        }
        CommentPanelAction::ToggleStatus {
            thread_id,
            resolved,
        } => {
            if !state.is_workspace_session(window_key) {
                return;
            }
            let status = if resolved {
                pica_workspace::CommentStatus::Resolved
            } else {
                pica_workspace::CommentStatus::Open
            };
            let err_opt = state
                .with_window_ctx(window_key, |ctx| {
                    let doc_id = ctx.window.active_document_id()?;
                    let rel = ctx.workspace.document_path(doc_id)?.as_str().to_owned();
                    let doc = ctx.workspace.document(doc_id)?;
                    ctx.window
                        .sub
                        .sidecar
                        .set_comment_status(
                            SidecarDocRef {
                                doc_id,
                                doc_rel: &rel,
                                doc,
                            },
                            &thread_id,
                            status,
                        )
                        .err()
                        .map(|e| e.to_string())
                })
                .flatten();
            if let Some(err) = err_opt {
                state.toast_error(window_key, err, tx);
            }
        }
        CommentPanelAction::AskDelete(tid) => {
            state.with_window_mut(window_key, |w| {
                w.sub.comments_panel.confirming_delete = Some(tid)
            });
            tx.focus_when_shown("comment-delete-cancel", false);
            tx.scroll_into_view("comment-delete-cancel");
        }
        CommentPanelAction::CancelDelete => {
            if let Some(Some(tid)) = state.with_window_mut(window_key, |w| {
                w.sub.comments_panel.confirming_delete.take()
            }) {
                tx.focus_when_shown(format!("comment-delete-btn-{tid}"), false);
            }
        }
        CommentPanelAction::DeleteThread(tid) => {
            let confirmed = state
                .with_window_mut(window_key, |w| {
                    w.sub.comments_panel.confirming_delete.take()
                })
                .flatten();
            if confirmed.as_ref() != Some(&tid) {
                return;
            }
            tx.focus(crate::view::EDITOR_KEY, false);
            if !state.is_workspace_session(window_key) {
                return;
            }
            let outcome = state
                .with_window_ctx(window_key, |ctx| {
                    let doc_id = ctx.window.active_document_id()?;
                    let rel = ctx.workspace.document_path(doc_id)?.as_str().to_owned();
                    let doc = ctx.workspace.document(doc_id)?;
                    match ctx.window.sub.sidecar.delete_comment(
                        SidecarDocRef {
                            doc_id,
                            doc_rel: &rel,
                            doc,
                        },
                        &tid,
                    ) {
                        Ok(()) => {
                            if ctx.window.sub.comments_panel.selected_thread.as_deref()
                                == Some(tid.as_str())
                            {
                                ctx.window.sub.comments_panel.selected_thread = None;
                            }
                            if ctx.window.sub.comments_panel.replying_thread.as_deref()
                                == Some(tid.as_str())
                            {
                                ctx.window.sub.comments_panel.close_reply();
                            }
                            Some(Ok(()))
                        }
                        Err(e) => Some(Err(e.to_string())),
                    }
                })
                .flatten();
            match outcome {
                Some(Ok(())) => {
                    state.toast_info(window_key, crate::i18n::tr("comments.deleted_toast"), tx);
                }
                Some(Err(err)) => state.toast_error(window_key, err, tx),
                None => {}
            }
        }
    }
}
