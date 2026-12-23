//! Projects live [`WindowState`] overlay flags into the canonical `G2`
//! [`ActiveOverlaySet`] and unified `G1 + G2` [`HostWriteContext`].

use pica_workbench::state_graph::g2_runtime::{ActiveOverlaySet, HostWriteContext, OverlayKind};

use super::types::WindowState;

impl WindowState {
    /// Projects all mounted overlays on this window into the single-source `G2`
    /// bitset (`OverlayKind::ALL_BY_Z_DESC`).
    ///
    /// Pass `github_dialog_active = true` when the app-scoped GitHub dialog is
    /// owned by this window.
    #[must_use]
    pub(crate) fn overlay_set(&self, github_dialog_active: bool) -> ActiveOverlaySet {
        let sub = &self.sub;
        let mut set = ActiveOverlaySet::empty();
        set.set(OverlayKind::TabOverflow, sub.tab_overflow_open.is_some());
        set.set(OverlayKind::TabContextMenu, sub.tab_context_menu.is_some());
        set.set(
            OverlayKind::PluginApprovalModal,
            sub.plugin_approval_modal.is_some(),
        );
        set.set(OverlayKind::UnsavedPrompt, sub.unsaved_prompt.is_some());
        set.set(
            OverlayKind::DiscardRecoveryConfirm,
            sub.discard_recovery_confirm.is_some(),
        );
        set.set(
            OverlayKind::CodeLangPopover,
            sub.code_lang_popover.is_some(),
        );
        set.set(
            OverlayKind::LocationSiblings,
            sub.location_siblings.is_some(),
        );
        set.set(
            OverlayKind::BookmarksPopover,
            sub.bookmarks_popover.is_some(),
        );
        set.set(
            OverlayKind::MoveToWorkspaceModal,
            sub.move_to_workspace_modal.is_some(),
        );
        set.set(OverlayKind::HistoryModal, sub.history_ui.open);
        set.set(OverlayKind::GlossaryBrowser, sub.glossary_browser.open);
        set.set(
            OverlayKind::DefinitionPopover,
            sub.definition_popover.is_some(),
        );
        set.set(OverlayKind::SpellPopover, sub.spell.popover().is_some());
        set.set(OverlayKind::QuickFixPopover, sub.quickfix_popover.is_some());
        set.set(OverlayKind::SlashMenu, sub.slash_menu.is_open());
        set.set(OverlayKind::NotificationCenter, sub.notifications.is_open());
        set.set(OverlayKind::PublishWizard, sub.publish_wizard.is_open());
        set.set(
            OverlayKind::PublishRemoveConfirm,
            sub.publish_sidebar.confirming_remove(),
        );
        set.set(OverlayKind::GitHubDialog, github_dialog_active);
        set.set(OverlayKind::FeishuModal, sub.feishu.modal().is_some());
        set.set(OverlayKind::ComparisonDialog, sub.comparison.is_open());
        set.set(OverlayKind::SiteExport, sub.site_export.is_active());
        set.set(OverlayKind::SiteVisibility, sub.site_visibility.is_open());
        set.set(
            OverlayKind::FilesDialog,
            sub.files_panel.has_active_dialog(),
        );
        set.set(
            OverlayKind::SyntaxStudioGuard,
            self.syntax_studio.pending_guard.is_some(),
        );
        set.set(OverlayKind::RichBlockEditor, sub.rich_editor.is_open());
        set.set(OverlayKind::ExportDrawer, sub.export_panel.is_open());
        set.set(OverlayKind::QuickOpen, sub.quick_open.is_open());
        set.set(OverlayKind::CommandPalette, self.palette.is_open());
        set.set(OverlayKind::FileMenu, self.file_menu_open);
        set.set(OverlayKind::FindBar, self.find.is_open());
        set.set(OverlayKind::SettingsOverlay, self.settings_panel.is_open());
        set.set(
            OverlayKind::SyntaxStudioOverlay,
            self.syntax_studio.is_open(),
        );
        set
    }

    /// Captures the unified `G1 + G2` write-gate context for this window.
    #[must_use]
    pub(crate) fn host_write_context(
        &self,
        surface_is_document: bool,
        projection_read_only: bool,
        github_dialog_active: bool,
    ) -> HostWriteContext {
        HostWriteContext {
            surface_is_document,
            projection_read_only,
            overlays: self.overlay_set(github_dialog_active),
        }
    }
}
