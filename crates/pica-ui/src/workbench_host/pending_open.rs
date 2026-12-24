//! A navigation request may finish now (attached note) or on a later frame.
//! Never run a reveal or an edit against the document that happens to be
//! active while the requested one is being read.

use super::*;

type AfterOpen = Box<dyn FnOnce(&mut WorkbenchState, &str, &mut Tx)>;

pub(super) struct PendingOpen {
    pub generation: u64,
    pub token: Option<TaskToken>,
    pub reuse_existing_pane: bool,
    pub restore_scroll: bool,
    pub from_history: bool,
    pub after: Option<AfterOpen>,
    pub search_request: Option<comparison::Request>,
    pub reopen: Option<ReopenText>,
}

impl PendingOpen {
    pub(super) fn attach(
        &self,
        state: &mut WorkbenchState,
        key: &str,
        id: DocumentId,
        path: &WorkspacePath,
        preview: bool,
        tx: &mut Tx,
    ) -> Result<(), WorkbenchError> {
        if let Some(reopen) = &self.reopen {
            return reopen.attach(state, key, id, path, tx);
        }
        if let Some(request) = &self.search_request {
            return request.attach(state, key, id, tx);
        }
        let Some(w) = state.windows.get_mut(key) else {
            return Ok(());
        };
        let previous = std::mem::replace(&mut w.sub.navigating_history, self.from_history);
        let attached = w.pane.tabs().contains(id);
        let result = finish_attaching_markdown_doc(
            state,
            key,
            id,
            path,
            preview,
            attached,
            self.reuse_existing_pane,
            self.restore_scroll,
            tx,
        );
        state.with_window_mut(key, |w| w.sub.navigating_history = previous);
        result
    }
}

impl WindowSubsystems {
    /// Dismisses all transient floating popovers, context menus, and dropdowns so
    /// switching tabs, panes, or surfaces or losing window focus never leaves
    /// floating popovers orphaned over unrelated content (#553).
    pub(crate) fn close_transient_popovers(&mut self) {
        self.tab_context_menu = None;
        self.tab_overflow_open = None;
        self.location_siblings = None;
        self.bookmarks_popover = None;
        self.code_lang_popover = None;
        self.slash_menu.close();
        self.quickfix_popover = None;
        self.spell.close_popover();
        self.definition_popover = None;
        self.notifications.set_open(false);
        self.table_menu.close();
        self.projection_menu = None;
        self.review_changes_menu_open = false;
        self.open_menu = None;
        self.open_submenu = None;
    }

    /// Supersede only the interactive load. Queued session tabs may still
    /// attach in the background without taking focus from this navigation.
    pub(crate) fn begin_navigation(&mut self) {
        self.close_transient_popovers();
        self.restore_nav_gen = self.restore_nav_gen.wrapping_add(1);
        self.staged_open.cancel();
        if let Some(token) = self.pending_open.take().and_then(|open| open.token) {
            self.tasks.finish(
                token,
                Completion::Cancelled,
                crate::i18n::tr("tasks.cancelled"),
                Vec::new(),
                Vec::new(),
            );
        }
    }

    pub(super) fn stage_document(
        &mut self,
        staged: pica_workspace::StagedOpen,
        preview: bool,
        reuse_existing_pane: bool,
        restore_scroll: bool,
    ) {
        let token = (staged.byte_len() >= STAGED_OPEN_THRESHOLD_BYTES).then(|| {
            let title =
                crate::i18n::tr_fmt!("documents.opening_tab", name => staged.path().file_name());
            self.tasks
                .begin(TaskKind::Open, TaskScope::Workspace, title)
        });
        let (generation, cancel) =
            self.staged_open
                .start_with_generation(staged, preview, token.map(|t| t.id));
        let token = token.map(|tok| {
            self.tasks
                .enter(
                    tok,
                    TaskPhase::Running,
                    TaskProgress::Indeterminate,
                    Some(Box::new(move || {
                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    })),
                )
                .unwrap_or(tok)
        });
        self.pending_open = Some(PendingOpen {
            generation,
            token,
            reuse_existing_pane,
            restore_scroll,
            from_history: self.navigating_history,
            after: None,
            search_request: None,
            reopen: None,
        });
    }
}

/// Use the same continuation for already-open, small and staged documents.
/// Check the actual pane and path again before applying any user action.
pub(super) fn open_document_then(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    restore_scroll: bool,
    tx: &mut Tx,
    after: impl FnOnce(&mut WorkbenchState, &str, &mut Tx) + 'static,
) -> Result<(), WorkbenchError> {
    let target = state.workspace.resolve(relative)?;
    open_workspace_path_inner(
        state,
        window_key,
        relative,
        false,
        false,
        true,
        restore_scroll,
        tx,
    )?;
    after_document_open(state, window_key, target, tx, after);
    Ok(())
}

pub(super) fn after_document_open(
    state: &mut WorkbenchState,
    window_key: &str,
    target: WorkspacePath,
    tx: &mut Tx,
    after: impl FnOnce(&mut WorkbenchState, &str, &mut Tx) + 'static,
) {
    let checked = move |state: &mut WorkbenchState, key: &str, tx: &mut Tx| {
        let current = state
            .windows
            .get(key)
            .and_then(|window| window.active_document_id())
            .and_then(|id| state.workspace.document_path(id));
        if current == Some(&target) {
            after(state, key, tx);
        }
    };
    if let Some(open) = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.pending_open.as_mut())
    {
        open.after = Some(Box::new(checked));
    } else {
        checked(state, window_key, tx);
    }
}

/// A reveal supplies its own scroll target. Restoring the saved scroll in
/// the same frame would override the scroll-to-caret request.
pub(super) fn open_workspace_path_for_reveal(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    tx: &mut Tx,
    after: impl FnOnce(&mut WorkbenchState, &str, &mut Tx) + 'static,
) -> Result<(), WorkbenchError> {
    open_document_then(state, window_key, relative, false, tx, after)
}
