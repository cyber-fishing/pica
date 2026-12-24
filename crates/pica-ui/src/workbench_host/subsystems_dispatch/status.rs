//! Status and task center actions.

use pica_workbench::tasks::TaskKind;
use rune::Tx;

use super::media_and_startup::open_disk_comparison_for_active;
use super::panels::dispatch_feishu_command;
use crate::commands::CommandEffect;
use crate::dock::PaneTab;
use crate::feishu_panel::FeishuCommand;
use crate::menus::MenuCommand;
use crate::state::{WindowHost as _, WorkbenchState};
use crate::status_chrome::{ResultAction, StatusAction};
use crate::workbench_host::commands_nav::open_singleton_surface;
use crate::workbench_host::mode_dock::take_tracked_task;
use crate::workbench_host::{
    ActiveSurface, close_pane_tab_guarded, dispatch_command_effect, dispatch_menu_command,
    mark_session_dirty, open_statistics_section, open_workspace_path,
};

/// Dispatches an action emitted by [`crate::status_chrome::status_bar_view`].
pub(crate) fn dispatch_status_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: StatusAction,
    tx: &mut Tx,
) {
    match action {
        StatusAction::SaveActiveDocument => {
            crate::workbench_host::save_active_document_with_feedback(state, window_key, tx);
        }
        StatusAction::CompareConflict => {
            open_disk_comparison_for_active(state, window_key);
        }
        StatusAction::ToggleSidebar => {
            dispatch_command_effect(state, window_key, CommandEffect::ToggleSidebar, tx);
        }
        StatusAction::ShowProblems => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenProblems, tx);
        }
        StatusAction::ShowReview => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenReview, tx);
        }
        StatusAction::ToggleAgentReadOnly => {
            dispatch_command_effect(state, window_key, CommandEffect::ToggleAgentReadOnly, tx);
        }
        StatusAction::OpenStatistics => open_statistics_section(state, window_key, tx),
        StatusAction::SyncFeishu => {
            dispatch_feishu_command(state, window_key, FeishuCommand::Sync, None, tx);
        }
        StatusAction::OpenPdfGoToPage => {
            let goto_key = state
                .with_window_mut(window_key, |window| {
                    let pdf = window.sub.active_pdf_tab_mut()?;
                    pdf.open_goto(Some(tx));
                    Some(pdf.goto_input_key())
                })
                .flatten();
            if let Some(key) = goto_key {
                tx.focus(key, false);
            }
        }
        StatusAction::CyclePdfZoom => {
            let cycled = state
                .with_window_mut(window_key, |window| {
                    let Some(pdf) = window.sub.active_pdf_tab_mut() else {
                        return false;
                    };
                    pdf.cycle_zoom(Some(tx));
                    true
                })
                .unwrap_or(false);
            if cycled {
                mark_session_dirty(state, window_key);
            }
        }
        StatusAction::ToggleNotificationCenter => {
            if state
                .with_window(window_key, |w| w.sub.notifications.is_empty())
                .unwrap_or(false)
            {
                state.toast_info(window_key, crate::i18n::tr("status.notice_empty"), tx);
            } else {
                state.with_window_ctx(window_key, |ctx| {
                    let was_open = ctx.window.sub.notifications.is_open();
                    if !was_open {
                        ctx.prepare_overlay_mount(false, Some(tx));
                    }
                    let w = &mut *ctx.window;
                    if !w.sub.notifications.toggle() && was_open {
                        crate::window::shortcuts::restore_surface_focus(w, tx);
                    }
                });
            }
        }
        StatusAction::CloseNotificationCenter => {
            state.with_window_mut(window_key, |w| {
                w.sub.notifications.set_open(false);
                crate::window::shortcuts::restore_surface_focus(w, tx);
            });
        }
        StatusAction::DismissNotice(id) => {
            state.with_window_mut(window_key, |w| w.sub.notifications.dismiss(id));
        }
        StatusAction::ClearAllNotices => {
            state.with_window_mut(window_key, |w| w.sub.notifications.clear_all());
        }
        StatusAction::OpenNoticeDocument(doc_id) => {
            state.with_window_mut(window_key, |window| {
                window.sub.notifications.set_open(false);
                window.settings_panel.set_open(false);
                window.sub.active_surface = ActiveSurface::Document;
            });
            state.route(window_key, |w| {
                w.activate(doc_id);
            });
        }
        StatusAction::ToggleTaskCenter => {
            open_singleton_surface(
                state,
                window_key,
                ActiveSurface::Tasks,
                PaneTab::Tasks,
                false,
            );
        }
        StatusAction::CloseTaskCenter => {
            if let Some(slot) = state.with_window(window_key, |w| w.sub.dock.active_pane) {
                close_pane_tab_guarded(state, window_key, slot, &PaneTab::Tasks, tx);
                state.with_window_ctx(window_key, |ctx| {
                    ctx.window.sub.sync_visibility(ctx.workspace)
                });
            }
        }
        StatusAction::CancelTask(task_id) => {
            state.with_window_mut(window_key, |window| {
                let kind = window.sub.tasks.active_kind(task_id);
                if let Some(gen_id) = window.sub.staged_open.cancel_task(task_id) {
                    window
                        .sub
                        .pending_open
                        .take_if(|open| open.generation == gen_id);
                    window.sub.pending_tab_restores.remove(&gen_id);
                    window.sub.staged_open_tokens.remove(&gen_id);
                }
                match kind {
                    Some(TaskKind::Export) => window.sub.export_panel.cancel_export(),
                    Some(TaskKind::SiteExport) => window.sub.site_export.cancel_and_queue(),
                    Some(TaskKind::Publish) => window.sub.publish_wizard.cancel_work(),
                    Some(TaskKind::Sync) => {
                        window.sub.sync_panel.cancel_running();
                        window.sub.feishu.cancel_active_job();
                    }
                    Some(TaskKind::Check) => window.sub.problems.cancel_workspace_scan(),
                    Some(TaskKind::Search) => window.search_host.cancel_search(),
                    Some(TaskKind::Import) => {
                        window.sub.media_import.cancel_active();
                        window.sub.workspace_stats.cancel_media_collect();
                    }
                    _ => {}
                }
                // Cooperative Export / SiteExport workers retire their own tracked task token
                // when their terminal `Cancelled` event lands, avoiding a duplicate running row.
                if let Some(k) = kind {
                    if !matches!(k, TaskKind::Export | TaskKind::SiteExport) {
                        let _ = take_tracked_task(&mut window.sub.tracked_tasks, k);
                        window.sub.tasks.cancel(task_id);
                    }
                } else {
                    window.sub.tasks.cancel(task_id);
                }
            });
        }
        StatusAction::DismissTask(task_id) => {
            state.with_window_mut(window_key, |w| w.sub.tasks.dismiss_task(task_id));
        }
        StatusAction::ClearCompletedTasks => {
            state.with_window_mut(window_key, |w| w.sub.tasks.clear_completed());
        }
        StatusAction::ToggleTaskDetails(task_id) => {
            state.with_window_mut(window_key, |w| w.sub.tasks.toggle_expanded(task_id));
        }
        StatusAction::SetTaskFilter(filter) => {
            state.with_window_mut(window_key, |w| w.sub.tasks.set_filter(filter));
        }
        StatusAction::RunResultAction(result_action) => {
            dispatch_result_action(state, window_key, result_action, tx);
        }
    }
}

/// Dispatches a follow-up [`ResultAction`] from a toast or Task Center entry.
pub(crate) fn dispatch_result_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: ResultAction,
    tx: &mut Tx,
) {
    match action.execute_platform(tx) {
        Ok(true) => {}
        Ok(false) => match action {
            ResultAction::OpenDocument(path) => {
                let _ = open_workspace_path(state, window_key, &path, false, tx);
            }
            ResultAction::OpenUpdates => {
                dispatch_menu_command(state, window_key, MenuCommand::About, tx);
            }
            ResultAction::OpenReview => {
                dispatch_status_action(state, window_key, StatusAction::ShowReview, tx);
            }
            _ => {}
        },
        Err(err) => state.toast_error(window_key, err, tx),
    }
}
