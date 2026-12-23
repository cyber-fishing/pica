//! Single-authority UI overlay layer arbitration for Pica windows.
//!
//! Enforces two structural hierarchy invariants across both state transitions
//! and view mounting (`mount_overlays`, status bar, projection switcher,
//! table menu, and menubar):
//! 1. **At most one blocking modal/drawer** renders at a time (`ActiveModalLayer`),
//!    selected in strict priority order aligned with `G2` (`OverlayKind`).
//! 2. **At most one anchored popover/menu** renders at a time (`ActivePopoverLayer`),
//!    and **zero** popovers render whenever any blocking modal is active.

use pica_workbench::plugins::ids as plugin_ids;

use crate::state::{WindowState, WorkbenchState};
use crate::workbench_chrome::effective_surface;
use crate::workbench_host::ActiveSurface;

/// Priority-ordered blocking modal / drawer / confirmation layers.
///
/// Only the highest-priority active variant mounts visually on any frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ActiveModalLayer {
    PluginApproval,
    UnsavedPrompt,
    DiscardRecovery,
    /// Child manager that may launch over `PublishWizard` or `SiteExport`.
    SiteVisibility,
    MoveToWorkspace,
    LocalHistory,
    GlossaryBrowser,
    PublishWizard,
    PublishRemoveConfirm,
    GitHubDialog,
    FeishuModal,
    Comparison,
    SiteExport,
    FilesDialog,
    SyntaxStudioGuard,
    RichBlockEditor,
    ExportDrawer,
    QuickOpen,
    CommandPalette,
}

/// Priority-ordered anchored floating popover / menu layers.
///
/// Suppressed unconditionally whenever [`resolve_active_modal`] is `Some(_)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ActivePopoverLayer {
    TabOverflow,
    TabContextMenu,
    CodeLang,
    LocationSiblings,
    Bookmarks,
    Definition,
    Spell,
    QuickFix,
    SlashMenu,
    NotificationCenter,
    ProjectionMenu,
    TableMenu,
    MenubarMenu,
    FileMenu,
}

/// Resolves the single active blocking modal layer for `window_key`, if any.
#[must_use]
pub(crate) fn resolve_active_modal(
    state: &WorkbenchState,
    window: &WindowState,
    window_key: &str,
) -> Option<ActiveModalLayer> {
    let github_owns = state.app.github.has_dialog()
        && state
            .app
            .github
            .owns_window(window_key, |k| state.windows.contains_key(k));
    resolve_window_modal(window, github_owns, |doc_id| {
        state.workspace.document_path(doc_id).is_some()
            && state.workspace.document(doc_id).is_some()
    })
}

/// Resolves the single active blocking modal layer using only `&WindowState`
/// (used by views that do not borrow `&WorkbenchState` directly).
#[must_use]
pub(crate) fn resolve_window_modal(
    window: &WindowState,
    github_dialog_active: bool,
    doc_available: impl Fn(pica_workspace::DocumentId) -> bool,
) -> Option<ActiveModalLayer> {
    let sub = &window.sub;
    let plugins = &window.settings_panel.applied_settings().plugins;

    if sub.plugin_approval_modal.is_some() {
        return Some(ActiveModalLayer::PluginApproval);
    }
    if sub.unsaved_prompt.is_some() {
        return Some(ActiveModalLayer::UnsavedPrompt);
    }
    if sub.discard_recovery_confirm.is_some() {
        return Some(ActiveModalLayer::DiscardRecovery);
    }
    if sub.site_visibility.is_open() {
        return Some(ActiveModalLayer::SiteVisibility);
    }
    if sub.move_to_workspace_modal.is_some() {
        return Some(ActiveModalLayer::MoveToWorkspace);
    }
    if sub.history_ui.open && window.active_document_id().is_some_and(doc_available) {
        return Some(ActiveModalLayer::LocalHistory);
    }
    if sub.glossary_browser.open {
        return Some(ActiveModalLayer::GlossaryBrowser);
    }
    if plugins.enabled(plugin_ids::SITE_PUBLISHING) && sub.publish_wizard.is_open() {
        return Some(ActiveModalLayer::PublishWizard);
    }
    if sub.publish_sidebar.confirming_remove() {
        return Some(ActiveModalLayer::PublishRemoveConfirm);
    }
    if plugins.enabled(plugin_ids::GITHUB) && github_dialog_active {
        return Some(ActiveModalLayer::GitHubDialog);
    }
    if plugins.enabled(plugin_ids::FEISHU) && sub.feishu.modal().is_some() {
        return Some(ActiveModalLayer::FeishuModal);
    }
    if sub.comparison.is_open() {
        return Some(ActiveModalLayer::Comparison);
    }
    if sub.site_export.is_active() {
        return Some(ActiveModalLayer::SiteExport);
    }
    if sub.files_panel.has_active_dialog() {
        return Some(ActiveModalLayer::FilesDialog);
    }
    if window.syntax_studio.pending_guard.is_some() {
        return Some(ActiveModalLayer::SyntaxStudioGuard);
    }
    if sub.rich_editor.is_open() {
        return Some(ActiveModalLayer::RichBlockEditor);
    }
    if sub.export_panel.is_open() {
        return Some(ActiveModalLayer::ExportDrawer);
    }
    if sub.quick_open.is_open() {
        return Some(ActiveModalLayer::QuickOpen);
    }
    if window.palette.is_open() {
        return Some(ActiveModalLayer::CommandPalette);
    }
    None
}

/// Resolves the single active anchored popover/menu layer for `window_key`.
///
/// Always returns `None` while any [`ActiveModalLayer`] is active so transient
/// popovers never float behind or collide with blocking dialogs.
#[must_use]
pub(crate) fn resolve_active_popover(
    state: &WorkbenchState,
    window: &WindowState,
    window_key: &str,
) -> Option<ActivePopoverLayer> {
    if resolve_active_modal(state, window, window_key).is_some() {
        return None;
    }
    resolve_window_popover(window)
}

/// Resolves the single active popover layer using only `&WindowState`, returning
/// `None` if any window-local blocking modal is open.
#[must_use]
pub(crate) fn resolve_window_popover_unblocked(window: &WindowState) -> Option<ActivePopoverLayer> {
    if resolve_window_modal(window, false, |_| true).is_some() {
        return None;
    }
    resolve_window_popover(window)
}

fn resolve_window_popover(window: &WindowState) -> Option<ActivePopoverLayer> {
    let sub = &window.sub;
    let plugins = &window.settings_panel.applied_settings().plugins;
    let doc_surface = effective_surface(window) == ActiveSurface::Document;
    let active_doc = window.active_document_id();

    if sub.tab_overflow_open.is_some() {
        return Some(ActivePopoverLayer::TabOverflow);
    }
    if sub.tab_context_menu.is_some() {
        return Some(ActivePopoverLayer::TabContextMenu);
    }
    if sub.code_lang_popover.is_some() {
        return Some(ActivePopoverLayer::CodeLang);
    }
    if sub.location_siblings.is_some() {
        return Some(ActivePopoverLayer::LocationSiblings);
    }
    if doc_surface && sub.bookmarks_popover.is_some() {
        return Some(ActivePopoverLayer::Bookmarks);
    }
    if doc_surface
        && let Some(popover) = &sub.definition_popover
        && popover.doc_id.is_none_or(|d| active_doc == Some(d))
    {
        return Some(ActivePopoverLayer::Definition);
    }
    if doc_surface
        && let Some(popover) = sub.spell.popover()
        && active_doc == Some(popover.doc_id)
    {
        return Some(ActivePopoverLayer::Spell);
    }
    if doc_surface
        && plugins.enabled(plugin_ids::MARKDOWN_CHECKS)
        && let Some(popover) = &sub.quickfix_popover
        && active_doc == Some(popover.doc_id)
        && sub.problems.active_doc_id() == Some(popover.doc_id)
        && sub
            .problems
            .active_rows()
            .get(popover.diagnostic_index)
            .is_some()
    {
        return Some(ActivePopoverLayer::QuickFix);
    }
    if doc_surface && sub.slash_menu.is_open() {
        return Some(ActivePopoverLayer::SlashMenu);
    }
    if sub.notifications.is_open() {
        return Some(ActivePopoverLayer::NotificationCenter);
    }
    if doc_surface && sub.projection_menu.is_some() {
        return Some(ActivePopoverLayer::ProjectionMenu);
    }
    if doc_surface && sub.table_menu.open {
        return Some(ActivePopoverLayer::TableMenu);
    }
    if sub.open_menu.is_some() {
        return Some(ActivePopoverLayer::MenubarMenu);
    }
    if window.file_menu_open && sub.session_mode.is_single_file() && doc_surface {
        return Some(ActivePopoverLayer::FileMenu);
    }
    None
}

impl WindowState {
    /// Dismisses every transient floating popover, dropdown, and context menu
    /// owned by this window (`sub` popovers + `file_menu_open`).
    pub(crate) fn dismiss_all_popovers(&mut self) {
        self.sub.close_transient_popovers();
        self.file_menu_open = false;
    }

    /// Dismisses competing transient modals and all popovers before mounting
    /// `keep` (or switching primary surfaces when `keep` is `None`).
    ///
    /// Preserves critical user-consent gates (`UnsavedPrompt`, `DiscardRecovery`,
    /// `PluginApproval`) and parent workflows when launching `SiteVisibility`.
    pub(crate) fn dismiss_competing_transient_modals(&mut self, keep: Option<ActiveModalLayer>) {
        self.dismiss_all_popovers();

        if keep != Some(ActiveModalLayer::CommandPalette) {
            self.palette.close();
        }
        if keep != Some(ActiveModalLayer::QuickOpen) {
            self.sub.quick_open.close();
        }
        if keep != Some(ActiveModalLayer::ExportDrawer) {
            self.sub.export_panel.close();
        }
        if keep != Some(ActiveModalLayer::GlossaryBrowser) {
            self.sub.glossary_browser.close();
        }
        if keep != Some(ActiveModalLayer::LocalHistory) {
            self.sub.history_ui.dismiss();
        }
        if keep != Some(ActiveModalLayer::MoveToWorkspace) {
            self.sub.move_to_workspace_modal = None;
        }
        if keep != Some(ActiveModalLayer::Comparison) {
            self.sub.comparison.close();
        }
        if keep != Some(ActiveModalLayer::SiteVisibility) {
            self.sub.site_visibility.close();
        }
        if keep != Some(ActiveModalLayer::RichBlockEditor) {
            self.sub.rich_editor.cancel();
        }
    }
}
