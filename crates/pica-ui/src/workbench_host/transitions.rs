//! Canonical `G1` surface-switch and `G2` blocking-overlay mount transition gates (`#577`).
//!
//! Every surface exit away from [`ActiveSurface::Document`] and every blocking modal/overlay
//! mount routes through [`WindowCtx`] transition methods so `G3` `OnExit` cleanup (cancelling
//! active IME composition and clearing pointer drag/autoscroll gestures) plus overlay focus-origin
//! capture stay unified in one place instead of scattered across individual entry points.

use std::sync::Arc;

use pica_settings::Settings;
use pica_workspace::DocumentId;
use rune::Tx;

use super::{ActiveSurface, WindowCtx};
use crate::dock::PaneTab;

impl WindowCtx<'_> {
    #[must_use]
    pub(crate) fn applied_settings(&self) -> Arc<Settings> {
        self.window.settings_panel.applied_settings()
    }

    #[must_use]
    pub(crate) fn active_doc_id(&self) -> Option<DocumentId> {
        self.window.pane.tabs().active()
    }

    pub(crate) fn toast_error(&mut self, msg: String, now: f64, tx: Option<&mut Tx>) {
        self.window.sub.toasts.push_error(msg, now, tx);
    }

    /// Aborts active editor gestures (`G3` `OnExit`: IME composition + pointer drag/autoscroll),
    /// clears stale floating popovers, and optionally records the current focus origin before
    /// mounting a `G2` overlay.
    pub(crate) fn prepare_overlay_mount(&mut self, already_open: bool, tx: Option<&Tx>) {
        self.window.abort_editor_gestures(self.workspace);
        self.window.dismiss_all_popovers();
        if !already_open && let Some(tx) = tx {
            crate::window::shortcuts::capture_overlay_origin(self.window, tx);
        }
    }

    /// Prepares to mount a blocking modal layer: runs [`Self::prepare_overlay_mount`]
    /// and dismisses any competing transient modals so at most one modal is active.
    pub(crate) fn prepare_modal_mount(
        &mut self,
        target: crate::ui_layers::ActiveModalLayer,
        already_open: bool,
        tx: Option<&Tx>,
    ) {
        self.prepare_overlay_mount(already_open, tx);
        self.window.dismiss_competing_transient_modals(Some(target));
    }

    /// Switches the active `G1` main surface, automatically enforcing `G3` `OnExit` cleanup
    /// whenever leaving [`ActiveSurface::Document`], and recording the canonical `G1` trace.
    pub(crate) fn transition_surface(&mut self, surface: ActiveSurface) {
        if surface != ActiveSurface::Document {
            self.window.abort_editor_gestures(self.workspace);
        }
        if surface != ActiveSurface::Settings {
            self.window.settings_panel.set_open(false);
            self.window.sub.dock.close_singleton(&PaneTab::Settings);
        }
        if surface != ActiveSurface::SyntaxStudio {
            self.window.syntax_studio.open = false;
            self.window.sub.dock.close_singleton(&PaneTab::SyntaxStudio);
        }
        self.window.set_active_surface_traced(surface);
    }

    /// Transitions to a singleton tool surface (Settings, Tasks, Problems, FolderBrowser, etc.),
    /// dismissing stale overlays/popovers and synchronizing `settings_panel`, `syntax_studio`,
    /// dock tool tab, and panel visibility.
    pub(crate) fn enter_singleton_surface(
        &mut self,
        surface: ActiveSurface,
        tab: PaneTab,
        settings_open: bool,
    ) {
        self.window.dismiss_competing_transient_modals(None);
        self.window.settings_panel.set_open(settings_open);
        self.window.syntax_studio.open = matches!(surface, ActiveSurface::SyntaxStudio);
        self.transition_surface(surface);
        self.window.sub.open_tool(tab);
        self.window.sub.sync_visibility(self.workspace);
    }
}
