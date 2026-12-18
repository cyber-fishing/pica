//! Shared host enums, modal/popover state structs, and session-restore payload types.

use std::collections::BTreeSet;
use std::path::PathBuf;

use pica_settings::{SessionState, TextPosition};
use pica_workspace::{DocumentId, LoadedDocument, WorkspacePath};

use crate::dock::{PaneSlotId, PaneTab};

/// Startup and lifecycle hosting mode of the Pica single-host process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DesktopHostMode {
    /// Normal interactive desktop GUI launch.
    #[default]
    Desktop,
    /// Windowless keep-alive Rune host (`--background`): starts hidden without a
    /// macOS Dock icon and attaches a GUI window instantly on reopen or IPC.
    Background,
    /// Pure headless daemon (`--serve`): never initializes Rune or AppKit.
    Serve,
}

impl DesktopHostMode {
    /// Canonical lowercase mode identifier reported in status payloads.
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Background => "background",
            Self::Serve => "serve",
        }
    }
}

/// Auto-dismiss duration for the top-of-document action micro-toast (seconds).
pub(crate) const DOC_FLASH_SECS: f64 = 2.0;

/// Kind of ephemeral top-of-document confirmation pill shown above the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DocFlashKind {
    /// Document saved cleanly (`✓ 已保存`).
    Saved,
    /// Document formatted with edits (`✓ 已格式化`).
    Formatted,
    /// Document already conformed to formatting rules (`✓ 已符合格式`).
    AlreadyFormatted,
    /// Format skipped because the document is locked read-only.
    ReadOnly,
}

/// Ephemeral top-of-document floating feedback state for lightweight actions
/// such as Save and Format.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DocActionFlash {
    pub(crate) doc_id: DocumentId,
    pub(crate) kind: DocFlashKind,
    /// Logical clock expiry (`None` until promoted on the next `poll` when triggered without `Tx`).
    pub(crate) expires_at: Option<f64>,
}

/// Active left-sidebar tab controlled by the Activity Bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum SidebarTab {
    /// Hierarchical workspace file tree (`files_panel`).
    #[default]
    Files,
    /// Full-text workspace search (`workspace_search::search_view`).
    Search,
    /// Static site publish targets (`publish_panel`).
    Publish,
}

/// Active main-pane surface displayed inside a window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ActiveSurface {
    /// Active Markdown or plain-text editor document (default).
    #[default]
    Document,
    /// Gallery / List Folder Browser (`folders`).
    FolderBrowser,
    /// Virtualized read-only PDF viewer (`pdf_viewer`).
    Pdf(WorkspacePath),
    /// Standalone image / audio / video / binary resource viewer (`resource_viewer`).
    Resource(WorkspacePath),
    /// Workspace Problems & QuickFix page (`problems`).
    Problems,
    /// Agent Review Center page (`review`).
    Review,
    Tasks,
    /// `#425` Artifact revision history, diff & restore viewer (`artifact_panel`).
    Artifacts,
    /// 10-section Settings page (`settings`).
    Settings,
    /// Independent Syntax Studio surface (`syntax_studio`).
    SyntaxStudio,
}

/// Operating mode of a workbench window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum WindowSessionMode {
    /// Full Workspace mode managing a folder of Markdown notes & media.
    #[default]
    Workspace,
    /// Standalone Single-File editor mode: edits one external file without
    /// scanning, polluting, or backing up its parent folder.
    SingleFile {
        /// Workspace-relative file name inside its parent folder.
        file_rel: String,
    },
    /// Lightweight Quick Note notebook mode backed by the configured Inbox folder
    /// (`~/Documents/Pica/Inbox`).
    ///
    /// Active document identity comes strictly from `DocumentRegistry` / active tab;
    /// `session_placeholders` records ONLY empty scratch files created in THIS session
    /// that have not yet been edited or saved, so existing historical empty Inbox files
    /// are NEVER auto-deleted on leave.
    QuickNote {
        /// Inbox-relative paths created empty in THIS session and still untouched.
        session_placeholders: BTreeSet<String>,
    },
}

impl WindowSessionMode {
    #[must_use]
    pub(crate) const fn is_workspace(&self) -> bool {
        matches!(self, Self::Workspace)
    }

    #[must_use]
    pub(crate) const fn is_single_file(&self) -> bool {
        matches!(self, Self::SingleFile { .. })
    }

    #[must_use]
    pub(crate) const fn is_quick_note(&self) -> bool {
        matches!(self, Self::QuickNote { .. })
    }

    #[must_use]
    pub(crate) const fn hide_workspace_chrome(&self) -> bool {
        !self.is_workspace()
    }
}

/// One cached sibling entry shown in the Document Location breadcrumb popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocationSiblingEntry {
    /// Workspace-relative `/`-separated path.
    pub(crate) rel_path: String,
    /// Display file or folder name.
    pub(crate) name: String,
    /// Optional extracted H1/frontmatter title for Markdown notes.
    pub(crate) title: Option<String>,
    /// Whether this entry is a subdirectory.
    pub(crate) is_dir: bool,
}

/// Active frosted sibling-switcher dropdown opened from a breadcrumb segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocationSiblingPopover {
    /// Target workspace-relative directory (`""` = workspace root).
    pub(crate) dir: String,
    /// Rune element key of the breadcrumb trigger that anchored this popover.
    pub(crate) anchor_key: String,
    /// Human-readable directory heading.
    pub(crate) heading: String,
    /// Cached direct children of `dir` (folders first, then notes).
    pub(crate) entries: Vec<LocationSiblingEntry>,
    /// Currently active workspace-relative path (highlighted with checkmark).
    pub(crate) active_rel: String,
    /// Keyboard-highlighted row index (`Up` / `Down` / `Enter`).
    pub(crate) selected: usize,
}

/// Recently modified Markdown note entry displayed on the Empty Workspace Stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EmptyStageNote {
    /// Workspace-relative `/`-separated path.
    pub(crate) rel_path: String,
    /// Extracted H1 / frontmatter title (or file stem fallback).
    pub(crate) title: String,
}

/// Deferred action paused behind the Unsaved Changes Save / Don't Save / Cancel modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingDirtyAction {
    /// Close one document tab in the active window (legacy single-pane path).
    CloseDocument(DocumentId),
    /// Close one specific tab in a specific split pane slot.
    ClosePaneTab {
        /// Owning split pane slot.
        slot: PaneSlotId,
        /// Tab to close.
        tab: PaneTab,
    },
    /// Close multiple tabs in a specific split pane slot (Close Others / Right / All).
    CloseManyTabs {
        /// Owning split pane slot.
        slot: PaneSlotId,
        /// Tabs to close.
        tabs: Vec<PaneTab>,
    },
    /// Close an entire split pane slot.
    ClosePane(PaneSlotId),
    /// Close the current native window.
    CloseWindow,
    /// Switch the workspace folder (optionally opening one file right after).
    SwitchWorkspace {
        /// Target canonical or existing workspace directory.
        folder: PathBuf,
        /// Optional workspace-relative file to open after switching.
        open_file: Option<String>,
    },
    /// Open a standalone external file in Single-File mode (no host-folder pollution).
    OpenSingleFile {
        /// Canonical file path to open.
        file: PathBuf,
    },
    /// Start a blank Quick Note in the Inbox folder.
    StartQuickNote,
    /// Open or switch to an existing Inbox note while in Quick Note mode.
    OpenInboxNote {
        /// Normalized relative path inside the active Inbox folder.
        rel_path: String,
    },
    /// Return the window to the Workspace Launcher screen.
    ShowLauncher,
    /// Quit the entire application.
    QuitApp,
}

/// Active anchored code-block language picker popover (`FencedCodeBlock` badge or Command Palette).
#[derive(Clone, Debug)]
pub(crate) struct CodeLanguagePopover {
    /// Target document owning the fenced code block.
    pub(crate) doc_id: DocumentId,
    /// Top-level block index of the fenced code block.
    pub(crate) block_index: usize,
    /// Byte offset inside the block (relative to `top_level_range(block_index).start`) for live offset resolution.
    pub(crate) rel_offset: usize,
    /// Rune element key to anchor the popover beneath.
    pub(crate) anchor_key: String,
    /// Current info-string language when the picker opened.
    pub(crate) current_language: String,
    /// Filter / custom language input.
    pub(crate) filter: rune::TextEdit,
}

/// Active right-click context menu anchored to a tab in a specific split pane.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TabContextMenuState {
    /// Split pane slot containing the tab.
    pub slot: PaneSlotId,
    /// Clicked tab.
    pub tab: PaneTab,
    /// Window-coordinate anchor `[x, y]`.
    pub pos: [f32; 2],
}

/// Active Unsaved Changes modal prompt waiting for Save / Don't Save / Cancel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnsavedPrompt {
    /// Dirty documents that still require a user decision.
    pub documents: Vec<DocumentId>,
    /// Deferred destructive action to resume if the user chooses Save or Don't Save.
    pub action: PendingDirtyAction,
}

/// User choice in the Unsaved Changes modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnsavedPromptChoice {
    /// Save every dirty document, then continue the deferred action.
    Save,
    /// Discard unsaved edits (and recovery drafts) and continue the deferred action.
    DontSave,
    /// Dismiss the modal and keep editing.
    Cancel,
}

/// Background-extracted sibling note titles for [`LocationSiblingPopover`].
pub(in crate::workbench_host) type SiblingTitlesPayload = (String, Vec<(String, Option<String>)>);

/// Pre-loaded Markdown documents from a background startup session restore.
pub(crate) struct PreparedSessionRestore {
    pub(in crate::workbench_host) session: SessionState,
    pub(in crate::workbench_host) loaded_markdown: Vec<LoadedDocument>,
    pub(in crate::workbench_host) failed_markdown: Vec<(WorkspacePath, String)>,
}

/// Restored session view state waiting for an asynchronous staged Markdown open
/// to attach into its target split pane before applying projection/caret/scroll.
#[derive(Clone, Debug)]
pub(crate) struct PendingTabRestore {
    /// Target split pane slot where this tab belongs.
    pub(crate) target_slot: PaneSlotId,
    /// Workspace-relative path of the Markdown tab being restored.
    pub(crate) path: WorkspacePath,
    /// Restored view position (projection, anchor/head, scroll).
    pub(crate) position: TextPosition,
    /// Whether this tab was the active tab in `target_slot`.
    pub(crate) make_active: bool,
    /// Whether `target_slot` was the active pane in the window.
    pub(crate) is_active_pane: bool,
    /// Full saved workspace-relative tab order for `target_slot` so out-of-order
    /// async completions still land in their saved tab strip positions.
    pub(crate) pane_tab_order: Vec<WorkspacePath>,
    /// User navigation generation captured when this restore was queued; if the
    /// user switches tabs/panes before completion, we attach without stealing focus.
    pub(crate) user_nav_gen: u64,
}

/// Saved scroll anchor for a document tab so switching tabs and returning
/// restores the exact viewport position without bounce (`Tx::read_anchor` +
/// `Tx::scroll_key_to`), falling back to `fallback_y` for short non-virtualized docs.
#[derive(Clone, Debug)]
pub(crate) struct SavedDocScroll {
    pub virtual_anchor: Option<(String, f32)>,
    pub fallback_y: f32,
}
