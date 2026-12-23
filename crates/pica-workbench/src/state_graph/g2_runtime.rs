//! Production closed-loop runtime engine for `G2` (Overlay Stack & Focus Arbitration)
//! and unified `G1 + G2` document write gating.
//!
//! Replaces scattered manual `||` overlay chains (`has_blocking_overlay`) and
//! duplicated reverse-z-order `if/else` routing (`overlay_key`) with one
//! single-source authoritative overlay precedence table and structured
//! [`TransitionTrace`] diagnostics.

use super::{SubgraphId, TransitionEntry, TransitionOutcome, TransitionTrace};

pub use super::write_gate::{HostWriteContext, check_doc_write_allowed};

/// Every floating overlay, popover, drawer, and modal managed by Pica windows,
/// ordered strictly from highest to lowest visual z-order.
///
/// The discriminant order IS the single authoritative z-order contract shared by
/// overlay rendering, Escape routing, and editor-write blocking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum OverlayKind {
    /// Rank 1a: Tab overflow popover.
    TabOverflow = 0,
    /// Rank 1b: Tab right-click context menu.
    TabContextMenu = 1,
    /// Rank 2a: High-risk external plugin `DecisionCard` approval modal.
    PluginApprovalModal = 2,
    /// Rank 2b: Unsaved changes confirmation dialog.
    UnsavedPrompt = 3,
    /// Rank 2c: Crash-recovery draft discard confirmation dialog.
    DiscardRecoveryConfirm = 4,
    /// Rank 3a: Code block language picker popover.
    CodeLangPopover = 5,
    /// Rank 3b: Document location sibling switcher popover.
    LocationSiblings = 6,
    /// Rank 4a: Move-to-workspace full modal dialog.
    MoveToWorkspaceModal = 7,
    /// Rank 4b: Local history timeline modal.
    HistoryModal = 8,
    /// Rank 4c: Glossary vault browser modal.
    GlossaryBrowser = 9,
    /// Rank 5a: Footnote / glossary definition popover.
    DefinitionPopover = 10,
    /// Rank 5b: Spellcheck suggestion popover.
    SpellPopover = 11,
    /// Rank 5c: Diagnostic QuickFix popover.
    QuickFixPopover = 12,
    /// Rank 6: Persistent Notification Center popover.
    NotificationCenter = 13,
    /// Rank 7a: 5-step static site publish wizard modal.
    PublishWizard = 14,
    /// Rank 7b: Publish site removal confirmation modal.
    PublishRemoveConfirm = 15,
    /// Rank 7c: App-scoped GitHub OAuth / repo modal owned by this window.
    GitHubDialog = 16,
    /// Rank 7d: Feishu sync / review modal.
    FeishuModal = 17,
    /// Rank 7e: Disk conflict / recovery comparison diff modal.
    ComparisonDialog = 18,
    /// Rank 7f: Static site export progress/review modal.
    SiteExport = 19,
    /// Rank 7g: Site page visibility manager modal.
    SiteVisibility = 20,
    /// Rank 7h: Files panel rename/delete/create modal dialog.
    FilesDialog = 21,
    /// Rank 7i: Syntax Studio unsaved-draft guard dialog.
    SyntaxStudioGuard = 22,
    /// Rank 8: Single-document Export drawer.
    ExportDrawer = 23,
    /// Rank 9a: Fuzzy Quick Open (`Mod+P`).
    QuickOpen = 24,
    /// Rank 9b: Command Palette (`Mod+K` / `Mod+Shift+P`).
    CommandPalette = 25,
    /// Rank 10: Single-file badge dropdown menu.
    FileMenu = 26,
    /// Rank 11: Non-blocking document Find/Replace bar.
    FindBar = 27,
    /// Full-window surface overlay: Settings page (blocks document writes, passes keys to surface).
    SettingsOverlay = 28,
    /// Full-window surface overlay: Syntax Studio (blocks document writes, passes keys to surface).
    SyntaxStudioOverlay = 29,
    /// Rank 7j: Z-axis floating draft editor for atomic rich blocks (Math, Mermaid, Code, Image).
    RichBlockEditor = 30,
    /// Rank 5d: Non-blocking inline `/` slash block-insert menu (keeps editor focus & CJK IME live).
    SlashMenu = 31,
    /// Rank 3c: Document location line-bookmarks jump-back popover.
    BookmarksPopover = 32,
}

impl OverlayKind {
    /// All overlay variants in strict highest-to-lowest z-order.
    pub const ALL_BY_Z_DESC: [Self; 33] = [
        Self::TabOverflow,
        Self::TabContextMenu,
        Self::PluginApprovalModal,
        Self::UnsavedPrompt,
        Self::DiscardRecoveryConfirm,
        Self::CodeLangPopover,
        Self::LocationSiblings,
        Self::BookmarksPopover,
        Self::MoveToWorkspaceModal,
        Self::HistoryModal,
        Self::GlossaryBrowser,
        Self::DefinitionPopover,
        Self::SpellPopover,
        Self::QuickFixPopover,
        Self::SlashMenu,
        Self::NotificationCenter,
        Self::PublishWizard,
        Self::PublishRemoveConfirm,
        Self::GitHubDialog,
        Self::FeishuModal,
        Self::ComparisonDialog,
        Self::SiteExport,
        Self::SiteVisibility,
        Self::FilesDialog,
        Self::SyntaxStudioGuard,
        Self::RichBlockEditor,
        Self::ExportDrawer,
        Self::QuickOpen,
        Self::CommandPalette,
        Self::FileMenu,
        Self::FindBar,
        Self::SettingsOverlay,
        Self::SyntaxStudioOverlay,
    ];

    /// Corresponding node ID inside the canonical `G2` state graph.
    #[must_use]
    pub const fn g2_node_id(self) -> &'static str {
        match self {
            Self::TabOverflow | Self::TabContextMenu => "TabMenu",
            Self::PluginApprovalModal | Self::UnsavedPrompt | Self::DiscardRecoveryConfirm => {
                "ConfirmModal"
            }
            Self::CodeLangPopover | Self::LocationSiblings | Self::BookmarksPopover => {
                "UtilityPopover"
            }
            Self::MoveToWorkspaceModal | Self::HistoryModal | Self::GlossaryBrowser => {
                "SecondaryModal"
            }
            Self::DefinitionPopover
            | Self::SpellPopover
            | Self::QuickFixPopover
            | Self::SlashMenu => "EditorPopover",
            Self::NotificationCenter => "NotificationCenter",
            Self::PublishWizard
            | Self::PublishRemoveConfirm
            | Self::GitHubDialog
            | Self::FeishuModal
            | Self::ComparisonDialog
            | Self::SiteExport
            | Self::SiteVisibility
            | Self::FilesDialog
            | Self::SyntaxStudioGuard
            | Self::RichBlockEditor => "WorkspaceModal",
            Self::ExportDrawer => "ExportDrawer",
            Self::QuickOpen => "QuickOpen",
            Self::CommandPalette => "CommandPalette",
            Self::FileMenu => "FileMenu",
            Self::FindBar => "FindBar",
            Self::SettingsOverlay | Self::SyntaxStudioOverlay => "BaseSurface",
        }
    }

    /// Stable compact name used in [`TransitionTrace`] diagnostics.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::TabOverflow => "tab_overflow",
            Self::TabContextMenu => "tab_context_menu",
            Self::PluginApprovalModal => "plugin_approval_modal",
            Self::UnsavedPrompt => "unsaved_prompt",
            Self::DiscardRecoveryConfirm => "discard_recovery_confirm",
            Self::CodeLangPopover => "code_lang_popover",
            Self::LocationSiblings => "location_siblings",
            Self::BookmarksPopover => "bookmarks_popover",
            Self::MoveToWorkspaceModal => "move_to_workspace_modal",
            Self::HistoryModal => "history_modal",
            Self::GlossaryBrowser => "glossary_browser",
            Self::DefinitionPopover => "definition_popover",
            Self::SpellPopover => "spell_popover",
            Self::QuickFixPopover => "quickfix_popover",
            Self::SlashMenu => "slash_menu",
            Self::NotificationCenter => "notification_center",
            Self::PublishWizard => "publish_wizard",
            Self::PublishRemoveConfirm => "publish_remove_confirm",
            Self::GitHubDialog => "github_dialog",
            Self::FeishuModal => "feishu_modal",
            Self::ComparisonDialog => "comparison_dialog",
            Self::SiteExport => "site_export",
            Self::SiteVisibility => "site_visibility",
            Self::FilesDialog => "files_dialog",
            Self::SyntaxStudioGuard => "syntax_studio_guard",
            Self::RichBlockEditor => "rich_block_editor",
            Self::ExportDrawer => "export_drawer",
            Self::QuickOpen => "quick_open",
            Self::CommandPalette => "command_palette",
            Self::FileMenu => "file_menu",
            Self::FindBar => "find_bar",
            Self::SettingsOverlay => "settings_overlay",
            Self::SyntaxStudioOverlay => "syntax_studio_overlay",
        }
    }

    /// Whether mounting this overlay blocks background editor keyboard, paste,
    /// IME, and mutating plugin commits (`Write(S1)`).
    ///
    /// Single source of truth replacing `WindowState::has_blocking_overlay()`'s
    /// hand-maintained 18-branch boolean chain (`#548`, `#553`).
    #[must_use]
    pub const fn blocks_editor_input(self) -> bool {
        matches!(
            self,
            Self::PluginApprovalModal
                | Self::UnsavedPrompt
                | Self::DiscardRecoveryConfirm
                | Self::MoveToWorkspaceModal
                | Self::HistoryModal
                | Self::GlossaryBrowser
                | Self::PublishWizard
                | Self::PublishRemoveConfirm
                | Self::GitHubDialog
                | Self::FeishuModal
                | Self::ComparisonDialog
                | Self::SiteExport
                | Self::SiteVisibility
                | Self::FilesDialog
                | Self::RichBlockEditor
                | Self::ExportDrawer
                | Self::QuickOpen
                | Self::CommandPalette
                | Self::SettingsOverlay
                | Self::SyntaxStudioOverlay
        )
    }

    const fn bit(self) -> u64 {
        1u64 << (self as u8)
    }
}

/// Compact zero-allocation bitset of overlays currently mounted on one window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ActiveOverlaySet(u64);

impl ActiveOverlaySet {
    /// Empty overlay set (`BaseSurface`).
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Sets or clears `kind` in the active bitset.
    pub fn set(&mut self, kind: OverlayKind, active: bool) {
        if active {
            self.0 |= kind.bit();
        } else {
            self.0 &= !kind.bit();
        }
    }

    /// Returns `true` when `kind` is currently active.
    #[must_use]
    pub const fn is_active(self, kind: OverlayKind) -> bool {
        (self.0 & kind.bit()) != 0
    }

    /// Number of overlays currently mounted in this bitset.
    #[must_use]
    pub const fn active_count(self) -> u32 {
        self.0.count_ones()
    }

    /// Returns `true` when any blocking modal, drawer, palette, or full surface
    /// overlay prevents editor mutations (`Write(S1)`).
    #[must_use]
    pub fn blocks_editor_input(self) -> bool {
        if self.0 == 0 {
            return false;
        }
        OverlayKind::ALL_BY_Z_DESC
            .iter()
            .any(|&kind| self.is_active(kind) && kind.blocks_editor_input())
    }

    /// Returns the highest-z-order active overlay (excluding surface overlays), if any.
    #[must_use]
    pub fn topmost_floating(self) -> Option<OverlayKind> {
        OverlayKind::ALL_BY_Z_DESC.into_iter().find(|&kind| {
            !matches!(
                kind,
                OverlayKind::SettingsOverlay | OverlayKind::SyntaxStudioOverlay
            ) && self.is_active(kind)
        })
    }

    /// Active `G2` node ID corresponding to the foremost floating layer (or `"BaseSurface"`).
    #[must_use]
    pub fn active_g2_node(self) -> &'static str {
        self.topmost_floating()
            .map_or("BaseSurface", OverlayKind::g2_node_id)
    }
}

/// Normalized palette/quick-open shortcut intent extracted from a host key event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverlayPaletteShortcut {
    /// No palette-specific toggle or cross-switch shortcut matched.
    #[default]
    None,
    /// Dismisses the open Quick Open or Command Palette (`Esc`, `Mod+W`, symmetric toggle).
    Dismiss,
    /// Cross-switches from Quick Open into Command Palette (`Mod+K` / `Mod+Shift+P`).
    SwitchToPalette,
    /// Cross-switches from Command Palette into Quick Open (`Mod+P`).
    SwitchToQuickOpen,
}

/// Platform-independent key input snapshot fed to [`resolve_overlay_key`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverlayKeyInput {
    /// Raw key is `Escape` (with or without modifiers).
    pub is_escape: bool,
    /// Unmodified `Escape`.
    pub is_plain_escape: bool,
    /// Any of `Cmd` / `Ctrl` / `Alt` / `Logo` is held.
    pub has_global_mod: bool,
    /// A Rune text input widget currently holds keyboard focus.
    pub text_focused: bool,
    /// OS key-repeat event.
    pub key_repeat: bool,
    /// `MoveToWorkspaceModal` currently has its nested target picker open.
    pub move_ws_choosing_target: bool,
    /// Export drawer currently has its nested Format dropdown open.
    pub export_format_picker_open: bool,
    /// Export drawer currently shows its overwrite confirmation banner.
    pub export_pending_overwrite: bool,
    /// Palette / Quick Open toggle or cross-switch shortcut.
    pub palette_shortcut: OverlayPaletteShortcut,
}

/// Authoritative routing outcome produced by [`resolve_overlay_key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayKeyResolution {
    /// No overlay consumed or blocked the key; resume normal surface/shortcut dispatch.
    PassThrough,
    /// Mounted overlay handles the key itself while background shortcuts are blocked.
    DelegateToMountedOverlay {
        /// Overlay that blocked background shortcuts.
        owner: OverlayKind,
    },
    /// Dismiss the specified topmost overlay and optionally restore surface focus.
    CloseOverlay {
        /// Overlay to close.
        kind: OverlayKind,
        /// Whether focus must pop back via `restore_surface_focus`.
        restore_focus: bool,
    },
    /// Collapse the nested target picker inside `MoveToWorkspaceModal` first.
    CloseMoveWorkspaceTargetPicker,
    /// Dismiss the nested overwrite confirmation inside `ExportDrawer` first.
    CancelExportOverwrite,
    /// Cross-switch from `QuickOpen` to `CommandPalette`.
    SwitchQuickOpenToPalette,
    /// Cross-switch from `CommandPalette` to `QuickOpen`.
    SwitchPaletteToQuickOpen,
    /// Swallow key event with no state mutation (e.g. repeated toggle key).
    ConsumeNoop {
        /// Overlay that consumed the repeated shortcut.
        owner: OverlayKind,
    },
}

/// Routes a key event through active overlays in strict reverse visual z-order
/// matching `mount_overlays` (`#553`).
///
/// Pure function with zero UI dependencies: unit-testable in microseconds and
/// guaranteed never to drift between rendering priority and Escape handling.
#[must_use]
pub fn resolve_overlay_key(
    overlays: ActiveOverlaySet,
    input: OverlayKeyInput,
) -> OverlayKeyResolution {
    // Tier 1: Topmost tab menus (`TabOverflow` > `TabContextMenu`).
    if let Some(kind) = first_active(
        overlays,
        &[OverlayKind::TabOverflow, OverlayKind::TabContextMenu],
    ) {
        return anchored_popover_rule(kind, input, false);
    }

    // Tier 2: Topmost confirmation dialogs.
    if let Some(owner) = first_active(
        overlays,
        &[
            OverlayKind::PluginApprovalModal,
            OverlayKind::UnsavedPrompt,
            OverlayKind::DiscardRecoveryConfirm,
        ],
    ) {
        return OverlayKeyResolution::DelegateToMountedOverlay { owner };
    }

    // Tier 3: Anchored utility popovers (`CodeLangPopover` > `LocationSiblings` > `BookmarksPopover`).
    if overlays.is_active(OverlayKind::CodeLangPopover) {
        return anchored_popover_rule(OverlayKind::CodeLangPopover, input, true);
    }
    if overlays.is_active(OverlayKind::LocationSiblings) {
        return anchored_popover_rule(OverlayKind::LocationSiblings, input, false);
    }
    if overlays.is_active(OverlayKind::BookmarksPopover) {
        return anchored_popover_rule(OverlayKind::BookmarksPopover, input, true);
    }

    // Tier 4: Full-window secondary modals (`MoveToWorkspaceModal` > `HistoryModal` > `GlossaryBrowser`).
    if let Some(kind) = first_active(
        overlays,
        &[
            OverlayKind::MoveToWorkspaceModal,
            OverlayKind::HistoryModal,
            OverlayKind::GlossaryBrowser,
        ],
    ) {
        if input.is_escape {
            if kind == OverlayKind::MoveToWorkspaceModal && input.move_ws_choosing_target {
                return OverlayKeyResolution::CloseMoveWorkspaceTargetPicker;
            }
            return OverlayKeyResolution::CloseOverlay {
                kind,
                restore_focus: true,
            };
        }
        return OverlayKeyResolution::DelegateToMountedOverlay { owner: kind };
    }

    // Tier 5: Document-anchored popovers (`DefinitionPopover` > `SpellPopover` > `QuickFixPopover` > `SlashMenu`).
    if let Some(kind) = first_active(
        overlays,
        &[
            OverlayKind::DefinitionPopover,
            OverlayKind::SpellPopover,
            OverlayKind::QuickFixPopover,
            OverlayKind::SlashMenu,
        ],
    ) {
        return anchored_popover_rule(kind, input, false);
    }

    // Tier 6: Notification Center popover.
    if overlays.is_active(OverlayKind::NotificationCenter) {
        return anchored_popover_rule(OverlayKind::NotificationCenter, input, true);
    }

    // Tier 7: Workspace / sync modal dialogs.
    if let Some(owner) = first_active(
        overlays,
        &[
            OverlayKind::PublishWizard,
            OverlayKind::PublishRemoveConfirm,
            OverlayKind::GitHubDialog,
            OverlayKind::FeishuModal,
            OverlayKind::ComparisonDialog,
            OverlayKind::SiteExport,
            OverlayKind::SiteVisibility,
            OverlayKind::FilesDialog,
        ],
    ) {
        return OverlayKeyResolution::DelegateToMountedOverlay { owner };
    }
    if overlays.is_active(OverlayKind::SyntaxStudioGuard) {
        if input.is_escape {
            return OverlayKeyResolution::CloseOverlay {
                kind: OverlayKind::SyntaxStudioGuard,
                restore_focus: false,
            };
        }
        return OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::SyntaxStudioGuard,
        };
    }

    if overlays.is_active(OverlayKind::RichBlockEditor) {
        if input.is_escape {
            return OverlayKeyResolution::CloseOverlay {
                kind: OverlayKind::RichBlockEditor,
                restore_focus: true,
            };
        }
        return OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::RichBlockEditor,
        };
    }

    // Tier 8: Export drawer (nested dropdown > overwrite banner > drawer).
    if overlays.is_active(OverlayKind::ExportDrawer) {
        if input.is_escape {
            if input.export_format_picker_open {
                return OverlayKeyResolution::DelegateToMountedOverlay {
                    owner: OverlayKind::ExportDrawer,
                };
            }
            if input.export_pending_overwrite {
                return OverlayKeyResolution::CancelExportOverwrite;
            }
            return OverlayKeyResolution::CloseOverlay {
                kind: OverlayKind::ExportDrawer,
                restore_focus: true,
            };
        }
        return OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::ExportDrawer,
        };
    }

    // Tier 9: Quick Open & Command Palette (with symmetric toggle & cross-switch).
    if let Some(kind) = first_active(
        overlays,
        &[OverlayKind::QuickOpen, OverlayKind::CommandPalette],
    ) {
        return match input.palette_shortcut {
            OverlayPaletteShortcut::Dismiss => {
                if input.key_repeat {
                    OverlayKeyResolution::ConsumeNoop { owner: kind }
                } else {
                    OverlayKeyResolution::CloseOverlay {
                        kind,
                        restore_focus: true,
                    }
                }
            }
            OverlayPaletteShortcut::SwitchToPalette => {
                if input.key_repeat {
                    OverlayKeyResolution::ConsumeNoop { owner: kind }
                } else {
                    OverlayKeyResolution::SwitchQuickOpenToPalette
                }
            }
            OverlayPaletteShortcut::SwitchToQuickOpen => {
                if input.key_repeat {
                    OverlayKeyResolution::ConsumeNoop { owner: kind }
                } else {
                    OverlayKeyResolution::SwitchPaletteToQuickOpen
                }
            }
            OverlayPaletteShortcut::None => {
                OverlayKeyResolution::DelegateToMountedOverlay { owner: kind }
            }
        };
    }

    // Tier 10: Bottommost single-file badge menu.
    if overlays.is_active(OverlayKind::FileMenu) {
        return anchored_popover_rule(OverlayKind::FileMenu, input, false);
    }

    // Tier 11: Non-blocking Find bar.
    if overlays.is_active(OverlayKind::FindBar) && input.is_plain_escape && !input.text_focused {
        return OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::FindBar,
            restore_focus: true,
        };
    }

    OverlayKeyResolution::PassThrough
}

fn first_active(overlays: ActiveOverlaySet, candidates: &[OverlayKind]) -> Option<OverlayKind> {
    candidates.iter().copied().find(|&k| overlays.is_active(k))
}

fn anchored_popover_rule(
    kind: OverlayKind,
    input: OverlayKeyInput,
    restore_focus: bool,
) -> OverlayKeyResolution {
    if input.is_plain_escape {
        OverlayKeyResolution::CloseOverlay {
            kind,
            restore_focus,
        }
    } else if input.has_global_mod {
        OverlayKeyResolution::DelegateToMountedOverlay { owner: kind }
    } else {
        OverlayKeyResolution::PassThrough
    }
}

/// Appends a structured `G2` routing record to `trace` whenever an overlay
/// consumes or blocks a key event (leaving noisy `PassThrough` unlogged).
pub fn trace_overlay_resolution(
    trace: &mut TransitionTrace,
    overlays: ActiveOverlaySet,
    resolution: OverlayKeyResolution,
) {
    let from = overlays.active_g2_node();
    let entry = match resolution {
        OverlayKeyResolution::PassThrough => return,
        OverlayKeyResolution::DelegateToMountedOverlay { owner } => TransitionEntry {
            subgraph: SubgraphId::G2OverlayFocus,
            actor: "user".to_owned(),
            from_node: owner.g2_node_id().to_owned(),
            action: format!("block_bg_key({})", owner.slug()),
            to_node: owner.g2_node_id().to_owned(),
            outcome: TransitionOutcome::Denied(format!("captured by {}", owner.slug())),
            effects: Vec::new(),
        },
        OverlayKeyResolution::CloseOverlay { kind, .. } => {
            let mut next = overlays;
            next.set(kind, false);
            TransitionEntry {
                subgraph: SubgraphId::G2OverlayFocus,
                actor: "user".to_owned(),
                from_node: from.to_owned(),
                action: format!("dismiss({})", kind.slug()),
                to_node: next.active_g2_node().to_owned(),
                outcome: TransitionOutcome::Allowed,
                effects: Vec::new(),
            }
        }
        OverlayKeyResolution::CloseMoveWorkspaceTargetPicker => TransitionEntry {
            subgraph: SubgraphId::G2OverlayFocus,
            actor: "user".to_owned(),
            from_node: from.to_owned(),
            action: "dismiss_nested(move_ws_target_picker)".to_owned(),
            to_node: from.to_owned(),
            outcome: TransitionOutcome::Allowed,
            effects: Vec::new(),
        },
        OverlayKeyResolution::CancelExportOverwrite => TransitionEntry {
            subgraph: SubgraphId::G2OverlayFocus,
            actor: "user".to_owned(),
            from_node: from.to_owned(),
            action: "dismiss_nested(export_overwrite)".to_owned(),
            to_node: from.to_owned(),
            outcome: TransitionOutcome::Allowed,
            effects: Vec::new(),
        },
        OverlayKeyResolution::SwitchQuickOpenToPalette => TransitionEntry {
            subgraph: SubgraphId::G2OverlayFocus,
            actor: "user".to_owned(),
            from_node: "QuickOpen".to_owned(),
            action: "switch_palette".to_owned(),
            to_node: "CommandPalette".to_owned(),
            outcome: TransitionOutcome::Allowed,
            effects: Vec::new(),
        },
        OverlayKeyResolution::SwitchPaletteToQuickOpen => TransitionEntry {
            subgraph: SubgraphId::G2OverlayFocus,
            actor: "user".to_owned(),
            from_node: "CommandPalette".to_owned(),
            action: "switch_quick_open".to_owned(),
            to_node: "QuickOpen".to_owned(),
            outcome: TransitionOutcome::Allowed,
            effects: Vec::new(),
        },
        OverlayKeyResolution::ConsumeNoop { owner } => TransitionEntry {
            subgraph: SubgraphId::G2OverlayFocus,
            actor: "user".to_owned(),
            from_node: owner.g2_node_id().to_owned(),
            action: format!("swallow_repeat({})", owner.slug()),
            to_node: owner.g2_node_id().to_owned(),
            outcome: TransitionOutcome::Allowed,
            effects: Vec::new(),
        },
    };
    trace.record(entry);
}
