//! Comments belong to the active Markdown document, independently of editor focus.

use pica_buffer::TextSource as _;
use rune::Tx;

use crate::state::{WindowHost as _, WorkbenchState};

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
        }
    });
}

fn resume_comment_draft(state: &mut WorkbenchState, key: &str, tx: &mut Tx) -> bool {
    let Some(input) = state
        .with_window(key, |w| w.sub.comments_panel.writing())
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
    use crate::comments_panel::CommentPanelAction;
    use crate::sidecar_host::{SidecarDocRef, default_comment_author};

    if matches!(
        action,
        CommentPanelAction::SubmitNewComment
            | CommentPanelAction::SubmitReply(_)
            | CommentPanelAction::DeleteThread(_)
            | CommentPanelAction::ToggleStatus { .. }
    ) && !state
        .with_window(window_key, |w| {
            w.active_document_id()
                .and_then(|id| w.sub.sidecar.for_document(id))
                .is_some_and(|a| a.comments_error.is_none())
        })
        .unwrap_or(false)
    {
        state.toast_error(window_key, crate::i18n::tr("comments.load_error"), tx);
        return;
    }
    match action {
        CommentPanelAction::StartNewFromSelection => {
            start_new_comment_from_selection(state, window_key, tx);
        }
        CommentPanelAction::CancelComposer => {
            state.with_window_mut(window_key, |w| w.sub.comments_panel.close_composer());
            tx.focus(state.active_editor_key(window_key), false);
        }
        CommentPanelAction::SetFilter(_) | CommentPanelAction::Page(_) => {
            state.with_window_mut(window_key, |w| {
                let panel = &mut w.sub.comments_panel;
                match action {
                    CommentPanelAction::SetFilter(filter) => {
                        panel.filter = filter;
                        panel.page = 0;
                    }
                    CommentPanelAction::Page(page) => panel.page = page,
                    _ => {}
                }
                if panel.replying_thread.is_some() && panel.writing().is_none() {
                    panel.close_reply();
                }
                panel.confirming_delete = None;
                panel.expanded_replies = None;
            });
            tx.scroll_to_instant("comments-scroll-list", 0., 0.);
        }
        CommentPanelAction::ToggleReplies(tid) => {
            state.with_window_mut(window_key, |w| {
                let expanded = &mut w.sub.comments_panel.expanded_replies;
                *expanded = (expanded.as_ref() != Some(&tid)).then_some(tid);
            });
        }
        CommentPanelAction::CopyDraft => {
            if let Some(Some(text)) = state.with_window(window_key, |w| {
                let panel = &w.sub.comments_panel;
                panel.writing()?;
                Some(if panel.composer_open {
                    panel.composer_body.text.clone()
                } else {
                    panel.reply_body.text.clone()
                })
            }) {
                tx.copy(text);
                state.toast_info(window_key, crate::i18n::tr("comments.draft_copied"), tx);
            }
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
            tx.focus(state.active_editor_key(window_key), false);
        }
        CommentPanelAction::JumpToThread(tid) => {
            let jump_range = state
                .with_window_mut(window_key, |w| {
                    w.sub.comments_panel.selected_thread = Some(tid.clone());
                    let id = w.active_document_id()?;
                    w.sub.sidecar.for_document(id).and_then(|active| {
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
                tx.focus(state.active_editor_key(window_key), false);
                crate::view::scroll_to_caret_smooth(state, window_key, tx);
            }
        }
        CommentPanelAction::Refresh => {
            if !state.is_workspace_session(window_key) {
                return;
            }
            let loaded = state
                .with_window_ctx(window_key, |ctx| {
                    let doc_id = ctx.window.active_document_id()?;
                    let doc_rel = ctx.workspace.document_path(doc_id)?.as_str();
                    let doc = ctx.workspace.document(doc_id)?;
                    ctx.window
                        .sub
                        .sidecar
                        .reload_now(SidecarDocRef {
                            doc_id,
                            doc_rel,
                            doc,
                        })
                        .ok()?;
                    ctx.window.sub.comments_panel.confirming_delete = None;
                    let active = ctx.window.sub.sidecar.for_document(doc_id)?;
                    active.comments_error.is_none().then_some(())
                })
                .flatten()
                .is_some();
            if loaded {
                state.toast_info(window_key, crate::i18n::tr("comments.refreshed"), tx);
            } else {
                state.toast_error(window_key, crate::i18n::tr("comments.load_error"), tx);
            }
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
                    if ctx.window.active_document_id() != Some(doc_id) {
                        return None;
                    }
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
                            if let Some(active) = ctx.window.sub.sidecar.for_document(doc_id) {
                                ctx.window
                                    .sub
                                    .comments_panel
                                    .reveal(&created.id, &active.resolved.comments);
                            }
                            tx.scroll_to_instant("comments-scroll-list", 0., 0.);
                            tx.scroll_into_view(format!("comment-thread-{}", created.id));
                            Some(Ok(()))
                        }
                        Err(e) => Some(Err(e.to_string())),
                    }
                })
                .flatten();
            match outcome {
                Some(Ok(())) => {
                    tx.focus(state.active_editor_key(window_key), false);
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
                    if body.is_empty()
                        || ctx.window.sub.comments_panel.replying_thread.as_deref()
                            != Some(tid.as_str())
                    {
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
                            if let Some(active) = ctx.window.sub.sidecar.for_document(doc_id) {
                                ctx.window
                                    .sub
                                    .comments_panel
                                    .reveal(&tid, &active.resolved.comments);
                            }
                            tx.scroll_into_view(format!("comment-actions-{tid}"));
                            tx.focus(ctx.window.active_editor_key(), false);
                            None
                        }
                        Err(pica_workspace::SidecarError::NotFound { .. }) => {
                            Some(crate::i18n::tr("comments.reply_removed"))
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
            if state
                .with_window(window_key, |w| {
                    w.sub.comments_panel.replying_thread.as_deref() == Some(tid.as_str())
                })
                .unwrap_or(false)
            {
                return;
            }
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
            tx.focus(state.active_editor_key(window_key), false);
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
