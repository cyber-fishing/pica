//! Multi-window [`WorkbenchState`] container, window routing, and read-only view traits.

use std::collections::BTreeMap;

use pica_buffer::Timestamp;
#[cfg(test)]
use pica_buffer::{Revision, TextSource};
use pica_editor::{DocumentSession, PaneId, PaneState, ProjectionPolicy};
use pica_workbench::TabStrip;
use pica_workspace::{DocumentId, WorkspacePath, WorkspaceSession};

use crate::commands::Palette;
use crate::find::FindPanel;

use super::MAIN_WINDOW_KEY;
use super::types::*;

/// The open workspace and its Markdown document tabs.
///
/// Document text remains owned by each workspace `DocumentSession`. Snapshots
/// returned by this type are derived for painting and are not editable state.
pub struct WorkbenchState {
    pub(crate) workspace: crate::ipc_mcp_host::LiveWorkspace,
    /// `false` when launched without a workspace folder (renders the Welcome screen).
    pub(crate) has_workspace: bool,
    /// Temporary empty directory kept alive only while `has_workspace == false`.
    pub(super) welcome_placeholder: Option<std::path::PathBuf>,
    /// Known canonical workspace roots opened in this application session (multi-workspace pool).
    pub(crate) workspace_pool: std::collections::BTreeSet<std::path::PathBuf>,
    pub(crate) windows: BTreeMap<String, WindowState>,
    pub(crate) next_timestamp: u64,
    /// The waker from `AppSpec::setup`, shared by every window's background hosts.
    pub(super) search_waker: Option<rune::Waker>,
    /// The one settings session shared by every window's panel. Only its
    /// `save` persists; previews apply in memory across all windows.
    pub(crate) settings: crate::settings::SharedSettings,
    /// Whether this instance is isolated from user config/IPC (for tests).
    pub(crate) isolated: bool,
    /// Shared application-wide subsystems (islands, GitHub, MCP, IPC, locale, quit).
    pub(crate) app: crate::workbench_host::AppSubsystems,
    /// Anchors Rune's `tx.clock()` against wall-clock `Instant` so virtual-clock
    /// test frames advance `Instant`-based debounces without wall-clock sleeps.
    pub(super) clock_anchor: Option<(f64, std::time::Instant)>,
    pub(super) last_poll_clock: f64,
}

impl Drop for WorkbenchState {
    fn drop(&mut self) {
        if let Some(placeholder) = self.welcome_placeholder.take() {
            let _ = std::fs::remove_dir_all(placeholder);
        }
    }
}

/// Shared `Rc`-wrapped `Tx` callback type for UI components that accept cloned callbacks.
pub(crate) type SharedTxCallback = std::rc::Rc<dyn Fn(&mut WorkbenchState, &mut rune::Tx)>;

/// Cheaply cloneable (`Rc<str>`) window key for Rune UI closures and state lenses,
/// avoiding repetitive `window_key.to_owned()` allocations and `windows.get_mut(&k)` noise.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct WinKey(std::rc::Rc<str>);

impl WinKey {
    /// Wraps a borrowed window key into a shared `Rc<str>` handle.
    #[must_use]
    pub(crate) fn new(key: &str) -> Self {
        Self(std::rc::Rc::from(key))
    }

    /// Returns the underlying window key string slice.
    #[must_use]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// Builds a read-only lens `&WorkbenchState -> &T` scoped to this window.
    pub(crate) fn read<T: 'static>(
        &self,
        proj: fn(&WindowState) -> &T,
    ) -> impl for<'a> Fn(&'a WorkbenchState) -> &'a T + Clone + 'static {
        let key = self.clone();
        move |s: &WorkbenchState| {
            proj(
                s.windows
                    .get(key.as_str())
                    .unwrap_or_else(|| unreachable!("window exists")),
            )
        }
    }

    /// Builds a mutable lens `&mut WorkbenchState -> &mut T` scoped to this window.
    pub(crate) fn lens<T: 'static>(
        &self,
        proj: impl Fn(&mut WindowState) -> &mut T + Clone + 'static,
    ) -> impl for<'a> Fn(&'a mut WorkbenchState) -> &'a mut T + Clone + 'static {
        let key = self.clone();
        move |s: &mut WorkbenchState| {
            proj(
                s.windows
                    .get_mut(key.as_str())
                    .unwrap_or_else(|| unreachable!("window exists")),
            )
        }
    }

    /// Builds an `Rc`-wrapped mutable lens (`PanelLens`, etc.) scoped to this window.
    pub(crate) fn rc_lens<T: 'static>(
        &self,
        proj: fn(&mut WindowState) -> &mut T,
    ) -> std::rc::Rc<dyn for<'a> Fn(&'a mut WorkbenchState) -> &'a mut T> {
        std::rc::Rc::new(self.lens(proj))
    }

    /// Builds a UI callback mutating this window when present.
    pub(crate) fn on_win(
        &self,
        f: impl Fn(&mut WindowState) + Clone + 'static,
    ) -> impl Fn(&mut WorkbenchState) + Clone + 'static {
        let key = self.clone();
        move |s: &mut WorkbenchState| {
            if let Some(w) = s.windows.get_mut(key.as_str()) {
                f(w);
            }
        }
    }

    /// Builds a `Tx` UI callback mutating this window when present.
    pub(crate) fn on_win_tx(
        &self,
        f: impl Fn(&mut WindowState, &mut rune::Tx) + Clone + 'static,
    ) -> impl Fn(&mut WorkbenchState, &mut rune::Tx) + Clone + 'static {
        let key = self.clone();
        move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
            if let Some(w) = s.windows.get_mut(key.as_str()) {
                f(w, tx);
            }
        }
    }

    /// Builds a UI callback forwarding `(&mut WorkbenchState, &str)`.
    pub(crate) fn on_state(
        &self,
        f: impl Fn(&mut WorkbenchState, &str) + Clone + 'static,
    ) -> impl Fn(&mut WorkbenchState) + Clone + 'static {
        let key = self.clone();
        move |s: &mut WorkbenchState| f(s, key.as_str())
    }

    /// Builds a `Tx` UI callback forwarding `(&mut WorkbenchState, &str, &mut Tx)`.
    pub(crate) fn on_tx(
        &self,
        f: impl Fn(&mut WorkbenchState, &str, &mut rune::Tx) + Clone + 'static,
    ) -> impl Fn(&mut WorkbenchState, &mut rune::Tx) + Clone + 'static {
        let key = self.clone();
        move |s: &mut WorkbenchState, tx: &mut rune::Tx| f(s, key.as_str(), tx)
    }

    /// Builds a `Tx` action callback forwarding `(&mut WorkbenchState, &str, A, &mut Tx)`.
    pub(crate) fn on_action_tx<A>(
        &self,
        f: impl Fn(&mut WorkbenchState, &str, A, &mut rune::Tx) + Clone + 'static,
    ) -> impl Fn(&mut WorkbenchState, A, &mut rune::Tx) + Clone + 'static {
        let key = self.clone();
        move |s: &mut WorkbenchState, action: A, tx: &mut rune::Tx| {
            f(s, key.as_str(), action, tx);
        }
    }

    /// Builds an `Rc`-wrapped `Tx` callback forwarding `(&mut WorkbenchState, &str, &mut Tx)`.
    pub(crate) fn rc_on_tx(
        &self,
        f: impl Fn(&mut WorkbenchState, &str, &mut rune::Tx) + Clone + 'static,
    ) -> SharedTxCallback {
        std::rc::Rc::new(self.on_tx(f))
    }
}

impl std::ops::Deref for WinKey {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for WinKey {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for WinKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl WorkbenchState {
    /// Borrows the window keyed by `window_key` immutably and runs `f`.
    pub(crate) fn with_window<R>(
        &self,
        window_key: &str,
        f: impl FnOnce(&WindowState) -> R,
    ) -> Option<R> {
        self.windows.get(window_key).map(f)
    }

    /// Borrows the window keyed by `window_key` mutably and runs `f`.
    pub(crate) fn with_window_mut<R>(
        &mut self,
        window_key: &str,
        f: impl FnOnce(&mut WindowState) -> R,
    ) -> Option<R> {
        self.windows.get_mut(window_key).map(f)
    }
}

/// Read-only state selected by Rune's native window key.
pub(crate) struct WindowView<'a> {
    pub(crate) workspace: &'a WorkspaceSession,
    pub(crate) window: &'a WindowState,
    pub(crate) has_workspace: bool,
}

impl WindowView<'_> {
    /// Returns the shared document session, independent [`PaneState`], and [`PaneId`]
    /// bound to `slot` (or the focused split pane when `slot` is `None`).
    pub(crate) fn document_and_pane_in_slot(
        &self,
        slot: Option<crate::dock::PaneSlotId>,
        id: DocumentId,
    ) -> Option<(&DocumentSession, &PaneState, PaneId)> {
        let document = self.workspace.document(id)?;
        let pane_id = self.window.pane_id_for_slot(slot, id)?;
        Some((document, document.pane(pane_id)?, pane_id))
    }
}

/// Process-wide monotonic wall-clock timestamp source in elapsed milliseconds,
/// used by `UndoHistory` (`COALESCE_WINDOW = 1000ms`) so rapid typing coalesces
/// within 1 second while pauses > 1s naturally start a new undo step.
pub(crate) fn monotonic_now_timestamp() -> Timestamp {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering};
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    static LAST_MS: AtomicU64 = AtomicU64::new(1);
    let epoch = EPOCH.get_or_init(std::time::Instant::now);
    let elapsed = u64::try_from(epoch.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    let mut prev = LAST_MS.load(Ordering::Relaxed);
    loop {
        let next = elapsed.max(prev);
        match LAST_MS.compare_exchange_weak(prev, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Timestamp::from_millis(next),
            Err(actual) => prev = actual,
        }
    }
}

/// A mutable window-local editing view over the one shared workspace.
pub(crate) struct WindowViewMut<'a> {
    pub(crate) workspace: &'a mut WorkspaceSession,
    pub(crate) window: &'a mut WindowState,
    pub(crate) has_workspace: bool,
    pub(crate) save_flow: &'a mut crate::persistence::SaveFlow,
    pub(super) next_timestamp: &'a mut u64,
    pub(super) inline_review: Option<&'a mut crate::agent_inline_review::InlineReviewStore>,
    pub(super) highlight: Option<&'a crate::rich_islands::HighlightStore>,
    pub(super) g4: super::graph_bridge::G4TrackerMut<'a>,
}

/// Routes declarative Rune handlers to the window that emitted the event.
pub(crate) trait WindowHost: 'static {
    /// Returns the window selected by Rune, without rerouting unknown keys.
    fn view(&self, key: Option<&str>) -> Option<WindowView<'_>>;
    fn find_mut(&mut self, key: &str) -> Option<&mut FindPanel>;
    fn palette_mut(&mut self, key: &str) -> Option<&mut Palette>;
    fn search_mut(&mut self, key: &str) -> Option<&mut crate::workspace_search::WorkspaceSearch>;
    fn settings_panel_mut(&mut self, key: &str) -> Option<&mut crate::settings::SettingsPanel>;
    fn command_effect(&mut self, effect: crate::commands::CommandEffect, tx: &mut rune::Tx);
    /// Follows an inline Markdown link target (`http(s)://` or workspace-relative path).
    fn follow_link(&mut self, _target: &str, _tx: &mut rune::Tx) {}
    /// Cycles keyboard focus across embedded audio/video players (`F6`/`Shift+F6`).
    fn cycle_media_player(&mut self, _reverse: bool, _tx: &mut rune::Tx) -> bool {
        false
    }
    /// Returns whether an inline math body is already rasterized and replacing
    /// its raw `$...$` runs in the presented frame.
    fn math_inline_ready(
        &self,
        _source: &str,
        _display: bool,
        _font_size: f32,
        _color: rune::Color,
        _scale: f32,
    ) -> bool {
        false
    }
    fn route<R>(
        &mut self,
        key: &str,
        operation: impl FnOnce(&mut WindowViewMut<'_>) -> R,
    ) -> Option<R>;

    fn event_key(tx: &rune::Tx) -> &str {
        tx.window_key().unwrap_or(MAIN_WINDOW_KEY)
    }
}

impl WindowHost for WorkbenchState {
    fn view(&self, key: Option<&str>) -> Option<WindowView<'_>> {
        let window = self.windows.get(key.unwrap_or(MAIN_WINDOW_KEY))?;
        Some(WindowView {
            workspace: &self.workspace,
            window,
            has_workspace: self.has_workspace,
        })
    }

    fn find_mut(&mut self, key: &str) -> Option<&mut FindPanel> {
        Some(&mut self.windows.get_mut(key)?.find)
    }

    fn palette_mut(&mut self, key: &str) -> Option<&mut Palette> {
        Some(&mut self.windows.get_mut(key)?.palette)
    }

    fn search_mut(&mut self, key: &str) -> Option<&mut crate::workspace_search::WorkspaceSearch> {
        Some(self.windows.get_mut(key)?.search_host.search_mut())
    }

    fn settings_panel_mut(&mut self, key: &str) -> Option<&mut crate::settings::SettingsPanel> {
        Some(&mut self.windows.get_mut(key)?.settings_panel)
    }

    fn command_effect(&mut self, effect: crate::commands::CommandEffect, tx: &mut rune::Tx) {
        let key = Self::event_key(tx).to_owned();
        crate::workbench_host::dispatch_command_effect(self, &key, effect, tx);
    }

    fn follow_link(&mut self, target: &str, tx: &mut rune::Tx) {
        let key = Self::event_key(tx).to_owned();
        crate::workbench_host::follow_document_link(self, &key, target, tx);
    }

    fn cycle_media_player(&mut self, reverse: bool, tx: &mut rune::Tx) -> bool {
        let key = Self::event_key(tx).to_owned();
        crate::workbench_host::cycle_embedded_media_player(self, &key, reverse, tx)
    }

    fn math_inline_ready(
        &self,
        source: &str,
        display: bool,
        font_size: f32,
        color: rune::Color,
        scale: f32,
    ) -> bool {
        self.app
            .islands
            .math
            .is_inline_sized_ready(source, display, font_size, color, scale)
    }

    fn route<R>(
        &mut self,
        key: &str,
        operation: impl FnOnce(&mut WindowViewMut<'_>) -> R,
    ) -> Option<R> {
        let window = self.windows.get_mut(key)?;
        Some(operation(&mut WindowViewMut {
            workspace: &mut self.workspace,
            window,
            has_workspace: self.has_workspace,
            save_flow: &mut self.app.save_flow,
            next_timestamp: &mut self.next_timestamp,
            inline_review: Some(&mut self.app.inline_review),
            highlight: Some(&self.app.islands.highlight),
            g4: super::graph_bridge::G4TrackerMut {
                nodes: &mut self.app.doc_persistence_nodes,
                trace: &mut self.app.graph_trace,
            },
        }))
    }
}

impl WindowState {
    /// Permanent split-pane element key prefix (`""` in single-pane mode,
    /// `"pane-N-"` for EVERY pane in split mode so focus switches never churn keys, #549).
    #[must_use]
    pub(crate) fn pane_key_prefix(&self, slot: Option<crate::dock::PaneSlotId>) -> String {
        if self.sub.dock.pane_count() > 1 {
            slot.map_or_else(String::new, |s| format!("{}-", s.key()))
        } else {
            String::new()
        }
    }

    /// Element key prefix for the currently focused split pane (`""` in single-pane mode).
    #[must_use]
    pub(crate) fn active_pane_key_prefix(&self) -> String {
        self.pane_key_prefix(Some(self.sub.dock.active_pane))
    }

    /// Element key for the currently focused editor surface (`"editor"` or `"pane-N-editor"`).
    #[must_use]
    pub(crate) fn active_editor_key(&self) -> String {
        format!(
            "{}{}",
            self.active_pane_key_prefix(),
            crate::view::EDITOR_KEY
        )
    }

    /// Element key for the currently focused document scroll viewport.
    #[must_use]
    pub(crate) fn active_scroll_key(&self) -> String {
        format!("{}document-scroll", self.active_pane_key_prefix())
    }

    /// Last observed visible virtual row range for the currently active split pane (#549).
    #[must_use]
    pub(crate) fn active_visible_row_range(&self) -> Option<std::ops::Range<usize>> {
        self.sub
            .dock
            .active()
            .and_then(|p| p.last_visible_row_range.clone())
    }

    /// Last observed visible virtual row range for the split pane matching `pane_prefix` (#549).
    #[must_use]
    pub(crate) fn visible_row_range_for_prefix(
        &self,
        pane_prefix: &str,
    ) -> Option<std::ops::Range<usize>> {
        if let Some(slot_key) = pane_prefix.strip_suffix('-') {
            for (slot, pane) in &self.sub.dock.panes {
                if slot.key() == slot_key {
                    return pane.last_visible_row_range.clone();
                }
            }
        }
        self.active_visible_row_range()
    }
}

impl WorkbenchState {
    /// Element key prefix for the active split pane in `window_key`.
    #[must_use]
    pub(crate) fn active_pane_key_prefix(&self, window_key: &str) -> String {
        self.windows
            .get(window_key)
            .map_or_else(String::new, WindowState::active_pane_key_prefix)
    }

    /// Element key for the active editor surface in `window_key`.
    #[must_use]
    pub(crate) fn active_editor_key(&self, window_key: &str) -> String {
        self.windows.get(window_key).map_or_else(
            || crate::view::EDITOR_KEY.to_owned(),
            WindowState::active_editor_key,
        )
    }

    /// Returns the monotonic `Instant` synchronized with Rune's frame clock `now_clock`.
    /// Matches wall-clock `Instant::now()` in desktop runs while letting synthetic
    /// headless frames advance `Instant`-based debounces cleanly (#551).
    pub(crate) fn poll_instant(&mut self, now_clock: f64) -> std::time::Instant {
        let wall = std::time::Instant::now();
        if !now_clock.is_finite() {
            return wall;
        }
        let (base_clock, base_inst) = *self.clock_anchor.get_or_insert((now_clock, wall));
        if now_clock > self.last_poll_clock {
            self.last_poll_clock = now_clock;
        }
        let elapsed = (self.last_poll_clock - base_clock).max(0.0);
        wall.max(base_inst + std::time::Duration::from_secs_f64(elapsed))
    }

    /// Returns the currently focused window key, falling back to `MAIN_WINDOW_KEY`.
    #[must_use]
    pub(crate) fn focused_or_main_window_key(&self) -> String {
        self.windows
            .iter()
            .find_map(|(k, w)| w.window_focused.then(|| k.clone()))
            .unwrap_or_else(|| crate::state::MAIN_WINDOW_KEY.to_owned())
    }

    /// Shows/focuses the primary window or raises an already-open secondary window.
    pub(crate) fn focus_or_show_window(&mut self, key: &str, tx: &mut rune::Tx) {
        if key == crate::state::MAIN_WINDOW_KEY {
            self.ensure_primary_window_visible(tx);
        } else {
            tx.focus_window(key);
        }
    }

    /// Routes unified post-commit mutation notification (`autosave`, `recovery`,
    /// `problems`, `files_panel`, preview tab promotion, `inline_review`, and
    /// `table_menu`) for `id` in `window_key`, and keeps secondary windows in sync.
    pub(crate) fn notify_document_mutated(&mut self, window_key: &str, id: DocumentId) {
        self.route(window_key, |w| {
            w.note_document_mutated(id);
        });
        if let Some(path) = self
            .workspace
            .document_path(id)
            .map(|p| p.as_str().to_owned())
        {
            let rev = self
                .workspace
                .document(id)
                .map_or(0, |doc| doc.revision().get());
            let event_payload = serde_json::json!({
                "path": path,
                "revision": rev,
            })
            .to_string();
            for window in self.windows.values() {
                let _ = window
                    .sub
                    .external_plugins
                    .push_event("document.changed", &event_payload);
            }
            if self
                .windows
                .values()
                .any(|w| w.sub.review.tracks_document(&path))
                && let Some(doc) = self.workspace.document(id)
            {
                let content = doc.text().to_string();
                let rev_opt = Some(doc.revision().get());
                for window in self.windows.values_mut() {
                    if window.sub.review.tracks_document(&path) {
                        window
                            .sub
                            .review
                            .refresh_document_content(&path, &content, rev_opt);
                    }
                }
            }
        }
        let live_mermaid_offsets = self
            .windows
            .iter()
            .any(|(key, w)| key != window_key && w.sub.mermaid_zoom.has_document(id))
            .then(|| {
                self.workspace.document(id).map(|doc| {
                    crate::rich_islands::mermaid::collect_mermaid_block_offsets(
                        doc.syntax(),
                        doc.text(),
                    )
                })
            })
            .flatten();
        for (key, window) in &mut self.windows {
            if key == window_key {
                continue;
            }
            window
                .sub
                .problems
                .notify_document_changed(Some(id), &self.workspace);
            window.sub.files_panel.sync_open_documents(&self.workspace);
            if let Some(live) = live_mermaid_offsets.as_ref() {
                window.sub.mermaid_zoom.prune_document_offsets(id, live);
            }
            let doc_tab = crate::dock::PaneTab::Document(id);
            for dock_pane in window.sub.dock.panes.values_mut() {
                dock_pane.keep_preview(&doc_tab);
            }
        }
    }
}

/// Common read-only queries used by both single and shared native windows.
pub(crate) trait WorkbenchRead {
    fn workspace(&self) -> &WorkspaceSession;
    fn window(&self) -> &WindowState;

    fn has_workspace(&self) -> bool {
        true
    }
    fn is_workspace_mode(&self) -> bool {
        self.has_workspace() && self.window().sub.session_mode.is_workspace()
    }

    fn tabs(&self) -> &TabStrip<DocumentId> {
        self.window().pane.tabs()
    }
    fn active_document(&self) -> Option<DocumentId> {
        self.tabs().active()
    }
    fn document_path(&self, id: DocumentId) -> Option<&WorkspacePath> {
        self.workspace().document_path(id)
    }
    fn document_is_dirty(&self, id: DocumentId) -> Option<bool> {
        self.workspace().document(id).map(DocumentSession::is_dirty)
    }
    /// The live revision of an open document, for revision-freshness checks
    /// (outline tracking, search publication).
    #[cfg(test)]
    fn document_revision(&self, id: DocumentId) -> Option<Revision> {
        self.workspace().document(id).map(DocumentSession::revision)
    }
    #[cfg(test)]
    fn is_dirty(&self) -> bool {
        self.active_document()
            .and_then(|id| self.document_is_dirty(id))
            .unwrap_or(false)
    }
    fn document_and_pane(&self, id: DocumentId) -> Option<(&DocumentSession, &PaneState)> {
        let document = self.workspace().document(id)?;
        let pane_id = self.window().active_pane_id(id)?;
        Some((document, document.pane(pane_id)?))
    }
    fn projection(&self) -> Option<ProjectionPolicy> {
        self.document_and_pane(self.active_document()?)
            .map(|(_, pane)| pane.projection())
    }
    #[cfg(test)]
    fn composition_text(&self) -> Option<&str> {
        self.window()
            .composition
            .as_ref()
            .map(|value| value.text.as_str())
    }
    fn composition_display_for(
        &self,
        id: DocumentId,
        pane: PaneId,
    ) -> Option<crate::input_modality::PreeditDisplay<'_>> {
        self.window()
            .composition
            .as_ref()
            .filter(|value| value.document == id && value.pane == pane)
            .map(|value| crate::input_modality::PreeditDisplay {
                text: value.text.as_str(),
                cursor: value.cursor,
                caret: value.caret_byte,
                clauses: value.clauses.as_slice(),
            })
    }
    fn status(&self) -> Option<&str> {
        self.window().status.as_deref()
    }
    #[cfg(test)]
    fn selected_text(&self) -> Option<String> {
        let (document, pane) = self.document_and_pane(self.active_document()?)?;
        let mut selected = String::new();
        for selection in pane.selections().iter() {
            if !selection.is_empty() {
                selected.push_str(&document.text().slice(selection.range()));
            }
        }
        (!selected.is_empty()).then_some(selected)
    }
    #[cfg(test)]
    fn document_text(&self, id: DocumentId) -> Option<String> {
        self.workspace()
            .document(id)
            .map(|document| document.text().to_string())
    }
    #[cfg(test)]
    fn document_saved_revision(&self, id: DocumentId) -> Option<Revision> {
        self.workspace()
            .document(id)
            .map(DocumentSession::saved_revision)
    }
}

impl WorkbenchRead for WindowView<'_> {
    fn workspace(&self) -> &WorkspaceSession {
        self.workspace
    }
    fn window(&self) -> &WindowState {
        self.window
    }
    fn has_workspace(&self) -> bool {
        self.has_workspace
    }
}

impl WorkbenchRead for WorkbenchState {
    fn workspace(&self) -> &WorkspaceSession {
        &self.workspace
    }
    fn window(&self) -> &WindowState {
        self.windows
            .get(MAIN_WINDOW_KEY)
            .unwrap_or_else(|| unreachable!("main window exists"))
    }
    fn has_workspace(&self) -> bool {
        self.has_workspace
    }
}
