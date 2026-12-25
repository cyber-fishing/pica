//! Workbench host controller for the independent Syntax Studio surface:
//! opening, live preview syncing, scope-isolated saving (`settings.toml` vs
//! `<workspace>/.pica-syntax.toml`), dirty-guarded closing, and clipboard copy.

use rune::Tx;

use super::{ActiveSurface, sync_active_surface_from_dock};
use crate::dock::PaneTab;
use crate::state::WorkbenchState;
use crate::syntax_studio::{
    PendingStudioGuard, StudioHostAction, StudioLaunchTarget, StudioScope,
    save_workspace_rules_atomic,
};

fn preview_owner(window_key: &str) -> String {
    format!("syntax-studio:{window_key}")
}

/// Opens the independent Syntax Studio surface synchronized with committed
/// global settings and workspace `.pica-syntax.toml` rules.
pub(crate) fn open_syntax_studio(
    state: &mut WorkbenchState,
    window_key: &str,
    target: StudioLaunchTarget,
    tx: Option<&mut Tx>,
) {
    let has_workspace = state.has_workspace && state.is_workspace_session(window_key);
    let committed = state.settings_session().borrow().settings().clone();
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.settings_panel.set_open(false);
        ctx.window.syntax_studio.open_with(
            &committed,
            &ctx.window.sub.workspace_custom_syntax,
            has_workspace,
            target,
        );
        ctx.transition_surface(ActiveSurface::SyntaxStudio);
        ctx.window.sub.open_tool(PaneTab::SyntaxStudio);
        ctx.window.sub.sync_visibility(ctx.workspace);
    });
    if let Some(tx) = tx {
        crate::window::sync_launcher_window_size(state, window_key, tx);
        tx.focus_when_shown(crate::syntax_studio::STUDIO_SCOPE_KEY, false);
    }
}

/// Handles all host-level side effects emitted by Syntax Studio.
pub(crate) fn dispatch_studio_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: StudioHostAction,
    tx: Option<&mut Tx>,
) {
    match action {
        StudioHostAction::PreviewChanged => sync_studio_preview(state, window_key),
        StudioHostAction::Save => {
            let _ = save_active_studio_scope(state, window_key);
        }
        StudioHostAction::Cancel => {
            discard_active_studio_scope(state, window_key);
        }
        StudioHostAction::Close => {
            let dirty = state
                .with_window(window_key, |w| w.syntax_studio.is_dirty())
                .unwrap_or(false);
            if dirty {
                state.with_window_mut(window_key, |w| {
                    w.syntax_studio.pending_guard = Some(PendingStudioGuard::CloseStudio);
                });
            } else {
                finish_close_studio(state, window_key, tx);
            }
        }
        StudioHostAction::GuardSaveAndContinue => {
            let guard = state
                .with_window(window_key, |w| w.syntax_studio.pending_guard)
                .flatten();
            if save_active_studio_scope(state, window_key).is_ok() {
                complete_guard(state, window_key, guard, tx);
            } else {
                state.with_window_mut(window_key, |w| {
                    w.syntax_studio.pending_guard = None;
                });
            }
        }
        StudioHostAction::GuardDiscardAndContinue => {
            let guard = state
                .with_window(window_key, |w| w.syntax_studio.pending_guard)
                .flatten();
            discard_active_studio_scope(state, window_key);
            complete_guard(state, window_key, guard, tx);
        }
        StudioHostAction::OpenConfigFile => {
            open_active_config_file(state, window_key, tx);
        }
    }
}

fn open_active_config_file(state: &mut WorkbenchState, window_key: &str, tx: Option<&mut Tx>) {
    let scope = state
        .with_window(window_key, |w| w.syntax_studio.scope)
        .unwrap_or(StudioScope::Global);
    match scope {
        StudioScope::Workspace => {
            if !state.has_workspace || !state.is_workspace_session(window_key) {
                state.with_window_mut(window_key, |w| {
                    w.syntax_studio.status_message =
                        Some(crate::i18n::tr("syntax_studio.workspace_disabled_reason"));
                });
                return;
            }
            let root = state.workspace.root().to_path_buf();
            let dest = root.join(pica_markdown::WORKSPACE_SYNTAX_FILE);
            if !dest.exists() {
                let rules = state
                    .with_window(window_key, |w| w.sub.workspace_custom_syntax.clone())
                    .unwrap_or_default();
                if let Err(msg) = save_workspace_rules_atomic(&root, &rules) {
                    state.with_window_mut(window_key, |w| {
                        w.syntax_studio.error_message = Some(msg);
                        w.syntax_studio.status_message = None;
                    });
                    return;
                }
            }
            if let Some(tx) = tx
                && tx.open_path(&dest).is_err()
            {
                let _ = tx.reveal_path(&dest);
            }
            state.with_window_mut(window_key, |w| {
                w.syntax_studio.error_message = None;
                w.syntax_studio.status_message = Some(crate::i18n::tr_fmt!(
                    "syntax_studio.opened_config",
                    file => pica_markdown::WORKSPACE_SYNTAX_FILE
                ));
            });
        }
        StudioScope::Global => {
            let path = state
                .settings_session()
                .borrow()
                .path()
                .map(std::path::Path::to_path_buf);
            let Some(path) = path else {
                state.with_window_mut(window_key, |w| {
                    w.syntax_studio.status_message =
                        Some(crate::i18n::tr("syntax_studio.config_file_unavailable"));
                });
                return;
            };
            if !path.exists() {
                let committed = state.settings_session().borrow().settings().clone();
                let write_res = committed
                    .to_toml()
                    .and_then(|encoded| pica_settings::write_atomic(&path, encoded.as_bytes()));
                if let Err(err) = write_res {
                    state.with_window_mut(window_key, |w| {
                        w.syntax_studio.error_message = Some(err.to_string());
                        w.syntax_studio.status_message = None;
                    });
                    return;
                }
            }
            if let Some(tx) = tx
                && tx.open_path(&path).is_err()
            {
                let _ = tx.reveal_path(&path);
            }
            state.with_window_mut(window_key, |w| {
                w.syntax_studio.error_message = None;
                w.syntax_studio.status_message = Some(crate::i18n::tr_fmt!(
                    "syntax_studio.opened_config",
                    file => "settings.toml"
                ));
            });
        }
    }
}

fn complete_guard(
    state: &mut WorkbenchState,
    window_key: &str,
    guard: Option<PendingStudioGuard>,
    tx: Option<&mut Tx>,
) {
    match guard {
        Some(PendingStudioGuard::SwitchScope(target)) => {
            state.with_window_mut(window_key, |w| {
                w.syntax_studio.apply_scope_switch_unchecked(target);
            });
        }
        Some(PendingStudioGuard::CloseStudio) => finish_close_studio(state, window_key, tx),
        None => {}
    }
}

fn sync_studio_preview(state: &mut WorkbenchState, window_key: &str) {
    let Some((scope, draft_global)) = state.with_window(window_key, |w| {
        (w.syntax_studio.scope, w.syntax_studio.draft_global.clone())
    }) else {
        return;
    };
    if scope == StudioScope::Global {
        let committed = state.settings_session().borrow().settings().clone();
        let next = draft_global.apply_onto(&committed);
        let owner = preview_owner(window_key);
        let _ = state.settings_session().borrow_mut().preview(owner, next);
    }
    invalidate_all_window_caches(state);
}

fn discard_active_studio_scope(state: &mut WorkbenchState, window_key: &str) {
    let scope = state
        .with_window_mut(window_key, |w| {
            let sc = w.syntax_studio.scope;
            w.syntax_studio.discard_active_scope();
            sc
        })
        .unwrap_or(StudioScope::Global);
    if scope == StudioScope::Global {
        let owner = preview_owner(window_key);
        let _ = state.settings_session().borrow_mut().cancel_preview(&owner);
    }
    invalidate_all_window_caches(state);
}

fn save_active_studio_scope(state: &mut WorkbenchState, window_key: &str) -> Result<(), String> {
    let has_workspace = state.has_workspace && state.is_workspace_session(window_key);
    let validation = state.with_window(window_key, |w| {
        w.syntax_studio
            .validate_active_scope_for_save(has_workspace)
    });
    match validation {
        Some(Ok(())) => {}
        Some(Err(msg)) => {
            state.with_window_mut(window_key, |w| {
                w.syntax_studio.error_message = Some(msg.clone());
                w.syntax_studio.status_message = None;
            });
            return Err(msg);
        }
        None => return Err("Window not found".to_owned()),
    }

    let Some((scope, draft_global, draft_workspace)) = state.with_window(window_key, |w| {
        (
            w.syntax_studio.scope,
            w.syntax_studio.draft_global.clone(),
            w.syntax_studio.draft_workspace.clone(),
        )
    }) else {
        return Err("Window not found".to_owned());
    };

    match scope {
        StudioScope::Global => {
            // Patch ONLY syntax/style fields (and optional accent) onto the committed
            // `settings.toml`, preserving every unrelated field intact.
            let committed = state.settings_session().borrow().settings().clone();
            let next = draft_global.apply_onto(&committed);
            let save_res = state.settings_session().borrow_mut().save(next);
            if let Err(err) = save_res {
                let msg = err.to_string();
                state.with_window_mut(window_key, |w| {
                    w.syntax_studio.error_message = Some(msg.clone());
                    w.syntax_studio.status_message = None;
                });
                return Err(msg);
            }
            let saved = state.settings_session().borrow().settings().clone();
            for (k, w) in &mut state.windows {
                w.settings_panel.sync_from_session();
                w.snapshot_cache.borrow_mut().clear();
                w.sub.last_theme_key = None;
                w.sub.theme_epoch = w.sub.theme_epoch.saturating_add(1);
                state.app.islands.sync_theme_epoch(w.sub.theme_epoch);
                if k == window_key {
                    w.syntax_studio.mark_active_scope_saved(Some(&saved));
                } else if !w.syntax_studio.is_dirty() {
                    w.syntax_studio
                        .sync_baselines(&saved, &w.sub.workspace_custom_syntax);
                }
            }
            Ok(())
        }
        StudioScope::Workspace => {
            let root = state.workspace.root().to_path_buf();
            if let Err(msg) = save_workspace_rules_atomic(&root, &draft_workspace) {
                state.with_window_mut(window_key, |w| {
                    w.syntax_studio.error_message = Some(msg.clone());
                    w.syntax_studio.status_message = None;
                });
                return Err(msg);
            }
            let committed = state.settings_session().borrow().settings().clone();
            for (k, w) in &mut state.windows {
                w.sub.workspace_custom_syntax = draft_workspace.clone();
                w.snapshot_cache.borrow_mut().clear();
                w.sub.theme_epoch = w.sub.theme_epoch.saturating_add(1);
                state.app.islands.sync_theme_epoch(w.sub.theme_epoch);
                if k == window_key {
                    w.syntax_studio.mark_active_scope_saved(None);
                } else if !w.syntax_studio.is_dirty() {
                    w.syntax_studio.sync_baselines(&committed, &draft_workspace);
                }
            }
            Ok(())
        }
    }
}

fn finish_close_studio(state: &mut WorkbenchState, window_key: &str, tx: Option<&mut Tx>) {
    let owner = preview_owner(window_key);
    let _ = state.settings_session().borrow_mut().cancel_preview(&owner);
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.syntax_studio.open = false;
        ctx.window.syntax_studio.pending_guard = None;
        ctx.window.sub.dock.close_singleton(&PaneTab::SyntaxStudio);
        if ctx.window.sub.dock.active_tab().is_none() {
            ctx.window
                .set_active_surface_traced(ActiveSurface::Document);
        } else {
            sync_active_surface_from_dock(ctx.window);
        }
        ctx.window.sub.sync_visibility(ctx.workspace);
    });
    invalidate_all_window_caches(state);
    if let Some(tx) = tx {
        super::restore_after_tool(state, window_key, tx);
        crate::window::sync_launcher_window_size(state, window_key, tx);
        state.with_window_mut(window_key, |w| {
            crate::window::shortcuts::restore_surface_focus(w, tx);
        });
    }
}

fn invalidate_all_window_caches(state: &mut WorkbenchState) {
    for w in state.windows.values_mut() {
        w.snapshot_cache.borrow_mut().clear();
        w.sub.last_theme_key = None;
        w.sub.theme_epoch = w.sub.theme_epoch.saturating_add(1);
        state.app.islands.sync_theme_epoch(w.sub.theme_epoch);
    }
}
