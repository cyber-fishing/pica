//! Master workbench orchestration bridging all desktop UI panels, overlays,
//! multi-pane dock, persistence, IPC/MCP, and plugin lifecycle transitions into
//! [`crate::state::WorkbenchState`] and [`crate::state::WindowState`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pica_github::{Client as GitHubClient, Endpoints as GitHubEndpoints};
use pica_mcp::{PreviewStatus, ProposalId, ProposalManifest, ProposalOutcome};
use pica_publish::{
    MemoryCredentials, PublishContext, PublishService, Registry as PublishRegistry,
};
use pica_settings::{
    MarkdownViewMode, PaneSession, PdfZoom, RecentKind, SessionState, Settings, ViewPosition,
    WindowFrame, user_data_dir,
};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workbench::quit::QuitConfirmation;
use pica_workbench::tasks::{
    Completion, Phase as TaskPhase, Progress as TaskProgress, Scope as TaskScope, TaskKind,
    TaskToken,
};
use pica_workspace::{
    DiskState, DocumentId, OpenStart, RecoveryDraft, WorkspacePath, WorkspaceSession,
};
use rune::{Tx, Waker};

use crate::commands::CommandEffect;
use crate::comparison::{ComparisonDialog, ComparisonKind, ComparisonResolution};
use crate::dock::{ClosedTabTarget, PaneTab, ReturnOrigin, WindowDock};
use crate::document_location::LocationAction;
use crate::editor_decorations::{AgentDecorationStore, QuickFixPopover};
use crate::export_panel::{ExportPanel, ExportTarget, ExportTerminalEvent, ExportToastKind};
use crate::feishu_panel::{FeishuCommand, FeishuHostAction, FeishuHostState};
use crate::files_panel::{FilesAction, FilesPanel};
use crate::folders::{FolderAction, FolderBrowserState};
use crate::github_panel::{
    DocsPublishContext, GitHubHostAction, GitHubHostState, GitHubNoticeKind,
};
use crate::i18n::LocaleHost;
use crate::ipc_mcp_host::{
    IpcEvent, LiveWorkspace, SingleInstanceHost, map_write_mode, parse_write_mode_override,
};
use crate::media_import::{
    ImportEvent, MediaImportHost, commit_imported_references, partition_dropped_files,
};
use crate::menus::MenuCommand;
use crate::pdf_viewer::{PdfAction, PdfTabState, PdfZoomMode};
use crate::persistence::{
    AutosaveController, RecoveryController, STAGED_OPEN_THRESHOLD_BYTES, SaveFlow,
    SessionPersistence, StagedOpenHost, build_session_state, capped_session_tabs, make_tab_session,
    pdf_tab_position, resource_tab_position, text_tab_position,
};
use crate::plugins::PluginTransition;
use crate::problems::{ProblemsAction, ProblemsCommand, ProblemsState};
use crate::publish_panel::{
    PublishHostAction, PublishNoticeKind, PublishSidebarState, PublishWizardState, WizardLaunch,
};
use crate::quick_open::{QuickOpen, QuickOpenAction};
use crate::resource_viewer::{ResourceAction, ResourceTabState};
use crate::review::{ReviewAction, ReviewCommand, ReviewState};
use crate::rich_islands::RichIslandHub;
use crate::rich_islands::mermaid::MermaidZoomMap;
use crate::rich_islands::table::TableMenuState;
use crate::site_export::{
    SaveAllOutcome, SiteExportCommand, SiteExportFlow, SiteExportTerminalEvent,
    SiteExportToastKind, prompt_output_folder,
};
use crate::site_visibility::SiteVisibilityDialog;
use crate::state::{WindowHost as _, WorkbenchError, WorkbenchRead, WorkbenchState};
use crate::status_chrome::{
    NotificationCenterHost, ResultAction, StatusAction, TaskActionPayload, TaskCenterHost,
    ToastHost, ToastItem, ToastSeverity,
};
use crate::sync_panel::{SyncHostAction, SyncPanelState};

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
    /// Document heading outline (`workspace_search::outline_view`).
    Outline,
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
    /// 10-section Settings page (`settings`).
    Settings,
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
    /// Lightweight Quick Note mode backed by the configured Inbox folder
    /// (`~/Documents/Pica/Inbox`). Untouched empty quick notes are automatically
    /// cleaned up when leaving so zero empty scratch files accumulate.
    QuickNote {
        /// Workspace-relative filename inside the Inbox folder.
        note_rel: String,
        /// Flips to `true` once the user types content, pastes media, or saves.
        touched: bool,
    },
}

impl WindowSessionMode {
    #[must_use]
    pub(crate) const fn is_workspace(&self) -> bool {
        matches!(self, Self::Workspace)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn is_single_file(&self) -> bool {
        matches!(self, Self::SingleFile { .. })
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn is_quick_note(&self) -> bool {
        matches!(self, Self::QuickNote { .. })
    }

    #[must_use]
    pub(crate) const fn hide_workspace_chrome(&self) -> bool {
        !self.is_workspace()
    }
}

/// Modal state for migrating a Quick Note or Single File (with all referenced
/// media rewritten losslessly) into a chosen Workspace.
#[derive(Clone, Debug)]
pub(crate) struct MoveToWorkspaceModal {
    /// Target workspace directory currently selected.
    pub(crate) target_workspace: Option<PathBuf>,
    /// Optional workspace-relative subfolder (e.g. `notes/reading`).
    pub(crate) subfolder: rune::TextEdit,
    /// Target Markdown filename (auto-suggested from H1 heading).
    pub(crate) filename: rune::TextEdit,
    /// Whether to switch the window to the target workspace after migrating.
    pub(crate) open_target: bool,
    /// Inline validation or I/O error message, if any.
    pub(crate) error: Option<String>,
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
        slot: crate::dock::PaneSlotId,
        /// Tab to close.
        tab: PaneTab,
    },
    /// Close multiple tabs in a specific split pane slot (Close Others / Right / All).
    CloseManyTabs {
        /// Owning split pane slot.
        slot: crate::dock::PaneSlotId,
        /// Tabs to close.
        tabs: Vec<PaneTab>,
    },
    /// Close an entire split pane slot.
    ClosePane(crate::dock::PaneSlotId),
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
    /// Return the window to the Workspace Launcher screen.
    ShowLauncher,
    /// Quit the entire application.
    QuitApp,
}

/// Active right-click context menu anchored to a tab in a specific split pane.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TabContextMenuState {
    /// Split pane slot containing the tab.
    pub slot: crate::dock::PaneSlotId,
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

/// Application-wide subsystems shared across all native windows.
pub(crate) struct AppSubsystems {
    /// Active locale state synchronized with `settings.general.language`.
    pub(crate) locale: LocaleHost,
    /// Optional single-instance Unix IPC listener (enabled in desktop runs, `None` in tests).
    pub(crate) single_instance: Option<SingleInstanceHost>,
    /// Shared rich editor islands (RaTeX math, native Mermaid, Tree-sitter highlight, media).
    pub(crate) islands: RichIslandHub,
    /// App-wide GitHub OAuth account, device flow, repo creation, and Docs Site publish.
    pub(crate) github: GitHubHostState,
    /// Session-scoped in-memory publish credentials shared across Publish sidebar and wizard.
    pub(crate) publish_credentials: Arc<MemoryCredentials>,
    /// Process-wide shared user keybindings (`keybindings.toml`) synced across windows.
    pub(crate) keybindings: crate::keybindings::SharedKeybindings,
    /// Rune [`AppHandle`] for dynamic native macOS/Win32 menu bar rebuilds.
    pub(crate) app_handle: std::rc::Rc<std::cell::RefCell<Option<rune::AppHandle<WorkbenchState>>>>,
    /// Last native-menu state fingerprint pushed through [`rune::AppHandle::set_menu`].
    pub(crate) last_menu_signature: Option<u64>,
    /// macOS 2-second double-`Cmd+Q` quit confirmation state.
    pub(crate) quit_confirmation: QuitConfirmation<String>,
    /// Last custom `(sans, mono)` font family pair pushed via `Tx::set_font_families`.
    pub(crate) last_font_families: Option<(String, String)>,
    /// Plan A: live in-memory Agent changeset store for inline Keep/Undo review.
    pub(crate) inline_review: crate::agent_inline_review::InlineReviewStore,
    /// Local-only persistent usage duration, daily open frequency, and lifetime line/word tracker.
    pub(crate) usage_tracker: crate::usage_stats::AppUsageTracker,
    /// Last `pending_review_attention` rendered to the macOS Dock / taskbar icon.
    pub(crate) last_app_icon_state: Option<bool>,
    /// Last OS color scheme pushed via [`rune::AppHandle::set_color_scheme`].
    pub(crate) last_color_scheme: Option<pica_settings::ThemeSetting>,
    /// Native OS menu bar / system tray host for Quick Note & Workspace switching.
    pub(crate) tray: crate::tray_host::TrayHost,
}

impl AppSubsystems {
    /// Initializes application-wide subsystems.
    pub(crate) fn new(
        settings: &Settings,
        isolated: bool,
        single_instance: Option<SingleInstanceHost>,
    ) -> Self {
        let locale = if isolated {
            LocaleHost::isolated(settings.general.language)
        } else {
            LocaleHost::new(settings.general.language)
        };

        let github = if isolated {
            GitHubHostState::new(Arc::new(
                crate::github_panel::LiveGitHubService::memory_only(
                    GitHubClient::new(GitHubEndpoints::github()),
                    None,
                ),
            ))
        } else {
            let mut gh = GitHubHostState::production();
            gh.set_site_publishing_enabled(settings.plugins.enabled(plugin_ids::SITE_PUBLISHING));
            gh
        };
        let single_instance = if isolated {
            single_instance
        } else {
            single_instance.or_else(|| SingleInstanceHost::acquire_user().ok())
        };
        let keybindings = if isolated {
            crate::keybindings::KeybindingsHost::shared_in_memory()
        } else {
            crate::keybindings::KeybindingsHost::shared_user()
        };
        Self {
            locale,
            single_instance,
            islands: RichIslandHub::new(),
            github,
            publish_credentials: Arc::new(MemoryCredentials::new()),
            keybindings,
            app_handle: std::rc::Rc::new(std::cell::RefCell::new(None)),
            last_menu_signature: None,
            quit_confirmation: QuitConfirmation::default(),
            last_font_families: None,
            inline_review: crate::agent_inline_review::InlineReviewStore::default(),
            usage_tracker: crate::usage_stats::AppUsageTracker::load(isolated),
            last_app_icon_state: None,
            last_color_scheme: None,
            tray: crate::tray_host::TrayHost::new(),
        }
    }

    /// Installs the Rune [`Waker`] into app-level background hosts.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        if let Some(ref ipc) = self.single_instance {
            ipc.install_waker(waker.clone());
        }
        self.islands.install_waker(waker.clone());
        self.github.set_waker(waker.clone());
        self.tray.install_waker(waker);
    }
}

/// Pre-loaded Markdown documents from a background startup session restore.
pub(crate) struct PreparedSessionRestore {
    session: SessionState,
    loaded_markdown: Vec<pica_workspace::LoadedDocument>,
}

/// Per-window full-parity workbench subsystems owned inside [`crate::state::WindowState`].
pub(crate) struct WindowSubsystems {
    /// Active Activity Bar sidebar tab.
    pub(crate) sidebar_tab: SidebarTab,
    /// Whether the left sidebar content area is collapsed.
    pub(crate) sidebar_collapsed: bool,
    /// Current sidebar width in logical pixels.
    pub(crate) sidebar_width: f32,
    /// Active main-pane surface.
    pub(crate) active_surface: ActiveSurface,
    /// Multi-pane dock layout (`rune_kit::DockLayout`), preview tabs, history, and closed stack.
    pub(crate) dock: WindowDock,
    /// Fuzzy Quick Open overlay (`Mod+P`).
    pub(crate) quick_open: QuickOpen,
    /// Full hierarchical Files tree with lazy expand, DnD, context menu, CRUD, and site marks.
    pub(crate) files_panel: FilesPanel,
    /// Gallery / List Folder Browser.
    pub(crate) folder_browser: FolderBrowserState,
    /// Open read-only virtualized PDF tabs keyed by workspace path.
    pub(crate) pdf_tabs: BTreeMap<WorkspacePath, PdfTabState>,
    /// Open read-only image / audio / video / binary resource tabs keyed by workspace path.
    pub(crate) resource_tabs: BTreeMap<WorkspacePath, ResourceTabState>,
    /// Workspace Problems & QuickFix page.
    pub(crate) problems: ProblemsState,
    /// Agent Review Center page.
    pub(crate) review: ReviewState,
    /// Content-addressed Backup & Sync sidebar panel (`pica-sync`).
    pub(crate) sync_panel: SyncPanelState,
    /// Static Site Publish sidebar panel.
    pub(crate) publish_sidebar: PublishSidebarState,
    /// 5-step Schema-Driven Publish Website wizard.
    pub(crate) publish_wizard: PublishWizardState,
    /// Single-document Pandoc/Typst Export dialog.
    pub(crate) export_panel: ExportPanel,
    /// Per-page Site Visibility manager dialog.
    pub(crate) site_visibility: SiteVisibilityDialog,
    /// Multi-stage Static Site Export flow.
    pub(crate) site_export: SiteExportFlow,
    /// Feishu / Lark online document sync host & modals.
    pub(crate) feishu: FeishuHostState,
    /// Unified background task registry & floating popover.
    pub(crate) tasks: TaskCenterHost,
    /// Floating toast notification stack (`rune_kit::ToastStack`).
    pub(crate) toasts: ToastHost,
    /// Persistent Notification Center (`Mod+Shift+N`).
    pub(crate) notifications: NotificationCenterHost,
    /// Non-blocking 3-step atomic save runner.
    pub(crate) save_flow: SaveFlow,
    /// Idle & focus-change autosave controller.
    pub(crate) autosave: AutosaveController,
    /// Debounced crash-recovery draft writer.
    pub(crate) recovery: RecoveryController,
    /// Workspace session restore & `AppState` recents controller.
    pub(crate) session_persistence: SessionPersistence,
    /// Disk conflict & crash recovery comparison dialog (`DiffView`).
    pub(crate) comparison: ComparisonDialog,
    /// Background media import pipeline (clipboard image, picker, OS file drop).
    pub(crate) media_import: MediaImportHost,
    /// Transient 5-second Agent edit highlight store.
    pub(crate) agent_decorations: AgentDecorationStore,
    /// Active anchored QuickFix popover in the editor, if any.
    pub(crate) quickfix_popover: Option<QuickFixPopover>,
    /// Active anchored footnote / glossary term popover in the editor, if any.
    pub(crate) definition_popover: Option<crate::definitions::DefinitionPopover>,
    /// Workspace-scoped human local history snapshots (deduplicated open/save/manual).
    pub(crate) local_history: crate::local_history::LocalHistoryStore,
    /// Transient modal state for the Local History Timeline & Three-View Diff overlay.
    pub(crate) history_ui: crate::local_history::LocalHistoryUiState,
    /// Single-entry O(1) word/char/line cache for the active document status bar readout.
    pub(crate) doc_word_stats: crate::usage_stats::DocWordStatsCache,
    /// Per-document last observed `(lines, words)` for live edit-delta tracking.
    pub(crate) doc_line_word_watermarks: BTreeMap<DocumentId, (u64, u64)>,
    /// Non-blocking background workspace corpus, media, and disk-size scanner.
    pub(crate) workspace_stats: crate::usage_stats::WorkspaceStatsHost,
    /// True once the user explicitly dismissed the scattered-media consolidation suggestion banner.
    pub(crate) scattered_media_banner_dismissed: bool,
    /// Document glossary blocks (`(DocumentId, block_index)`) currently expanded in Live/Reading view.
    pub(crate) expanded_glossary_blocks: BTreeSet<(DocumentId, usize)>,
    /// Cached workspace-level glossary entries parsed from `.pica-glossary.md`.
    pub(crate) workspace_glossary: Vec<pica_markdown::GlossaryEntry>,
    /// Floating interactive 2D table menu state.
    pub(crate) table_menu: TableMenuState,
    /// Per-diagram Mermaid zoom/pan state map.
    pub(crate) mermaid_zoom: MermaidZoomMap,
    /// Currently open top-level menu in the cross-platform in-window menubar.
    pub(crate) open_menu: Option<String>,
    /// Latest measured window viewport width (for compact chrome breakpoints).
    pub(crate) viewport_width: f32,
    /// Theme epoch counter for invalidating math/mermaid caches on dark/font changes.
    pub(crate) theme_epoch: u64,
    /// Remembered theme/typography/style fingerprint for theme-epoch detection.
    pub(crate) last_theme_key: Option<u64>,
    /// Smart return origin for the Document Location bar.
    pub(crate) return_origin: Option<ReturnOrigin>,
    /// Optional waker copy for tabs created lazily (PDF / Resource).
    pub(crate) waker: Option<Waker>,
    /// Deferred startup session loaded from disk and restored in `App::on_ready`
    /// after Frame 1 with `tx.instant()`.
    pub(crate) pending_startup_session: Option<pica_settings::SessionState>,
    /// Background pre-loaded Markdown documents for startup session restore.
    pub(crate) pending_session_restore_rx:
        Option<std::sync::mpsc::Receiver<PreparedSessionRestore>>,
    /// Cached Feishu link badge updated in `poll_all` (zero disk I/O in `view()`).
    pub(crate) cached_feishu_status: Option<crate::status_chrome::FeishuSyncBadge>,
    /// Last `(doc_id, revision, projection)` whose media embeds were synchronized off-view.
    pub(crate) last_media_sync: Option<(
        pica_workspace::DocumentId,
        u64,
        pica_editor::ProjectionPolicy,
    )>,
    /// Last `(doc_id, theme_epoch, scale_bits)` whose document-wide
    /// background LaTeX CST pre-warm was scheduled.
    pub(crate) last_math_warmup: Option<(pica_workspace::DocumentId, u64, u32)>,
    /// Last `(doc_id, revision, start_bucket)` prefetched from `on_visible_rows`.
    pub(crate) last_math_prefetch: Option<(pica_workspace::DocumentId, u64, usize)>,
    /// Last observed first visible virtual row index (used to bias prefetch in scroll direction).
    pub(crate) last_visible_row_start: usize,
    /// Last Rune clock timestamp when a periodic mid-scroll math batch committed.
    pub(crate) last_scroll_commit_at: f64,
    /// Whether deferred post-first-frame startup (`on_app_ready`) has already run.
    pub(crate) startup_ready_done: bool,
    /// Background staged-open runner for large Markdown files (≥ 128 KiB).
    pub(crate) staged_open: StagedOpenHost,
    /// Active Task Center token for an in-flight staged open, if any.
    pub(crate) staged_open_token: Option<TaskToken>,
    /// Live cancellable Task Center tokens keyed by subsystem [`TaskKind`].
    pub(crate) tracked_tasks: Vec<(TaskKind, TaskToken)>,
    /// Last per-document save failure message shown in Document Location bar with Retry.
    pub(crate) save_errors: BTreeMap<DocumentId, String>,
    /// Ephemeral top-of-document micro-toast for Save / Format confirmation.
    pub(crate) doc_flash: Option<DocActionFlash>,
    /// Non-Markdown file passed on the CLI to open once the app is ready.
    pub(crate) pending_initial_file: Option<String>,
    /// Active Save / Don't Save / Cancel modal prompt.
    pub(crate) unsaved_prompt: Option<UnsavedPrompt>,
    /// Active crash-recovery draft awaiting Discard confirmation.
    pub(crate) discard_recovery_confirm: Option<RecoveryDraft>,
    /// Documents whose top Disk Conflict banner was explicitly hidden by the user.
    pub(crate) hidden_conflict_docs: BTreeSet<DocumentId>,
    /// Last watcher degradation reason surfaced to Notification Center / Toast.
    pub(crate) watch_degraded_reported: Option<String>,
    /// Debounced OS window-frame save deadline & rectangle.
    pub(crate) pending_frame_save: Option<(Instant, WindowFrame)>,
    /// Active tab right-click context menu, if any.
    pub(crate) tab_context_menu: Option<TabContextMenuState>,
    /// Which split pane currently has the Open Tabs overflow popover open, if any.
    pub(crate) tab_overflow_open: Option<crate::dock::PaneSlotId>,
    /// Currently dragged tab (`(source_slot, tab)`), if a tab drag is in progress.
    pub(crate) dragging_tab: Option<(crate::dock::PaneSlotId, PaneTab)>,
    /// True while replaying a `GoBack` / `GoForward` navigation so `open_workspace_path`
    /// does not overwrite or truncate the forward history stack.
    pub(crate) navigating_history: bool,
    /// Current window session mode (`Workspace`, `SingleFile`, or `QuickNote`).
    pub(crate) session_mode: WindowSessionMode,
    /// Active Move-to-Workspace modal dialog state, if open.
    pub(crate) move_to_workspace_modal: Option<MoveToWorkspaceModal>,
    /// Live filter input on the Workspace Launcher screen.
    pub(crate) launcher_filter: rune::TextEdit,
    /// Cached up-to-5 recently modified Markdown notes shown on the Empty Workspace Stage.
    pub(crate) empty_stage_recent_notes: Vec<EmptyStageNote>,
    /// Background channel delivering updated Empty Workspace Stage recent notes.
    pub(crate) empty_stage_rx: Option<std::sync::mpsc::Receiver<Vec<EmptyStageNote>>>,
    /// Active frosted sibling-switcher popover opened from `document-location-bar`.
    pub(crate) location_siblings: Option<LocationSiblingPopover>,
    /// Background channel delivering extracted titles for `location_siblings`.
    pub(crate) location_siblings_titles_rx:
        Option<std::sync::mpsc::Receiver<(String, Vec<(String, Option<String>)>)>>,
    /// Off-thread path existence cache for Welcome & Move-to-Workspace launchers (zero `stat()` in `view()`).
    pub(crate) path_exists_cache: BTreeMap<PathBuf, bool>,
    /// Background channel delivering refreshed path-existence probe batches.
    pub(crate) path_probe_rx: Option<std::sync::mpsc::Receiver<BTreeMap<PathBuf, bool>>>,
    /// Last hashed input signature of probed recent/pinned launcher paths.
    pub(crate) last_path_probe_sig: u64,
    /// Last hashed signature passed to `TrayHost::sync` (zero every-frame tray syncs).
    pub(crate) last_tray_sig: u64,
    /// Workspace root remembered for off-thread `.pica-glossary.md` reloads.
    pub(crate) glossary_root: PathBuf,
    /// Background channel delivering `.pica-glossary.md` entries off-thread.
    pub(crate) glossary_rx: Option<std::sync::mpsc::Receiver<Vec<pica_markdown::GlossaryEntry>>>,
}

impl WindowSubsystems {
    /// Initializes all per-window subsystems for `workspace` in Workspace mode.
    #[allow(dead_code)]
    pub(crate) fn new(
        workspace: &WorkspaceSession,
        settings: &Settings,
        isolated: bool,
        auxiliary: bool,
    ) -> Self {
        Self::new_with_mode(
            workspace,
            settings,
            isolated,
            auxiliary,
            WindowSessionMode::Workspace,
        )
    }

    /// Initializes all per-window subsystems for `workspace` with an explicit [`WindowSessionMode`].
    pub(crate) fn new_with_mode(
        workspace: &WorkspaceSession,
        settings: &Settings,
        isolated: bool,
        auxiliary: bool,
        session_mode: WindowSessionMode,
    ) -> Self {
        let root = workspace.root().to_path_buf();
        let config = *workspace.config();
        let site_enabled = settings.plugins.enabled(plugin_ids::SITE_PUBLISHING);
        let is_workspace = session_mode.is_workspace();

        let (recovery, session_persistence, pending_startup_session) = if isolated {
            (
                RecoveryController::disabled(),
                SessionPersistence::in_memory(),
                None,
            )
        } else if !is_workspace {
            // Single-File and Quick Note modes load user recents/pins without
            // restoring unrelated folder sessions or writing workspace session files.
            let data_dir = user_data_dir();
            let recovery = RecoveryController::open_deferred(data_dir.join("recovery"));
            (recovery, SessionPersistence::load_user_welcome(), None)
        } else {
            let data_dir = user_data_dir();
            let recovery = RecoveryController::open_deferred(data_dir.join("recovery"));
            let (session_persistence, session) =
                SessionPersistence::load_user_workspace(&root, auxiliary);
            let pending = (!auxiliary && !session.panes.is_empty()).then_some(session);
            (recovery, session_persistence, pending)
        };

        let show_gitignored = session_persistence.show_gitignored;
        let mut files_panel =
            FilesPanel::new_with_gitignore(workspace, site_enabled, show_gitignored);
        if is_workspace {
            files_panel.set_nav_mode(crate::files_panel::FilesNavMode::DrillDown, workspace);
        }
        let mut folder_browser = if isolated {
            FolderBrowserState::new(workspace)
        } else {
            FolderBrowserState::new_lazy(workspace, show_gitignored)
        };
        folder_browser.set_open_gesture(settings.files.open_gesture);

        let mut problems = ProblemsState::new();
        problems.set_enabled(is_workspace && settings.plugins.enabled(plugin_ids::MARKDOWN_CHECKS));

        let mut review = ReviewState::new();
        review.set_enabled(is_workspace && settings.plugins.enabled(plugin_ids::AGENT_REVIEW));

        let sync_panel = SyncPanelState::new(&root, isolated || !is_workspace);

        let publish_registry = Arc::new(PublishRegistry::builtin());
        let publish_sidebar = PublishSidebarState::new(root.clone(), config, publish_registry);

        let feishu = if isolated {
            FeishuHostState::with_store_root(root.join(".pica-test-feishu"))
        } else if !is_workspace {
            FeishuHostState::with_store_root(user_data_dir().join("feishu-standalone"))
        } else {
            FeishuHostState::new()
        };

        Self {
            sidebar_tab: SidebarTab::Files,
            sidebar_collapsed: if is_workspace {
                settings.layout.sidebar_collapsed
            } else {
                true
            },
            sidebar_width: settings.layout.sidebar_width,
            active_surface: ActiveSurface::Document,
            dock: WindowDock::new(),
            quick_open: QuickOpen::new(),
            files_panel,
            folder_browser,
            pdf_tabs: BTreeMap::new(),
            resource_tabs: BTreeMap::new(),
            problems,
            review,
            sync_panel,
            publish_sidebar,
            publish_wizard: PublishWizardState::new(),
            export_panel: ExportPanel::new(),
            site_visibility: SiteVisibilityDialog::new(),
            site_export: SiteExportFlow::new(),
            feishu,
            tasks: TaskCenterHost::new(),
            toasts: ToastHost::new(),
            notifications: NotificationCenterHost::new(),
            save_flow: SaveFlow::new(),
            autosave: AutosaveController::default(),
            recovery,
            session_persistence,
            comparison: ComparisonDialog::new(),
            media_import: MediaImportHost::new(),
            agent_decorations: AgentDecorationStore::default(),
            quickfix_popover: None,
            definition_popover: None,
            local_history: crate::local_history::LocalHistoryStore::new(
                &root,
                isolated || !is_workspace,
            ),
            history_ui: crate::local_history::LocalHistoryUiState::default(),
            doc_word_stats: crate::usage_stats::DocWordStatsCache::default(),
            doc_line_word_watermarks: BTreeMap::new(),
            workspace_stats: crate::usage_stats::WorkspaceStatsHost::new(root.clone()),
            scattered_media_banner_dismissed: !is_workspace,
            expanded_glossary_blocks: BTreeSet::new(),
            workspace_glossary: if is_workspace && (isolated || cfg!(test) || rune::is_headless()) {
                crate::definitions::load_workspace_glossary(&root)
            } else {
                Vec::new()
            },
            table_menu: TableMenuState::new(),
            mermaid_zoom: MermaidZoomMap::new(),
            open_menu: None,
            viewport_width: 1200.0,
            theme_epoch: 1,
            last_theme_key: None,
            return_origin: None,
            waker: None,
            pending_startup_session,
            pending_session_restore_rx: None,
            cached_feishu_status: None,
            last_media_sync: None,
            last_math_warmup: None,
            last_math_prefetch: None,
            last_visible_row_start: 0,
            last_scroll_commit_at: 0.0,
            startup_ready_done: isolated,
            staged_open: StagedOpenHost::new(),
            staged_open_token: None,
            tracked_tasks: Vec::new(),
            save_errors: BTreeMap::new(),
            doc_flash: None,
            pending_initial_file: None,
            unsaved_prompt: None,
            discard_recovery_confirm: None,
            hidden_conflict_docs: BTreeSet::new(),
            watch_degraded_reported: None,
            pending_frame_save: None,
            tab_context_menu: None,
            tab_overflow_open: None,
            dragging_tab: None,
            navigating_history: false,
            session_mode,
            move_to_workspace_modal: None,
            launcher_filter: rune::TextEdit::default(),
            empty_stage_recent_notes: if isolated && is_workspace {
                scan_workspace_recent_markdown_notes(&root, 5)
            } else {
                Vec::new()
            },
            empty_stage_rx: None,
            location_siblings: None,
            location_siblings_titles_rx: None,
            path_exists_cache: BTreeMap::new(),
            path_probe_rx: None,
            last_path_probe_sig: 0,
            last_tray_sig: 0,
            glossary_root: root,
            glossary_rx: None,
        }
    }

    /// Reads the cached existence flag for a recent/pinned workspace or file path without
    /// touching the filesystem on the UI thread (defaults to `true` while an initial async
    /// probe is still in flight).
    #[must_use]
    pub(crate) fn cached_path_exists(&self, path: &Path) -> bool {
        self.path_exists_cache
            .get(path)
            .copied()
            .unwrap_or_else(|| {
                if cfg!(test) || rune::is_headless() {
                    path.exists()
                } else {
                    true
                }
            })
    }

    fn schedule_glossary_reload(&mut self, root: PathBuf) {
        self.glossary_root = root.clone();
        if cfg!(test) || rune::is_headless() || self.waker.is_none() {
            self.workspace_glossary = crate::definitions::load_workspace_glossary(&root);
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.glossary_rx = Some(rx);
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-glossary-load", move || {
            let entries = crate::definitions::load_workspace_glossary(&root);
            let _ = tx.send(entries);
            if let Some(w) = waker {
                w();
            }
        });
    }

    /// Installs the Rune [`Waker`] into every background host owned by this window.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker.clone());
        self.files_panel.install_waker(waker.clone());
        if self.session_mode.is_workspace() && !(cfg!(test) || rune::is_headless()) {
            self.schedule_glossary_reload(self.glossary_root.clone());
        }
        self.quick_open.install_waker(waker.clone());
        self.folder_browser.install_waker(waker.clone());
        self.problems.install_waker(waker.clone());
        self.review.install_waker(waker.clone());
        self.sync_panel.install_waker(waker.clone());
        self.publish_sidebar.set_waker(waker.clone());
        self.publish_wizard.set_waker(waker.clone());
        self.export_panel.install_waker(waker.clone());
        self.site_export.install_waker(waker.clone());
        self.site_visibility.install_waker(waker.clone());
        self.feishu.install_waker(waker.clone());
        self.save_flow.install_waker(waker.clone());
        self.recovery.start_async_scan(waker.clone());
        self.staged_open.install_waker(waker.clone());
        self.media_import.install_waker(waker.clone());
        self.workspace_stats.install_waker(waker.clone());
        for pdf in self.pdf_tabs.values_mut() {
            pdf.install_waker(waker.clone());
        }
        for res in self.resource_tabs.values_mut() {
            res.install_waker(waker.clone());
        }
    }

    /// Synchronizes visibility gates when switching sidebar tabs or surfaces.
    pub(crate) fn sync_visibility(&mut self, workspace: &mut LiveWorkspace) {
        let folder_visible = self.active_surface == ActiveSurface::FolderBrowser;
        self.folder_browser.set_visible(folder_visible);
        let problems_visible = self.active_surface == ActiveSurface::Problems;
        self.problems.set_visible(problems_visible, workspace);
        let review_visible = self.active_surface == ActiveSurface::Review;
        self.review.set_visible(review_visible, workspace.mcp_mut());
        let pub_visible = !self.sidebar_collapsed && self.sidebar_tab == SidebarTab::Publish;
        self.publish_sidebar.set_visible(pub_visible);
        for (path, pdf) in &mut self.pdf_tabs {
            pdf.set_visible(matches!(&self.active_surface, ActiveSurface::Pdf(p) if p == path));
        }
        for (path, res) in &mut self.resource_tabs {
            res.set_visible(
                matches!(&self.active_surface, ActiveSurface::Resource(p) if p == path),
            );
        }
    }

    /// Applies a committed [`PluginTransition`] to every per-window host.
    pub(crate) fn apply_plugin_transition(
        &mut self,
        transition: &PluginTransition,
        settings: &Settings,
        workspace: &mut LiveWorkspace,
    ) {
        for &plugin_id in &transition.disabled {
            self.tasks.retire_plugin(plugin_id);
        }
        if transition.is_disabled(plugin_ids::PDF_READER) {
            self.pdf_tabs.clear();
            let _ = self.dock.close_all_pdf_tabs();
            if matches!(self.active_surface, ActiveSurface::Pdf(_)) {
                self.active_surface = ActiveSurface::Document;
            }
        }
        if transition.is_disabled(plugin_ids::MEDIA_PREVIEW) {
            for res in self.resource_tabs.values_mut() {
                res.set_media_preview_enabled(false);
            }
        } else if transition.is_enabled(plugin_ids::MEDIA_PREVIEW) {
            for res in self.resource_tabs.values_mut() {
                res.set_media_preview_enabled(true);
            }
        }
        if transition.is_disabled(plugin_ids::MARKDOWN_CHECKS) {
            self.problems.stop_checks();
            self.quickfix_popover = None;
            if self.active_surface == ActiveSurface::Problems {
                self.active_surface = ActiveSurface::Document;
            }
        } else if transition.is_enabled(plugin_ids::MARKDOWN_CHECKS) {
            let allow = self.session_mode.is_workspace();
            self.problems.set_enabled(allow);
            if allow {
                self.problems.recompute_active_rows(workspace);
            }
        }
        if transition.is_disabled(plugin_ids::AGENT_REVIEW) {
            self.review.stop_review();
            if self.active_surface == ActiveSurface::Review {
                self.active_surface = ActiveSurface::Document;
            }
        } else if transition.is_enabled(plugin_ids::AGENT_REVIEW) {
            self.review.set_enabled(self.session_mode.is_workspace());
        }
        if transition.is_disabled(plugin_ids::DOCUMENT_EXPORT) {
            self.export_panel.retire();
        }
        if transition.is_disabled(plugin_ids::SITE_PUBLISHING) {
            self.site_export.retire();
            self.site_visibility.close();
            self.publish_wizard.cancel_and_close();
            if self.sidebar_tab == SidebarTab::Publish {
                self.sidebar_tab = SidebarTab::Files;
            }
        } else if transition.is_enabled(plugin_ids::SITE_PUBLISHING) {
            self.site_export.activate();
        }
        if transition.is_disabled(plugin_ids::FEISHU) {
            self.feishu.disable_plugin();
        }
        if transition.is_disabled(plugin_ids::TABLE_OPERATIONS) {
            self.table_menu.close();
        }
        self.files_panel.sync_from_session(
            workspace,
            settings.plugins.enabled(plugin_ids::SITE_PUBLISHING),
        );
        self.sync_visibility(workspace);
    }
}

/// Polls all app-wide and per-window background hosts for `window_key`.
pub(crate) fn poll_all(
    state: &mut WorkbenchState,
    window_key: &str,
    now: f64,
    tx: &mut Tx,
) -> bool {
    let mut changed = false;

    // 0. Run deferred post-first-frame startup once after Frame 1 (`tx.instant()`).
    if window_key == crate::state::MAIN_WINDOW_KEY
        && state
            .windows
            .get(window_key)
            .is_some_and(|w| !w.sub.startup_ready_done)
    {
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.startup_ready_done = true;
        }
        on_app_ready(state, tx);
        changed = true;
    }

    // 1. Poll shared app-level hosts (islands, GitHub, IPC/MCP).
    // Track document scroll motion so background RaTeX math / Tree-sitter highlight
    // completions coalesce into minimal commits:
    // - Off-screen prefetch/warmup fills the math cache silently with ZERO commits.
    // - During continuous scrolling, allow at most one coalesced visible-math batch every
    //   220ms (~4.5 Hz, well under Rune's 25% scroll-commit budget) so newly scrolled-to
    //   formulas appear quickly instead of waiting until inertial scroll ends.
    // - Once scrolling pauses for 45ms, commit all pending ready islands immediately.
    const SCROLL_SETTLE_DELAY_SECS: f64 = 0.045;
    const SCROLL_PERIODIC_COMMIT_SECS: f64 = 0.22;
    let mut scroll_settle_deadline = 0.0_f64;
    for w in state.windows.values_mut() {
        let tick = w.scroll_tick.get();
        if tick != w.last_polled_scroll_tick {
            w.last_polled_scroll_tick = tick;
            w.scroll_settle_at = now + SCROLL_SETTLE_DELAY_SECS;
        }
        scroll_settle_deadline = scroll_settle_deadline.max(w.scroll_settle_at);
    }
    let scroll_settling = now < scroll_settle_deadline;
    let last_scroll_commit = state
        .windows
        .get(window_key)
        .map_or(0.0, |w| w.sub.last_scroll_commit_at);
    let periodic_math_flush = scroll_settling
        && state.app.islands.math.has_deferred_ready()
        && (now - last_scroll_commit) >= SCROLL_PERIODIC_COMMIT_SECS;
    let allow_island_commit = !scroll_settling || periodic_math_flush;

    let scale = tx.scale().max(1.0);
    if let Some(w) = state.windows.get_mut(window_key)
        && (w.display_scale - scale).abs() > f32::EPSILON
    {
        w.display_scale = scale;
        changed = true;
    }
    let islands_changed = state.app.islands.poll_deferred(scale, allow_island_commit);
    if islands_changed
        && scroll_settling
        && let Some(w) = state.windows.get_mut(window_key)
    {
        w.sub.last_scroll_commit_at = now;
    }
    changed |= islands_changed;
    if scroll_settling && state.app.islands.has_deferred_work() {
        let periodic_due = if state.app.islands.math.has_deferred_ready() {
            last_scroll_commit + SCROLL_PERIODIC_COMMIT_SECS + 0.005
        } else {
            f64::INFINITY
        };
        let next_wake = (scroll_settle_deadline + 0.005).min(periodic_due);
        tx.wake_at(next_wake);
    }
    if state.app.islands.media.has_active_player() {
        tx.wake_at(now + 1.0 / 30.0);
    }
    changed |= state.app.github.poll(now, Some(tx));
    let gh_notices = state.app.github.take_notices();
    let gh_actions = state.app.github.take_actions();

    // Poll workspace filesystem watcher once per frame.
    let fs_update = state.workspace.poll_file_events();
    if let Some(reason) = fs_update.degraded {
        let should_report = state
            .windows
            .get(window_key)
            .is_some_and(|w| w.sub.watch_degraded_reported.as_deref() != Some(reason.as_str()));
        if should_report {
            changed = true;
            let msg = crate::i18n::text(
                "disk.watch_degraded",
                &[("reason".to_owned(), reason.clone())],
                &format!("Live file watching stopped: {reason}"),
            );
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.watch_degraded_reported = Some(reason);
                window.sub.notifications.show_global(
                    pica_workbench::NoticeKind::Watch,
                    pica_workbench::NoticeSeverity::Warning,
                    msg.clone(),
                    msg.clone(),
                );
                window.sub.toasts.push_warning(msg, now, Some(tx));
            }
        }
    }
    if !fs_update.changes.is_none() {
        changed = true;
        let glossary_changed = match &fs_update.changes {
            pica_workspace::FileChanges::None => false,
            pica_workspace::FileChanges::Rescan => true,
            pica_workspace::FileChanges::Paths(paths) => paths
                .iter()
                .any(|p| p.as_str() == crate::definitions::WORKSPACE_GLOSSARY_FILE),
        };
        let glossary_root = glossary_changed.then(|| state.workspace.root().to_path_buf());
        for window in state.windows.values_mut() {
            window
                .sub
                .files_panel
                .refresh_changes(&fs_update.changes, &state.workspace);
            window
                .sub
                .folder_browser
                .on_file_changes(&state.workspace, &fs_update.changes);
            if let Some(ref root) = glossary_root {
                window.sub.schedule_glossary_reload(root.clone());
            }
        }
        reconcile_open_documents(state, window_key, tx);
    }

    // Poll Unix single-instance & CLI control-plane IPC.
    let applied_settings = state
        .windows
        .get(window_key)
        .map(|w| w.settings_panel.applied_settings())
        .unwrap_or_default();
    state
        .workspace
        .mcp_mut()
        .set_mode(map_write_mode(applied_settings.mcp.write_mode));
    state
        .workspace
        .mcp_mut()
        .set_agent_review(applied_settings.mcp.allow_agent_review);
    let ipc_events = state
        .app
        .single_instance
        .as_ref()
        .map(SingleInstanceHost::poll)
        .unwrap_or_default();
    for event in ipc_events {
        changed = true;
        match event {
            IpcEvent::Activate => {
                tx.focus_window(window_key);
            }
            IpcEvent::OpenPath(path) => {
                open_recent_path(state, window_key, &path, tx);
                tx.focus_window(window_key);
            }
            IpcEvent::CliCommand {
                workspace,
                command,
                args,
                client,
                mode,
                reply_tx,
            } => {
                let result = handle_cli_command(
                    state,
                    window_key,
                    workspace.as_deref(),
                    &command,
                    args,
                    client.as_deref(),
                    mode.as_deref(),
                    tx,
                );
                let response = match result {
                    Ok(data) => pica_ipc::Response::CommandResult { data },
                    Err((code, message)) => pica_ipc::Response::Error { code, message },
                };
                let _ = reply_tx.send(response);
            }
        }
    }

    // Check locale synchronization, custom font families & theme epoch invalidation.
    if state.app.locale.apply(applied_settings.general.language) {
        changed = true;
    }
    let sans_family = applied_settings
        .typography
        .font_family
        .as_deref()
        .unwrap_or("Inter");
    let mono_family = applied_settings
        .typography
        .mono_font_family
        .as_deref()
        .unwrap_or("ui-monospace");
    let desired_fonts = (sans_family.to_owned(), mono_family.to_owned());
    let custom_fonts_requested = sans_family != "Inter" || mono_family != "ui-monospace";
    if (state.app.last_font_families.is_some() || custom_fonts_requested)
        && state.app.last_font_families.as_ref() != Some(&desired_fonts)
    {
        tx.set_font_families(sans_family, mono_family);
        state.app.last_font_families = Some(desired_fonts);
        changed = true;
    }
    let theme_key = {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let sys_dark = state
            .windows
            .get(window_key)
            .is_some_and(|w| w.last_system_dark.get());
        crate::settings::resolved_dark(applied_settings.appearance.theme, sys_dark).hash(&mut h);
        applied_settings.appearance.accent.hash(&mut h);
        applied_settings.typography.font_size.to_bits().hash(&mut h);
        applied_settings
            .typography
            .line_height
            .to_bits()
            .hash(&mut h);
        applied_settings
            .typography
            .paragraph_spacing
            .to_bits()
            .hash(&mut h);
        applied_settings
            .typography
            .leaf_spacing
            .to_bits()
            .hash(&mut h);
        applied_settings
            .typography
            .letter_spacing
            .to_bits()
            .hash(&mut h);
        applied_settings.typography.font_family.hash(&mut h);
        applied_settings.typography.mono_font_family.hash(&mut h);
        format!("{:?}", applied_settings.styles).hash(&mut h);
        h.finish()
    };
    if let Some(window) = state.windows.get_mut(window_key)
        && window.sub.last_theme_key != Some(theme_key)
    {
        window.sub.last_theme_key = Some(theme_key);
        window.sub.theme_epoch = window.sub.theme_epoch.saturating_add(1);
        state.app.islands.sync_theme_epoch(window.sub.theme_epoch);
    }

    // 2. Poll window-scoped hosts.
    let mut deferred_sync_actions = Vec::new();
    let mut deferred_feishu_actions = Vec::new();
    let mut deferred_publish_actions = Vec::new();
    let mut deferred_res_actions = Vec::new();
    let mut deferred_toasts: Vec<ToastItem> = Vec::new();
    let mut plugin_transition: Option<PluginTransition> = None;

    for notice in gh_notices {
        let severity = match notice.kind {
            GitHubNoticeKind::Info => ToastSeverity::Info,
            GitHubNoticeKind::Success => ToastSeverity::Success,
            GitHubNoticeKind::Warning => ToastSeverity::Warning,
            GitHubNoticeKind::Error => ToastSeverity::Error,
        };
        deferred_toasts.push(ToastItem {
            severity,
            title: notice.message,
            description: None,
            action: None,
            duration_secs: None,
        });
    }

    if let Some(window) = state.windows.get_mut(window_key) {
        let now_inst = Instant::now();
        state.app.usage_tracker.tick_activity(now_inst, false);
        changed |= window.search_host.drain(&state.workspace);
        changed |= window.settings_panel.poll();
        if let Some(ws_stats) = window.sub.workspace_stats.poll().cloned() {
            state
                .app
                .usage_tracker
                .record_workspace_scan(state.workspace.root(), &ws_stats);
            changed = true;
        }
        if let Some(transition) = window.settings_panel.take_plugin_transition() {
            plugin_transition = Some(transition);
            changed = true;
        }
        let applied = window.settings_panel.applied_settings();
        if !state.isolated {
            let pending_attention =
                state.app.inline_review.total_count() > 0 || window.sub.review.pending_count() > 0;
            if state.app.last_app_icon_state != Some(pending_attention) {
                state.app.last_app_icon_state = Some(pending_attention);
                crate::app_icon::apply_runtime_app_icon_async(pending_attention);
            }
            if state.app.last_color_scheme != Some(applied.appearance.theme) {
                state.app.last_color_scheme = Some(applied.appearance.theme);
                if let Some(handle) = state.app.app_handle.borrow().as_ref() {
                    let scheme = match applied.appearance.theme {
                        pica_settings::ThemeSetting::System => rune::ColorScheme::System,
                        pica_settings::ThemeSetting::Light => rune::ColorScheme::Light,
                        pica_settings::ThemeSetting::Dark => rune::ColorScheme::Dark,
                    };
                    handle.set_color_scheme(scheme);
                }
            }
            if window.sub.startup_ready_done {
                let mut probe_sig: u64 = 0xcbf2_9ce4_8422_2325;
                let mut probe_targets: Vec<(PathBuf, bool)> = Vec::new();
                for p in window.sub.session_persistence.pinned_workspaces() {
                    for &b in p.to_string_lossy().as_bytes() {
                        probe_sig ^= u64::from(b);
                        probe_sig = probe_sig.wrapping_mul(0x0100_0000_01b3);
                    }
                    probe_targets.push((p.clone(), true));
                }
                for entry in window.sub.session_persistence.app_state.recent_workspaces() {
                    for &b in entry.path.to_string_lossy().as_bytes() {
                        probe_sig ^= u64::from(b);
                        probe_sig = probe_sig.wrapping_mul(0x0100_0000_01b3);
                    }
                    probe_targets.push((entry.path.clone(), true));
                }
                for entry in window.sub.session_persistence.app_state.recent_files() {
                    for &b in entry.path.to_string_lossy().as_bytes() {
                        probe_sig ^= u64::from(b);
                        probe_sig = probe_sig.wrapping_mul(0x0100_0000_01b3);
                    }
                    probe_targets.push((entry.path.clone(), false));
                }
                if window.sub.last_path_probe_sig != probe_sig {
                    window.sub.last_path_probe_sig = probe_sig;
                    if state.isolated || cfg!(test) || rune::is_headless() {
                        let mut map = BTreeMap::new();
                        for (p, expect_dir) in probe_targets {
                            let ok = if expect_dir { p.is_dir() } else { p.is_file() };
                            map.insert(p, ok);
                        }
                        window.sub.path_exists_cache = map;
                    } else {
                        let (ptx, prx) = std::sync::mpsc::channel();
                        window.sub.path_probe_rx = Some(prx);
                        let waker = window.sub.waker.clone();
                        let _ = rune::task::spawn("pica-path-probe", move || {
                            let mut map = BTreeMap::new();
                            for (p, expect_dir) in probe_targets {
                                let ok = if expect_dir { p.is_dir() } else { p.is_file() };
                                map.insert(p, ok);
                            }
                            let _ = ptx.send(map);
                            if let Some(w) = waker {
                                w();
                            }
                        });
                    }
                }
                if let Some(rx) = &window.sub.path_probe_rx
                    && let Ok(map) = rx.try_recv()
                {
                    window.sub.path_probe_rx = None;
                    if window.sub.path_exists_cache != map {
                        window.sub.path_exists_cache = map;
                        window.sub.last_tray_sig = 0;
                        changed = true;
                    }
                }
            }
            if window_key == crate::state::MAIN_WINDOW_KEY {
                let locale_tag = state.app.locale.tag().to_owned();
                let mut tray_sig: u64 = window.sub.last_path_probe_sig
                    ^ u64::from(applied.general.show_tray_icon)
                    ^ (window.sub.path_exists_cache.len() as u64).wrapping_mul(31);
                for &b in locale_tag.as_bytes() {
                    tray_sig ^= u64::from(b);
                    tray_sig = tray_sig.wrapping_mul(0x0100_0000_01b3);
                }
                if window.sub.last_tray_sig != tray_sig {
                    window.sub.last_tray_sig = tray_sig;
                    let mut tray_workspaces: Vec<(PathBuf, bool)> = Vec::new();
                    for p in window.sub.session_persistence.pinned_workspaces() {
                        if window.sub.cached_path_exists(p)
                            && !tray_workspaces.iter().any(|(x, _)| x == p)
                        {
                            tray_workspaces.push((p.clone(), true));
                        }
                    }
                    for entry in window.sub.session_persistence.app_state.recent_workspaces() {
                        if window.sub.cached_path_exists(&entry.path)
                            && !tray_workspaces.iter().any(|(x, _)| x == &entry.path)
                        {
                            tray_workspaces.push((entry.path.clone(), false));
                        }
                    }
                    state.app.tray.sync(
                        applied.general.show_tray_icon,
                        state.isolated,
                        &locale_tag,
                        &tray_workspaces,
                    );
                }
            }
        }
        window
            .sub
            .folder_browser
            .set_open_gesture(applied.files.open_gesture);

        // Outline sync for active document.
        let active_id = window.pane.tabs().active();
        let active_path = active_id
            .and_then(|id| state.workspace.document_path(id))
            .cloned();
        let active_rev = active_id
            .and_then(|id| state.workspace.document(id))
            .map(|doc| doc.revision());
        changed |=
            window
                .search_host
                .schedule_outline(&state.workspace, active_path.as_ref(), active_rev);

        // Keep cached active document word/line stats warm and record edit deltas.
        if let Some(id) = active_id
            && let Some(rev) = active_rev
            && window.sub.doc_word_stats.peek(id, rev).is_none()
            && let Some(doc) = state.workspace.document(id)
        {
            let stats = window
                .sub
                .doc_word_stats
                .get_or_compute_rope(id, rev, doc.text());
            let cur_lines = stats.lines as u64;
            let cur_words = stats.words as u64;
            if let Some((prev_lines, prev_words)) = window
                .sub
                .doc_line_word_watermarks
                .insert(id, (cur_lines, cur_words))
            {
                let dl = cur_lines.saturating_sub(prev_lines);
                let dw = cur_words.saturating_sub(prev_words);
                if dl > 0 || dw > 0 {
                    state.app.usage_tracker.record_edit_delta(dl, dw);
                }
            }
        }

        if let Some(rx) = &window.sub.empty_stage_rx
            && let Ok(notes) = rx.try_recv()
        {
            window.sub.empty_stage_recent_notes = notes;
            window.sub.empty_stage_rx = None;
            changed = true;
        }
        if let Some(rx) = &window.sub.glossary_rx
            && let Ok(entries) = rx.try_recv()
        {
            window.sub.workspace_glossary = entries;
            window.sub.glossary_rx = None;
            changed = true;
        }
        if window.sub.files_panel.poll_note_titles() {
            changed = true;
        }
        let (site_vis_changed, site_vis_err) = window.sub.site_visibility.poll();
        changed |= site_vis_changed;
        if let Some(err) = site_vis_err {
            window.sub.toasts.push_error(err, now, None);
            changed = true;
        }
        if let Some(rx) = &window.sub.location_siblings_titles_rx
            && let Ok((dir_key, batch)) = rx.try_recv()
        {
            window.sub.location_siblings_titles_rx = None;
            if let Some(pop) = window.sub.location_siblings.as_mut()
                && pop.dir == dir_key
            {
                for (rel, title) in batch {
                    if let Some(item) = pop.entries.iter_mut().find(|e| e.rel_path == rel)
                        && item.title != title
                    {
                        item.title = title;
                        changed = true;
                    }
                }
            }
        }
        // Track whether an active Quick Note has been touched (typed/edited) so
        // untouched empty quick notes can be cleaned up silently on close/switch.
        if let WindowSessionMode::QuickNote { touched, .. } = &mut window.sub.session_mode
            && !*touched
            && let Some(id) = window.pane.tabs().active()
            && let Some(doc) = state.workspace.document(id)
            && (pica_buffer::TextSource::end(doc.text()).get() > 0 || doc.is_dirty())
        {
            *touched = true;
        }
        // Keep Settings -> Backup & Sync loaded when visible and drive quiet background auto-backup
        // only in full Workspace mode (never auto-backup Desktop/Downloads in Single-File mode).
        let backup_plugin_enabled = window
            .settings_panel
            .draft()
            .plugins
            .enabled(plugin_ids::BACKUP_SYNC);
        let backup_settings_visible = backup_plugin_enabled
            && window.settings_panel.is_open()
            && matches!(
                window.settings_panel.active_section(),
                None | Some(crate::settings_sections::SettingsSection::Backup)
            );
        window.sub.sync_panel.set_visible(backup_settings_visible);
        if window.sub.session_mode.is_workspace()
            && applied.plugins.enabled(plugin_ids::BACKUP_SYNC)
        {
            window
                .sub
                .sync_panel
                .tick_auto_backup(now_inst, !state.isolated);
        }

        // Keep Settings -> Statistics snapshot fresh while Statistics (or All) is visible.
        let stats_visible = window.settings_panel.is_open()
            && matches!(
                window.settings_panel.active_section(),
                None | Some(crate::settings_sections::SettingsSection::Statistics)
            );
        if window.settings_panel.take_stats_refresh_requested()
            && window.sub.session_mode.is_workspace()
        {
            state.app.usage_tracker.tick_activity(now_inst, true);
            window.sub.workspace_stats.refresh();
            changed = true;
        }
        if window.settings_panel.take_media_vault_gc_requested()
            && window.sub.session_mode.is_workspace()
        {
            let open_docs: Vec<(WorkspacePath, String)> = state
                .workspace
                .open_documents()
                .filter_map(|(id, path)| {
                    let doc = state.workspace.document(id)?;
                    Some((path.clone(), doc.text().to_string()))
                })
                .collect();
            window.sub.workspace_stats.start_media_gc(
                pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
                open_docs,
                0,
                true,
            );
            changed = true;
        }
        if window.settings_panel.take_clean_empty_dirs_requested()
            && window.sub.session_mode.is_workspace()
        {
            window.sub.workspace_stats.start_clean_empty_dirs();
            changed = true;
        }
        if let Some(disposition) = window.settings_panel.take_media_collect_requested()
            && window.sub.session_mode.is_workspace()
        {
            let open_docs: Vec<(WorkspacePath, String)> = state
                .workspace
                .open_documents()
                .filter_map(|(id, path)| {
                    let doc = state.workspace.document(id)?;
                    Some((path.clone(), doc.text().to_string()))
                })
                .collect();
            window.sub.workspace_stats.start_media_collect(
                pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
                open_docs,
                disposition,
            );
            changed = true;
        }
        changed |= window.sub.workspace_stats.poll_collect_progress();
        if let Some(collect_result) = window.sub.workspace_stats.poll_media_collect() {
            changed = true;
            match collect_result {
                Ok(mut report) => {
                    let mut conflicted_sources: std::collections::BTreeSet<String> =
                        std::collections::BTreeSet::new();
                    let mut conflicted_notes = 0usize;
                    let open_updates = std::mem::take(&mut report.updated_open_notes);
                    for note in open_updates {
                        let doc_id = state
                            .workspace
                            .open_documents()
                            .find(|(_, p)| *p == &note.path)
                            .map(|(id, _)| id);
                        let mut applied = false;
                        if let Some(id) = doc_id {
                            let pane_id = window.active_pane_id(id);
                            let was_dirty = state
                                .workspace
                                .document(id)
                                .is_some_and(pica_editor::DocumentSession::is_dirty);
                            let matches_snapshot = state
                                .workspace
                                .document(id)
                                .is_some_and(|d| d.text().to_string() == note.expected_original);
                            if matches_snapshot && let Some(doc) = state.workspace.document_mut(id)
                            {
                                let end = doc.text().end();
                                let rev = doc.revision();
                                let tx_edit = pica_buffer::Transaction::new(vec![
                                    pica_buffer::TextEdit::replace(
                                        pica_buffer::BufferOffset::ZERO..end,
                                        note.updated_text,
                                    ),
                                ])
                                .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
                                if doc
                                    .commit(
                                        pane_id,
                                        &tx_edit,
                                        Some(rev),
                                        crate::state::monotonic_now_timestamp(),
                                    )
                                    .is_ok()
                                {
                                    doc.break_undo_step();
                                    applied = true;
                                    // Preserve undo stack AND keep previously clean notes cleanly saved on disk!
                                    if !was_dirty {
                                        let _ = state.workspace.save_document(id);
                                    }
                                }
                            }
                        }
                        if !applied {
                            conflicted_notes += 1;
                            report.rewritten_notes = report.rewritten_notes.saturating_sub(1);
                            report.rewritten_links =
                                report.rewritten_links.saturating_sub(note.rewritten_links);
                            for src in note.source_paths {
                                conflicted_sources.insert(src);
                            }
                        }
                    }
                    if conflicted_notes > 0 {
                        let warn_msg = crate::i18n::text(
                            "media_vault.collect_toast_conflict",
                            &[("count".to_owned(), conflicted_notes.to_string())],
                            &format!(
                                "{conflicted_notes} open notes changed while consolidating; kept originals intact."
                            ),
                        );
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Warning,
                            title: warn_msg,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                    let ready_originals: Vec<String> =
                        std::mem::take(&mut report.pending_open_originals)
                            .into_iter()
                            .filter(|src| !conflicted_sources.contains(src))
                            .collect();
                    let protected_originals: Vec<String> = conflicted_sources.into_iter().collect();
                    if !ready_originals.is_empty()
                        && report.disposition != pica_workspace::CollectDisposition::KeepOriginals
                    {
                        let disp = report.disposition;
                        window.sub.workspace_stats.start_finalize_originals(
                            ready_originals,
                            protected_originals,
                            disp,
                            report,
                        );
                    } else {
                        if report.disposition == pica_workspace::CollectDisposition::KeepOriginals {
                            window.sub.scattered_media_banner_dismissed = true;
                        }
                        window.sub.files_panel.refresh(&state.workspace);
                        window.sub.folder_browser.refresh(&state.workspace);
                        window.sub.workspace_stats.refresh();
                        deferred_toasts.push(media_collect_completion_toast(&report));
                    }
                }
                Err(err) => {
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Error,
                        title: err,
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
            }
        }
        if let Some(final_report) = window.sub.workspace_stats.poll_finalize_originals() {
            changed = true;
            window.sub.files_panel.refresh(&state.workspace);
            window.sub.folder_browser.refresh(&state.workspace);
            window.sub.workspace_stats.refresh();
            deferred_toasts.push(media_collect_completion_toast(&final_report));
        }
        if let Some(empty_outcome) = window.sub.workspace_stats.poll_clean_empty_dirs() {
            changed = true;
            window.sub.files_panel.refresh(&state.workspace);
            let cur_folder = window.sub.folder_browser.folder.clone();
            if !cur_folder.is_empty() && !state.workspace.root().join(&cur_folder).is_dir() {
                let mut surviving = cur_folder.as_str();
                while !surviving.is_empty() && !state.workspace.root().join(surviving).is_dir() {
                    surviving = surviving.rsplit_once('/').map_or("", |(parent, _)| parent);
                }
                window
                    .sub
                    .folder_browser
                    .open_folder(&state.workspace, surviving);
            } else {
                window.sub.folder_browser.refresh(&state.workspace);
            }
            window.sub.workspace_stats.refresh();
            match empty_outcome {
                Ok(report) if !report.removed_dirs.is_empty() => {
                    let msg = crate::i18n::text(
                        "workspace_clean.toast_done",
                        &[("count".to_owned(), report.removed_dirs.len().to_string())],
                        &format!("Removed {} empty folders.", report.removed_dirs.len()),
                    );
                    let description = if report.warnings.is_empty() {
                        None
                    } else {
                        Some(report.warnings.join(" · "))
                    };
                    deferred_toasts.push(ToastItem {
                        severity: if report.warnings.is_empty() {
                            ToastSeverity::Success
                        } else {
                            ToastSeverity::Warning
                        },
                        title: msg,
                        description,
                        action: None,
                        duration_secs: None,
                    });
                }
                Ok(_) => {
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Info,
                        title: crate::i18n::tr("workspace_clean.toast_none"),
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
                Err(err) => {
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Error,
                        title: err,
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
            }
        }
        if let Some(gc_outcome) = window.sub.workspace_stats.poll_media_gc() {
            changed = true;
            window.sub.workspace_stats.refresh();
            if gc_outcome.notify_user {
                match gc_outcome.result {
                    Ok(report) if report.removed_files > 0 => {
                        let msg = crate::i18n::text(
                            "media_vault.gc_toast_cleaned",
                            &[
                                ("count".to_owned(), report.removed_files.to_string()),
                                (
                                    "size".to_owned(),
                                    crate::usage_stats::format_bytes(report.reclaimed_bytes),
                                ),
                            ],
                            &format!("Cleaned {} unreferenced media files.", report.removed_files),
                        );
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Success,
                            title: msg,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                    Ok(_) => {
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Info,
                            title: crate::i18n::tr("media_vault.gc_toast_none"),
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                    Err(err) => {
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Error,
                            title: err,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                }
            }
        }
        if stats_visible {
            window.sub.workspace_stats.ensure_scanned();
            let active_doc_name = active_path.as_ref().map(|p| p.file_name().to_owned());
            let active_doc_stats = active_id
                .zip(active_rev)
                .and_then(|(id, rev)| window.sub.doc_word_stats.peek(id, rev));
            let snap = state.app.usage_tracker.snapshot(
                window.sub.workspace_stats.latest().cloned(),
                window.sub.workspace_stats.is_scanning(),
                window.sub.workspace_stats.is_gc_running(),
                window.sub.workspace_stats.is_collect_running(),
                window.sub.workspace_stats.is_empty_clean_running(),
                window.sub.workspace_stats.collect_progress().cloned(),
                window.settings_panel.media_collect_keep_originals(),
                active_doc_name,
                active_doc_stats,
            );
            changed |= window.settings_panel.set_usage_insights(snap);
        }

        // Synchronize active document media embeds, off-thread math CST pre-warming,
        // and Feishu link badge off-view so `view()` performs zero filesystem or scan I/O.
        let note_media_enabled = applied.plugins.enabled(plugin_ids::NOTE_MEDIA);
        let math_enabled = applied.plugins.enabled(plugin_ids::MATH_PREVIEW);
        if !note_media_enabled {
            window.sub.last_media_sync = None;
        }
        if !math_enabled {
            window.sub.last_math_warmup = None;
            window.sub.last_math_prefetch = None;
        }
        if let Some(id) = active_id
            && let Some(rev) = active_rev
        {
            let rev_u64 = rev.get();
            if let Some(doc) = state.workspace.document(id)
                && let Some(pane_id) = window.active_pane_id(id)
                && let Some(pane) = doc.pane(pane_id)
            {
                if note_media_enabled && let Some(path) = active_path.as_ref() {
                    let sync_key = (id, rev_u64, pane.projection());
                    if window.sub.last_media_sync != Some(sync_key) {
                        window.sub.last_media_sync = Some(sync_key);
                        let embeds = crate::rich_islands::media::detect_media_embeds(doc, pane);
                        changed |= state.app.islands.media.sync_media(
                            window_key,
                            path.as_str(),
                            rev,
                            &state.workspace.media_files(path),
                            &embeds,
                            crate::rich_islands::media::IMAGE_BOX_POINTS,
                        );
                    }
                }
                if math_enabled && pane.projection().is_rendered() {
                    let sys_dark = window.last_system_dark.get();
                    let math_theme = crate::settings_host::theme_for_settings(&applied, sys_dark);
                    let math_sheet =
                        crate::settings_host::stylesheet_for_settings(&applied, sys_dark);
                    let warmup_key = (id, window.sub.theme_epoch, scale.to_bits());
                    if window.sub.last_math_warmup != Some(warmup_key) {
                        window.sub.last_math_warmup = Some(warmup_key);
                        window.sub.last_math_prefetch = None;
                        let block_count = doc.syntax().top_level_count();
                        if block_count > 0 {
                            state.app.islands.math.schedule_cst_prefetch(
                                doc.text().clone(),
                                doc.syntax().clone(),
                                0..block_count,
                                math_theme,
                                math_sheet,
                                scale,
                                crate::rich_islands::MathPriority::Warmup,
                                crate::rich_islands::MAX_WARMUP_SCAN_KEYS,
                                false,
                            );
                        }
                    }
                }
            }
            window.sub.cached_feishu_status =
                match window.sub.feishu.link_status(&state.workspace, Some(id)) {
                    crate::feishu_panel::FeishuLinkStatus::Unlinked => None,
                    crate::feishu_panel::FeishuLinkStatus::Synced => {
                        Some(crate::status_chrome::FeishuSyncBadge::Synced)
                    }
                    crate::feishu_panel::FeishuLinkStatus::LocalChanges => {
                        Some(crate::status_chrome::FeishuSyncBadge::LocalChanges)
                    }
                    crate::feishu_panel::FeishuLinkStatus::RemoteUpdated => {
                        Some(crate::status_chrome::FeishuSyncBadge::RemoteUpdated)
                    }
                    crate::feishu_panel::FeishuLinkStatus::Conflict => {
                        Some(crate::status_chrome::FeishuSyncBadge::Conflict)
                    }
                };
        } else {
            window.sub.cached_feishu_status = None;
        }

        // Keep inline active-document diagnostics synchronized with tab switches.
        if window.sub.problems.active_document() != active_id {
            window
                .sub
                .problems
                .set_active_document(active_id, &state.workspace);
            changed = true;
        }

        // Keep Files sidebar active highlight synchronized with the active document tab.
        if window.sub.active_surface == ActiveSurface::Document
            && window.sub.files_panel.active_path() != active_path.as_ref()
        {
            window
                .sub
                .files_panel
                .set_active_in_session(active_path.clone(), &state.workspace);
            changed = true;
        }

        // Caret blink cadence via `Live<Color>` so blinking never rebuilds `view()`,
        // never triggers idle-poll streaks, and pauses offscreen / unfocused / after 60s idle.
        let caret_accent =
            crate::settings_host::theme_for_settings(&applied, window.last_system_dark.get())
                .accent;
        const BLINK_PERIOD: f64 = 0.55;
        const BLINK_IDLE_LIMIT_SECS: f64 = 60.0;
        let elapsed = (now - window.caret_activity_at).max(0.0);
        if window.window_focused
            && window.editor_focused
            && window.caret_onscreen.get()
            && !rune::is_headless()
            && window.sub.active_surface == ActiveSurface::Document
            && active_id.is_some()
            && elapsed < BLINK_IDLE_LIMIT_SECS
        {
            let step = (elapsed / BLINK_PERIOD).floor();
            let visible = (step as u64).is_multiple_of(2);
            window.caret_blink_visible = visible;
            let target_color = if visible {
                caret_accent
            } else {
                rune::Color::TRANSPARENT
            };
            if window.caret_fill.get() != target_color {
                window.caret_fill.set(target_color);
            }
            let next_edge = window.caret_activity_at + (step + 1.0) * BLINK_PERIOD;
            if next_edge - window.caret_activity_at < BLINK_IDLE_LIMIT_SECS {
                tx.wake_at(next_edge.max(now + 0.05));
            }
        } else {
            window.caret_blink_visible = true;
            if window.caret_fill.get() != caret_accent {
                window.caret_fill.set(caret_accent);
            }
        }

        if let Some((_, _, until)) = window.copied_code_block {
            if now >= until {
                window.copied_code_block = None;
                changed = true;
            } else {
                tx.wake_at(until);
            }
        }

        // Quick Open, Folder Browser, Problems, Review.
        changed |= window.sub.quick_open.poll();
        changed |= window.sub.folder_browser.poll();
        changed |= window.sub.problems.poll(&state.workspace);
        let review_actions = window.sub.review.poll(state.workspace.mcp_mut());
        if !review_actions.is_empty() {
            changed = true;
            for action in review_actions {
                if let ReviewAction::Notice(msg) = action {
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Info,
                        title: msg,
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
            }
        }

        // Backup & Sync, Publish, Export, Site Export, Feishu.
        let (sync_changed, sync_actions) = window.sub.sync_panel.poll();
        if sync_changed {
            changed = true;
        }
        deferred_sync_actions.extend(sync_actions);
        changed |= window.sub.publish_sidebar.poll();
        deferred_publish_actions.extend(window.sub.publish_sidebar.take_actions());
        changed |= window.sub.publish_wizard.poll(now, Some(tx));
        deferred_publish_actions.extend(window.sub.publish_wizard.take_actions());
        for notice in window.sub.publish_wizard.take_notices() {
            let severity = match notice.kind {
                PublishNoticeKind::Info => ToastSeverity::Info,
                PublishNoticeKind::Success => ToastSeverity::Success,
                PublishNoticeKind::Warning => ToastSeverity::Warning,
                PublishNoticeKind::Error => ToastSeverity::Error,
            };
            deferred_toasts.push(ToastItem {
                severity,
                title: notice.message,
                description: None,
                action: None,
                duration_secs: None,
            });
        }

        let export_poll = window.sub.export_panel.poll();
        if export_poll.changed {
            changed = true;
        }
        for event in export_poll.events {
            let toast = window.sub.export_panel.toast_for(&event);
            let severity = match toast.kind {
                ExportToastKind::Success => ToastSeverity::Success,
                ExportToastKind::Info => ToastSeverity::Info,
                ExportToastKind::Error => ToastSeverity::Error,
            };
            let action = toast.reveal_path.map(|path| {
                let mut payload = TaskActionPayload::reveal(path);
                if let Some(label) = toast.reveal_label {
                    payload.label = Some(label);
                }
                payload
            });
            let completion = match &event {
                ExportTerminalEvent::Succeeded { .. } => Completion::Succeeded,
                ExportTerminalEvent::Cancelled => Completion::Cancelled,
                ExportTerminalEvent::Failed { .. } => Completion::Failed,
            };
            let tok = take_tracked_task(&mut window.sub.tracked_tasks, TaskKind::Export)
                .unwrap_or_else(|| {
                    window.sub.tasks.begin(
                        TaskKind::Export,
                        TaskScope::Plugin(plugin_ids::DOCUMENT_EXPORT),
                        toast.message.clone(),
                    )
                });
            window.sub.tasks.finish(
                tok,
                completion,
                toast.message.clone(),
                Vec::new(),
                action.clone().into_iter().collect::<Vec<_>>(),
            );
            deferred_toasts.push(ToastItem {
                severity,
                title: toast.message,
                description: None,
                action,
                duration_secs: None,
            });
        }

        let site_poll = window.sub.site_export.poll();
        if site_poll.changed {
            changed = true;
        }
        for event in site_poll.events {
            let toast = crate::site_export::terminal_toast(&event);
            let severity = match toast.kind {
                SiteExportToastKind::Success => ToastSeverity::Success,
                SiteExportToastKind::Info => ToastSeverity::Info,
                SiteExportToastKind::Error => ToastSeverity::Error,
            };
            let action = toast.reveal_path.map(|path| {
                let mut payload = TaskActionPayload::reveal(path);
                if let Some(label) = toast.reveal_label {
                    payload.label = Some(label);
                }
                payload
            });
            let completion = match &event {
                SiteExportTerminalEvent::Succeeded { .. } => Completion::Succeeded,
                SiteExportTerminalEvent::Cancelled => Completion::Cancelled,
                SiteExportTerminalEvent::Failed { .. } => Completion::Failed,
            };
            let tok = take_tracked_task(&mut window.sub.tracked_tasks, TaskKind::SiteExport)
                .unwrap_or_else(|| {
                    window.sub.tasks.begin(
                        TaskKind::SiteExport,
                        TaskScope::Plugin(plugin_ids::SITE_PUBLISHING),
                        toast.message.clone(),
                    )
                });
            window.sub.tasks.finish(
                tok,
                completion,
                toast.message.clone(),
                Vec::new(),
                action.clone().into_iter().collect::<Vec<_>>(),
            );
            deferred_toasts.push(ToastItem {
                severity,
                title: toast.message,
                description: None,
                action,
                duration_secs: None,
            });
        }

        // Keep live cancellable Task Center entries synchronized with active background jobs.
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Export,
            TaskScope::Plugin(plugin_ids::DOCUMENT_EXPORT),
            window.sub.export_panel.is_running(),
            crate::i18n::tr("menu.export"),
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::SiteExport,
            TaskScope::Plugin(plugin_ids::SITE_PUBLISHING),
            window.sub.site_export.is_active(),
            crate::i18n::tr("site_export.exporting"),
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Publish,
            TaskScope::Plugin(plugin_ids::SITE_PUBLISHING),
            window.sub.publish_wizard.is_busy(),
            crate::i18n::tr("site_publish.title"),
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Sync,
            TaskScope::Workspace,
            window.sub.sync_panel.is_running(),
            crate::i18n::tr("sync.panel"),
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Check,
            TaskScope::Plugin(plugin_ids::MARKDOWN_CHECKS),
            window.sub.problems.is_scanning(),
            crate::i18n::tr("status.workspace_problems"),
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Search,
            TaskScope::Workspace,
            window.search_host.is_searching(),
            crate::i18n::tr("search.in_workspace"),
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Import,
            TaskScope::Workspace,
            window.sub.media_import.is_busy() || window.sub.feishu.is_busy(),
            crate::i18n::tr("menu.insert_image"),
        );

        if window.sub.feishu.poll_links(&state.workspace) {
            changed = true;
        }
        let feishu_actions = window
            .sub
            .feishu
            .drain(&mut state.workspace, &applied.feishu.cli_path);
        if !feishu_actions.is_empty() {
            changed = true;
            deferred_feishu_actions.extend(feishu_actions);
        }

        // PDF & Resource tabs polling.
        for pdf in window.sub.pdf_tabs.values_mut() {
            changed |= pdf.poll_tx(tx);
        }
        for res in window.sub.resource_tabs.values_mut() {
            changed |= res.poll(now, tx);
            deferred_res_actions.extend(res.drain_actions());
        }

        // Files panel hover-expand & dirty sync.
        if window
            .sub
            .files_panel
            .poll_hover_expand(now, &state.workspace)
        {
            changed = true;
        }

        // Non-blocking saves, autosave, recovery snapshots.
        let completed_saves = window.sub.save_flow.drain(&mut state.workspace);
        for (doc_id, outcome) in completed_saves {
            changed = true;
            match outcome {
                Ok(pica_workspace::SaveOutcome::Saved) => {
                    window.sub.autosave.clear_conflict(doc_id);
                    window.sub.autosave.clear_failure(doc_id);
                    window.sub.save_errors.remove(&doc_id);
                    window.sub.hidden_conflict_docs.remove(&doc_id);
                    let flash_until = now + DOC_FLASH_SECS;
                    window.sub.doc_flash = Some(DocActionFlash {
                        doc_id,
                        kind: DocFlashKind::Saved,
                        expires_at: Some(flash_until),
                    });
                    tx.wake_at(flash_until);
                    let notice_gen = window
                        .sub
                        .notifications
                        .generation(doc_id, pica_workbench::NoticeKind::Save);
                    window.sub.notifications.clear_for(
                        doc_id,
                        pica_workbench::NoticeKind::Save,
                        notice_gen,
                    );
                    window.sub.files_panel.sync_open_documents(&state.workspace);
                    if let Some(rel) = state.workspace.document_path(doc_id).cloned() {
                        window.sub.recovery.discard(state.workspace.root(), &rel);
                        if let Some(doc) = state.workspace.document(doc_id) {
                            let content = doc.text().to_string();
                            window.sub.local_history.record(
                                rel.as_str(),
                                &content,
                                crate::local_history::HistoryReason::Saved,
                            );
                        }
                    }
                }
                Ok(pica_workspace::SaveOutcome::Superseded) => {
                    window.sub.autosave.mark_conflict(doc_id);
                }
                Err(pica_workspace::WorkspaceError::DiskChanged { .. }) => {
                    window.sub.autosave.mark_conflict(doc_id);
                    window.sub.save_errors.remove(&doc_id);
                    let path_str = state
                        .workspace
                        .document_path(doc_id)
                        .map(|p| p.as_str().to_owned());
                    window
                        .sub
                        .notifications
                        .show_document(pica_workbench::NoticeDraft {
                            document: Some(doc_id),
                            kind: pica_workbench::NoticeKind::Conflict,
                            severity: pica_workbench::NoticeSeverity::Warning,
                            path: path_str,
                            summary: crate::i18n::tr("save_state.conflict"),
                            detail: crate::i18n::tr("save_state.conflict"),
                        });
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Warning,
                        title: crate::i18n::tr("save_state.conflict"),
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
                Err(error) => {
                    let err_text = error.to_string();
                    window.sub.save_errors.insert(doc_id, err_text.clone());
                    let path_str = state
                        .workspace
                        .document_path(doc_id)
                        .map(|p| p.as_str().to_owned());
                    window
                        .sub
                        .notifications
                        .show_document(pica_workbench::NoticeDraft {
                            document: Some(doc_id),
                            kind: pica_workbench::NoticeKind::Save,
                            severity: pica_workbench::NoticeSeverity::Error,
                            path: path_str,
                            summary: crate::i18n::tr("save_state.failed"),
                            detail: err_text.clone(),
                        });
                    let kind = match &error {
                        pica_workspace::WorkspaceError::Io { source, .. } => source.kind(),
                        _ => std::io::ErrorKind::Other,
                    };
                    if window.sub.autosave.should_report_failure(doc_id, kind) {
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Error,
                            title: err_text,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                }
            }
        }
        let composing_doc = window.composition_doc();
        let due_autosave = window
            .sub
            .autosave
            .take_due(&applied.files, now_inst, composing_doc);
        for doc_id in due_autosave {
            let _ = window.sub.save_flow.start(&mut state.workspace, doc_id);
        }
        if window.sub.recovery.poll_scan() {
            changed = true;
        }
        if state.has_workspace
            && window
                .sub
                .recovery
                .take_startup_notice_pending(state.workspace.root())
        {
            changed = true;
            let summary = crate::i18n::tr("status.notice_kind_recovery");
            let detail = crate::i18n::tr("shell.recovery_notice");
            window.sub.notifications.show_global(
                pica_workbench::NoticeKind::Recovery,
                pica_workbench::NoticeSeverity::Warning,
                summary,
                detail,
            );
        }
        if window.sub.recovery.flush_due(&state.workspace, now_inst) > 0 {
            changed = true;
        }

        // Background media import completions (deferred cleanly while IME preedit is active).
        let mut ready_batches = Vec::new();
        if window.composition_doc().is_none() {
            ready_batches.extend(window.sub.media_import.take_deferred());
        }
        for event in window.sub.media_import.drain() {
            changed = true;
            if let ImportEvent::Finished(batch) = event {
                if window.composition_doc() == Some(batch.document) {
                    window.sub.media_import.defer_insertion(batch);
                } else {
                    ready_batches.push(batch);
                }
            }
        }
        for batch in ready_batches {
            changed = true;
            let ts = crate::state::monotonic_now_timestamp();
            if let Some(doc) = state.workspace.document_mut(batch.document) {
                match commit_imported_references(doc, batch.pane, batch.track, &batch.stored, ts) {
                    Ok(_) => {
                        window
                            .sub
                            .problems
                            .notify_document_changed(Some(batch.document), &state.workspace);
                        window.sub.files_panel.sync_open_documents(&state.workspace);
                    }
                    Err(err) => {
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Warning,
                            title: err,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                }
            }
            for err in batch.errors {
                deferred_toasts.push(ToastItem {
                    severity: ToastSeverity::Error,
                    title: err,
                    description: None,
                    action: None,
                    duration_secs: None,
                });
            }
        }

        // Prune expired 5s Agent edit highlights and schedule wake for the next expiry.
        if window.sub.agent_decorations.prune_expired_in_workspace(
            &mut state.workspace,
            active_id,
            now_inst,
        ) {
            changed = true;
        }
        if let Some(expiry) = window.sub.agent_decorations.next_expiry() {
            let remaining = expiry.saturating_duration_since(now_inst).as_secs_f64();
            tx.wake_at(now + remaining.max(0.01));
        }

        // Promote pending top-of-document action toast & expire elapsed ones.
        if let Some(flash) = window.sub.doc_flash.as_mut() {
            match flash.expires_at {
                None => {
                    let until = now + DOC_FLASH_SECS;
                    flash.expires_at = Some(until);
                    tx.wake_at(until);
                }
                Some(until) if now >= until => {
                    window.sub.doc_flash = None;
                    if window
                        .status
                        .as_deref()
                        .is_some_and(|s| s.starts_with("Saved "))
                    {
                        window.status = None;
                    }
                    changed = true;
                }
                Some(until) => {
                    tx.wake_at(until);
                }
            }
        }

        // Drain Toast timers.
        changed |= window.sub.toasts.poll(now, tx);

        for toast in deferred_toasts {
            window.sub.toasts.push(None, toast, now, Some(tx));
            changed = true;
        }
    }

    // Drain native menu bar / system tray actions on the main window.
    if window_key == crate::state::MAIN_WINDOW_KEY {
        for action in state.app.tray.drain() {
            changed = true;
            match action {
                crate::tray_host::TrayAction::NewQuickNote => {
                    start_quick_note(state, window_key, tx);
                    tx.focus_window(window_key);
                }
                crate::tray_host::TrayAction::OpenWorkspace(path) => {
                    open_recent_path(state, window_key, &path, tx);
                    tx.focus_window(window_key);
                }
                crate::tray_host::TrayAction::OpenFolderDialog => {
                    tx.focus_window(window_key);
                    dispatch_command_effect(state, window_key, CommandEffect::OpenFolder, tx);
                }
                crate::tray_host::TrayAction::OpenFileDialog => {
                    tx.focus_window(window_key);
                    dispatch_menu_command(state, window_key, MenuCommand::OpenFile, tx);
                }
                crate::tray_host::TrayAction::OpenLauncher => {
                    show_workspace_launcher(state, window_key, tx);
                    tx.focus_window(window_key);
                }
                crate::tray_host::TrayAction::FocusApp => {
                    tx.focus_window(window_key);
                }
                crate::tray_host::TrayAction::Quit => {
                    crate::window::request_workspace_quit(state, tx);
                }
            }
        }
    }

    // Drain completed off-thread StagedOpen loads (`>= 128 KiB` Markdown files).
    let staged_outcomes = state
        .windows
        .get_mut(window_key)
        .map(|w| w.sub.staged_open.drain())
        .unwrap_or_default();
    for outcome in staged_outcomes {
        changed = true;
        let token = state
            .windows
            .get_mut(window_key)
            .and_then(|w| w.sub.staged_open_token.take());
        match outcome.result {
            Ok(Some(loaded)) => match state.workspace.finish_open(loaded) {
                Ok(id) => {
                    if finish_attaching_markdown_doc(
                        state,
                        window_key,
                        id,
                        &outcome.path,
                        outcome.preview,
                        false,
                        tx,
                    )
                    .is_ok()
                        && let (Some(tok), Some(w)) = (token, state.windows.get_mut(window_key))
                    {
                        w.sub.tasks.finish(
                            tok,
                            Completion::Succeeded,
                            outcome.path.file_name(),
                            Vec::new(),
                            Vec::new(),
                        );
                    }
                }
                Err(err) => {
                    let msg = err.to_string();
                    if let Some(w) = state.windows.get_mut(window_key) {
                        if let Some(tok) = token {
                            w.sub.tasks.finish(
                                tok,
                                Completion::Failed,
                                msg.clone(),
                                Vec::new(),
                                Vec::new(),
                            );
                        }
                        w.sub.toasts.push_error(msg, now, Some(tx));
                    }
                }
            },
            Ok(None) => {
                if let (Some(tok), Some(w)) = (token, state.windows.get_mut(window_key)) {
                    w.sub.tasks.finish(
                        tok,
                        Completion::Cancelled,
                        crate::i18n::tr("tasks.cancelled"),
                        Vec::new(),
                        Vec::new(),
                    );
                }
            }
            Err(err) => {
                let msg = crate::i18n::text(
                    "documents.cannot_open",
                    &[
                        ("path".to_owned(), outcome.path.as_str().to_owned()),
                        ("error".to_owned(), err.to_string()),
                    ],
                    &format!("Cannot open {}: {err}", outcome.path.as_str()),
                );
                if let Some(w) = state.windows.get_mut(window_key) {
                    if let Some(tok) = token {
                        w.sub.tasks.finish(
                            tok,
                            Completion::Failed,
                            msg.clone(),
                            Vec::new(),
                            Vec::new(),
                        );
                    }
                    w.sub.toasts.push_error(msg, now, Some(tx));
                }
            }
        }
    }

    // Drain completed off-thread startup session restore.
    let prepared_restore = state.windows.get_mut(window_key).and_then(|w| {
        w.sub
            .pending_session_restore_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
            .inspect(|_| {
                w.sub.pending_session_restore_rx = None;
            })
    });
    if let Some(prepared) = prepared_restore {
        changed = true;
        let has_open_tab = state.windows.get(window_key).is_some_and(|w| {
            w.pane.tabs().active().is_some()
                || !w.sub.pdf_tabs.is_empty()
                || !w.sub.resource_tabs.is_empty()
        });
        if !has_open_tab {
            for loaded in prepared.loaded_markdown {
                let _ = state.workspace.finish_open(loaded);
            }
            restore_session_state(state, window_key, &prepared.session, tx);
            sync_window_title(state, window_key, tx);
            tx.instant();
        }
    }

    // Flush debounced workspace session and OS window frame persistence off the main thread.
    let now_flush = Instant::now();
    let session_due = state.has_workspace
        && state
            .windows
            .get(window_key)
            .is_some_and(|w| w.sub.session_persistence.is_due(now_flush));
    if session_due {
        flush_session_async(state, window_key);
    }
    if let Some(window) = state.windows.get_mut(window_key)
        && let Some((due, frame)) = window.sub.pending_frame_save
        && due <= now_flush
    {
        window.sub.pending_frame_save = None;
        window.sub.session_persistence.set_window_frame(frame);
    }

    // Keep OS window title synchronized with active document / dirty state / workspace name.
    sync_window_title(state, window_key, tx);

    // Apply plugin transitions across app + all windows.
    if let Some(transition) = plugin_transition {
        let applied = state
            .windows
            .get(window_key)
            .map(|w| w.settings_panel.applied_settings())
            .unwrap_or_default();
        state.app.islands.apply_plugin_transition(&transition);
        state
            .app
            .github
            .set_site_publishing_enabled(applied.plugins.enabled(plugin_ids::SITE_PUBLISHING));
        if transition.is_disabled(plugin_ids::GITHUB) {
            state.app.github.teardown();
        }
        for window in state.windows.values_mut() {
            window
                .sub
                .apply_plugin_transition(&transition, &applied, &mut state.workspace);
        }
    }

    // Dispatch deferred cross-subsystem actions.
    for action in gh_actions {
        dispatch_github_action(state, window_key, action, tx);
    }
    for action in deferred_sync_actions {
        dispatch_sync_action(state, window_key, action, tx);
    }
    for action in deferred_feishu_actions {
        dispatch_feishu_action(state, window_key, action, tx);
    }
    for action in deferred_publish_actions {
        dispatch_publish_action(state, window_key, action, tx);
    }
    for action in deferred_res_actions {
        dispatch_resource_action(state, window_key, action, tx);
    }

    sync_native_menu(state, window_key);
    changed
}

/// Captures a [`crate::menus::MenuSnapshot`] for `window_key`.
pub(crate) fn build_menu_snapshot(
    state: &WorkbenchState,
    window_key: &str,
) -> crate::menus::MenuSnapshot {
    let target = crate::workbench_chrome::active_action_target(state, window_key);
    let Some(window) = state.windows.get(window_key) else {
        return crate::menus::MenuSnapshot {
            open_menu: None,
            plugins: pica_settings::PluginSettings::default(),
            target,
            recents: Vec::new(),
            can_undo: false,
            can_redo: false,
            can_go_back: false,
            can_go_forward: false,
            has_closed_tab: false,
            can_split: true,
            can_close_pane: false,
            sidebar_visible: true,
        };
    };
    let active_doc = window.pane.tabs().active();
    let (can_undo, can_redo) = active_doc
        .and_then(|id| state.workspace.document(id))
        .map_or((false, false), |doc| (doc.can_undo(), doc.can_redo()));
    crate::menus::MenuSnapshot {
        open_menu: window.sub.open_menu.clone(),
        plugins: window.settings_panel.applied_settings().plugins,
        target,
        recents: window.sub.session_persistence.app_state.recents().to_vec(),
        can_undo,
        can_redo,
        can_go_back: window.sub.dock.history.has_previous(),
        can_go_forward: window.sub.dock.history.has_next(),
        has_closed_tab: !window.sub.dock.closed.is_empty(),
        can_split: window.sub.dock.can_split(),
        can_close_pane: window.sub.dock.pane_count() > 1,
        sidebar_visible: window.sub.session_mode.is_workspace() && !window.sub.sidebar_collapsed,
    }
}

/// Computes the menu fingerprint used to deduplicate [`rune::AppHandle::set_menu`] calls.
pub(crate) fn menu_snapshot_signature(
    state: &WorkbenchState,
    window_key: &str,
    snapshot: &crate::menus::MenuSnapshot,
) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let kb_gen = state.app.keybindings.borrow().generation();
    let locale_epoch = state.app.locale.epoch();
    let is_ws = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.sub.session_mode.is_workspace());

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    window_key.hash(&mut hasher);
    state.has_workspace.hash(&mut hasher);
    is_ws.hash(&mut hasher);
    locale_epoch.hash(&mut hasher);
    kb_gen.hash(&mut hasher);
    format!("{:?}", snapshot.plugins).hash(&mut hasher);
    format!("{:?}", snapshot.target).hash(&mut hasher);
    snapshot.recents.len().hash(&mut hasher);
    for recent in snapshot.recents.iter().take(10) {
        recent.path.hash(&mut hasher);
    }
    snapshot.can_undo.hash(&mut hasher);
    snapshot.can_redo.hash(&mut hasher);
    snapshot.can_go_back.hash(&mut hasher);
    snapshot.can_go_forward.hash(&mut hasher);
    snapshot.has_closed_tab.hash(&mut hasher);
    snapshot.can_split.hash(&mut hasher);
    snapshot.can_close_pane.hash(&mut hasher);
    snapshot.sidebar_visible.hash(&mut hasher);
    hasher.finish()
}

/// Rebuilds the native OS menu bar via [`rune::AppHandle::set_menu`] whenever
/// language, keybindings, plugins, recents, or active document capabilities change.
pub(crate) fn sync_native_menu(state: &mut WorkbenchState, window_key: &str) {
    let Some(handle) = state.app.app_handle.borrow().clone() else {
        return;
    };
    let snapshot = build_menu_snapshot(state, window_key);
    let sig = menu_snapshot_signature(state, window_key, &snapshot);

    if state.app.last_menu_signature == Some(sig) {
        return;
    }
    state.app.last_menu_signature = Some(sig);
    let kb = state.app.keybindings.borrow();
    let items = crate::menus::native_menu_items::<WorkbenchState>(&snapshot, &kb, |s, cmd, tx| {
        let key = WorkbenchState::event_key(tx).to_owned();
        dispatch_menu_command(s, &key, cmd, tx);
    });
    drop(kb);
    let _ = handle.set_menu(items);
}

/// Smart workspace path router: opens directories in Folder Browser, Markdown
/// in the editor, PDFs in `PdfTabState`, and media/other files in `ResourceTabState`.
pub(crate) fn open_workspace_path(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    open_workspace_path_inner(state, window_key, relative, preview, false, tx)
}

/// Interactive variant of [`open_workspace_path`] that loads uncached Markdown files
/// off the main thread (`StagedOpenHost`) when running interactively so `on_press`
/// handlers never block on filesystem reads.
pub(crate) fn open_workspace_path_interactive(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let prefer_async = !state.isolated && !rune::is_headless();
    open_workspace_path_inner(state, window_key, relative, preview, prefer_async, tx)
}

fn open_workspace_path_inner(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview: bool,
    prefer_async_markdown: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let resolved = state.workspace.resolve(relative)?;
    let abs = state.workspace.absolute(&resolved);
    if abs.is_dir() {
        open_folder_browser(state, window_key, Some(resolved.as_str()));
        return Ok(());
    }
    let applied = state
        .windows
        .get(window_key)
        .map(|w| w.settings_panel.applied_settings())
        .unwrap_or_default();

    if resolved.is_markdown() {
        let already_in_window = state
            .workspace
            .open_documents()
            .find_map(|(doc_id, path)| (path == &resolved).then_some(doc_id))
            .is_some_and(|doc_id| {
                state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.pane.tabs().contains(doc_id))
            });
        match state.workspace.begin_open(&resolved)? {
            OpenStart::Ready(id) => {
                finish_attaching_markdown_doc(
                    state,
                    window_key,
                    id,
                    &resolved,
                    preview,
                    already_in_window,
                    tx,
                )?;
                return Ok(());
            }
            OpenStart::Load(staged) => {
                let large = staged.byte_len() >= STAGED_OPEN_THRESHOLD_BYTES;
                if large || prefer_async_markdown {
                    if let Some(window) = state.windows.get_mut(window_key) {
                        if let Some(prev_tok) = window.sub.staged_open_token.take() {
                            window.sub.tasks.finish(
                                prev_tok,
                                Completion::Cancelled,
                                crate::i18n::tr("tasks.cancelled"),
                                Vec::new(),
                                Vec::new(),
                            );
                        }
                        if large {
                            let title = crate::i18n::text(
                                "documents.opening_tab",
                                &[("name".to_owned(), resolved.file_name().to_owned())],
                                &format!("Opening {}…", resolved.file_name()),
                            );
                            let tok =
                                window
                                    .sub
                                    .tasks
                                    .begin(TaskKind::Open, TaskScope::Workspace, title);
                            let task_id = tok.id;
                            let cancel =
                                window.sub.staged_open.start(staged, preview, Some(task_id));
                            let running_tok = window
                                .sub
                                .tasks
                                .enter(
                                    tok,
                                    TaskPhase::Running,
                                    TaskProgress::Indeterminate,
                                    Some(Box::new(move || {
                                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                                    })),
                                )
                                .unwrap_or(tok);
                            window.sub.staged_open_token = Some(running_tok);
                        } else {
                            let _ = window.sub.staged_open.start(staged, preview, None);
                        }
                    }
                    return Ok(());
                }
                let loaded = staged.load()?;
                let id = state.workspace.finish_open(loaded)?;
                finish_attaching_markdown_doc(
                    state,
                    window_key,
                    id,
                    &resolved,
                    preview,
                    already_in_window,
                    tx,
                )?;
                return Ok(());
            }
        }
    }

    if resolved.is_pdf() && applied.plugins.enabled(plugin_ids::PDF_READER) {
        let root = state.workspace.root().to_path_buf();
        if let Some(window) = state.windows.get_mut(window_key) {
            let waker = window.sub.waker.clone();
            window
                .sub
                .pdf_tabs
                .entry(resolved.clone())
                .or_insert_with(|| PdfTabState::open(root, resolved.clone(), waker));
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Pdf(resolved.clone());
            if let Some(pane) = window.sub.dock.active_mut() {
                pane.open_tab(PaneTab::Pdf(resolved.clone()), preview, None);
            }
            if !window.sub.navigating_history {
                window.sub.dock.history.visit(crate::dock::NavPlace::Pdf {
                    path: resolved.as_str().to_owned(),
                    page: 1,
                });
            }
            window
                .sub
                .session_persistence
                .record_recent(abs.clone(), pica_settings::RecentKind::File);
            window.sub.sync_visibility(&mut state.workspace);
        }
        mark_session_dirty(state, window_key);
        return Ok(());
    }

    // Standalone image, audio, video, or unsupported binary resource.
    let root = state.workspace.root().to_path_buf();
    let ws_cfg = *state.workspace.config();
    let media_enabled = applied.plugins.enabled(plugin_ids::MEDIA_PREVIEW);
    if let Some(window) = state.windows.get_mut(window_key) {
        let waker = window.sub.waker.clone();
        let tab = window
            .sub
            .resource_tabs
            .entry(resolved.clone())
            .or_insert_with(|| {
                ResourceTabState::open_with_waker(
                    root,
                    ws_cfg,
                    resolved.clone(),
                    media_enabled,
                    true,
                    waker,
                )
            });
        tab.set_media_preview_enabled(media_enabled);
        window.settings_panel.set_open(false);
        window.sub.active_surface = ActiveSurface::Resource(resolved.clone());
        if let Some(pane) = window.sub.dock.active_mut() {
            pane.open_tab(PaneTab::Resource(resolved.clone()), preview, None);
        }
        if !window.sub.navigating_history {
            window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Resource {
                    path: resolved.as_str().to_owned(),
                });
        }
        window
            .sub
            .session_persistence
            .record_recent(abs, pica_settings::RecentKind::File);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
    mark_session_dirty(state, window_key);
    Ok(())
}

/// Opens the Folder Browser surface at `folder` (`None` = workspace root).
pub(crate) fn open_folder_browser(
    state: &mut WorkbenchState,
    window_key: &str,
    folder: Option<&str>,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.settings_panel.set_open(false);
        window
            .sub
            .folder_browser
            .open_folder(&state.workspace, folder.unwrap_or(""));
        window.sub.active_surface = ActiveSurface::FolderBrowser;
        window.sub.dock.open_singleton(PaneTab::Folders);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
}

/// Switches the active sidebar tab (expanding sidebar if collapsed).
pub(crate) fn select_sidebar_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    tab: SidebarTab,
    tx: &mut Tx,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        if window.sub.sidebar_tab == tab && !window.sub.sidebar_collapsed {
            window.sub.sidebar_collapsed = true;
        } else {
            window.sub.sidebar_tab = tab;
            window.sub.sidebar_collapsed = false;
            window.search_open = tab == SidebarTab::Search;
        }
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
    if tab == SidebarTab::Search {
        tx.focus(crate::workspace_search::SEARCH_FIELD_KEY, false);
    }
}

/// Dispatches any [`CommandEffect`] emitted by the Command Palette or shortcuts.
pub(crate) fn dispatch_command_effect(
    state: &mut WorkbenchState,
    window_key: &str,
    effect: CommandEffect,
    tx: &mut Tx,
) {
    match effect {
        CommandEffect::NewWindow => crate::window::open_workspace_window(state, tx),
        CommandEffect::Find => {
            let active_pdf =
                state
                    .windows
                    .get(window_key)
                    .and_then(|w| match &w.sub.active_surface {
                        ActiveSurface::Pdf(path) => Some(path.clone()),
                        _ => None,
                    });
            if let Some(pdf_path) = active_pdf {
                if let Some(window) = state.windows.get_mut(window_key)
                    && let Some(pdf) = window.sub.pdf_tabs.get_mut(&pdf_path)
                {
                    pdf.open_find(Some(tx));
                }
                tx.focus_when_shown(crate::pdf_viewer::PDF_FIND_INPUT_KEY, false);
            } else {
                state.route(window_key, |window| window.window.find.open());
                tx.focus(crate::find::QUERY_KEY, false);
            }
        }
        CommandEffect::Quit => crate::window::request_workspace_quit(state, tx),
        CommandEffect::WorkspaceSearch => {
            if !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_none_or(|w| !w.sub.session_mode.is_workspace())
            {
                return;
            }
            if let Some(window) = state.windows.get_mut(window_key) {
                window.search_open = true;
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Search;
                window.sub.sync_visibility(&mut state.workspace);
            }
            tx.focus(crate::workspace_search::SEARCH_FIELD_KEY, false);
        }
        CommandEffect::Settings => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.settings_panel.set_open(true);
                window.sub.active_surface = ActiveSurface::Settings;
                window.sub.dock.open_singleton(PaneTab::Settings);
            }
        }
        CommandEffect::QuickOpen => {
            if !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_none_or(|w| !w.sub.session_mode.is_workspace())
            {
                return;
            }
            if let Some(window) = state.windows.get_mut(window_key) {
                let recents = window.sub.session_persistence.app_state.recents().to_vec();
                let starred = window
                    .sub
                    .session_persistence
                    .pinned_notes(state.workspace.root())
                    .to_vec();
                window
                    .sub
                    .quick_open
                    .open_with_starred(&state.workspace, &recents, &starred);
            }
            tx.focus_when_shown(crate::quick_open::QUICK_OPEN_QUERY_KEY, false);
        }
        CommandEffect::OpenFolder => {
            let key = window_key.to_owned();
            let options = rune::FileDialogOptions {
                title: crate::i18n::tr("menu.open_folder"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_folder(
                options,
                move |host: &mut WorkbenchState, result, tx| match result {
                    Ok(Some(folder)) => {
                        let _ = request_dirty_guarded_action(
                            host,
                            &key,
                            PendingDirtyAction::SwitchWorkspace {
                                folder,
                                open_file: None,
                            },
                            tx,
                        );
                    }
                    Ok(None) => {}
                    Err(err) => {
                        let msg = crate::i18n::text(
                            "documents.cannot_open_folder",
                            &[("error".to_owned(), err.to_string())],
                            "Cannot open folder dialog.",
                        );
                        if let Some(w) = host.windows.get_mut(&key) {
                            w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
                        }
                    }
                },
            );
        }
        CommandEffect::NewNote => {
            let is_non_workspace = !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| !w.sub.session_mode.is_workspace());
            if is_non_workspace {
                start_quick_note(state, window_key, tx);
            } else {
                if let Some(window) = state.windows.get_mut(window_key) {
                    window.sub.sidebar_collapsed = false;
                    window.sub.sidebar_tab = SidebarTab::Files;
                    window
                        .sub
                        .files_panel
                        .start_create_in_selection(crate::files_panel::CreateKind::MarkdownFile);
                }
                tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
            }
        }
        CommandEffect::SplitRight => {
            let source_info = state.windows.get(window_key).map(|w| {
                let current_tab = w
                    .sub
                    .dock
                    .active_tab()
                    .cloned()
                    .or_else(|| w.pane.tabs().active().map(PaneTab::Document));
                let active_slot = w.sub.dock.active_pane;
                let source_proj = match &current_tab {
                    Some(PaneTab::Document(id)) => w
                        .pane_id_for_slot(Some(active_slot), *id)
                        .and_then(|pid| state.workspace.document(*id)?.pane(pid))
                        .map(|p| p.projection()),
                    _ => None,
                };
                (active_slot, current_tab, source_proj)
            });
            if let Some((active_slot, current_tab, source_proj)) = source_info {
                let new_slot = state.windows.get_mut(window_key).and_then(|w| {
                    w.sub
                        .dock
                        .split_pane(active_slot, rune_kit::DockEdge::Right)
                });
                if let Some(new_slot) = new_slot {
                    if let Some(tab) = current_tab
                        && !tab.is_singleton()
                    {
                        if let PaneTab::Document(doc_id) = tab {
                            let _ = attach_document_in_slot(
                                state,
                                window_key,
                                new_slot,
                                doc_id,
                                source_proj,
                            );
                        }
                        if let Some(w) = state.windows.get_mut(window_key) {
                            if let Some(pane) = w.sub.dock.panes.get_mut(&new_slot) {
                                pane.open_tab(tab, false, None);
                            }
                            sync_active_surface_from_dock(w);
                            w.sub.sync_visibility(&mut state.workspace);
                        }
                    }
                    mark_session_dirty(state, window_key);
                } else if let Some(w) = state.windows.get_mut(window_key) {
                    w.sub.toasts.push_info(
                        crate::i18n::tr("shell.pane_limit"),
                        tx.clock(),
                        Some(tx),
                    );
                }
            }
        }
        CommandEffect::FocusNextPane => {
            let mut focused_doc = false;
            if let Some(window) = state.windows.get_mut(window_key)
                && window.sub.dock.focus_next_pane()
            {
                sync_active_surface_from_dock(window);
                window.sub.sync_visibility(&mut state.workspace);
                focused_doc = matches!(window.sub.active_surface, ActiveSurface::Document);
            }
            if focused_doc {
                tx.focus(crate::view::EDITOR_KEY, false);
            }
        }
        CommandEffect::ReopenClosedTab => {
            let target = state
                .windows
                .get_mut(window_key)
                .and_then(|w| w.sub.dock.closed.pop_usable(|_| true))
                .map(|closed| closed.target);
            if let Some(target) = target {
                match target {
                    ClosedTabTarget::Path(path) => {
                        let _ = open_workspace_path(state, window_key, &path, false, tx);
                    }
                    ClosedTabTarget::Settings => {
                        dispatch_command_effect(state, window_key, CommandEffect::Settings, tx);
                    }
                    ClosedTabTarget::Problems => {
                        dispatch_command_effect(state, window_key, CommandEffect::OpenProblems, tx);
                    }
                    ClosedTabTarget::Review => {
                        dispatch_command_effect(state, window_key, CommandEffect::OpenReview, tx);
                    }
                    ClosedTabTarget::Folders(folder) => {
                        open_folder_browser(state, window_key, Some(&folder));
                    }
                }
            }
        }
        CommandEffect::ToggleSidebar => {
            if !state.has_workspace {
                return;
            }
            if let Some(window) = state.windows.get_mut(window_key)
                && window.sub.session_mode.is_workspace()
            {
                window.sub.sidebar_collapsed = !window.sub.sidebar_collapsed;
                window
                    .settings_panel
                    .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
                window.sub.sync_visibility(&mut state.workspace);
            }
        }
        CommandEffect::ToggleNotifications => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.toggle();
            }
        }
        CommandEffect::OpenFolders => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                open_folder_browser(state, window_key, None);
            }
        }
        CommandEffect::OpenProblems => {
            if state.has_workspace
                && let Some(window) = state.windows.get_mut(window_key)
                && window.sub.session_mode.is_workspace()
            {
                window.settings_panel.set_open(false);
                window.sub.active_surface = ActiveSurface::Problems;
                window.sub.dock.open_singleton(PaneTab::Problems);
                window.sub.sync_visibility(&mut state.workspace);
            }
        }
        CommandEffect::OpenReview => {
            if state.has_workspace
                && let Some(window) = state.windows.get_mut(window_key)
                && window.sub.session_mode.is_workspace()
            {
                window.settings_panel.set_open(false);
                window.sub.active_surface = ActiveSurface::Review;
                window.sub.dock.open_singleton(PaneTab::Review);
                window.sub.sync_visibility(&mut state.workspace);
            }
        }
        CommandEffect::OpenSync => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                open_backup_section(state, window_key, tx);
            }
        }
        CommandEffect::OpenPublish => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                select_sidebar_tab(state, window_key, SidebarTab::Publish, tx);
            }
        }
        CommandEffect::InsertMedia => {
            open_insert_media_dialog(state, window_key, tx);
        }
        CommandEffect::CollectMedia => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                open_statistics_section(state, window_key, tx);
            }
        }
        CommandEffect::CleanEmptyFolders => {
            if state.has_workspace
                && let Some(window) = state.windows.get_mut(window_key)
                && window.sub.session_mode.is_workspace()
            {
                window.sub.workspace_stats.start_clean_empty_dirs();
            }
        }
        CommandEffect::ExportDocument => open_export_for_active(state, window_key),
        CommandEffect::ExportSite => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                start_site_export(state, window_key, tx);
            }
        }
        CommandEffect::ManageSiteVisibility => {
            if !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_none_or(|w| !w.sub.session_mode.is_workspace())
            {
                return;
            }
            let root = state.workspace.root().to_path_buf();
            let config = *state.workspace.config();
            if let Some(window) = state.windows.get_mut(window_key)
                && let Err(err) = window.sub.site_visibility.open_async(root, config)
            {
                window.sub.toasts.push_error(err, tx.clock(), Some(tx));
            }
        }
        CommandEffect::PublishSite => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                open_publish_wizard(state, window_key, None);
            }
        }
        CommandEffect::PublishGitHubDocs => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                start_github_docs_publish(state, window_key);
            }
        }
        CommandEffect::GitHubSignIn => {
            state.app.github.start_sign_in(None);
        }
        CommandEffect::GitHubCreateRepo => {
            if !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_none_or(|w| !w.sub.session_mode.is_workspace())
            {
                return;
            }
            let root = state.workspace.root().to_path_buf();
            let folder = crate::github_panel::folder_name(&root);
            state.app.github.open_create_repo(root, folder);
        }
        CommandEffect::Feishu(cmd) => dispatch_feishu_command(state, window_key, cmd, None, tx),
    }
}

/// Dispatches native macOS / in-window [`MenuCommand`]s into the active window.
pub(crate) fn dispatch_menu_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: MenuCommand,
    tx: &mut Tx,
) {
    match command {
        MenuCommand::Action(action_id) => {
            dispatch_action_id(state, window_key, action_id, tx);
        }
        MenuCommand::OpenStatistics => {
            open_statistics_section(state, window_key, tx);
        }
        MenuCommand::About => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window
                    .settings_panel
                    .set_active_section(Some(crate::settings_sections::SettingsSection::About));
            }
            dispatch_command_effect(state, window_key, CommandEffect::Settings, tx);
        }
        MenuCommand::Quit => crate::window::request_workspace_quit(state, tx),
        MenuCommand::OpenFolder => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenFolder, tx);
        }
        MenuCommand::OpenFile => {
            let key = window_key.to_owned();
            let options = rune::FileDialogOptions {
                title: crate::i18n::tr("shell.open_file_title"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_file(
                options,
                move |host: &mut WorkbenchState, result, tx| match result {
                    Ok(Some(file_path)) => {
                        open_recent_path(host, &key, &file_path, tx);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        if let Some(w) = host.windows.get_mut(&key) {
                            w.sub
                                .toasts
                                .push_error(err.to_string(), tx.clock(), Some(tx));
                        }
                    }
                },
            );
        }
        MenuCommand::OpenRecent(path) => {
            open_recent_path(state, window_key, Path::new(&path), tx);
        }
        MenuCommand::ClearRecents => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.session_persistence.clear_recents();
            }
        }
        MenuCommand::NewFile => {
            dispatch_command_effect(state, window_key, CommandEffect::NewNote, tx);
        }
        MenuCommand::Save => {
            save_active_document_with_feedback(state, window_key, tx);
        }
        MenuCommand::SaveAs => {
            open_save_as_dialog(state, window_key, None, tx);
        }
        MenuCommand::RenameEntry => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Files;
                window.sub.files_panel.start_rename_selected();
            }
            tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
        }
        MenuCommand::CloseTab => {
            let target = state.windows.get(window_key).and_then(|w| {
                let slot = w.sub.dock.active_pane;
                let tab = w
                    .sub
                    .dock
                    .active_tab()
                    .cloned()
                    .or_else(|| w.pane.tabs().active().map(PaneTab::Document))?;
                Some((slot, tab))
            });
            if let Some((slot, tab)) = target {
                close_pane_tab_guarded(state, window_key, slot, &tab, tx);
            }
        }
        MenuCommand::Undo => {
            state.route(window_key, |w| {
                let _ = w.undo();
            });
        }
        MenuCommand::Redo => {
            state.route(window_key, |w| {
                let _ = w.redo();
            });
        }
        MenuCommand::Cut => {
            state.route(window_key, |w| {
                let _ = w.cut_clipboard(tx);
            });
        }
        MenuCommand::Copy => {
            state.route(window_key, |w| {
                let _ = w.copy_clipboard(tx);
            });
        }
        MenuCommand::Paste => {
            tx.request_paste();
        }
        MenuCommand::SelectAll => {
            state.route(window_key, |w| {
                let _ = w.select_all();
            });
        }
        MenuCommand::Find => {
            dispatch_command_effect(state, window_key, CommandEffect::Find, tx);
        }
        MenuCommand::ToggleSidebar => {
            dispatch_command_effect(state, window_key, CommandEffect::ToggleSidebar, tx);
        }
        MenuCommand::QuickOpen => {
            dispatch_command_effect(state, window_key, CommandEffect::QuickOpen, tx);
        }
        MenuCommand::ToggleTheme => {
            if let Some(window) = state.windows.get_mut(window_key) {
                let next = match window.settings_panel.draft().appearance.theme {
                    pica_settings::ThemeSetting::Dark => pica_settings::ThemeSetting::Light,
                    _ => pica_settings::ThemeSetting::Dark,
                };
                window.settings_panel.set_theme(next);
                let _ = window.settings_panel.save();
            }
        }
        MenuCommand::ZoomIn | MenuCommand::ZoomOut | MenuCommand::ZoomReset => {
            let active_pdf =
                state
                    .windows
                    .get(window_key)
                    .and_then(|w| match &w.sub.active_surface {
                        ActiveSurface::Pdf(path) => Some(path.clone()),
                        _ => None,
                    });
            if let Some(pdf_path) = active_pdf {
                if let Some(window) = state.windows.get_mut(window_key)
                    && let Some(pdf) = window.sub.pdf_tabs.get_mut(&pdf_path)
                {
                    match command {
                        MenuCommand::ZoomIn => pdf.zoom_in(Some(tx)),
                        MenuCommand::ZoomOut => pdf.zoom_out(Some(tx)),
                        _ => pdf.set_zoom(crate::pdf_viewer::PdfZoomMode::FitWidth, Some(tx)),
                    }
                }
                mark_session_dirty(state, window_key);
                return;
            }
            let step = match command {
                MenuCommand::ZoomIn => pica_settings::ZoomStep::In,
                MenuCommand::ZoomOut => pica_settings::ZoomStep::Out,
                _ => pica_settings::ZoomStep::Reset,
            };
            if let Some(window) = state.windows.get_mut(window_key) {
                let current = window.settings_panel.draft().typography.font_size;
                let next = pica_settings::zoomed_font_size(current, step);
                window
                    .settings_panel
                    .number_edit(crate::settings::NumberField::FontSize)
                    .replace_text(format!("{next}"));
                window.settings_panel.preview_draft();
                let _ = window.settings_panel.save();
            }
        }
        MenuCommand::GoBack => {
            let place = state
                .windows
                .get_mut(window_key)
                .and_then(|w| w.sub.dock.history.back(|_| true));
            if let Some(place) = place {
                navigate_to_place(state, window_key, place, tx);
            }
        }
        MenuCommand::GoForward => {
            let place = state
                .windows
                .get_mut(window_key)
                .and_then(|w| w.sub.dock.history.forward(|_| true));
            if let Some(place) = place {
                navigate_to_place(state, window_key, place, tx);
            }
        }
        MenuCommand::SplitRight => {
            dispatch_command_effect(state, window_key, CommandEffect::SplitRight, tx);
        }
        MenuCommand::ClosePane => {
            if let Some(active) = state
                .windows
                .get(window_key)
                .map(|w| w.sub.dock.active_pane)
            {
                close_split_pane_guarded(state, window_key, active, tx);
            }
        }
        MenuCommand::FocusNextPane => {
            dispatch_command_effect(state, window_key, CommandEffect::FocusNextPane, tx);
        }
        MenuCommand::PrevTab => {
            cycle_active_pane_tab(state, window_key, -1, tx);
        }
        MenuCommand::NextTab => {
            cycle_active_pane_tab(state, window_key, 1, tx);
        }
        MenuCommand::ReopenClosedTab => {
            dispatch_command_effect(state, window_key, CommandEffect::ReopenClosedTab, tx);
        }
        MenuCommand::ToggleNotifications => {
            dispatch_command_effect(state, window_key, CommandEffect::ToggleNotifications, tx);
        }
    }
}

fn navigate_to_place(
    state: &mut WorkbenchState,
    window_key: &str,
    place: crate::dock::NavPlace,
    tx: &mut Tx,
) {
    use crate::dock::NavPlace;
    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub.navigating_history = true;
    }
    match place {
        NavPlace::Document { path, offset } => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                let pos = pica_buffer::BufferOffset::new(offset);
                state.route(window_key, |w| {
                    w.select_buffer_range(pos..pos, false);
                });
            }
        }
        NavPlace::Pdf { path, page } => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok()
                && let Ok(rel) = state.workspace.resolve(&path)
                && let Some(window) = state.windows.get_mut(window_key)
                && let Some(pdf) = window.sub.pdf_tabs.get_mut(&rel)
            {
                let _ = pdf.jump_to_page_tx(page, tx);
            }
        }
        NavPlace::Resource { path } => {
            let _ = open_workspace_path(state, window_key, &path, false, tx);
        }
        NavPlace::Folder { folder } => {
            open_folder_browser(state, window_key, Some(&folder));
        }
    }
    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub.navigating_history = false;
    }
}

/// Dispatches any registered product action ID from `pica_workbench::actions`.
pub(crate) fn dispatch_action_id(
    state: &mut WorkbenchState,
    window_key: &str,
    action_id: &str,
    tx: &mut Tx,
) {
    use pica_workbench::actions;
    match action_id {
        actions::OPEN_SETTINGS_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::Settings, tx);
        }
        actions::NEW_WINDOW_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::NewWindow, tx);
        }
        actions::SHOW_COMMAND_PALETTE_ID => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.palette.open();
            }
            tx.focus(crate::commands::QUERY_KEY, false);
        }
        actions::WORKSPACE_SEARCH_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::WorkspaceSearch, tx);
        }
        actions::TOGGLE_PROJECTION_ID => {
            state.route(window_key, |w| {
                let next = match w.projection() {
                    Some(pica_editor::ProjectionPolicy::LiveWysiwyg) => {
                        pica_editor::ProjectionPolicy::RawSource
                    }
                    Some(pica_editor::ProjectionPolicy::RawSource) => {
                        pica_editor::ProjectionPolicy::Reading
                    }
                    _ => pica_editor::ProjectionPolicy::LiveWysiwyg,
                };
                w.set_projection(next);
            });
            mark_session_dirty(state, window_key);
        }
        actions::FORMAT_DOCUMENT_ID => {
            format_active_document_with_feedback(state, window_key, tx);
        }
        actions::TOGGLE_DRAFT_ID => {
            state.route(window_key, |w| {
                let _ = w.toggle_frontmatter_draft();
            });
        }
        actions::TABLE_OPERATIONS_ID => {
            let mut inside_table = false;
            if let Some(window) = state.windows.get_mut(window_key) {
                if let Some(id) = window.active_document_id()
                    && let Some(pane_id) = window.active_pane_id(id)
                    && let Some(doc) = state.workspace.document(id)
                    && let Some(pane) = doc.pane(pane_id)
                {
                    window.sub.table_menu.sync_from_pane(doc, pane);
                }
                if let (Some(range), Some(cell)) = (
                    window.sub.table_menu.table_range.clone(),
                    window.sub.table_menu.active_cell,
                ) {
                    window.sub.table_menu.toggle_for(range, cell);
                    inside_table = true;
                } else {
                    window.sub.table_menu.close();
                }
            }
            if !inside_table && let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_info(
                    crate::i18n::tr("table.current_scope"),
                    tx.clock(),
                    Some(tx),
                );
            }
        }
        actions::INSERT_MEDIA_ID => {
            open_insert_media_dialog(state, window_key, tx);
        }
        actions::EXPORT_DOCUMENT_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::ExportDocument, tx);
        }
        actions::SITE_TOGGLE_VISIBILITY_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::ManageSiteVisibility, tx);
        }
        actions::SITE_PUBLISH_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::PublishSite, tx);
        }
        actions::SITE_PUBLISH_GITHUB_DOCS_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::PublishGitHubDocs, tx);
        }
        actions::GITHUB_SIGN_IN_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::GitHubSignIn, tx);
        }
        actions::GITHUB_SIGN_OUT_ID => {
            state.app.github.sign_out();
        }
        actions::GITHUB_CREATE_REPOSITORY_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::GitHubCreateRepo, tx);
        }
        other => {
            if let Some(cmd) = FeishuCommand::from_id(other) {
                dispatch_feishu_command(state, window_key, cmd, None, tx);
            }
        }
    }
}

/// Dispatches an action emitted by [`FilesPanel`].
pub(crate) fn dispatch_files_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: FilesAction,
    tx: &mut Tx,
) {
    match action {
        FilesAction::OpenFile(path) => {
            let open_new_window = state.windows.get(window_key).is_some_and(|w| {
                w.settings_panel.applied_settings().files.open_location
                    == pica_settings::FileOpenLocation::NewWindow
            });
            if open_new_window {
                crate::window::open_workspace_window_with_path(state, Some(&path), tx);
            } else {
                let _ = open_workspace_path_interactive(state, window_key, &path, false, tx);
            }
        }
        FilesAction::PreviewFile(path) => {
            let _ = open_workspace_path_interactive(state, window_key, &path, true, tx);
        }
        FilesAction::OpenSplit(path) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                let active = window.sub.dock.active_pane;
                let _ = window
                    .sub
                    .dock
                    .split_pane(active, rune_kit::DockEdge::Right);
            }
            let _ = open_workspace_path_interactive(state, window_key, &path, false, tx);
        }
        FilesAction::OpenNewWindow(path) => {
            crate::window::open_workspace_window_with_path(state, Some(&path), tx);
        }
        FilesAction::PlayMedia(path) => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok()
                && let Ok(rel) = state.workspace.resolve(&path)
                && let Some(window) = state.windows.get_mut(window_key)
                && let Some(tab) = window.sub.resource_tabs.get_mut(&rel)
            {
                tab.start_playback();
            }
        }
        FilesAction::OpenFolderBrowser(folder) => {
            open_folder_browser(state, window_key, folder.as_deref());
        }
        FilesAction::ExportFile(path) => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                open_export_for_active(state, window_key);
            }
        }
        FilesAction::ExportSite => start_site_export(state, window_key, tx),
        FilesAction::CleanEmptyFolders => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.workspace_stats.start_clean_empty_dirs();
            }
        }
        FilesAction::PublishSite => open_publish_wizard(state, window_key, None),
        FilesAction::PublishGitHubDocs => start_github_docs_publish(state, window_key),
        FilesAction::ToggleSiteVisibility(_) | FilesAction::FilesMutated => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.folder_browser.refresh(&state.workspace);
                let root = state.workspace.root().to_path_buf();
                let stale: Vec<String> = window
                    .sub
                    .session_persistence
                    .pinned_notes(&root)
                    .iter()
                    .filter(|rel| !root.join(rel).exists())
                    .cloned()
                    .collect();
                for rel in stale {
                    window
                        .sub
                        .session_persistence
                        .remove_pinned_note(&root, &rel);
                }
            }
        }
        FilesAction::FeishuAction(action_id, target) => {
            if let Some(cmd) = FeishuCommand::from_id(action_id) {
                let target_path = target.and_then(|t| state.workspace.resolve(&t).ok());
                dispatch_feishu_command(state, window_key, cmd, target_path, tx);
            }
        }
        FilesAction::GitIgnoreVisibilityChanged(show) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.session_persistence.show_gitignored = show;
                window
                    .sub
                    .folder_browser
                    .set_show_gitignored(&state.workspace, show);
            }
            mark_session_dirty(state, window_key);
        }
        FilesAction::Renamed { from, to, .. } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.session_persistence.rename_pinned_note(
                    state.workspace.root(),
                    &from,
                    &to,
                );
            }
            rebase_renamed_path(state, &from, &to);
        }
        FilesAction::ToggleStar(rel) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window
                    .sub
                    .session_persistence
                    .toggle_pinned_note(state.workspace.root(), &rel);
            }
        }
        FilesAction::ShowNotice(msg) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
    }
}

/// Dispatches an action emitted by [`FolderBrowserState`].
pub(crate) fn dispatch_folder_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: FolderAction,
    tx: &mut Tx,
) {
    match action {
        FolderAction::OpenFolder(folder) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window
                    .sub
                    .folder_browser
                    .open_folder(&state.workspace, &folder);
            }
        }
        FolderAction::OpenFile { path, preview } => {
            let open_new_window = !preview
                && state.windows.get(window_key).is_some_and(|w| {
                    w.settings_panel.applied_settings().files.open_location
                        == pica_settings::FileOpenLocation::NewWindow
                });
            if open_new_window {
                crate::window::open_workspace_window_with_path(state, Some(&path), tx);
                return;
            }
            let folder = state
                .windows
                .get(window_key)
                .map(|w| w.sub.folder_browser.folder.clone())
                .unwrap_or_default();
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.return_origin = Some(ReturnOrigin::Folder { folder });
            }
            let _ = open_workspace_path_interactive(state, window_key, &path, preview, tx);
        }
        FolderAction::NewNoteInFolder(folder) => {
            let dir = (!folder.is_empty())
                .then(|| state.workspace.resolve(&folder).ok())
                .flatten();
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Files;
                window
                    .sub
                    .files_panel
                    .start_create(crate::files_panel::CreateKind::MarkdownFile, dir);
            }
            tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
        }
        FolderAction::ToggleGitIgnored => {
            if let Some(window) = state.windows.get_mut(window_key) {
                let next = !window.sub.folder_browser.show_gitignored;
                window
                    .sub
                    .folder_browser
                    .set_show_gitignored(&state.workspace, next);
            }
        }
    }
}

/// Dispatches an action emitted by [`QuickOpen`].
pub(crate) fn dispatch_quick_open_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: QuickOpenAction,
    tx: &mut Tx,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.quick_open.close();
    }
    match action {
        QuickOpenAction::OpenPath(path) => {
            let _ = open_workspace_path_interactive(state, window_key, &path, false, tx);
        }
        QuickOpenAction::SearchWorkspace(query) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.search_open = true;
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Search;
                window.search_host.search_mut().set_query(query);
                window.search_host.schedule_search(&state.workspace);
            }
            tx.focus(crate::workspace_search::SEARCH_FIELD_KEY, false);
        }
    }
}

/// Dispatches an action emitted by [`PdfTabState`].
pub(crate) fn dispatch_pdf_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: PdfAction,
    tx: &mut Tx,
) {
    match action {
        PdfAction::OpenExternalUrl(url) => {
            let _ = tx.open_url(&url);
        }
        PdfAction::CopyText(content) => {
            tx.copy(content);
        }
        PdfAction::InsertPageLink { path, page } => {
            let mut inserted = false;
            if let Some(active_id) = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
                && let Some(from) = state.workspace.document_path(active_id).cloned()
                && from.is_markdown()
            {
                let name = path.file_name();
                if let Some(link) =
                    pica_workbench::links::relative_pdf_link(&from, &path, page, name)
                {
                    state.route(window_key, |w| {
                        inserted = w.insert_text(&link);
                    });
                }
            }
            if let Some(window) = state.windows.get_mut(window_key) {
                if inserted {
                    let msg = crate::i18n::text(
                        "shell.pdf_link_inserted",
                        &[("page".to_owned(), page.to_string())],
                        &format!("Inserted link to PDF page {page}"),
                    );
                    window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
                } else {
                    window.sub.toasts.push_warning(
                        crate::i18n::tr("shell.pdf_link_no_note"),
                        tx.clock(),
                        Some(tx),
                    );
                }
            }
        }
        PdfAction::JumpedToPage(_) => {
            mark_session_dirty(state, window_key);
        }
        PdfAction::RetryLoad => {}
    }
}

/// Dispatches an action emitted by [`ResourceTabState`].
pub(crate) fn dispatch_resource_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: ResourceAction,
    tx: &mut Tx,
) {
    match action {
        ResourceAction::BrowseImage(path) => {
            let _ = open_workspace_path(state, window_key, path.as_str(), false, tx);
        }
        ResourceAction::ReopenAsText(path) => {
            if let Err(err) = open_source_text_path(state, window_key, &path, false, tx)
                && let Some(w) = state.windows.get_mut(window_key)
            {
                w.sub
                    .toasts
                    .push_error(err.to_string(), tx.clock(), Some(tx));
            }
        }
        ResourceAction::OpenExternally(abs) => {
            let _ = tx.open_path(&abs);
        }
        ResourceAction::RevealInFileManager(abs) => {
            let _ = tx.reveal_path(&abs);
        }
        ResourceAction::Retry => {}
    }
}

/// Opens a validated UTF-8 non-Markdown source/text file in the editor in `RawSource` mode,
/// retiring any temporary [`ResourceTabState`] tab created during async classification.
pub(crate) fn open_source_text_path(
    state: &mut WorkbenchState,
    window_key: &str,
    resolved: &WorkspacePath,
    preview: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let abs = state.workspace.absolute(resolved);
    let id = state
        .route(window_key, |window| {
            window.open_text_document(resolved.as_str())
        })
        .ok_or_else(|| WorkbenchError::Host("unknown window".to_owned()))??;
    state.route(window_key, |window| {
        window.set_projection(pica_editor::ProjectionPolicy::RawSource);
    });
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.resource_tabs.remove(resolved);
        for pane in window.sub.dock.panes.values_mut() {
            pane.close_tab(&PaneTab::Resource(resolved.clone()));
        }
        window.settings_panel.set_open(false);
        window.sub.active_surface = ActiveSurface::Document;
        if let Some(pane) = window.sub.dock.active_mut() {
            pane.open_tab(PaneTab::Document(id), preview, None);
        }
        if !window.sub.navigating_history {
            window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Document {
                    path: resolved.as_str().to_owned(),
                    offset: 0,
                });
        }
        window
            .sub
            .session_persistence
            .record_recent(abs, pica_settings::RecentKind::File);
        window
            .sub
            .files_panel
            .follow_active(Some(resolved), &state.workspace);
        window
            .sub
            .problems
            .set_active_document(Some(id), &state.workspace);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
    tx.focus(crate::view::EDITOR_KEY, false);
    Ok(())
}

/// Opens a native file dialog to pick images/audio/video and imports them into the active Markdown note.
pub(crate) fn open_insert_media_dialog(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let can_insert = state.windows.get(window_key).is_some_and(|w| {
        let enabled = w
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(plugin_ids::NOTE_MEDIA);
        let is_md = w
            .pane
            .tabs()
            .active()
            .and_then(|id| state.workspace.document_path(id))
            .is_some_and(WorkspacePath::is_markdown);
        enabled && is_md
    });
    if !can_insert {
        return;
    }
    let key = window_key.to_owned();
    let options = rune::FileDialogOptions {
        title: crate::i18n::tr("menu.insert_media"),
        ..Default::default()
    }
    .filter(
        "Media",
        &[
            "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif", "mp3", "wav", "ogg", "flac",
            "m4a", "aac", "mp4", "webm", "mov", "mkv",
        ],
    );
    tx.open_files(
        options,
        move |s: &mut WorkbenchState, result, tx| match result {
            Ok(Some(paths)) if !paths.is_empty() => {
                handle_editor_media_import(
                    s,
                    &key,
                    &paths,
                    pica_workspace::AssetOrigin::FilePicker,
                    tx,
                );
            }
            Ok(_) => {}
            Err(err) => {
                if let Some(w) = s.windows.get_mut(&key) {
                    w.sub
                        .toasts
                        .push_error(err.to_string(), tx.clock(), Some(tx));
                }
            }
        },
    );
}

/// Dispatches a [`ProblemsCommand`] and handles resulting [`ProblemsAction`]s.
pub(crate) fn dispatch_problems_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: ProblemsCommand,
    tx: &mut Tx,
) {
    let actions = match state.windows.get_mut(window_key) {
        Some(window) => window
            .sub
            .problems
            .handle_command(command, &mut state.workspace),
        None => return,
    };
    for action in actions {
        match action {
            ProblemsAction::RevealRange { path, range } => {
                if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                    state.route(window_key, |w| {
                        w.select_buffer_range(range, false);
                    });
                    tx.scroll_into_view(crate::view::EDITOR_CARET);
                }
            }
            ProblemsAction::AppliedFix { .. } => {}
            ProblemsAction::Notice(msg) => {
                if let Some(window) = state.windows.get_mut(window_key) {
                    window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
                }
            }
        }
    }
}

/// Dispatches a [`ReviewCommand`] and handles resulting [`ReviewAction`]s.
pub(crate) fn dispatch_review_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: ReviewCommand,
    tx: &mut Tx,
) {
    let actions = match state.windows.get_mut(window_key) {
        Some(window) => window
            .sub
            .review
            .handle_command(command, state.workspace.mcp_mut()),
        None => return,
    };
    drain_live_workspace_effects(state, window_key, tx);
    for action in actions {
        match action {
            ReviewAction::RevealHunk {
                client,
                path,
                range,
            } => {
                if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                    state.route(window_key, |w| {
                        w.select_buffer_range(range.clone(), false);
                        if let Some(id) = w.active_document()
                            && let Some(doc) = w.workspace.document_mut(id)
                        {
                            w.window
                                .sub
                                .agent_decorations
                                .add_ranges(doc, &client, [range]);
                        }
                    });
                    tx.scroll_into_view(crate::view::EDITOR_CARET);
                }
            }
            ReviewAction::Notice(msg) => {
                if let Some(window) = state.windows.get_mut(window_key) {
                    window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
                }
            }
            ReviewAction::Resolved { .. } => {}
        }
    }
}

/// Dispatches an action emitted by [`SyncPanelState`].
pub(crate) fn dispatch_sync_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: SyncHostAction,
    tx: &mut Tx,
) {
    match action {
        SyncHostAction::SaveAllThen(op) => {
            let saved_ok = SaveFlow::save_all_sync(&mut state.workspace).is_ok();
            if let Some(window) = state.windows.get_mut(window_key) {
                if saved_ok {
                    window.sub.sync_panel.proceed(op);
                } else {
                    window.sub.sync_panel.save_failed();
                }
            }
        }
        SyncHostAction::ReconcileOpenDocs => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.files_panel.refresh(&state.workspace);
                window.sub.folder_browser.refresh(&state.workspace);
                window.sub.workspace_stats.refresh();
            }
            reconcile_open_documents(state, window_key, tx);
        }
        SyncHostAction::Toast { is_error, message } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                if is_error {
                    window.sub.toasts.push_error(message, tx.clock(), Some(tx));
                } else {
                    window.sub.toasts.push_info(message, tx.clock(), Some(tx));
                }
            }
        }
    }
}

/// Dispatches an action emitted by [`GitHubHostState`].
pub(crate) fn dispatch_github_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: GitHubHostAction,
    tx: &mut Tx,
) {
    match action {
        GitHubHostAction::OpenCreateRepoRequested => {
            let root = state.workspace.root().to_path_buf();
            let folder = crate::github_panel::folder_name(&root);
            state.app.github.open_create_repo(root, folder);
        }
        GitHubHostAction::OpenPublishDocsRequested => start_github_docs_publish(state, window_key),
        GitHubHostAction::RepositoryCreated(_) => {}
        GitHubHostAction::DocsSitePublished { url, .. } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.publish_sidebar.refresh();
                window
                    .settings_panel
                    .set_last_publish_summary(Some(format!("GitHub Pages · {url}")));
                window.sub.toasts.push_with_action(
                    ToastSeverity::Success,
                    crate::i18n::tr("tasks.succeeded"),
                    None,
                    TaskActionPayload::open_url(url),
                    tx.clock(),
                    Some(tx),
                );
            }
        }
        GitHubHostAction::ManageSiteVisibility => {
            dispatch_command_effect(state, window_key, CommandEffect::ManageSiteVisibility, tx);
        }
    }
}

/// Dispatches an action emitted by [`PublishSidebarState`] / [`PublishWizardState`].
pub(crate) fn dispatch_publish_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: PublishHostAction,
    tx: &mut Tx,
) {
    match action {
        PublishHostAction::OpenNewTargetWizard => open_publish_wizard(state, window_key, None),
        PublishHostAction::OpenTargetWizard {
            kind,
            values,
            preview_now,
        } => open_publish_wizard(
            state,
            window_key,
            Some(WizardLaunch {
                kind: Some(kind),
                values: Some(values),
                preview_now,
            }),
        ),
        PublishHostAction::LaunchGitHubDocsSite => start_github_docs_publish(state, window_key),
        PublishHostAction::ManageSiteVisibility => {
            dispatch_command_effect(state, window_key, CommandEffect::ManageSiteVisibility, tx);
        }
        PublishHostAction::TargetPublished { kind, url } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.publish_sidebar.refresh();
                let summary = match &url {
                    Some(u) => format!("{kind} · {u}"),
                    None => kind,
                };
                window
                    .settings_panel
                    .set_last_publish_summary(Some(summary));
                if let Some(url) = url {
                    window.sub.toasts.push_with_action(
                        ToastSeverity::Success,
                        crate::i18n::tr("tasks.succeeded"),
                        None,
                        TaskActionPayload::open_url(url),
                        tx.clock(),
                        Some(tx),
                    );
                }
            }
        }
        PublishHostAction::TargetRemoved { .. } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.publish_sidebar.refresh();
            }
        }
    }
}

/// Dispatches a [`FeishuCommand`] against the active workspace and document.
pub(crate) fn dispatch_feishu_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: FeishuCommand,
    target: Option<WorkspacePath>,
    tx: &mut Tx,
) {
    let actions = {
        let Some(window) = state.windows.get_mut(window_key) else {
            return;
        };
        let active_doc = window.pane.tabs().active();
        let cli_path = window
            .settings_panel
            .applied_settings()
            .feishu
            .cli_path
            .clone();
        window
            .sub
            .feishu
            .run_command(command, target, active_doc, &mut state.workspace, &cli_path)
    };
    for action in actions {
        dispatch_feishu_action(state, window_key, action, tx);
    }
}

/// Dispatches an action emitted by [`FeishuHostState`].
pub(crate) fn dispatch_feishu_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: FeishuHostAction,
    tx: &mut Tx,
) {
    match action {
        FeishuHostAction::OpenNote(path) => {
            let _ = open_workspace_path(state, window_key, &path, false, tx);
        }
        FeishuHostAction::ApplyPulledText { path, text } => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                state.route(window_key, |w| {
                    if let Some(doc_id) = w.active_document()
                        && let Some(pane_id) = w.window.active_pane_id(doc_id)
                        && let Some(doc) = w.workspace.document_mut(doc_id)
                    {
                        let end = doc.text().end();
                        let rev = doc.revision();
                        let edit =
                            pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                                pica_buffer::BufferOffset::ZERO..end,
                                text,
                            )])
                            .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
                        let _ = doc.commit(
                            Some(pane_id),
                            &edit,
                            Some(rev),
                            crate::state::monotonic_now_timestamp(),
                        );
                        doc.break_undo_step();
                    }
                });
            }
        }
        FeishuHostAction::Toast(msg) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
        FeishuHostAction::Notice(msg) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.show_global(
                    pica_workbench::NoticeKind::General,
                    pica_workbench::NoticeSeverity::Info,
                    msg.clone(),
                    msg,
                );
            }
        }
    }
}

/// Dispatches an action emitted by [`crate::status_chrome::status_bar_view`].
pub(crate) fn dispatch_status_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: StatusAction,
    tx: &mut Tx,
) {
    match action {
        StatusAction::ToggleSidebar => {
            dispatch_command_effect(state, window_key, CommandEffect::ToggleSidebar, tx);
        }
        StatusAction::ShowProblems => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenProblems, tx);
        }
        StatusAction::ShowReview => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenReview, tx);
        }
        StatusAction::OpenStatistics => {
            open_statistics_section(state, window_key, tx);
        }
        StatusAction::SyncFeishu => {
            dispatch_feishu_command(state, window_key, FeishuCommand::Sync, None, tx);
        }
        StatusAction::OpenPdfGoToPage => {
            if let Some(window) = state.windows.get_mut(window_key)
                && let ActiveSurface::Pdf(path) = &window.sub.active_surface
                && let Some(pdf) = window.sub.pdf_tabs.get_mut(path)
            {
                pdf.open_goto(Some(tx));
            }
            tx.focus(crate::pdf_viewer::PDF_GOTO_INPUT_KEY, false);
        }
        StatusAction::CyclePdfZoom => {
            let mut cycled = false;
            if let Some(window) = state.windows.get_mut(window_key)
                && let ActiveSurface::Pdf(path) = &window.sub.active_surface
                && let Some(pdf) = window.sub.pdf_tabs.get_mut(path)
            {
                pdf.cycle_zoom(Some(tx));
                cycled = true;
            }
            if cycled {
                mark_session_dirty(state, window_key);
            }
        }
        StatusAction::ToggleNotificationCenter => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.toggle();
            }
        }
        StatusAction::CloseNotificationCenter => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.set_open(false);
            }
        }
        StatusAction::DismissNotice(id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.dismiss(id);
            }
        }
        StatusAction::ClearAllNotices => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.clear_all();
            }
        }
        StatusAction::OpenNoticeDocument(doc_id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.set_open(false);
                window.settings_panel.set_open(false);
                window.sub.active_surface = ActiveSurface::Document;
            }
            state.route(window_key, |w| {
                w.activate(doc_id);
            });
        }
        StatusAction::ToggleTaskCenter => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.toggle_open();
            }
        }
        StatusAction::CloseTaskCenter => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.set_open(false);
            }
        }
        StatusAction::CancelTask(task_id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                let kind = window.sub.tasks.active_kind(task_id);
                let _ = window.sub.staged_open.cancel_task(task_id);
                match kind {
                    Some(TaskKind::Export) => window.sub.export_panel.cancel_export(),
                    Some(TaskKind::SiteExport) => window.sub.site_export.cancel_and_queue(),
                    Some(TaskKind::Publish) => window.sub.publish_wizard.cancel_work(),
                    Some(TaskKind::Sync) => window.sub.sync_panel.cancel_running(),
                    Some(TaskKind::Check) => window.sub.problems.cancel_workspace_scan(),
                    Some(TaskKind::Search) => window.search_host.cancel_search(),
                    Some(TaskKind::Import) => {
                        window.sub.media_import.cancel_active();
                        window.sub.feishu.cancel_active_job();
                    }
                    _ => {}
                }
                if let Some(k) = kind {
                    let _ = take_tracked_task(&mut window.sub.tracked_tasks, k);
                }
                window.sub.tasks.cancel(task_id);
            }
        }
        StatusAction::DismissTask(task_id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.dismiss_task(task_id);
            }
        }
        StatusAction::ClearCompletedTasks => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.clear_completed();
            }
        }
        StatusAction::ToggleTaskDetails(task_id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.toggle_expanded(task_id);
            }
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
            ResultAction::RetryTask(TaskKind::Export) => open_export_for_active(state, window_key),
            ResultAction::RetryTask(TaskKind::SiteExport) => {
                start_site_export(state, window_key, tx)
            }
            ResultAction::RetryTask(TaskKind::Publish) => {
                open_publish_wizard(state, window_key, None)
            }
            _ => {}
        },
        Err(err) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_error(err, tx.clock(), Some(tx));
            }
        }
    }
}

/// Dispatches an action emitted by [`crate::document_location::location_bar_view`].
pub(crate) fn dispatch_location_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: LocationAction,
    tx: &mut Tx,
) {
    match action {
        LocationAction::ReturnBack => {
            let origin = state
                .windows
                .get_mut(window_key)
                .and_then(|w| w.sub.return_origin.take());
            if let Some(origin) = origin {
                match origin {
                    ReturnOrigin::Folder { folder } => {
                        open_folder_browser(state, window_key, Some(&folder));
                    }
                    ReturnOrigin::Search => {
                        dispatch_command_effect(
                            state,
                            window_key,
                            CommandEffect::WorkspaceSearch,
                            tx,
                        );
                    }
                    ReturnOrigin::Tab(PaneTab::Document(id)) => {
                        state.route(window_key, |w| {
                            w.activate(id);
                        });
                    }
                    ReturnOrigin::Tab(PaneTab::Pdf(p))
                    | ReturnOrigin::Tab(PaneTab::Resource(p)) => {
                        let _ = open_workspace_path(state, window_key, p.as_str(), false, tx);
                    }
                    ReturnOrigin::Tab(_) => {}
                }
            } else {
                dispatch_menu_command(state, window_key, MenuCommand::GoBack, tx);
            }
        }
        LocationAction::GoForward => {
            dispatch_menu_command(state, window_key, MenuCommand::GoForward, tx);
        }
        LocationAction::OpenFolder(folder) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.location_siblings = None;
            }
            open_folder_browser(state, window_key, Some(&folder));
        }
        LocationAction::ToggleSiblings { dir, anchor_key } => {
            toggle_location_siblings_popover(state, window_key, &dir, &anchor_key);
        }
        LocationAction::RetrySave => {
            save_active_document_with_feedback(state, window_key, tx);
        }
        LocationAction::CompareConflict => open_disk_comparison_for_active(state, window_key),
        LocationAction::PromoteToWorkspace => {
            promote_single_file_to_workspace(state, window_key, tx);
        }
        LocationAction::MoveToWorkspace => {
            open_move_to_workspace_modal(state, window_key, tx);
        }
    }
}

/// Opens or toggles the Document Location breadcrumb sibling-switcher popover for `dir`.
pub(crate) fn toggle_location_siblings_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    dir: &str,
    anchor_key: &str,
) {
    let already_same = state.windows.get(window_key).is_some_and(|w| {
        w.sub
            .location_siblings
            .as_ref()
            .is_some_and(|p| p.dir == dir && p.anchor_key == anchor_key)
    });
    if already_same {
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.location_siblings = None;
        }
        return;
    }
    open_location_siblings_popover(state, window_key, dir, Some(anchor_key));
}

/// Populates and opens the breadcrumb sibling-switcher popover for `dir` (`""` = root).
pub(crate) fn open_location_siblings_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    dir: &str,
    anchor_key: Option<&str>,
) {
    let active_rel = state
        .windows
        .get(window_key)
        .and_then(|w| w.active_document_id())
        .and_then(|id| state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned())
        .unwrap_or_default();
    let show_gitignored = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.sub.files_panel.show_gitignored());
    let dir_wp = (!dir.is_empty())
        .then(|| state.workspace.resolve(dir).ok())
        .flatten();
    let raw_entries = state
        .workspace
        .list_dir_for_tree(dir_wp.as_ref(), show_gitignored)
        .unwrap_or_default();
    let mut entries = Vec::new();
    let mut async_probes: Vec<(String, PathBuf)> = Vec::new();
    for entry in raw_entries.into_iter().take(120) {
        let is_dir = entry.kind == pica_workspace::EntryKind::Directory;
        let is_navigable = is_dir
            || matches!(
                entry.kind,
                pica_workspace::EntryKind::Markdown | pica_workspace::EntryKind::Pdf
            );
        if !is_navigable {
            continue;
        }
        let cached_title = state
            .windows
            .get(window_key)
            .and_then(|w| w.sub.files_panel.cached_note_title(entry.path.as_str()))
            .map(str::to_owned);
        let title = if entry.kind == pica_workspace::EntryKind::Markdown {
            if cached_title.is_some() {
                cached_title
            } else if state.isolated || cfg!(test) || rune::is_headless() {
                let abs = state.workspace.absolute(&entry.path);
                let head = read_head_utf8(&abs, 2048);
                pica_workspace::extract_markdown_title(&head)
            } else {
                async_probes.push((
                    entry.path.as_str().to_owned(),
                    state.workspace.absolute(&entry.path),
                ));
                None
            }
        } else {
            None
        };
        entries.push(LocationSiblingEntry {
            rel_path: entry.path.as_str().to_owned(),
            name: entry.name,
            title,
            is_dir,
        });
    }
    let heading = if dir.is_empty() {
        state
            .workspace
            .root()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Workspace")
            .to_owned()
    } else {
        dir.rsplit('/').next().unwrap_or(dir).to_owned()
    };
    let selected = entries
        .iter()
        .position(|e| !e.is_dir && e.rel_path == active_rel)
        .unwrap_or(0);
    if let Some(w) = state.windows.get_mut(window_key) {
        let resolved_anchor = anchor_key
            .map(str::to_owned)
            .or_else(|| {
                w.sub
                    .location_siblings
                    .as_ref()
                    .map(|p| p.anchor_key.clone())
            })
            .unwrap_or_else(|| "location-siblings-trigger".to_owned());
        w.sub.location_siblings = Some(LocationSiblingPopover {
            dir: dir.to_owned(),
            anchor_key: resolved_anchor,
            heading,
            entries,
            active_rel,
            selected,
        });
        if !async_probes.is_empty() {
            let dir_owned = dir.to_owned();
            let (ptx, prx) = std::sync::mpsc::channel();
            w.sub.location_siblings_titles_rx = Some(prx);
            let waker = w.sub.waker.clone();
            let _ = rune::task::spawn("pica-sibling-titles", move || {
                let results: Vec<(String, Option<String>)> = async_probes
                    .into_iter()
                    .map(|(rel, abs)| {
                        let head = read_head_utf8(&abs, 2048);
                        (rel, pica_workspace::extract_markdown_title(&head))
                    })
                    .collect();
                let _ = ptx.send((dir_owned, results));
                if let Some(wk) = waker {
                    wk();
                }
            });
        }
    }
}

/// Immediately dismisses the top-of-document Save / Format floating micro-toast.
pub(crate) fn dismiss_doc_flash(state: &mut WorkbenchState, window_key: &str) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.doc_flash = None;
        if window
            .status
            .as_deref()
            .is_some_and(|s| s.starts_with("Saved "))
        {
            window.status = None;
        }
    }
}

/// Formats the active Markdown document and shows a unified top-of-document
/// ephemeral floating micro-toast (`✓ 已格式化` / `✓ 已符合格式` / read-only).
pub(crate) fn format_active_document_with_feedback(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> bool {
    let changed = state
        .route(window_key, |w| w.format_document())
        .unwrap_or(false);
    if let Some(window) = state.windows.get_mut(window_key)
        && let Some(flash) = window.sub.doc_flash.as_mut()
    {
        let until = tx.clock() + DOC_FLASH_SECS;
        flash.expires_at = Some(until);
        tx.wake_at(until);
    }
    if changed {
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    }
    changed
}

/// Dispatches a user decision from [`ComparisonDialog`].
pub(crate) fn dispatch_comparison_resolution(
    state: &mut WorkbenchState,
    window_key: &str,
    resolution: ComparisonResolution,
    tx: &mut Tx,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.comparison.close();
    }
    match resolution {
        ComparisonResolution::KeepMine(ComparisonKind::DiskConflict { document, revision }) => {
            let current_rev = state.workspace.document(document).map(|d| d.revision());
            if current_rev != Some(revision) {
                // Document changed since the comparison was opened; re-open fresh diff instead of blindly overwriting.
                open_disk_comparison_for(state, window_key, document);
                return;
            }
            match state.workspace.save_document(document) {
                Ok(_) => {
                    let rel = state.workspace.document_path(document).cloned();
                    for window in state.windows.values_mut() {
                        window.sub.autosave.clear_conflict(document);
                        window.sub.autosave.clear_failure(document);
                        window.sub.hidden_conflict_docs.remove(&document);
                        if let Some(ref rel) = rel {
                            window.sub.recovery.discard(state.workspace.root(), rel);
                        }
                        window.sub.files_panel.sync_open_documents(&state.workspace);
                    }
                    if let Some(window) = state.windows.get_mut(window_key) {
                        window.sub.toasts.push_success(
                            crate::i18n::tr("save_state.saved"),
                            tx.clock(),
                            Some(tx),
                        );
                    }
                }
                Err(err) => {
                    if let Some(window) = state.windows.get_mut(window_key) {
                        window
                            .sub
                            .toasts
                            .push_error(err.to_string(), tx.clock(), Some(tx));
                    }
                }
            }
        }
        ComparisonResolution::ReloadDisk(ComparisonKind::DiskConflict { document, revision }) => {
            let current_rev = state.workspace.document(document).map(|d| d.revision());
            if current_rev != Some(revision) {
                open_disk_comparison_for(state, window_key, document);
                return;
            }
            load_disk_for_conflict(state, window_key, document, tx);
        }
        ComparisonResolution::SaveCopy(ComparisonKind::DiskConflict { document, .. }) => {
            open_save_as_dialog(state, window_key, Some(document), tx);
        }
        ComparisonResolution::KeepMine(ComparisonKind::CrashRecovery { path }) => {
            restore_recovery_draft(state, window_key, &path, tx);
        }
        ComparisonResolution::ReloadDisk(ComparisonKind::CrashRecovery { path }) => {
            if let Ok(rel) = state.workspace.resolve(&path)
                && let Some(window) = state.windows.get_mut(window_key)
            {
                window.sub.recovery.discard(state.workspace.root(), &rel);
            } else if let Some(window) = state.windows.get_mut(window_key) {
                window
                    .sub
                    .recovery
                    .dismiss_startup_draft(state.workspace.root(), &path);
            }
        }
        ComparisonResolution::SaveCopy(ComparisonKind::CrashRecovery { path }) => {
            let draft_text = state
                .windows
                .get(window_key)
                .and_then(|w| w.sub.recovery.draft_for(state.workspace.root(), &path))
                .map(|d| d.content);
            if let Some(content) = draft_text {
                let suggested = format!("{}-recovered.md", path.trim_end_matches(".md"));
                let key = window_key.to_owned();
                let options = rune::FileDialogOptions {
                    title: crate::i18n::tr("shell.save_as"),
                    file_name: Some(suggested),
                    ..rune::FileDialogOptions::default()
                };
                tx.save_file(options, move |host: &mut WorkbenchState, result, tx| {
                    if let Ok(Some(dest)) = result
                        && let Err(err) = write_copy_file(host, &key, &dest, &content, tx)
                        && let Some(w) = host.windows.get_mut(&key)
                    {
                        w.sub.toasts.push_error(err, tx.clock(), Some(tx));
                    }
                });
            }
        }
        ComparisonResolution::Dismiss => {}
    }
}

/// Imports external files onto the active Markdown editor with explicit provenance origin.
fn handle_editor_media_import(
    state: &mut WorkbenchState,
    window_key: &str,
    paths: &[PathBuf],
    origin: pica_workspace::AssetOrigin,
    tx: &mut Tx,
) {
    let Some((doc_id, pane_id, doc_path, note_media, is_single_file)) =
        state.windows.get(window_key).and_then(|w| {
            let doc_id = w.pane.tabs().active()?;
            let pane_id = w.active_pane_id(doc_id)?;
            let doc_path = state.workspace.document_path(doc_id)?.clone();
            let applied = w.settings_panel.applied_settings();
            Some((
                doc_id,
                pane_id,
                doc_path,
                applied.plugins.enabled(plugin_ids::NOTE_MEDIA),
                matches!(w.sub.session_mode, WindowSessionMode::SingleFile { .. }),
            ))
        })
    else {
        return;
    };
    if is_single_file {
        // Zero host-folder pollution: link dropped/picked files by relative path directly
        // without creating `.pica-assets/` in the user's standalone parent directory!
        let doc_abs = state.workspace.absolute(&doc_path);
        let base_dir = doc_abs.parent().unwrap_or_else(|| state.workspace.root());
        let mut snippets = Vec::new();
        for p in paths {
            let rel_str = relative_path_between_dirs(base_dir, p);
            let encoded = rel_str.replace(' ', "%20");
            let label = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
            if pica_workspace::is_importable_media_path(p) {
                snippets.push(format!("![{label}]({encoded})"));
            } else {
                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or(label);
                snippets.push(format!("[{fname}]({encoded})"));
            }
        }
        if !snippets.is_empty() {
            let text_to_insert = snippets.join("\n");
            state.route(window_key, |w| {
                let _ = w.insert_text(&text_to_insert);
            });
        }
        return;
    }
    let partitioned = partition_dropped_files(&state.workspace, &doc_path, paths, note_media);
    if !partitioned.workspace_links.is_empty() {
        let links = partitioned.workspace_links.join("\n");
        state.route(window_key, |w| {
            let _ = w.insert_text(&links);
        });
    }
    if !partitioned.media.is_empty()
        && let Some(track) = state.workspace.document_mut(doc_id).and_then(|doc| {
            let sel = doc.pane(pane_id)?.selections().clone();
            Some(doc.track(sel))
        })
        && let Some(window) = state.windows.get_mut(window_key)
        && let Err(err) = window.sub.media_import.import_files(
            &state.workspace,
            doc_id,
            pane_id,
            doc_path,
            pica_workspace::MANAGED_MEDIA_DIR,
            track,
            partitioned.media,
            origin,
        )
    {
        window
            .sub
            .toasts
            .push_error(err.to_string(), tx.clock(), Some(tx));
    }
}

/// Computes a normalized forward-slash relative path from `base_dir` to `target_file`.
fn relative_path_between_dirs(base_dir: &Path, target_file: &Path) -> String {
    let canon_base = std::fs::canonicalize(base_dir).unwrap_or_else(|_| base_dir.to_path_buf());
    let canon_target =
        std::fs::canonicalize(target_file).unwrap_or_else(|_| target_file.to_path_buf());
    let base_comps: Vec<_> = canon_base.components().collect();
    let target_comps: Vec<_> = canon_target.components().collect();
    let common = base_comps
        .iter()
        .zip(target_comps.iter())
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        return canon_target.to_string_lossy().replace('\\', "/");
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in common..base_comps.len() {
        parts.push("..".to_owned());
    }
    for comp in &target_comps[common..] {
        parts.push(comp.as_os_str().to_string_lossy().into_owned());
    }
    if parts.is_empty() {
        target_file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned()
    } else {
        parts.join("/")
    }
}

/// When the user closes the last open tab (`Mod+W`) in `SingleFile` or `QuickNote` mode,
/// returns the main window cleanly to the Welcome Launcher (or closes auxiliary windows)
/// rather than stranding the user on an empty workspace stage over the parent folder.
fn return_to_launcher_if_standalone_empty(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let should_return = state.windows.get(window_key).is_some_and(|w| {
        !w.sub.session_mode.is_workspace()
            && w.pane.tabs().is_empty()
            && w.sub
                .dock
                .panes
                .values()
                .all(|p| p.ordered_tabs().is_empty())
    });
    if !should_return {
        return;
    }
    if window_key == crate::state::MAIN_WINDOW_KEY {
        if state.return_to_launcher().is_ok() {
            sync_window_title(state, window_key, tx);
        }
    } else {
        tx.close_window();
    }
}

/// Handles OS file drops onto the active Markdown editor with `AssetOrigin::FileDrop`.
pub(crate) fn handle_editor_file_drop(
    state: &mut WorkbenchState,
    window_key: &str,
    paths: &[PathBuf],
    tx: &mut Tx,
) {
    handle_editor_media_import(
        state,
        window_key,
        paths,
        pica_workspace::AssetOrigin::FileDrop,
        tx,
    );
}

fn open_export_for_active(state: &mut WorkbenchState, window_key: &str) {
    let target = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
        .and_then(|doc| {
            let rel = state.workspace.document_path(doc)?;
            if !rel.is_markdown() {
                return None;
            }
            Some(ExportTarget {
                doc,
                source: state.workspace.absolute(rel),
                workspace_root: state.workspace.root().to_path_buf(),
            })
        })
        .ok_or(pica_workbench::export_model::Unavailable::NoDocument);
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.export_panel.open(target);
        window.sub.export_panel.refresh_pdf_emoji(&state.workspace);
    }
}

fn start_site_export(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let cmd = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.site_export.begin());
    if let Some(SiteExportCommand::SaveAllFirst) = cmd {
        let outcome = if SaveFlow::save_all_sync(&mut state.workspace).is_ok() {
            SaveAllOutcome::Saved
        } else {
            SaveAllOutcome::Failed
        };
        let root = state.workspace.root().to_path_buf();
        let config = *state.workspace.config();
        let finished = state
            .windows
            .get_mut(window_key)
            .and_then(|w| w.sub.site_export.on_save_all_finished(outcome));
        if finished.is_none() && outcome == SaveAllOutcome::Saved {
            let key = window_key.to_owned();
            prompt_output_folder(tx, root, config, move |host: &mut WorkbenchState| {
                host.windows.get_mut(&key).map(|w| &mut w.sub.site_export)
            });
        }
    }
}

fn open_publish_wizard(state: &mut WorkbenchState, window_key: &str, launch: Option<WizardLaunch>) {
    let root = state.workspace.root().to_path_buf();
    let config = *state.workspace.config();
    let push_command = map_push_command(
        state
            .windows
            .get(window_key)
            .map(|w| w.settings_panel.applied_settings().git.push_command)
            .unwrap_or_default(),
    );
    let service = PublishService::new(
        Arc::new(PublishRegistry::builtin()),
        PublishContext {
            root,
            config,
            environment: Arc::new(pica_export::BundledEnvironment::installed()),
            git: pica_git::GitConfig::system().with_push(push_command),
            credentials: state.app.publish_credentials.clone(),
        },
    );
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.publish_wizard.open(
            service,
            launch.unwrap_or(WizardLaunch {
                kind: None,
                values: None,
                preview_now: false,
            }),
        );
    }
}

fn start_github_docs_publish(state: &mut WorkbenchState, window_key: &str) {
    let root = state.workspace.root().to_path_buf();
    let config = *state.workspace.config();
    let applied = state
        .windows
        .get(window_key)
        .map(|w| w.settings_panel.applied_settings())
        .unwrap_or_default();
    let ctx = DocsPublishContext::new(
        root,
        config,
        Arc::new(pica_export::BundledEnvironment::installed()),
        map_push_command(applied.git.push_command),
    );
    state.app.github.start_publish_docs_site(ctx);
}

fn map_push_command(cmd: pica_settings::PushCommand) -> pica_git::PushCommand {
    match cmd {
        pica_settings::PushCommand::Push => pica_git::PushCommand::Push,
        pica_settings::PushCommand::SendPack => pica_git::PushCommand::SendPack,
    }
}

fn open_disk_comparison_for_active(state: &mut WorkbenchState, window_key: &str) {
    let Some(doc_id) = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
    else {
        return;
    };
    open_disk_comparison_for(state, window_key, doc_id);
}

/// Opens the read-only paged diff comparison modal for a specific conflicted document.
pub(crate) fn open_disk_comparison_for(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
) {
    let Some(rel) = state.workspace.document_path(doc_id).cloned() else {
        return;
    };
    let Some(doc) = state.workspace.document(doc_id) else {
        return;
    };
    let mine = doc.text().to_string();
    let revision = doc.revision();
    let disk = state
        .workspace
        .file_lister()
        .comparison_bytes(&rel)
        .ok()
        .and_then(|(bytes, _)| String::from_utf8(bytes).ok())
        .unwrap_or_default();
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.comparison.open(
            ComparisonKind::DiskConflict {
                document: doc_id,
                revision,
            },
            rel.as_str().to_owned(),
            &disk,
            &mine,
        );
    }
}

/// Deferred post-first-frame startup (`App::on_ready`): opens any deferred non-Markdown
/// CLI file, restores persisted workspace tabs (when no explicit CLI document was opened),
/// reloads Feishu link metadata off the critical first-frame path, and surfaces any crash
/// recovery report — landing with `tx.instant()` so launch stays still.
pub(crate) fn on_app_ready(state: &mut WorkbenchState, tx: &mut Tx) {
    let key = crate::state::MAIN_WINDOW_KEY;
    if !state.has_workspace {
        sync_window_title(state, key, tx);
        tx.instant();
        return;
    }
    let pending_file = state
        .windows
        .get_mut(key)
        .and_then(|w| w.sub.pending_initial_file.take());
    if let Some(rel) = pending_file {
        if !state.isolated && !rune::is_headless() {
            let _ = open_workspace_path_interactive(state, key, &rel, false, tx);
        } else {
            let _ = open_workspace_path(state, key, &rel, false, tx);
        }
    }
    let has_open_tab = state.windows.get(key).is_some_and(|w| {
        w.pane.tabs().active().is_some()
            || !w.sub.pdf_tabs.is_empty()
            || !w.sub.resource_tabs.is_empty()
    });
    let pending = state
        .windows
        .get_mut(key)
        .and_then(|w| w.sub.pending_startup_session.take());
    let is_workspace_mode = state
        .windows
        .get(key)
        .is_some_and(|w| w.sub.session_mode.is_workspace());
    if is_workspace_mode {
        if let Some(window) = state.windows.get_mut(key) {
            if state.isolated {
                window.sub.feishu.reload_links(&state.workspace);
            } else {
                window.sub.feishu.reload_links_async(&state.workspace);
            }
            window.sub.workspace_stats.ensure_scanned();
            if !state.isolated {
                // Quiet periodic startup orphan media GC with a 24h grace period so
                // unsaved drafts or freshly imported media are never touched.
                let open_docs: Vec<(WorkspacePath, String)> = state
                    .workspace
                    .open_documents()
                    .filter_map(|(id, path)| {
                        let doc = state.workspace.document(id)?;
                        Some((path.clone(), doc.text().to_string()))
                    })
                    .collect();
                window.sub.workspace_stats.start_media_gc(
                    pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
                    open_docs,
                    pica_workspace::DEFAULT_AUTO_GC_GRACE_SECS,
                    false,
                );
            }
        }
        schedule_empty_stage_recent_notes(state, key);
    }
    if !has_open_tab && let Some(session) = pending {
        if !state.isolated && !rune::is_headless() {
            start_async_session_restore(state, key, session, tx);
        } else {
            restore_session_state(state, key, &session, tx);
        }
    }
    if let Some(window) = state.windows.get_mut(key)
        && window
            .sub
            .recovery
            .take_startup_notice_pending(state.workspace.root())
    {
        let summary = crate::i18n::tr("status.notice_kind_recovery");
        let detail = crate::i18n::tr("shell.recovery_notice");
        window.sub.notifications.show_global(
            pica_workbench::NoticeKind::Recovery,
            pica_workbench::NoticeSeverity::Warning,
            summary,
            detail,
        );
    }
    sync_window_title(state, key, tx);
    tx.instant();
}

/// Pre-loads Markdown tabs for a startup [`SessionState`] on a background worker thread
/// so `poll` never blocks on disk reads or Markdown parsing during Frame 1 startup.
fn start_async_session_restore(
    state: &mut WorkbenchState,
    window_key: &str,
    session: SessionState,
    tx: &mut Tx,
) {
    let capped = capped_session_tabs(&session);
    let mut seen = std::collections::BTreeSet::new();
    let mut staged = Vec::new();
    for tabs in &capped {
        for tab in tabs {
            if let Ok(resolved) = state.workspace.resolve(&tab.path)
                && resolved.is_markdown()
                && seen.insert(resolved.clone())
                && let Ok(OpenStart::Load(item)) = state.workspace.begin_open(&resolved)
            {
                staged.push(item);
            }
        }
    }
    if staged.is_empty() {
        restore_session_state(state, window_key, &session, tx);
        return;
    }
    let waker = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.waker.clone());
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.pending_session_restore_rx = Some(done_rx);
    }
    let _ = rune::task::spawn("pica-session-restore", move || {
        let loaded_markdown = staged
            .into_iter()
            .filter_map(|item| item.load().ok())
            .collect();
        let _ = done_tx.send(PreparedSessionRestore {
            session,
            loaded_markdown,
        });
        if let Some(waker) = waker {
            waker();
        }
    });
}

/// Follows a Markdown link clicked with `Mod+Click` through `pica_workbench::links::link_action`:
/// supports external `http(s)://`/`mailto:`/`tel:` URLs, in-document `#heading` anchors,
/// `other.md#heading`, `file.pdf#page=N` (opening beside the active note), workspace resources,
/// percent-decoding, `..` path folding, `is_safe_url` screening, and localized refusal notices.
pub(crate) fn follow_document_link(
    state: &mut WorkbenchState,
    window_key: &str,
    target: &str,
    tx: &mut Tx,
) {
    use pica_workbench::links::{LinkAction, link_action};

    let current = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
        .and_then(|id| state.workspace.document_path(id))
        .cloned();
    match link_action(target, current.as_ref(), &state.workspace) {
        LinkAction::OpenUrl(url) => {
            let _ = tx.open_url(&url);
        }
        LinkAction::JumpToFragment(fragment) => {
            jump_active_document_to_heading(state, window_key, &fragment, tx);
        }
        LinkAction::OpenDocument { path, fragment } => {
            if open_workspace_path(state, window_key, path.as_str(), false, tx).is_ok()
                && let Some(fragment) = fragment
            {
                jump_active_document_to_heading(state, window_key, &fragment, tx);
            }
        }
        LinkAction::OpenPdf { path, page } => {
            let pdf_enabled = state.windows.get(window_key).is_some_and(|w| {
                w.settings_panel
                    .applied_settings()
                    .plugins
                    .enabled(plugin_ids::PDF_READER)
            });
            if !pdf_enabled {
                let _ = open_workspace_path(state, window_key, path.as_str(), false, tx);
                return;
            }
            // Match GPUI's beside-pane behavior when following a PDF citation from a Markdown note.
            if let Some(window) = state.windows.get_mut(window_key)
                && window.sub.active_surface == ActiveSurface::Document
                && window.sub.dock.panes.len() == 1
            {
                let active = window.sub.dock.active_pane;
                let _ = window
                    .sub
                    .dock
                    .split_pane(active, rune_kit::DockEdge::Right);
            }
            if open_workspace_path(state, window_key, path.as_str(), false, tx).is_ok()
                && let Some(page) = page
                && let Some(window) = state.windows.get_mut(window_key)
                && let Some(pdf) = window.sub.pdf_tabs.get_mut(&path)
            {
                let _ = pdf.jump_to_page_tx(page, tx);
            }
        }
        LinkAction::OpenResource { path } => {
            let _ = open_workspace_path(state, window_key, path.as_str(), false, tx);
        }
        LinkAction::Refuse(reason) => {
            let reason_text = if reason.starts_with("links.") {
                crate::i18n::tr(&reason)
            } else {
                reason
            };
            let msg = crate::i18n::text(
                "links.not_opened",
                &[
                    ("destination".to_owned(), target.trim().to_owned()),
                    ("reason".to_owned(), reason_text),
                ],
                &format!("Link not opened: {}", target.trim()),
            );
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_warning(msg, tx.clock(), Some(tx));
            }
        }
    }
}

fn jump_active_document_to_heading(
    state: &mut WorkbenchState,
    window_key: &str,
    fragment: &str,
    tx: &mut Tx,
) {
    let target_offset = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
        .and_then(|id| state.workspace.document(id))
        .and_then(|doc| {
            let outline = pica_markdown::outline(doc.syntax(), doc.text());
            pica_workbench::links::heading_for_fragment(&outline, fragment)
                .map(|item| item.range.start)
        });
    if let Some(offset) = target_offset {
        state.route(window_key, |w| {
            w.select_buffer_range(offset..offset, false);
        });
        tx.focus(crate::view::EDITOR_KEY, false);
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    } else if let Some(window) = state.windows.get_mut(window_key) {
        let msg = crate::i18n::text(
            "links.no_heading",
            &[("fragment".to_owned(), fragment.to_owned())],
            &format!("No heading #{fragment} in this document."),
        );
        window.sub.toasts.push_warning(msg, tx.clock(), Some(tx));
    }
}

/// Cycles keyboard focus across ready embedded audio/video players (`F6` / `Shift+F6`)
/// in the active document, returning focus to the editor after the last player.
pub(crate) fn cycle_embedded_media_player(
    state: &mut WorkbenchState,
    window_key: &str,
    reverse: bool,
    tx: &mut Tx,
) -> bool {
    let Some(window) = state.windows.get(window_key) else {
        return false;
    };
    let Some(id) = window.active_document_id() else {
        return false;
    };
    let Some(path) = state.workspace.document_path(id) else {
        return false;
    };
    let Some(pane_id) = window.active_pane_id(id) else {
        return false;
    };
    let Some(doc) = state.workspace.document(id) else {
        return false;
    };
    let Some(pane) = doc.pane(pane_id) else {
        return false;
    };
    let embeds = crate::rich_islands::media::detect_media_embeds(doc, pane);
    let keys = state
        .app
        .islands
        .media
        .player_element_keys(path.as_str(), &embeds);
    if keys.is_empty() {
        return false;
    }
    let Some(window) = state.windows.get_mut(window_key) else {
        return false;
    };
    let next = match (window.media_player_focus_index, reverse) {
        (None, false) => Some(0),
        (None, true) => Some(keys.len() - 1),
        (Some(i), false) if i + 1 < keys.len() => Some(i + 1),
        (Some(i), true) if i > 0 => Some(i - 1),
        _ => None,
    };
    window.media_player_focus_index = next;
    if let Some(idx) = next {
        let target = &keys[idx];
        tx.focus(target.clone(), false);
        tx.scroll_into_view(target.clone());
    } else {
        tx.focus(crate::view::EDITOR_KEY, false);
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    }
    true
}

/// Synchronizes `window.sub.active_surface` and `window.pane` active tab from
/// `window.sub.dock`'s active pane & active tab.
pub(crate) fn sync_active_surface_from_dock(window: &mut crate::state::WindowState) {
    let Some(tab) = window.sub.dock.active_tab().cloned() else {
        return;
    };
    match tab {
        PaneTab::Document(id) => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Document;
            let _ = window.pane.activate(id);
            if let Some(p) = window.sub.dock.active() {
                window.editor_scroll_y.set(p.scroll_y.get());
                if let Some(rect) = p.scroll_rect.get() {
                    window.editor_scroll_rect = Some(rect);
                }
            }
        }
        PaneTab::Pdf(path) => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Pdf(path);
        }
        PaneTab::Resource(path) => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Resource(path);
        }
        PaneTab::Folders => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::FolderBrowser;
        }
        PaneTab::Problems => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Problems;
        }
        PaneTab::Review => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Review;
        }
        PaneTab::Settings => {
            window.settings_panel.set_open(true);
            window.sub.active_surface = ActiveSurface::Settings;
        }
    }
}

/// Activates a specific `PaneTab` inside `slot` and focuses that split pane.
pub(crate) fn activate_pane_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
    tx: &mut Tx,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.dock.active_pane = slot;
        if let Some(pane) = window.sub.dock.panes.get_mut(&slot)
            && let Some(handle) = pane.handle_of(tab)
        {
            pane.strip.activate(handle);
        }
        sync_active_surface_from_dock(window);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
    if matches!(tab, PaneTab::Document(_)) {
        tx.focus(crate::view::EDITOR_KEY, false);
    }
}

/// Closes a specific `PaneTab` inside `slot` (with dirty protection for documents).
pub(crate) fn close_pane_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
) {
    match tab {
        PaneTab::Document(id) => {
            let id = *id;
            let closed_info = state.route(window_key, |w| {
                let path = w.document_path(id).map(|p| p.as_str().to_owned());
                let proj = w
                    .projection()
                    .unwrap_or(pica_editor::ProjectionPolicy::RawSource);
                if w.close(id).is_ok() {
                    Some((path, proj))
                } else {
                    None
                }
            });
            if let Some(Some((Some(path), projection))) = closed_info {
                state.app.islands.remove_document(&path);
                if let Some(w) = state.windows.get_mut(window_key) {
                    w.sub.dock.closed.push(crate::dock::ClosedTab {
                        pane: slot,
                        target: ClosedTabTarget::Path(path),
                        projection,
                    });
                    sync_active_surface_from_dock(w);
                }
            }
        }
        PaneTab::Pdf(path) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                if let Some(pane) = w.sub.dock.panes.get_mut(&slot) {
                    pane.close_tab(tab);
                }
                let still_open = w.sub.dock.panes.values().any(|p| p.contains(tab));
                if !still_open {
                    w.sub.pdf_tabs.remove(path);
                }
                w.sub.dock.closed.push(crate::dock::ClosedTab {
                    pane: slot,
                    target: ClosedTabTarget::Path(path.as_str().to_owned()),
                    projection: pica_editor::ProjectionPolicy::RawSource,
                });
                sync_active_surface_from_dock(w);
            }
        }
        PaneTab::Resource(path) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                if let Some(pane) = w.sub.dock.panes.get_mut(&slot) {
                    pane.close_tab(tab);
                }
                let still_open = w.sub.dock.panes.values().any(|p| p.contains(tab));
                if !still_open {
                    w.sub.resource_tabs.remove(path);
                }
                w.sub.dock.closed.push(crate::dock::ClosedTab {
                    pane: slot,
                    target: ClosedTabTarget::Path(path.as_str().to_owned()),
                    projection: pica_editor::ProjectionPolicy::RawSource,
                });
                sync_active_surface_from_dock(w);
            }
        }
        PaneTab::Settings | PaneTab::Problems | PaneTab::Review | PaneTab::Folders => {
            if let Some(w) = state.windows.get_mut(window_key) {
                if matches!(tab, PaneTab::Settings) {
                    w.settings_panel.set_open(false);
                }
                w.sub.dock.close_singleton(tab);
                if w.sub.dock.active_tab().is_none() {
                    w.sub.active_surface = ActiveSurface::Document;
                } else {
                    sync_active_surface_from_dock(w);
                }
            }
        }
    }
    mark_session_dirty(state, window_key);
}

// ============================================================================
// M2: Session Persistence, External Disk Reconciliation, Crash Recovery,
//     Unsaved Changes Modal, Open Recent / Save As, Window Title & StagedOpen
// ============================================================================

fn finish_attaching_markdown_doc(
    state: &mut WorkbenchState,
    window_key: &str,
    id: DocumentId,
    resolved: &WorkspacePath,
    preview: bool,
    already_in_window: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let abs = state.workspace.absolute(resolved);
    let default_policy = match state
        .windows
        .get(window_key)
        .map(|w| {
            w.settings_panel
                .applied_settings()
                .editor
                .default_markdown_view
        })
        .unwrap_or_default()
    {
        MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
        MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
        MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
    };
    let active_slot = state
        .windows
        .get(window_key)
        .map(|w| w.sub.dock.active_pane)
        .unwrap_or(crate::dock::PaneSlotId(1));
    let _ = attach_document_in_slot(
        state,
        window_key,
        active_slot,
        id,
        (!already_in_window).then_some(default_policy),
    )?;
    if let Some(window) = state.windows.get_mut(window_key) {
        window.settings_panel.set_open(false);
        window.sub.active_surface = ActiveSurface::Document;
        if let Some(pane) = window.sub.dock.active_mut() {
            pane.open_tab(PaneTab::Document(id), preview, None);
        }
        if !window.sub.navigating_history {
            window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Document {
                    path: resolved.as_str().to_owned(),
                    offset: 0,
                });
        }
        window
            .sub
            .session_persistence
            .record_recent(abs, RecentKind::File);
        window
            .sub
            .files_panel
            .follow_active(Some(resolved), &state.workspace);
        window
            .sub
            .problems
            .set_active_document(Some(id), &state.workspace);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
    mark_session_dirty(state, window_key);
    tx.focus(crate::view::EDITOR_KEY, false);
    Ok(())
}

/// Captures the full persistable [`SessionState`] (panes, tabs, cursor/selection,
/// Live/Source view mode, scroll offset, PDF page/zoom, resource playback hint, and
/// Files tree gitignore visibility) for `window_key`.
#[must_use]
pub(crate) fn capture_session_state(state: &WorkbenchState, window_key: &str) -> SessionState {
    let Some(window) = state.windows.get(window_key) else {
        return SessionState::default();
    };
    let active_doc = window.pane.tabs().active();
    let slots = window.sub.dock.pane_order();
    let mut panes = Vec::new();
    let mut active_pane_idx = 0_usize;

    for (slot_idx, slot) in slots.iter().enumerate() {
        if *slot == window.sub.dock.active_pane {
            active_pane_idx = slot_idx;
        }
        let Some(dock_pane) = window.sub.dock.panes.get(slot) else {
            continue;
        };
        let active_tab = dock_pane.active_tab();
        let mut tabs = Vec::new();
        let mut active_tab_idx = None;
        for (_handle, tab) in dock_pane.ordered_tabs() {
            let entry = match tab {
                PaneTab::Document(id) => state.workspace.document_path(*id).map(|path| {
                    let (anchor, head, view_mode) = state
                        .workspace
                        .document(*id)
                        .and_then(|doc| {
                            let pane_id = window.pane_id_for_slot(Some(*slot), *id)?;
                            let p = doc.pane(pane_id)?;
                            let sel = p.selections().primary();
                            let vm = match p.projection() {
                                pica_editor::ProjectionPolicy::LiveWysiwyg => {
                                    MarkdownViewMode::Live
                                }
                                pica_editor::ProjectionPolicy::RawSource => {
                                    MarkdownViewMode::Source
                                }
                                pica_editor::ProjectionPolicy::Reading => MarkdownViewMode::Reading,
                            };
                            Some((sel.anchor.get(), sel.head.get(), vm))
                        })
                        .unwrap_or((0, 0, MarkdownViewMode::Source));
                    let scroll_y =
                        if *slot == window.sub.dock.active_pane && active_doc == Some(*id) {
                            window.editor_scroll_y.get().max(dock_pane.scroll_y.get())
                        } else {
                            dock_pane.scroll_y.get()
                        };
                    make_tab_session(
                        path.as_str().to_owned(),
                        text_tab_position(anchor, head, 0, scroll_y, view_mode),
                    )
                }),
                PaneTab::Pdf(path) => window.sub.pdf_tabs.get(path).map(|pdf| {
                    let zoom = match pdf.zoom() {
                        PdfZoomMode::FitWidth => PdfZoom::FitWidth,
                        PdfZoomMode::FitPage => PdfZoom::FitPage,
                        PdfZoomMode::Custom(scale) => PdfZoom::Scale(scale),
                    };
                    make_tab_session(
                        path.as_str().to_owned(),
                        pdf_tab_position(pdf.current_page().max(1) as u32, zoom),
                    )
                }),
                PaneTab::Resource(path) => window.sub.resource_tabs.get(path).map(|res| {
                    let pos_ms = res
                        .position()
                        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                    make_tab_session(path.as_str().to_owned(), resource_tab_position(pos_ms))
                }),
                PaneTab::Folders | PaneTab::Problems | PaneTab::Review | PaneTab::Settings => None,
            };
            if let Some(tab_sess) = entry {
                if active_tab == Some(tab) {
                    active_tab_idx = Some(tabs.len());
                }
                tabs.push(tab_sess);
            }
        }
        if !tabs.is_empty() {
            panes.push(PaneSession {
                tabs,
                active: active_tab_idx.or(Some(0)),
            });
        }
    }

    // Fallback when documents were opened directly through `window.pane` without dock entries.
    if panes.is_empty() && !window.pane.tabs().tabs().is_empty() {
        let mut tabs = Vec::new();
        let mut active_idx = None;
        for &id in window.pane.tabs().tabs() {
            if let Some(path) = state.workspace.document_path(id) {
                let (anchor, head, view_mode) = state
                    .workspace
                    .document(id)
                    .and_then(|doc| {
                        let pane_id = window.pane.pane(id)?;
                        let p = doc.pane(pane_id)?;
                        let sel = p.selections().primary();
                        let vm = match p.projection() {
                            pica_editor::ProjectionPolicy::LiveWysiwyg => MarkdownViewMode::Live,
                            pica_editor::ProjectionPolicy::RawSource => MarkdownViewMode::Source,
                            pica_editor::ProjectionPolicy::Reading => MarkdownViewMode::Reading,
                        };
                        Some((sel.anchor.get(), sel.head.get(), vm))
                    })
                    .unwrap_or((0, 0, MarkdownViewMode::Source));
                let scroll_y = if active_doc == Some(id) {
                    window.editor_scroll_y.get()
                } else {
                    0.0
                };
                if active_doc == Some(id) {
                    active_idx = Some(tabs.len());
                }
                tabs.push(make_tab_session(
                    path.as_str().to_owned(),
                    text_tab_position(anchor, head, 0, scroll_y, view_mode),
                ));
            }
        }
        if !tabs.is_empty() {
            panes.push(PaneSession {
                tabs,
                active: active_idx.or(Some(0)),
            });
        }
    }

    let clamped_active_pane = active_pane_idx.min(panes.len().saturating_sub(1));
    build_session_state(
        panes,
        clamped_active_pane,
        window.sub.session_persistence.show_gitignored,
    )
}

/// Marks the workspace session dirty for debounced persistence.
pub(crate) fn mark_session_dirty(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.session_persistence.mark_dirty(Instant::now());
    }
}

/// Immediately flushes the current workspace session to disk synchronously (shutdown/tests).
pub(crate) fn flush_session_now(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    let session = capture_session_state(state, window_key);
    if let Some(window) = state.windows.get_mut(window_key) {
        let _ = window.sub.session_persistence.save_session_now(&session);
    }
}

/// Dispatches a debounced workspace session write onto the serial background I/O worker.
pub(crate) fn flush_session_async(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    let session = capture_session_state(state, window_key);
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.session_persistence.save_session_async(session);
    }
}

/// Schedules a debounced `AppState` window-frame write (width/height) after layout resize.
pub(crate) fn schedule_window_frame_save(
    window: &mut crate::state::WindowState,
    width: f32,
    height: f32,
) {
    if !width.is_finite() || !height.is_finite() || width < 320.0 || height < 240.0 {
        return;
    }
    let rounded = [width.round(), height.round()];
    if window.last_window_size == Some(rounded) {
        return;
    }
    window.last_window_size = Some(rounded);
    let existing = window.sub.session_persistence.app_state.window;
    let rect = pica_settings::Rect {
        x: existing.map_or(0.0, |f| f.rect.x),
        y: existing.map_or(0.0, |f| f.rect.y),
        width: rounded[0],
        height: rounded[1],
    };
    let frame = WindowFrame {
        rect,
        mode: existing.map_or(pica_settings::WindowMode::Windowed, |f| f.mode),
    };
    window.sub.pending_frame_save = Some((Instant::now() + Duration::from_millis(400), frame));
}

/// Restores a previously captured [`SessionState`] into `window_key`, enforcing
/// [`pica_workbench::session_cap::MAX_RESTORED_TABS`] and restoring cursor,
/// Live/Source mode, scroll offset, PDF page/zoom, resource playback hint, and gitignore toggle.
pub(crate) fn restore_session_state(
    state: &mut WorkbenchState,
    window_key: &str,
    session: &SessionState,
    tx: &mut Tx,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.session_persistence.show_gitignored = session.show_gitignored;
        window
            .sub
            .files_panel
            .restore_gitignore_visibility(session.show_gitignored, &state.workspace);
        window
            .sub
            .folder_browser
            .set_show_gitignored(&state.workspace, session.show_gitignored);
    }

    let capped = capped_session_tabs(session);
    let mut pane_slots = Vec::new();
    for (pane_idx, tabs) in capped.iter().enumerate() {
        if tabs.is_empty() {
            continue;
        }
        if pane_idx > 0
            && let Some(window) = state.windows.get_mut(window_key)
        {
            let active = window.sub.dock.active_pane;
            if let Some(new_slot) = window
                .sub
                .dock
                .split_pane(active, rune_kit::DockEdge::Right)
            {
                window.sub.dock.active_pane = new_slot;
            }
        }
        let slot = state
            .windows
            .get(window_key)
            .map(|w| w.sub.dock.active_pane);
        if let Some(slot) = slot {
            pane_slots.push(slot);
        }

        let desired_active = session
            .panes
            .get(pane_idx)
            .and_then(|p| p.active)
            .and_then(|idx| session.panes.get(pane_idx)?.tabs.get(idx))
            .map(|t| t.path.clone());

        for tab in tabs {
            if open_workspace_path(state, window_key, &tab.path, false, tx).is_err() {
                continue;
            }
            match tab.view {
                ViewPosition::Text(pos) => {
                    if let Some(mode) = pos.markdown_view {
                        let policy = match mode {
                            MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
                            MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
                            MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
                        };
                        state.route(window_key, |w| {
                            w.set_projection(policy);
                        });
                    }
                    state.route(window_key, |w| {
                        if let Some(id) = w.active_document()
                            && let Some(doc) = w.workspace.document(id)
                        {
                            let len = doc.text().end().get();
                            let anchor =
                                pica_buffer::BufferOffset::new((pos.anchor as usize).min(len));
                            let head = pica_buffer::BufferOffset::new((pos.head as usize).min(len));
                            if let Some(pane_id) = w.window.active_pane_id(id)
                                && let Some(doc_mut) = w.workspace.document_mut(id)
                                && let Some(pane) = doc_mut.pane_mut(pane_id)
                            {
                                pane.set_selections(pica_buffer::SelectionSet::single(
                                    pica_buffer::Selection::new(anchor, head),
                                ));
                            }
                            if pos.scroll_y.is_finite() && pos.scroll_y >= 0.0 {
                                w.window.editor_scroll_y.set(pos.scroll_y);
                            }
                        }
                    });
                }
                ViewPosition::Pdf(pdf_pos) => {
                    if let Ok(rel) = state.workspace.resolve(&tab.path)
                        && let Some(window) = state.windows.get_mut(window_key)
                        && let Some(pdf) = window.sub.pdf_tabs.get_mut(&rel)
                    {
                        let mode = match pdf_pos.zoom {
                            PdfZoom::FitWidth => PdfZoomMode::FitWidth,
                            PdfZoom::FitPage => PdfZoomMode::FitPage,
                            PdfZoom::Scale(s) => PdfZoomMode::custom(s),
                        };
                        pdf.set_zoom(mode, Some(tx));
                        let _ = pdf.jump_to_page_tx(pdf_pos.page.max(1) as usize, tx);
                    }
                }
                ViewPosition::Resource(res_pos) => {
                    if let Some(ms) = res_pos.position_ms()
                        && let Ok(rel) = state.workspace.resolve(&tab.path)
                        && let Some(window) = state.windows.get_mut(window_key)
                        && let Some(res) = window.sub.resource_tabs.get_mut(&rel)
                    {
                        res.seek_to_secs(ms as f64 / 1000.0, true);
                    }
                }
            }
        }

        if let Some(active_path) = desired_active {
            let _ = open_workspace_path(state, window_key, &active_path, false, tx);
        }
    }

    if let Some(&slot) = pane_slots.get(session.active_pane)
        && let Some(window) = state.windows.get_mut(window_key)
    {
        window.sub.dock.active_pane = slot;
        sync_active_surface_from_dock(window);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
}

/// Reconciles every open Markdown/text document, PDF tab, and resource tab against disk
/// after filesystem watcher events or Git operations (checkout / pull / discard).
pub(crate) fn reconcile_open_documents(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let docs: Vec<(DocumentId, WorkspacePath)> = state
        .workspace
        .open_documents()
        .map(|(id, path)| (id, path.clone()))
        .collect();
    let now = tx.clock();

    for (doc_id, rel) in docs {
        let saving = state
            .windows
            .values()
            .any(|w| w.sub.save_flow.is_saving(doc_id));
        if saving {
            continue;
        }
        match state.workspace.reconcile_with_disk(doc_id) {
            Ok(DiskState::Unchanged) => {}
            Ok(DiskState::Reloaded(_)) => {
                for window in state.windows.values_mut() {
                    window.snapshot_cache.borrow_mut().clear();
                    window.sub.autosave.clear_conflict(doc_id);
                    window.sub.hidden_conflict_docs.remove(&doc_id);
                    window
                        .sub
                        .problems
                        .notify_document_changed(Some(doc_id), &state.workspace);
                    window.sub.files_panel.sync_open_documents(&state.workspace);
                }
                let msg = crate::i18n::text(
                    "disk.reloaded",
                    &[("name".to_owned(), rel.file_name().to_owned())],
                    &format!("{} reloaded from disk.", rel.file_name()),
                );
                if let Some(window) = state.windows.get_mut(window_key) {
                    window.sub.toasts.push_info(msg, now, Some(tx));
                }
            }
            Ok(DiskState::Diverged) => {
                let mut newly_marked = false;
                for window in state.windows.values_mut() {
                    if !window.sub.autosave.is_conflicted(doc_id) {
                        newly_marked = true;
                    }
                    window.sub.autosave.mark_conflict(doc_id);
                    if newly_marked {
                        window.sub.hidden_conflict_docs.remove(&doc_id);
                    }
                }
                if newly_marked && let Some(window) = state.windows.get_mut(window_key) {
                    let detail = crate::i18n::text(
                        "disk.conflict",
                        &[("name".to_owned(), rel.file_name().to_owned())],
                        &format!(
                            "{} changed on disk while you have unsaved edits.",
                            rel.file_name()
                        ),
                    );
                    let summary = crate::i18n::tr("save_state.conflict");
                    window
                        .sub
                        .notifications
                        .show_document(pica_workbench::NoticeDraft {
                            document: Some(doc_id),
                            kind: pica_workbench::NoticeKind::Conflict,
                            severity: pica_workbench::NoticeSeverity::Warning,
                            path: Some(rel.as_str().to_owned()),
                            summary: summary.clone(),
                            detail: detail.clone(),
                        });
                    window.sub.toasts.push_warning(detail, now, Some(tx));
                }
            }
            Err(_) => {}
        }
    }

    // Reconcile open PDF and Resource tabs if their underlying files changed on disk.
    for window in state.windows.values_mut() {
        for (path, pdf) in &mut window.sub.pdf_tabs {
            let abs = state.workspace.absolute(path);
            let _ = pdf.reload_if_changed(&abs);
        }
        for res in window.sub.resource_tabs.values_mut() {
            res.refresh();
        }
    }
}

/// Replaces a conflicted document with the version on disk after first preserving the
/// user's unsaved edits as a crash-recovery backup draft.
pub(crate) fn load_disk_for_conflict(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    tx: &mut Tx,
) {
    let backed_up = state
        .windows
        .get_mut(window_key)
        .is_some_and(|w| w.sub.recovery.save_backup_now(&state.workspace, doc_id));
    match state.workspace.reload_document_from_disk(doc_id) {
        Ok(_) => {
            for window in state.windows.values_mut() {
                window.snapshot_cache.borrow_mut().clear();
                window.sub.autosave.clear_conflict(doc_id);
                window.sub.autosave.clear_failure(doc_id);
                window.sub.hidden_conflict_docs.remove(&doc_id);
                window
                    .sub
                    .problems
                    .notify_document_changed(Some(doc_id), &state.workspace);
                window.sub.files_panel.sync_open_documents(&state.workspace);
            }
            let msg = if backed_up {
                crate::i18n::tr("disk.loaded_disk_preserved")
            } else {
                crate::i18n::tr("disk.loaded_disk")
            };
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
        Err(err) => {
            let msg = crate::i18n::text(
                "shell.load_disk_failed",
                &[("error".to_owned(), err.to_string())],
                &format!("Cannot load the disk version: {err}"),
            );
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_error(msg, tx.clock(), Some(tx));
            }
        }
    }
}

/// Hides the top Disk Conflict banner for `doc_id` in `window_key` (the location bar
/// still keeps the Compare pill accessible).
pub(crate) fn hide_conflict_banner(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.hidden_conflict_docs.insert(doc_id);
    }
}

/// Opens the read-only paged diff modal comparing a startup crash-recovery draft against disk.
pub(crate) fn compare_recovery_draft(state: &mut WorkbenchState, window_key: &str, rel_path: &str) {
    let Some(draft) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.recovery.draft_for(state.workspace.root(), rel_path))
    else {
        return;
    };
    let disk = state
        .workspace
        .file_lister()
        .comparison_bytes(&draft.path)
        .ok()
        .and_then(|(bytes, _)| String::from_utf8(bytes).ok())
        .unwrap_or_default();
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.comparison.open(
            ComparisonKind::CrashRecovery {
                path: rel_path.to_owned(),
            },
            rel_path.to_owned(),
            &disk,
            &draft.content,
        );
    }
}

/// Restores a startup crash-recovery draft into an undoable dirty buffer without
/// writing to disk, marking it `restored_unedited` so autosave will not overwrite disk.
pub(crate) fn restore_recovery_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    rel_path: &str,
    tx: &mut Tx,
) {
    let Some(draft) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.recovery.draft_for(state.workspace.root(), rel_path))
    else {
        return;
    };
    let open_res = if draft.path.is_markdown() {
        open_workspace_path(state, window_key, draft.path.as_str(), false, tx)
    } else {
        open_source_text_path(state, window_key, &draft.path, false, tx)
    };
    if let Err(err) = open_res {
        let msg = crate::i18n::text(
            "recovery.cannot_restore",
            &[("error".to_owned(), err.to_string())],
            &format!("Cannot restore draft: {err}"),
        );
        if let Some(window) = state.windows.get_mut(window_key) {
            window.sub.toasts.push_error(msg, tx.clock(), Some(tx));
        }
        return;
    }

    let doc_id = state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p == &draft.path).then_some(id));
    let Some(doc_id) = doc_id else {
        return;
    };

    let applied = state.route(window_key, |w| {
        let pane_id = w.window.active_pane_id(doc_id);
        if let Some(doc) = w.workspace.document_mut(doc_id) {
            let end = doc.text().end();
            let rev = doc.revision();
            let edit = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                pica_buffer::BufferOffset::ZERO..end,
                draft.content.clone(),
            )])
            .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
            let ts = crate::state::monotonic_now_timestamp();
            let ok = doc.commit(pane_id, &edit, Some(rev), ts).is_ok();
            if ok {
                doc.break_undo_step();
            }
            ok
        } else {
            false
        }
    });
    if applied == Some(true) {
        let root = state.workspace.root().to_path_buf();
        for window in state.windows.values_mut() {
            window.snapshot_cache.borrow_mut().clear();
            window.sub.autosave.mark_restored_draft(doc_id);
            window
                .sub
                .recovery
                .dismiss_startup_draft(&root, draft.path.as_str());
            window
                .sub
                .problems
                .notify_document_changed(Some(doc_id), &state.workspace);
            window.sub.files_panel.sync_open_documents(&state.workspace);
        }
        if let Some(window) = state.windows.get_mut(window_key) {
            window
                .sub
                .toasts
                .push_info(crate::i18n::tr("shell.restore"), tx.clock(), Some(tx));
        }
    }
}

/// Opens the Discard Recovery Draft confirmation dialog for `draft`.
pub(crate) fn request_discard_recovery_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    draft: RecoveryDraft,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.discard_recovery_confirm = Some(draft);
    }
}

/// Permanently deletes the confirmed startup recovery draft.
pub(crate) fn confirm_discard_recovery_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let draft = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.discard_recovery_confirm.take());
    if let Some(draft) = draft {
        let root = state.workspace.root().to_path_buf();
        for window in state.windows.values_mut() {
            window.sub.recovery.discard(&root, &draft.path);
        }
        if let Some(window) = state.windows.get_mut(window_key) {
            window
                .sub
                .toasts
                .push_info(crate::i18n::tr("shell.discard"), tx.clock(), Some(tx));
        }
    }
}

/// Runs `autosave_before_prompt` for all candidate dirty documents affected by `action`.
/// If no dirty documents remain, executes `action` immediately and returns `true`;
/// otherwise opens the 3-button Save / Don't Save / Cancel modal and returns `false`.
pub(crate) fn request_dirty_guarded_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: PendingDirtyAction,
    tx: &mut Tx,
) -> bool {
    let candidates: Vec<DocumentId> = match &action {
        PendingDirtyAction::CloseDocument(id) => {
            let is_last = state
                .workspace
                .document(*id)
                .is_none_or(|doc| doc.pane_ids().count() <= 1);
            if is_last { vec![*id] } else { Vec::new() }
        }
        PendingDirtyAction::ClosePaneTab { slot, tab } => match tab {
            PaneTab::Document(id) => {
                if is_document_last_pane_if_slot_closed(state, window_key, *slot, *id) {
                    vec![*id]
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        },
        PendingDirtyAction::CloseManyTabs { slot, tabs } => {
            let mut docs = Vec::new();
            for tab in tabs {
                if let PaneTab::Document(id) = tab
                    && is_document_last_pane_if_slot_closed(state, window_key, *slot, *id)
                    && !docs.contains(id)
                {
                    docs.push(*id);
                }
            }
            docs
        }
        PendingDirtyAction::ClosePane(slot) => state
            .windows
            .get(window_key)
            .and_then(|w| w.sub.dock.panes.get(slot))
            .map(|pane| {
                pane.all_tabs()
                    .into_iter()
                    .filter_map(|tab| match tab {
                        PaneTab::Document(id)
                            if is_document_last_pane_if_slot_closed(
                                state, window_key, *slot, id,
                            ) =>
                        {
                            Some(id)
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PendingDirtyAction::CloseWindow => {
            if window_key == crate::state::MAIN_WINDOW_KEY {
                state.workspace.open_documents().map(|(id, _)| id).collect()
            } else {
                state
                    .windows
                    .get(window_key)
                    .map(|w| {
                        w.pane
                            .tabs()
                            .tabs()
                            .iter()
                            .copied()
                            .filter(|&id| {
                                state
                                    .workspace
                                    .document(id)
                                    .is_none_or(|doc| doc.pane_ids().count() <= 1)
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
        }
        PendingDirtyAction::SwitchWorkspace { .. }
        | PendingDirtyAction::OpenSingleFile { .. }
        | PendingDirtyAction::StartQuickNote
        | PendingDirtyAction::ShowLauncher
        | PendingDirtyAction::QuitApp => {
            state.workspace.open_documents().map(|(id, _)| id).collect()
        }
    };

    let remaining = if let Some(window) = state.windows.get_mut(window_key) {
        let files = window.settings_panel.applied_settings().files;
        let composing = window.composition_doc();
        let rem = window.sub.autosave.autosave_before_prompt(
            &mut state.workspace,
            &files,
            &candidates,
            composing,
        );
        // Clean up recovery drafts for any docs that autosave_before_prompt just saved.
        for &id in &candidates {
            if !rem.contains(&id)
                && let Some(rel) = state.workspace.document_path(id).cloned()
            {
                window.sub.recovery.discard(state.workspace.root(), &rel);
            }
        }
        rem
    } else {
        Vec::new()
    };

    if remaining.is_empty() {
        execute_pending_dirty_action(state, window_key, action, false, tx);
        true
    } else {
        let first_dirty = remaining[0];
        let first_path = state.workspace.document_path(first_dirty).cloned();
        if let Some(window) = state.windows.get_mut(window_key) {
            if let Some(path) = first_path {
                window.status = Some(format!("save changes before closing: {}", path.as_str()));
            }
            window.sub.unsaved_prompt = Some(UnsavedPrompt {
                documents: remaining,
                action,
            });
        }
        false
    }
}

/// Applies the user's Save / Don't Save / Cancel decision from the Unsaved Changes modal.
pub(crate) fn resolve_unsaved_prompt(
    state: &mut WorkbenchState,
    window_key: &str,
    choice: UnsavedPromptChoice,
    tx: &mut Tx,
) {
    let Some(prompt) = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.unsaved_prompt.take())
    else {
        return;
    };
    match choice {
        UnsavedPromptChoice::Cancel => {}
        UnsavedPromptChoice::Save => {
            for doc_id in &prompt.documents {
                match state.workspace.save_document(*doc_id) {
                    Ok(_) => {
                        let rel = state.workspace.document_path(*doc_id).cloned();
                        for w in state.windows.values_mut() {
                            w.sub.autosave.clear_conflict(*doc_id);
                            w.sub.autosave.clear_failure(*doc_id);
                            w.sub.hidden_conflict_docs.remove(doc_id);
                            if let Some(ref rel) = rel {
                                w.sub.recovery.discard(state.workspace.root(), rel);
                            }
                        }
                    }
                    Err(pica_workspace::WorkspaceError::DiskChanged { .. }) => {
                        for w in state.windows.values_mut() {
                            w.sub.autosave.mark_conflict(*doc_id);
                            w.sub.hidden_conflict_docs.remove(doc_id);
                        }
                        if let Some(w) = state.windows.get_mut(window_key) {
                            w.sub.toasts.push_warning(
                                crate::i18n::tr("save_state.conflict"),
                                tx.clock(),
                                Some(tx),
                            );
                        }
                        return;
                    }
                    Err(err) => {
                        if let Some(w) = state.windows.get_mut(window_key) {
                            w.sub
                                .toasts
                                .push_error(err.to_string(), tx.clock(), Some(tx));
                        }
                        return;
                    }
                }
            }
            execute_pending_dirty_action(state, window_key, prompt.action, false, tx);
        }
        UnsavedPromptChoice::DontSave => {
            let root = state.workspace.root().to_path_buf();
            for doc_id in &prompt.documents {
                if let Some(rel) = state.workspace.document_path(*doc_id).cloned() {
                    for w in state.windows.values_mut() {
                        w.sub.recovery.discard(&root, &rel);
                    }
                }
            }
            execute_pending_dirty_action(state, window_key, prompt.action, true, tx);
        }
    }
}

fn execute_pending_dirty_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: PendingDirtyAction,
    force: bool,
    tx: &mut Tx,
) {
    match action {
        PendingDirtyAction::CloseDocument(id) => {
            let is_standalone = state
                .windows
                .get(window_key)
                .is_some_and(|w| !w.sub.session_mode.is_workspace());
            if is_standalone {
                cleanup_untouched_quick_note(state, window_key);
            }
            let slot = state
                .windows
                .get(window_key)
                .map(|w| w.sub.dock.active_pane)
                .unwrap_or(crate::dock::PaneSlotId(1));
            close_document_in_slot(state, window_key, slot, id, force);
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::ClosePaneTab { slot, tab } => {
            let is_standalone = state
                .windows
                .get(window_key)
                .is_some_and(|w| !w.sub.session_mode.is_workspace());
            if is_standalone {
                cleanup_untouched_quick_note(state, window_key);
            }
            close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::CloseManyTabs { slot, tabs } => {
            let is_standalone = state
                .windows
                .get(window_key)
                .is_some_and(|w| !w.sub.session_mode.is_workspace());
            if is_standalone {
                cleanup_untouched_quick_note(state, window_key);
            }
            for tab in tabs {
                close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
            }
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::ClosePane(slot) => {
            close_split_pane_unchecked(state, window_key, slot, force);
        }
        PendingDirtyAction::CloseWindow => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_now(state, window_key);
            if force {
                let ids: Vec<DocumentId> = if window_key == crate::state::MAIN_WINDOW_KEY {
                    state.workspace.open_documents().map(|(id, _)| id).collect()
                } else {
                    state
                        .windows
                        .get(window_key)
                        .map(|w| w.pane.tabs().tabs().to_vec())
                        .unwrap_or_default()
                };
                for id in ids {
                    let _ = state.route(window_key, |w| w.force_close(id));
                }
            }
            if window_key == crate::state::MAIN_WINDOW_KEY {
                tx.quit();
            } else {
                tx.close_window();
            }
        }
        PendingDirtyAction::SwitchWorkspace { folder, open_file } => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            let switch_res = if force {
                state.force_switch_workspace(&folder)
            } else {
                state.switch_workspace(&folder)
            };
            match switch_res {
                Ok(()) => {
                    if let Some(rel) = open_file {
                        let _ = open_workspace_path_interactive(state, window_key, &rel, false, tx);
                    } else if let Some(pending) = state
                        .windows
                        .get_mut(window_key)
                        .and_then(|w| w.sub.pending_startup_session.take())
                    {
                        if !state.isolated && !rune::is_headless() {
                            start_async_session_restore(state, window_key, pending, tx);
                        } else {
                            restore_session_state(state, window_key, &pending, tx);
                        }
                    }
                    schedule_empty_stage_recent_notes(state, window_key);
                    sync_window_title(state, window_key, tx);
                }
                Err(err) => {
                    let msg = crate::i18n::text(
                        "documents.cannot_open_folder",
                        &[("error".to_owned(), err.to_string())],
                        &format!("Cannot open the folder: {err}"),
                    );
                    if let Some(w) = state.windows.get_mut(window_key) {
                        w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
                    }
                }
            }
        }
        PendingDirtyAction::OpenSingleFile { file } => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            let canonical = std::fs::canonicalize(&file).unwrap_or(file);
            let Some(parent) = canonical.parent().map(Path::to_path_buf) else {
                return;
            };
            let Some(file_name) = canonical
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
            else {
                return;
            };
            let mode = WindowSessionMode::SingleFile {
                file_rel: file_name.clone(),
            };
            match state.force_switch_workspace_with_mode(&parent, mode, false, Some(canonical)) {
                Ok(()) => {
                    let _ =
                        open_workspace_path_interactive(state, window_key, &file_name, false, tx);
                    sync_window_title(state, window_key, tx);
                }
                Err(err) => {
                    if let Some(w) = state.windows.get_mut(window_key) {
                        w.sub
                            .toasts
                            .push_error(err.to_string(), tx.clock(), Some(tx));
                    }
                }
            }
        }
        PendingDirtyAction::StartQuickNote => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            let inbox_dir = resolve_active_inbox_dir(state, window_key);
            if let Err(err) = std::fs::create_dir_all(&inbox_dir) {
                if let Some(w) = state.windows.get_mut(window_key) {
                    w.sub
                        .toasts
                        .push_error(err.to_string(), tx.clock(), Some(tx));
                }
                return;
            }
            let note_rel = pica_workspace::next_quick_note_filename(&inbox_dir);
            let note_abs = inbox_dir.join(&note_rel);
            if let Err(err) = std::fs::write(&note_abs, "") {
                if let Some(w) = state.windows.get_mut(window_key) {
                    w.sub
                        .toasts
                        .push_error(err.to_string(), tx.clock(), Some(tx));
                }
                return;
            }
            let mode = WindowSessionMode::QuickNote {
                note_rel: note_rel.clone(),
                touched: false,
            };
            match state.force_switch_workspace_with_mode(&inbox_dir, mode, false, None) {
                Ok(()) => {
                    if open_workspace_path(state, window_key, &note_rel, false, tx).is_ok() {
                        state.route(window_key, |w| {
                            w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
                        });
                        tx.focus(crate::view::EDITOR_KEY, false);
                    }
                    sync_window_title(state, window_key, tx);
                }
                Err(err) => {
                    let _ = std::fs::remove_file(&note_abs);
                    if let Some(w) = state.windows.get_mut(window_key) {
                        w.sub
                            .toasts
                            .push_error(err.to_string(), tx.clock(), Some(tx));
                    }
                }
            }
        }
        PendingDirtyAction::ShowLauncher => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            if let Err(err) = state.return_to_launcher()
                && let Some(w) = state.windows.get_mut(window_key)
            {
                w.sub
                    .toasts
                    .push_error(err.to_string(), tx.clock(), Some(tx));
            } else {
                sync_window_title(state, window_key, tx);
            }
        }
        PendingDirtyAction::QuitApp => {
            cleanup_untouched_quick_note(state, crate::state::MAIN_WINDOW_KEY);
            flush_session_now(state, crate::state::MAIN_WINDOW_KEY);
            tx.quit();
        }
    }
}

fn close_document_cleanly(
    state: &mut WorkbenchState,
    window_key: &str,
    id: DocumentId,
    force: bool,
) {
    let closed_info = state.route(window_key, |w| {
        let path = w.document_path(id).map(|p| p.as_str().to_owned());
        let proj = w
            .projection()
            .unwrap_or(pica_editor::ProjectionPolicy::RawSource);
        let ok = if force {
            w.force_close(id);
            true
        } else {
            w.close(id).is_ok()
        };
        ok.then_some((path, proj))
    });
    if let Some(Some((Some(path), projection))) = closed_info {
        if state.workspace.document(id).is_none() {
            state.app.islands.remove_document(&path);
            state
                .app
                .inline_review
                .clear_document(&mut state.workspace, id);
        }
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.autosave.clear_conflict(id);
            w.sub.hidden_conflict_docs.remove(&id);
            for pane in w.sub.dock.panes.values_mut() {
                pane.close_tab(&PaneTab::Document(id));
            }
            w.sub.dock.closed.push(crate::dock::ClosedTab {
                pane: w.sub.dock.active_pane,
                target: ClosedTabTarget::Path(path),
                projection,
            });
            sync_active_surface_from_dock(w);
            w.sub.files_panel.sync_open_documents(&state.workspace);
        }
        mark_session_dirty(state, window_key);
    }
}

/// Opens an absolute folder or file path (from Recents, Welcome screen, `Open File…`,
/// or OS `on_open_url`), switching workspaces cleanly with dirty-prompt protection when needed.
pub(crate) fn open_recent_path(
    state: &mut WorkbenchState,
    window_key: &str,
    target: &Path,
    tx: &mut Tx,
) {
    if !target.exists() {
        let msg = crate::i18n::text(
            "documents.cannot_open",
            &[
                ("path".to_owned(), target.display().to_string()),
                ("error".to_owned(), crate::i18n::tr("links.reason_missing")),
            ],
            &format!("Cannot open {}: no such file", target.display()),
        );
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.toasts.push_warning(msg, tx.clock(), Some(tx));
        }
        return;
    }

    let canonical = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    if canonical.is_dir() {
        let already_same_ws = state.has_workspace
            && state
                .windows
                .get(window_key)
                .is_some_and(|w| w.sub.session_mode.is_workspace())
            && canonical == state.workspace.root();
        if already_same_ws {
            tx.focus_window(window_key);
            return;
        }
        let _ = request_dirty_guarded_action(
            state,
            window_key,
            PendingDirtyAction::SwitchWorkspace {
                folder: canonical,
                open_file: None,
            },
            tx,
        );
        return;
    }

    let in_workspace_mode = state.has_workspace
        && state
            .windows
            .get(window_key)
            .is_some_and(|w| w.sub.session_mode.is_workspace());
    if in_workspace_mode
        && let Ok(rel) = canonical.strip_prefix(state.workspace.root())
        && let Some(rel_str) = rel.to_str()
    {
        let normalized = rel_str.replace('\\', "/");
        if let Err(err) = open_workspace_path(state, window_key, &normalized, false, tx)
            && let Some(w) = state.windows.get_mut(window_key)
        {
            w.sub
                .toasts
                .push_error(err.to_string(), tx.clock(), Some(tx));
        }
        return;
    }

    open_single_file_mode(state, window_key, canonical, tx);
}

/// Starts a blank Quick Note in the configured Inbox folder (with unsaved-change guard).
pub(crate) fn start_quick_note(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let _ = request_dirty_guarded_action(state, window_key, PendingDirtyAction::StartQuickNote, tx);
}

/// Opens an external standalone file in Single-File mode (no host-directory pollution).
pub(crate) fn open_single_file_mode(
    state: &mut WorkbenchState,
    window_key: &str,
    file: PathBuf,
    tx: &mut Tx,
) {
    let _ = request_dirty_guarded_action(
        state,
        window_key,
        PendingDirtyAction::OpenSingleFile { file },
        tx,
    );
}

/// Returns the window to the Workspace Launcher screen (with unsaved-change guard).
pub(crate) fn show_workspace_launcher(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let _ = request_dirty_guarded_action(state, window_key, PendingDirtyAction::ShowLauncher, tx);
}

/// Promotes the active Single-File window's parent directory into a full Workspace.
pub(crate) fn promote_single_file_to_workspace(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let current_rel = state.windows.get(window_key).and_then(|w| {
        if let WindowSessionMode::SingleFile { file_rel } = &w.sub.session_mode {
            Some(file_rel.clone())
        } else {
            None
        }
    });
    let Some(file_rel) = current_rel else {
        return;
    };
    let root = state.workspace.root().to_path_buf();
    let _ = request_dirty_guarded_action(
        state,
        window_key,
        PendingDirtyAction::SwitchWorkspace {
            folder: root,
            open_file: Some(file_rel),
        },
        tx,
    );
}

/// Creates a new untitled blank Markdown note in the current Workspace root and opens it.
pub(crate) fn create_quick_blank_note_in_workspace(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    if !state.has_workspace {
        start_quick_note(state, window_key, tx);
        return;
    }
    let stem = crate::i18n::tr("shell.untitled_stem");
    let root = state.workspace.root().to_path_buf();
    let mut rel = format!("{stem}.md");
    let mut suffix = 2u32;
    while root.join(&rel).exists() {
        rel = format!("{stem}-{suffix}.md");
        suffix += 1;
    }
    if let Err(err) = std::fs::write(root.join(&rel), "") {
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub
                .toasts
                .push_error(err.to_string(), tx.clock(), Some(tx));
        }
        return;
    }
    if let Some(w) = state.windows.get_mut(window_key) {
        let site_enabled = w
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(plugin_ids::SITE_PUBLISHING);
        w.sub
            .files_panel
            .sync_from_session(&state.workspace, site_enabled);
    }
    if open_workspace_path(state, window_key, &rel, false, tx).is_ok() {
        state.route(window_key, |w| {
            w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        });
        tx.focus(crate::view::EDITOR_KEY, false);
    }
    schedule_empty_stage_recent_notes(state, window_key);
    sync_window_title(state, window_key, tx);
}

/// Opens the Move-to-Workspace modal for the active Quick Note or Single File.
pub(crate) fn open_move_to_workspace_modal(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let Some(window) = state.windows.get(window_key) else {
        return;
    };
    let active_doc = window.pane.tabs().active();
    let (content, fallback_name) = active_doc
        .and_then(|id| {
            let doc = state.workspace.document(id)?;
            let name = state
                .workspace
                .document_path(id)
                .map(|p| p.file_name().to_owned())
                .unwrap_or_else(|| "note.md".to_owned());
            Some((doc.text().to_string(), name))
        })
        .unwrap_or_else(|| (String::new(), "note.md".to_owned()));
    let extracted_title = pica_workspace::extract_markdown_title(&content);
    let suggested =
        pica_workspace::suggest_note_filename(extracted_title.as_deref(), &fallback_name);

    // Pick first existing pinned workspace, else first existing recent workspace.
    let current_root = state.workspace.root().to_path_buf();
    let default_target = window
        .sub
        .session_persistence
        .pinned_workspaces()
        .iter()
        .chain(
            window
                .sub
                .session_persistence
                .app_state
                .recent_workspaces()
                .map(|e| &e.path),
        )
        .find(|p| p.is_dir() && **p != current_root)
        .cloned();

    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub.move_to_workspace_modal = Some(MoveToWorkspaceModal {
            target_workspace: default_target,
            subfolder: rune::TextEdit::default(),
            filename: rune::TextEdit::new(suggested),
            open_target: true,
            error: None,
        });
    }
    tx.focus_when_shown("move-ws-filename", false);
}

/// Executes the confirmed Move-to-Workspace migration (rewriting media losslessly
/// into the target Workspace's `.pica-assets/`, removing source note, and GC'ing Inbox).
pub(crate) fn confirm_move_to_workspace(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let (modal, active_doc) = match state.windows.get(window_key) {
        Some(w) => (
            w.sub.move_to_workspace_modal.clone(),
            w.pane.tabs().active(),
        ),
        None => return,
    };
    let Some(modal) = modal else {
        return;
    };
    let Some(target_workspace) = modal.target_workspace.clone().filter(|p| p.is_dir()) else {
        if let Some(w) = state.windows.get_mut(window_key)
            && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
        {
            m.error = Some(crate::i18n::tr("shell.move_modal_no_workspace"));
        }
        return;
    };
    let Some(doc_id) = active_doc else {
        return;
    };
    // Ensure the active document is saved to disk before migration so its latest
    // text and media references are migrated faithfully.
    if state
        .workspace
        .document(doc_id)
        .is_some_and(pica_editor::DocumentSession::is_dirty)
        && let Err(err) = state.workspace.save_document(doc_id)
    {
        if let Some(w) = state.windows.get_mut(window_key)
            && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
        {
            m.error = Some(err.to_string());
        }
        return;
    }
    let Some(source_rel) = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.as_str().to_owned())
    else {
        return;
    };
    let source_root = state.workspace.root().to_path_buf();
    let subfolder_trim = modal.subfolder.text.trim();
    let desired_filename = modal.filename.text.trim();
    let desired_filename = if desired_filename.is_empty() {
        "note.md"
    } else {
        desired_filename
    };
    let target_rel =
        pica_workspace::unique_target_rel_path(&target_workspace, subfolder_trim, desired_filename);

    let is_quick_note = state
        .windows
        .get(window_key)
        .is_some_and(|w| matches!(w.sub.session_mode, WindowSessionMode::QuickNote { .. }));

    match pica_workspace::migrate_note_to_workspace_with_options(
        &source_root,
        &source_rel,
        None,
        &target_workspace,
        &target_rel,
        true,
        is_quick_note,
    ) {
        Ok(report) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.move_to_workspace_modal = None;
                // Mark untouched=false so cleanup won't touch anything; file is already gone.
                if let WindowSessionMode::QuickNote { touched, .. } = &mut w.sub.session_mode {
                    *touched = true;
                }
            }
            let ws_name = target_workspace
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Workspace")
                .to_owned();
            let toast_msg = if report.migrated_media > 0 {
                crate::i18n::text(
                    "shell.moved_to_workspace_toast",
                    &[
                        ("workspace".to_owned(), ws_name),
                        ("media".to_owned(), report.migrated_media.to_string()),
                    ],
                    &format!("Moved ({} media migrated)", report.migrated_media),
                )
            } else {
                crate::i18n::text(
                    "shell.moved_to_workspace_no_media_toast",
                    &[("workspace".to_owned(), ws_name)],
                    "Moved to workspace",
                )
            };
            if modal.open_target {
                let target_rel = report.target_rel_path.as_str().to_owned();
                if state.force_switch_workspace(&target_workspace).is_ok() {
                    let _ =
                        open_workspace_path_interactive(state, window_key, &target_rel, false, tx);
                    schedule_empty_stage_recent_notes(state, window_key);
                    sync_window_title(state, window_key, tx);
                }
            } else {
                let _ = state.return_to_launcher();
                sync_window_title(state, window_key, tx);
            }
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.toasts.push_success(toast_msg, tx.clock(), Some(tx));
            }
        }
        Err(err) => {
            if let Some(w) = state.windows.get_mut(window_key)
                && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
            {
                m.error = Some(err.to_string());
            }
        }
    }
}

fn resolve_active_inbox_dir(state: &WorkbenchState, window_key: &str) -> PathBuf {
    let custom = state
        .windows
        .get(window_key)
        .map(|w| w.settings_panel.applied_settings().general.inbox_directory)
        .unwrap_or_default();
    if state.isolated && custom.trim().is_empty() {
        return std::env::temp_dir().join(format!("pica-test-inbox-{}", std::process::id()));
    }
    pica_workspace::resolve_inbox_dir(&custom)
}

fn cleanup_untouched_quick_note(state: &WorkbenchState, window_key: &str) {
    let Some(w) = state.windows.get(window_key) else {
        return;
    };
    let WindowSessionMode::QuickNote { note_rel, touched } = &w.sub.session_mode else {
        return;
    };
    if *touched {
        return;
    }
    let abs = state.workspace.root().join(note_rel);
    let buffer_empty = w
        .pane
        .tabs()
        .active()
        .and_then(|id| state.workspace.document(id))
        .is_none_or(|doc| pica_buffer::TextSource::end(doc.text()).get() == 0 && !doc.is_dirty());
    let disk_empty = std::fs::metadata(&abs).is_ok_and(|m| m.len() == 0);
    if buffer_empty && disk_empty {
        let _ = std::fs::remove_file(&abs);
    }
}

/// Schedules a lightweight background scan of the top 5 recently modified Markdown
/// notes in the workspace for the Empty Workspace Stage (zero disk I/O in `view()`).
pub(crate) fn schedule_empty_stage_recent_notes(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    let root = state.workspace.root().to_path_buf();
    let Some(w) = state.windows.get_mut(window_key) else {
        return;
    };
    if !w.sub.session_mode.is_workspace() {
        return;
    }
    if state.isolated || rune::is_headless() {
        w.sub.empty_stage_recent_notes = scan_workspace_recent_markdown_notes(&root, 5);
        w.sub.empty_stage_rx = None;
        return;
    }
    let (tx_ch, rx_ch) = std::sync::mpsc::channel();
    let waker = w.sub.waker.clone();
    w.sub.empty_stage_rx = Some(rx_ch);
    let _ = rune::task::spawn("pica-empty-stage-recents", move || {
        let notes = scan_workspace_recent_markdown_notes(&root, 5);
        let _ = tx_ch.send(notes);
        if let Some(wake) = waker {
            wake();
        }
    });
}

/// Scans `root` for up to `limit` most recently modified Markdown notes (bounded depth & read).
pub(crate) fn scan_workspace_recent_markdown_notes(
    root: &Path,
    limit: usize,
) -> Vec<EmptyStageNote> {
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut found: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 || found.len() >= 2000 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || name_str == "node_modules" || name_str == "target" {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push((path, depth + 1));
            } else if ft.is_file() {
                let is_md = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown"));
                if is_md
                    && let Ok(rel) = path.strip_prefix(root)
                    && let Some(rel_s) = rel.to_str()
                {
                    let modified = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    found.push((modified, rel_s.replace('\\', "/"), path));
                }
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found
        .into_iter()
        .take(limit)
        .map(|(_, rel_path, abs)| {
            let prefix = read_head_utf8(&abs, 2048);
            let title = pica_workspace::extract_markdown_title(&prefix).unwrap_or_else(|| {
                abs.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&rel_path)
                    .to_owned()
            });
            EmptyStageNote { rel_path, title }
        })
        .collect()
}

fn read_head_utf8(path: &Path, max_bytes: usize) -> String {
    use std::io::Read as _;
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut buf = vec![0u8; max_bytes];
    let n = file.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Opens a native `Save As…` file dialog for `doc_override` (or the active document).
pub(crate) fn open_save_as_dialog(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_override: Option<DocumentId>,
    tx: &mut Tx,
) {
    let Some(doc_id) = doc_override.or_else(|| {
        state
            .windows
            .get(window_key)
            .and_then(|w| w.pane.tabs().active())
    }) else {
        return;
    };
    let default_name = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.file_name().to_owned());
    let default_dir = state
        .workspace
        .document_path(doc_id)
        .and_then(|p| state.workspace.absolute(p).parent().map(Path::to_path_buf))
        .unwrap_or_else(|| state.workspace.root().to_path_buf());
    let key = window_key.to_owned();
    let options = rune::FileDialogOptions {
        title: crate::i18n::tr("shell.save_as"),
        directory: Some(default_dir),
        file_name: default_name,
        ..rune::FileDialogOptions::default()
    };
    tx.save_file(options, move |host: &mut WorkbenchState, result, tx| {
        if let Ok(Some(dest)) = result
            && let Err(err) = save_document_as_path(host, &key, doc_id, &dest, tx)
            && let Some(w) = host.windows.get_mut(&key)
        {
            w.sub.toasts.push_error(err, tx.clock(), Some(tx));
        }
    });
}

/// Writes `doc_id`'s current text atomically to `dest`, opening the saved file if it
/// resides inside the current workspace and emitting a localized `disk.saved_as` toast.
pub(crate) fn save_document_as_path(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    dest: &Path,
    tx: &mut Tx,
) -> Result<(), String> {
    let content = state
        .workspace
        .document(doc_id)
        .ok_or_else(|| "document is no longer open".to_owned())?
        .text()
        .to_string();
    write_copy_file(state, window_key, dest, &content, tx)
}

fn write_copy_file(
    state: &mut WorkbenchState,
    window_key: &str,
    dest: &Path,
    content: &str,
    tx: &mut Tx,
) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| "destination has no parent folder".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(
        ".pica-save-as-{}.tmp",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::write(&tmp, content.as_bytes()).map_err(|e| e.to_string())?;
    if let Err(err) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.to_string());
    }

    let canonical_dest = std::fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
    let is_standalone = state
        .windows
        .get(window_key)
        .is_some_and(|w| !w.sub.session_mode.is_workspace());
    if is_standalone {
        cleanup_untouched_quick_note(state, window_key);
        if let (Some(dest_parent), Some(dest_name)) = (
            canonical_dest.parent().map(Path::to_path_buf),
            canonical_dest
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned),
        ) && state
            .force_switch_workspace_with_mode(
                &dest_parent,
                WindowSessionMode::SingleFile {
                    file_rel: dest_name.clone(),
                },
                false,
                Some(canonical_dest.clone()),
            )
            .is_ok()
        {
            let _ = open_workspace_path(state, window_key, &dest_name, false, tx);
            sync_window_title(state, window_key, tx);
        }
    } else if state.has_workspace
        && let Ok(rel) = canonical_dest.strip_prefix(state.workspace.root())
        && let Some(rel_str) = rel.to_str()
    {
        let normalized = rel_str.replace('\\', "/");
        for w in state.windows.values_mut() {
            w.sub.files_panel.refresh(&state.workspace);
            w.sub.folder_browser.refresh(&state.workspace);
        }
        let _ = open_workspace_path(state, window_key, &normalized, false, tx);
    }
    let msg = crate::i18n::text(
        "disk.saved_as",
        &[("target".to_owned(), dest.display().to_string())],
        &format!("Saved as {}.", dest.display()),
    );
    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub.toasts.push_success(msg, tx.clock(), Some(tx));
    }
    Ok(())
}

/// Synchronizes the native OS window title with the active document, dirty indicator,
/// and workspace folder name (no-op when unchanged).
pub(crate) fn sync_window_title(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let title = if !state.has_workspace {
        "Pica".to_owned()
    } else {
        let ws_name = state
            .workspace
            .root()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Pica");
        let item = state.windows.get(window_key).and_then(|w| {
            let surface = crate::workbench_chrome::effective_surface(w);
            match surface {
                ActiveSurface::Document => w.pane.tabs().active().and_then(|id| {
                    let name = state.workspace.document_path(id)?.file_name();
                    let dirty = state
                        .workspace
                        .document(id)
                        .is_some_and(pica_editor::DocumentSession::is_dirty);
                    Some(if dirty {
                        format!("{name} ●")
                    } else {
                        name.to_owned()
                    })
                }),
                ActiveSurface::Pdf(p) | ActiveSurface::Resource(p) => {
                    Some(p.file_name().to_owned())
                }
                ActiveSurface::FolderBrowser => Some(crate::i18n::tr("folders.title")),
                ActiveSurface::Problems => Some(crate::i18n::tr("panels.problems")),
                ActiveSurface::Review => Some(crate::i18n::tr("status.agent_review")),
                ActiveSurface::Settings => Some(crate::i18n::tr("settings.title")),
            }
        });
        let mode = state
            .windows
            .get(window_key)
            .map(|w| w.sub.session_mode.clone())
            .unwrap_or_default();
        match (mode, item) {
            (WindowSessionMode::QuickNote { .. }, Some(item)) => {
                format!(
                    "{} — {item} — Pica",
                    crate::i18n::tr("shell.quick_note_badge")
                )
            }
            (WindowSessionMode::QuickNote { .. }, None) => {
                format!("{} — Pica", crate::i18n::tr("shell.quick_note_badge"))
            }
            (WindowSessionMode::SingleFile { .. }, Some(item)) => format!("{item} — Pica"),
            (WindowSessionMode::SingleFile { file_rel }, None) => format!("{file_rel} — Pica"),
            (WindowSessionMode::Workspace, Some(item)) => format!("{item} — {ws_name} — Pica"),
            (WindowSessionMode::Workspace, None) => format!("{ws_name} — Pica"),
        }
    };
    if let Some(window) = state.windows.get_mut(window_key)
        && window.last_window_title != title
    {
        window.last_window_title = title.clone();
        tx.set_title(title);
    }
}

// ============================================================================
// M3: Independent Split PaneId Allocation, Unified Non-Markdown Tab Routing,
//     Tab Context Menu, Drag Reorder/Split, Preview Pinning & Rename Rebasing
// ============================================================================

/// Ensures `doc_id` has an independent [`pica_editor::PaneId`] attached inside `slot`.
/// If another split pane in the same window already holds `doc_id`, allocates a fresh
/// `PaneId` on the shared `DocumentSession` so caret, selection, scroll, and Live/Source
/// projection stay strictly independent across split panes.
pub(crate) fn attach_document_in_slot(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    doc_id: DocumentId,
    initial_policy: Option<pica_editor::ProjectionPolicy>,
) -> Result<pica_editor::PaneId, WorkbenchError> {
    if let Some(existing) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.dock.panes.get(&slot))
        .and_then(|p| p.editor_panes.get(&doc_id).copied())
    {
        return Ok(existing);
    }

    let in_window_pane = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.pane.pane(doc_id).is_some());

    let pane_id = if !in_window_pane {
        state
            .route(window_key, |w| w.attach_open_document(doc_id))
            .ok_or_else(|| WorkbenchError::Host("unknown window".to_owned()))??;
        let pid = state
            .windows
            .get(window_key)
            .and_then(|w| w.pane.pane(doc_id))
            .ok_or_else(|| WorkbenchError::Host("pane attach failed".to_owned()))?;
        if let Some(policy) = initial_policy
            && let Some(doc) = state.workspace.document_mut(doc_id)
            && let Some(pane) = doc.pane_mut(pid)
        {
            pane.set_projection(policy);
        }
        pid
    } else {
        // Document is already open in another split pane of this window:
        // attach a brand-new independent `PaneId` on the canonical `DocumentSession`!
        let doc = state
            .workspace
            .document_mut(doc_id)
            .ok_or(pica_workspace::WorkspaceError::UnknownDocument(doc_id))?;
        let pid = doc.attach_pane();
        let policy = initial_policy.unwrap_or_else(|| {
            state
                .windows
                .get(window_key)
                .map(|w| {
                    match w
                        .settings_panel
                        .applied_settings()
                        .editor
                        .default_markdown_view
                    {
                        MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
                        MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
                        MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
                    }
                })
                .unwrap_or(pica_editor::ProjectionPolicy::RawSource)
        });
        if let Some(pane) = doc.pane_mut(pid) {
            pane.set_projection(policy);
        }
        pid
    };

    if let Some(window) = state.windows.get_mut(window_key)
        && let Some(dock_pane) = window.sub.dock.panes.get_mut(&slot)
    {
        dock_pane.editor_panes.insert(doc_id, pane_id);
        if let Some(policy) = state
            .workspace
            .document(doc_id)
            .and_then(|d| d.pane(pane_id))
            .map(|p| p.projection())
        {
            dock_pane.projections.insert(doc_id, policy);
        }
    }
    Ok(pane_id)
}

/// Whether closing `doc_id` inside `slot` would detach the very last pane referencing `doc_id`
/// across ALL split panes and ALL native windows.
fn is_document_last_pane_if_slot_closed(
    state: &WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    doc_id: DocumentId,
) -> bool {
    let Some(doc) = state.workspace.document(doc_id) else {
        return false;
    };
    let total_panes = doc.pane_ids().count();
    if total_panes <= 1 {
        return true;
    }
    // If another split pane in THIS window or another window still holds `doc_id`, it is NOT the last pane.
    let other_slot_holds = state.windows.get(window_key).is_some_and(|w| {
        w.sub
            .dock
            .panes
            .iter()
            .any(|(&s, p)| s != slot && p.contains(&PaneTab::Document(doc_id)))
    });
    !other_slot_holds && total_panes <= 1
}

/// Closes a single `tab` in `slot` with full dirty-guard protection (only prompting if closing
/// the last open pane of a dirty document).
pub(crate) fn close_pane_tab_guarded(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
    tx: &mut Tx,
) {
    let _ = request_dirty_guarded_action(
        state,
        window_key,
        PendingDirtyAction::ClosePaneTab {
            slot,
            tab: tab.clone(),
        },
        tx,
    );
}

/// Closes multiple `tabs` inside `slot` (Close Others / Close Right / Close All) with
/// unified dirty-guard protection.
pub(crate) fn close_many_tabs_guarded(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tabs: Vec<PaneTab>,
    tx: &mut Tx,
) {
    if tabs.is_empty() {
        return;
    }
    let _ = request_dirty_guarded_action(
        state,
        window_key,
        PendingDirtyAction::CloseManyTabs { slot, tabs },
        tx,
    );
}

/// Closes an entire split pane `slot` with unified dirty-guard protection for any last-pane dirty docs.
pub(crate) fn close_split_pane_guarded(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tx: &mut Tx,
) {
    let can_close = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.sub.dock.pane_count() > 1 && w.sub.dock.panes.contains_key(&slot));
    if !can_close {
        return;
    }
    let _ =
        request_dirty_guarded_action(state, window_key, PendingDirtyAction::ClosePane(slot), tx);
}

/// Closes `doc_id` inside `slot` only: if another split pane in the same window still displays
/// `doc_id`, detaches only `slot`'s `PaneId` and leaves the other split pane untouched!
fn close_document_in_slot(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    doc_id: DocumentId,
    force: bool,
) {
    let surviving_pane_id = state.windows.get(window_key).and_then(|w| {
        w.sub.dock.panes.iter().find_map(|(&other_slot, pane)| {
            if other_slot != slot && pane.contains(&PaneTab::Document(doc_id)) {
                pane.editor_panes.get(&doc_id).copied()
            } else {
                None
            }
        })
    });

    if let Some(surviving_pid) = surviving_pane_id {
        let removed_pid = state
            .windows
            .get_mut(window_key)
            .and_then(|w| w.sub.dock.panes.get_mut(&slot))
            .and_then(|p| {
                p.close_tab(&PaneTab::Document(doc_id));
                p.editor_panes.remove(&doc_id)
            });
        let path = state
            .workspace
            .document_path(doc_id)
            .map(|p| p.as_str().to_owned());
        let projection = removed_pid
            .and_then(|pid| state.workspace.document(doc_id)?.pane(pid))
            .map_or(pica_editor::ProjectionPolicy::RawSource, |p| p.projection());
        if let Some(window) = state.windows.get_mut(window_key) {
            if window.pane.pane(doc_id) == removed_pid {
                window.pane.replace_pane_id(doc_id, surviving_pid);
            }
            if let Some(pid) = removed_pid {
                window.snapshot_cache.borrow_mut().remove(&pid);
            }
            if let Some(path) = path {
                window.sub.dock.closed.push(crate::dock::ClosedTab {
                    pane: slot,
                    target: ClosedTabTarget::Path(path),
                    projection,
                });
            }
            sync_active_surface_from_dock(window);
            window.sub.sync_visibility(&mut state.workspace);
        }
        if let Some(pid) = removed_pid
            && pid != surviving_pid
            && let Some(doc) = state.workspace.document_mut(doc_id)
        {
            doc.detach_pane(pid);
        }
        mark_session_dirty(state, window_key);
    } else {
        close_document_cleanly(state, window_key, doc_id, force);
    }
}

fn close_tab_in_slot_unchecked(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
    force: bool,
) {
    match tab {
        PaneTab::Document(id) => close_document_in_slot(state, window_key, slot, *id, force),
        PaneTab::Pdf(_)
        | PaneTab::Resource(_)
        | PaneTab::Settings
        | PaneTab::Problems
        | PaneTab::Review
        | PaneTab::Folders => {
            close_pane_tab(state, window_key, slot, tab);
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.sync_visibility(&mut state.workspace);
            }
        }
    }
}

fn close_split_pane_unchecked(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    force: bool,
) {
    let tabs: Vec<PaneTab> = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.dock.panes.get(&slot))
        .map(crate::dock::DockPane::all_tabs)
        .unwrap_or_default();
    for tab in tabs {
        close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
    }
    if let Some(w) = state.windows.get_mut(window_key) {
        if w.sub.dock.close_pane(slot).is_some() {
            sync_active_surface_from_dock(w);
            w.sub.sync_visibility(&mut state.workspace);
        }
        if w.sub.tab_overflow_open == Some(slot) {
            w.sub.tab_overflow_open = None;
        }
        if w.sub
            .tab_context_menu
            .as_ref()
            .is_some_and(|m| m.slot == slot)
        {
            w.sub.tab_context_menu = None;
        }
    }
    mark_session_dirty(state, window_key);
}

/// Switches the active pane's tab by 1-based digit (`Mod+1..8`, `Mod+9` = last tab) across
/// ALL tab kinds (Document, PDF, Resource, Folders, Problems, Review, Settings).
pub(crate) fn activate_pane_digit(
    state: &mut WorkbenchState,
    window_key: &str,
    digit: u8,
    tx: &mut Tx,
) {
    let mut is_doc = false;
    if let Some(window) = state.windows.get_mut(window_key) {
        let activated = window
            .sub
            .dock
            .active_mut()
            .is_some_and(|p| p.activate_digit(digit));
        if activated {
            sync_active_surface_from_dock(window);
            window.sub.sync_visibility(&mut state.workspace);
            is_doc = matches!(window.sub.active_surface, ActiveSurface::Document);
        }
    }
    if is_doc {
        tx.focus(crate::view::EDITOR_KEY, false);
    }
}

/// Cycles `PrevTab` (`-1`) or `NextTab` (`+1`) across ALL tab kinds in the focused split pane.
pub(crate) fn cycle_active_pane_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    delta: isize,
    tx: &mut Tx,
) {
    let mut is_doc = false;
    if let Some(window) = state.windows.get_mut(window_key)
        && let Some(pane) = window.sub.dock.active_mut()
        && pane.cycle_tab(delta).is_some()
    {
        sync_active_surface_from_dock(window);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
        is_doc = matches!(window.sub.active_surface, ActiveSurface::Document);
    }
    if is_doc {
        tx.focus(crate::view::EDITOR_KEY, false);
    }
}

/// Opens the right-click context menu for `tab` in `slot` at window position `pos`.
pub(crate) fn open_tab_context_menu(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: PaneTab,
    pos: [f32; 2],
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.tab_overflow_open = None;
        window.sub.tab_context_menu = Some(TabContextMenuState { slot, tab, pos });
    }
}

/// Closes any open tab context menu.
pub(crate) fn close_tab_context_menu(state: &mut WorkbenchState, window_key: &str) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.tab_context_menu = None;
    }
}

/// Promotes a temporary preview tab to permanent ("Keep Open").
pub(crate) fn keep_preview_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
) {
    if let Some(window) = state.windows.get_mut(window_key)
        && let Some(pane) = window.sub.dock.panes.get_mut(&slot)
    {
        pane.keep_preview(tab);
    }
}

/// Reorders `tab` before `before` (or to the end when `None`) inside `slot`.
pub(crate) fn reorder_tab_before(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
    before: Option<&PaneTab>,
) -> bool {
    let moved = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.dock.panes.get_mut(&slot))
        .is_some_and(|p| p.reorder_tab(tab, before));
    if moved {
        mark_session_dirty(state, window_key);
    }
    moved
}

/// Moves `tab` from `from_slot` to `to_slot` (or splits `to_slot` on `edge` when `Some(edge)`).
pub(crate) fn move_or_split_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    from_slot: crate::dock::PaneSlotId,
    tab: PaneTab,
    to_slot: crate::dock::PaneSlotId,
    edge: Option<rune_kit::DockEdge>,
    tx: &mut Tx,
) -> bool {
    if let Some(split_edge) = edge {
        if tab.is_singleton() {
            return false;
        }
        let new_slot = state
            .windows
            .get_mut(window_key)
            .and_then(|w| w.sub.dock.split_pane(to_slot, split_edge));
        let Some(dest_slot) = new_slot else {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub
                    .toasts
                    .push_info(crate::i18n::tr("shell.pane_limit"), tx.clock(), Some(tx));
            }
            return false;
        };
        let moved = state
            .windows
            .get_mut(window_key)
            .is_some_and(|w| w.sub.dock.move_tab(tab.clone(), from_slot, dest_slot));
        if moved {
            if let Some(w) = state.windows.get_mut(window_key) {
                sync_active_surface_from_dock(w);
                w.sub.sync_visibility(&mut state.workspace);
            }
            mark_session_dirty(state, window_key);
        }
        return moved;
    }

    let moved = state
        .windows
        .get_mut(window_key)
        .is_some_and(|w| w.sub.dock.move_tab(tab, from_slot, to_slot));
    if moved {
        if let Some(w) = state.windows.get_mut(window_key) {
            sync_active_surface_from_dock(w);
            w.sub.sync_visibility(&mut state.workspace);
        }
        mark_session_dirty(state, window_key);
    }
    moved
}

/// Opens the Export dialog for a specific document (e.g. from the tab context menu).
pub(crate) fn open_export_for_document(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
) {
    let target = state
        .workspace
        .document_path(doc_id)
        .filter(|rel| rel.is_markdown())
        .map(|rel| ExportTarget {
            doc: doc_id,
            source: state.workspace.absolute(rel),
            workspace_root: state.workspace.root().to_path_buf(),
        })
        .ok_or(pica_workbench::export_model::Unavailable::NoDocument);
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.export_panel.open(target);
        window.sub.export_panel.refresh_pdf_emoji(&state.workspace);
    }
}

/// Handles external OS files dropped onto any non-editor pane body or empty workspace:
/// opens workspace files as tabs in the target pane, or switches workspace for external folders/files.
pub(crate) fn handle_pane_file_drop(
    state: &mut WorkbenchState,
    window_key: &str,
    target_slot: Option<crate::dock::PaneSlotId>,
    paths: &[PathBuf],
    tx: &mut Tx,
) {
    if let Some(slot) = target_slot
        && let Some(w) = state.windows.get_mut(window_key)
        && w.sub.dock.panes.contains_key(&slot)
    {
        w.sub.dock.active_pane = slot;
    }
    for path in paths {
        open_recent_path(state, window_key, path, tx);
    }
}

/// Rebases ALL open PDF tabs, Resource tabs, Dock tabs, active surfaces, navigation history,
/// closed-tab stack, Folder Browser, Files panel, and Feishu links after renaming `from` -> `to`.
pub(crate) fn rebase_renamed_path(state: &mut WorkbenchState, from: &str, to: &str) {
    let rewrite = |p: &WorkspacePath| -> Option<WorkspacePath> {
        let raw = p.as_str();
        let updated = if raw == from {
            to.to_owned()
        } else {
            let rest = raw.strip_prefix(from).and_then(|s| s.strip_prefix('/'))?;
            format!("{to}/{rest}")
        };
        state.workspace.resolve(&updated).ok()
    };

    for window in state.windows.values_mut() {
        // 1. Re-key open PDF tabs
        let pdf_entries: Vec<(WorkspacePath, PdfTabState)> =
            std::mem::take(&mut window.sub.pdf_tabs)
                .into_iter()
                .collect();
        for (old_path, mut pdf) in pdf_entries {
            if let Some(next_path) = rewrite(&old_path) {
                pdf.rebase_path(next_path.clone());
                window.sub.pdf_tabs.insert(next_path, pdf);
            } else {
                window.sub.pdf_tabs.insert(old_path, pdf);
            }
        }

        // 2. Re-key open Resource tabs
        let res_entries: Vec<(WorkspacePath, ResourceTabState)> =
            std::mem::take(&mut window.sub.resource_tabs)
                .into_iter()
                .collect();
        for (old_path, mut res) in res_entries {
            if let Some(next_path) = rewrite(&old_path) {
                res.rebase_path(next_path.clone());
                window.sub.resource_tabs.insert(next_path, res);
            } else {
                window.sub.resource_tabs.insert(old_path, res);
            }
        }

        // 3. Active surface
        match &mut window.sub.active_surface {
            ActiveSurface::Pdf(p) | ActiveSurface::Resource(p) => {
                if let Some(next) = rewrite(p) {
                    *p = next;
                }
            }
            _ => {}
        }

        // 4. Dock panes, return origins, history, and closed stack
        window.sub.dock.rebase_path(&state.workspace, from, to);

        // 5. Folder Browser, Files panel, Feishu links, and session dirty flag
        window.sub.folder_browser.rebase_path(from, to);
        window.sub.folder_browser.refresh(&state.workspace);
        window.sub.files_panel.sync_open_documents(&state.workspace);
        window.sub.feishu.reload_links(&state.workspace);
        window.sub.session_persistence.mark_dirty(Instant::now());
    }
}

fn take_tracked_task(
    tracked: &mut Vec<(TaskKind, TaskToken)>,
    kind: TaskKind,
) -> Option<TaskToken> {
    let idx = tracked.iter().position(|(k, _)| *k == kind)?;
    Some(tracked.swap_remove(idx).1)
}

/// Keeps one subsystem's active background job synchronized with [`TaskCenterHost`],
/// starting a cancellable running entry when `active` flips true and finishing it when idle.
fn sync_tracked_task(
    tasks: &mut TaskCenterHost,
    tracked: &mut Vec<(TaskKind, TaskToken)>,
    kind: TaskKind,
    scope: TaskScope,
    active: bool,
    title: String,
) {
    if active {
        if !tracked.iter().any(|(k, _)| *k == kind) {
            let tok = tasks.begin(kind, scope, title);
            let live = tasks
                .enter(
                    tok,
                    TaskPhase::Running,
                    TaskProgress::Indeterminate,
                    Some(Box::new(|| {})),
                )
                .unwrap_or(tok);
            tracked.push((kind, live));
        }
    } else if let Some(tok) = take_tracked_task(tracked, kind) {
        tasks.finish(
            tok,
            Completion::Succeeded,
            crate::i18n::tr("tasks.succeeded"),
            Vec::new(),
            Vec::new(),
        );
    }
}

/// Saves the active document in `window_key` and synchronizes save-error indicators,
/// [`NotificationCenterHost`], recovery drafts, and Files dirty dots.
pub(crate) fn save_active_document_with_feedback(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let active_doc = state
        .windows
        .get(window_key)
        .and_then(|w| w.active_document_id());
    let Some(doc_id) = active_doc else {
        return;
    };
    if !(state.isolated || cfg!(test) || rune::is_headless()) {
        let is_dirty_or_err = state
            .workspace
            .document(doc_id)
            .is_some_and(pica_editor::DocumentSession::is_dirty)
            || state.windows.get(window_key).is_some_and(|w| {
                w.sub.autosave.is_conflicted(doc_id) || w.sub.save_errors.contains_key(&doc_id)
            });
        if let Some(window) = state.windows.get_mut(window_key) {
            if !is_dirty_or_err {
                let flash_until = tx.clock() + DOC_FLASH_SECS;
                window.sub.doc_flash = Some(DocActionFlash {
                    doc_id,
                    kind: DocFlashKind::Saved,
                    expires_at: Some(flash_until),
                });
                tx.wake_at(flash_until);
            } else {
                let _ = window.sub.save_flow.start(&mut state.workspace, doc_id);
            }
        }
        return;
    }
    let save_res = state
        .route(window_key, |w| w.save_active())
        .unwrap_or(Ok(()));
    match save_res {
        Ok(()) => {
            if let Some(rel) = state.workspace.document_path(doc_id).cloned()
                && let Some(window) = state.windows.get_mut(window_key)
            {
                window.sub.autosave.clear_conflict(doc_id);
                window.sub.autosave.clear_failure(doc_id);
                window.sub.save_errors.remove(&doc_id);
                let flash_until = tx.clock() + DOC_FLASH_SECS;
                window.sub.doc_flash = Some(DocActionFlash {
                    doc_id,
                    kind: DocFlashKind::Saved,
                    expires_at: Some(flash_until),
                });
                tx.wake_at(flash_until);
                window.sub.hidden_conflict_docs.remove(&doc_id);
                let notice_gen = window
                    .sub
                    .notifications
                    .generation(doc_id, pica_workbench::NoticeKind::Save);
                window.sub.notifications.clear_for(
                    doc_id,
                    pica_workbench::NoticeKind::Save,
                    notice_gen,
                );
                window.sub.recovery.discard(state.workspace.root(), &rel);
                window.sub.files_panel.sync_open_documents(&state.workspace);
            }
        }
        Err(err) => {
            let err_text = err.to_string();
            let path_str = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned());
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.save_errors.insert(doc_id, err_text.clone());
                window
                    .sub
                    .notifications
                    .show_document(pica_workbench::NoticeDraft {
                        document: Some(doc_id),
                        kind: pica_workbench::NoticeKind::Save,
                        severity: pica_workbench::NoticeSeverity::Error,
                        path: path_str,
                        summary: crate::i18n::tr("save_state.failed"),
                        detail: err_text.clone(),
                    });
                window.sub.toasts.push_error(err_text, tx.clock(), Some(tx));
            }
        }
    }
}

/// Captures the active Markdown pane's selection state into `LiveWorkspace`
/// before dispatching a live CLI control-plane command (e.g. `editor_context`).
fn sync_live_editor_context(state: &mut WorkbenchState, window_key: &str) {
    let active_snapshot = state.windows.get(window_key).and_then(|window| {
        if window.sub.active_surface != ActiveSurface::Document {
            return None;
        }
        let doc_id = window.pane.tabs().active()?;
        let pane_id = window.active_pane_id(doc_id)?;
        let selections = state
            .workspace
            .document(doc_id)?
            .pane(pane_id)?
            .selections()
            .clone();
        Some((doc_id, selections))
    });
    if let Some((doc_id, selections)) = active_snapshot {
        let inline_count = state
            .app
            .inline_review
            .summary(&state.workspace, Some(doc_id))
            .active_doc_hunks;
        state
            .workspace
            .mcp_mut()
            .set_live_editor(doc_id, &selections, None);
        state
            .workspace
            .mcp_mut()
            .set_live_editor_inline_changes(inline_count);
    } else {
        state.workspace.mcp_mut().clear_live_editor();
    }
}

/// Broadcasts post-command live edits (`AgentChange`) and navigation effects
/// (`RevealRequest`) from `LiveWorkspace` into every Rune window:
/// - clears derived snapshot caches so editors repaint immediately,
/// - records 5-second transient Agent highlight decorations on the mutated ranges,
/// - syncs Files dirty indicators, Problems diagnostics, Review Center, and Git,
/// - navigates and scrolls to any `editor_reveal` target.
pub(crate) fn drain_live_workspace_effects(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> bool {
    let changes = state.workspace.mcp_mut().take_agent_changes();
    let reveal = state.workspace.mcp_mut().take_reveal();
    let mut changed = false;

    if !changes.is_empty() {
        changed = true;
        let now_clock = tx.clock();
        for change in &changes {
            state
                .app
                .inline_review
                .record_change(&mut state.workspace, change);
            for window in state.windows.values_mut() {
                window.snapshot_cache.borrow_mut().clear();
                if let Some(doc) = state.workspace.document_mut(change.document) {
                    window.sub.agent_decorations.record_change_for_doc(
                        change.document,
                        doc,
                        change,
                    );
                }
                window.sub.files_panel.sync_open_documents(&state.workspace);
                window.sub.problems.recompute_active_rows(&state.workspace);
                window
                    .sub
                    .problems
                    .notify_document_changed(Some(change.document), &state.workspace);
            }
            if let Some(err) = &change.save_error
                && let Some(window) = state.windows.get_mut(window_key)
            {
                let msg = format!("{}: {err}", change.path);
                window
                    .sub
                    .notifications
                    .show_document(pica_workbench::notices::NoticeDraft {
                        document: Some(change.document),
                        kind: pica_workbench::notices::NoticeKind::Save,
                        severity: pica_workbench::notices::NoticeSeverity::Error,
                        path: Some(change.path.as_str().to_owned()),
                        summary: crate::i18n::tr("save_state.failed"),
                        detail: msg.clone(),
                    });
                window.sub.toasts.push_error(msg, now_clock, Some(tx));
            }
        }
        tx.wake_at(now_clock + 5.05);
    }

    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.review.notify_changed(state.workspace.mcp_mut());
    }

    if let Some(req) = reveal {
        changed = true;
        if open_workspace_path(state, window_key, req.path.as_str(), false, tx).is_ok() {
            state.route(window_key, |w| {
                w.select_buffer_range(req.offset..req.offset, false);
            });
            tx.focus(crate::view::EDITOR_KEY, false);
            tx.focus_window(window_key);
            crate::view::scroll_to_caret_center_always(state, window_key, tx);
        }
    }

    changed
}

fn serialize_preview_status(status: &PreviewStatus) -> serde_json::Value {
    match status {
        PreviewStatus::Ready => serde_json::json!({ "state": "ready" }),
        PreviewStatus::Stale { current } => serde_json::json!({
            "state": "stale",
            "current_revision": current.map(pica_mcp::RevisionToken::get),
        }),
        PreviewStatus::FileOperation => serde_json::json!({ "state": "file_operation" }),
    }
}

fn serialize_manifest(manifest: &ProposalManifest) -> serde_json::Value {
    serde_json::json!({
        "id": manifest.id.get(),
        "client": manifest.client,
        "kind": manifest.kind,
        "paths": manifest.paths,
        "skipped": manifest.skipped,
        "file_count": manifest.file_count,
        "edit_count": manifest.edit_count,
        "plan_hash": manifest.plan_hash,
        "status": serialize_preview_status(&manifest.status),
    })
}

fn serialize_proposal_outcome(outcome: &ProposalOutcome) -> serde_json::Value {
    match outcome {
        ProposalOutcome::Edited {
            path,
            revision,
            save_error,
        } => serde_json::json!({
            "kind": "edited",
            "path": path.as_str(),
            "revision": revision.get(),
            "saved": save_error.is_none(),
            "save_error": save_error.as_ref().map(|e| e.message.clone()),
        }),
        ProposalOutcome::Created { path } => serde_json::json!({
            "kind": "created",
            "path": path.as_str(),
        }),
        ProposalOutcome::Exported {
            path,
            revision,
            output_path,
            bytes,
            ..
        } => serde_json::json!({
            "kind": "exported",
            "path": path.as_str(),
            "revision": revision.get(),
            "output_path": output_path.as_str(),
            "bytes": bytes,
        }),
        ProposalOutcome::Renamed {
            from,
            to,
            updates,
            retry,
            ..
        } => serde_json::json!({
            "kind": "renamed",
            "from": from.as_str(),
            "to": to.as_str(),
            "updated_files": updates.len(),
            "retry_proposal_id": retry.map(ProposalId::get),
        }),
    }
}

fn canonical_path_lossy(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Dispatches a live CLI control-plane command against the running desktop's
/// canonical [`LiveWorkspace`] and Rune window chrome.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_cli_command(
    state: &mut WorkbenchState,
    window_key: &str,
    workspace_hint: Option<&Path>,
    command: &str,
    args: serde_json::Value,
    client: Option<&str>,
    mode: Option<&str>,
    tx: &mut Tx,
) -> Result<serde_json::Value, (String, String)> {
    // Verify workspace alignment unless inspecting status/audit, reloading settings, or opening/focusing.
    if !matches!(
        command,
        "ui_status" | "ui_open" | "ui_focus" | "ui_audit" | "ui_reload_settings"
    ) {
        if !state.has_workspace {
            return Err((
                "no_workspace".to_owned(),
                "Pica desktop has no workspace open".to_owned(),
            ));
        }
        if let Some(hint) = workspace_hint {
            let active_root = canonical_path_lossy(state.workspace.root());
            let requested = canonical_path_lossy(hint);
            if requested != active_root {
                return Err((
                    "workspace_mismatch".to_owned(),
                    format!(
                        "desktop workspace is {}, requested {}",
                        active_root.display(),
                        requested.display()
                    ),
                ));
            }
        }
    }

    match command {
        "ui_status" => {
            let active_root = state
                .has_workspace
                .then(|| state.workspace.root().display().to_string());
            let mut active_surface = "document".to_owned();
            let mut active_doc_path = None;
            let mut active_doc_dirty = false;
            let mut projection = None;
            let mut open_tabs = Vec::new();
            if let Some(window) = state.windows.get(window_key) {
                active_surface = match &window.sub.active_surface {
                    ActiveSurface::Document => "document".to_owned(),
                    ActiveSurface::FolderBrowser => "folders".to_owned(),
                    ActiveSurface::Pdf(p) => format!("pdf:{p}"),
                    ActiveSurface::Resource(p) => format!("resource:{p}"),
                    ActiveSurface::Problems => "problems".to_owned(),
                    ActiveSurface::Review => "review".to_owned(),
                    ActiveSurface::Settings => "settings".to_owned(),
                };
                if let Some(doc_id) = window.pane.tabs().active() {
                    active_doc_path = state
                        .workspace
                        .document_path(doc_id)
                        .map(|p| p.as_str().to_owned());
                    if let Some(doc) = state.workspace.document(doc_id) {
                        active_doc_dirty = doc.is_dirty();
                        if let Some(pid) = window.active_pane_id(doc_id)
                            && let Some(pane) = doc.pane(pid)
                        {
                            projection = Some(match pane.projection() {
                                pica_editor::ProjectionPolicy::LiveWysiwyg => "live",
                                pica_editor::ProjectionPolicy::RawSource => "raw",
                                pica_editor::ProjectionPolicy::Reading => "reading",
                            });
                        }
                    }
                }
                for id in window.pane.tabs().tabs() {
                    if let Some(path) = state.workspace.document_path(*id) {
                        let dirty = state
                            .workspace
                            .document(*id)
                            .is_some_and(pica_editor::DocumentSession::is_dirty);
                        open_tabs.push(serde_json::json!({
                            "path": path.as_str(),
                            "dirty": dirty,
                        }));
                    }
                }
            }
            let pending_proposals = state.workspace.mcp().proposals().count();
            let inline_changes = state.app.inline_review.total_count();
            let write_mode = match state
                .windows
                .get(window_key)
                .map(|w| w.settings_panel.applied_settings().mcp.write_mode)
                .unwrap_or_default()
            {
                pica_settings::McpWriteMode::ReadOnly => "read-only",
                pica_settings::McpWriteMode::InlineReview => "inline-review",
                pica_settings::McpWriteMode::ReviewRequired => "review-required",
                pica_settings::McpWriteMode::AutoApply => "auto-apply",
            };
            let mut commands = vec![
                "ui_status",
                "ui_audit",
                "ui_reload_settings",
                "ui_changes_list",
                "ui_changes_keep",
                "ui_changes_revert",
                "ui_open",
                "ui_focus",
                "ui_save",
                "ui_close_tab",
                "ui_projection",
                "ui_proposal_list",
                "ui_proposal_show",
                "ui_proposal_accept",
                "ui_proposal_reject",
            ];
            commands.extend(state.workspace.mcp().available_commands());
            Ok(serde_json::json!({
                "live": true,
                "has_workspace": state.has_workspace,
                "workspace": active_root,
                "active_surface": active_surface,
                "active_document": active_doc_path,
                "active_document_dirty": active_doc_dirty,
                "projection": projection,
                "open_tabs": open_tabs,
                "inline_changes": inline_changes,
                "pending_proposals": pending_proposals,
                "write_mode": write_mode,
                "commands": commands,
            }))
        }
        "ui_open" => {
            let raw_path = args
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    (
                        "invalid_argument".to_owned(),
                        "ui_open requires a string `path` argument".to_owned(),
                    )
                })?;
            let path = Path::new(raw_path);
            if path.is_absolute() {
                open_recent_path(state, window_key, path, tx);
            } else if state.has_workspace {
                open_workspace_path(state, window_key, raw_path, false, tx)
                    .map_err(|err| ("open_failed".to_owned(), err.to_string()))?;
            } else if let Some(hint) = workspace_hint {
                open_recent_path(state, window_key, &hint.join(path), tx);
            } else {
                return Err((
                    "no_workspace".to_owned(),
                    "relative path requires an open workspace or --workspace".to_owned(),
                ));
            }
            tx.focus_window(window_key);
            let active_doc = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
                .and_then(|id| state.workspace.document_path(id))
                .map(|p| p.as_str().to_owned());
            Ok(serde_json::json!({
                "opened": raw_path,
                "workspace": state.has_workspace.then(|| state.workspace.root().display().to_string()),
                "active_document": active_doc,
            }))
        }
        "ui_focus" => {
            if let Some(rel) = args.get("path").and_then(serde_json::Value::as_str)
                && state.has_workspace
            {
                open_workspace_path(state, window_key, rel, false, tx)
                    .map_err(|err| ("open_failed".to_owned(), err.to_string()))?;
            }
            tx.focus_window(window_key);
            Ok(serde_json::json!({ "focused": true }))
        }
        "ui_save" => {
            let save_all = args
                .get("all")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let target_path = args.get("path").and_then(serde_json::Value::as_str);
            let doc_ids: Vec<DocumentId> = if save_all {
                state
                    .workspace
                    .open_documents()
                    .filter_map(|(id, _)| {
                        state
                            .workspace
                            .document(id)
                            .is_some_and(pica_editor::DocumentSession::is_dirty)
                            .then_some(id)
                    })
                    .collect()
            } else if let Some(rel) = target_path {
                let resolved = state
                    .workspace
                    .resolve(rel)
                    .map_err(|err| ("invalid_path".to_owned(), err.to_string()))?;
                let id = state.workspace.find_open(&resolved).ok_or_else(|| {
                    (
                        "not_open".to_owned(),
                        format!("document is not open: {rel}"),
                    )
                })?;
                vec![id]
            } else {
                let id = state
                    .windows
                    .get(window_key)
                    .and_then(|w| w.pane.tabs().active())
                    .ok_or_else(|| {
                        (
                            "no_document".to_owned(),
                            "no active document to save".to_owned(),
                        )
                    })?;
                vec![id]
            };
            let mut saved_paths = Vec::new();
            for id in doc_ids {
                state
                    .workspace
                    .save_document(id)
                    .map_err(|err| ("save_failed".to_owned(), err.to_string()))?;
                if let Some(path) = state.workspace.document_path(id) {
                    saved_paths.push(path.as_str().to_owned());
                }
            }
            for window in state.windows.values_mut() {
                window.sub.files_panel.sync_open_documents(&state.workspace);
            }
            Ok(serde_json::json!({ "saved": saved_paths }))
        }
        "ui_close_tab" => {
            let force = args
                .get("force")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let target_id = if let Some(rel) = args.get("path").and_then(serde_json::Value::as_str)
            {
                let resolved = state
                    .workspace
                    .resolve(rel)
                    .map_err(|err| ("invalid_path".to_owned(), err.to_string()))?;
                state.workspace.find_open(&resolved).ok_or_else(|| {
                    (
                        "not_open".to_owned(),
                        format!("document is not open: {rel}"),
                    )
                })?
            } else {
                state
                    .windows
                    .get(window_key)
                    .and_then(|w| w.pane.tabs().active())
                    .ok_or_else(|| {
                        (
                            "no_document".to_owned(),
                            "no active document tab to close".to_owned(),
                        )
                    })?
            };
            let dirty = state
                .workspace
                .document(target_id)
                .is_some_and(pica_editor::DocumentSession::is_dirty);
            if dirty && !force {
                return Err((
                    "unsaved_changes".to_owned(),
                    "document has unsaved changes; pass force=true or save first".to_owned(),
                ));
            }
            close_document_cleanly(state, window_key, target_id, force);
            for window in state.windows.values_mut() {
                window.sub.files_panel.sync_open_documents(&state.workspace);
            }
            Ok(serde_json::json!({ "closed": true }))
        }
        "ui_projection" => {
            let requested = args
                .get("mode")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("toggle");
            let doc_id = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
                .ok_or_else(|| ("no_document".to_owned(), "no active document".to_owned()))?;
            let pane_id = state
                .windows
                .get(window_key)
                .and_then(|w| w.active_pane_id(doc_id))
                .ok_or_else(|| {
                    (
                        "no_pane".to_owned(),
                        "active document has no pane".to_owned(),
                    )
                })?;
            let next_policy = {
                let doc = state.workspace.document_mut(doc_id).ok_or_else(|| {
                    (
                        "no_document".to_owned(),
                        "active document missing".to_owned(),
                    )
                })?;
                let pane = doc.pane_mut(pane_id).ok_or_else(|| {
                    (
                        "no_pane".to_owned(),
                        "active document has no pane".to_owned(),
                    )
                })?;
                let current = pane.projection();
                let target = match requested {
                    "live" => pica_editor::ProjectionPolicy::LiveWysiwyg,
                    "raw" | "source" => pica_editor::ProjectionPolicy::RawSource,
                    "reading" | "readonly" | "read_only" | "lock" => {
                        pica_editor::ProjectionPolicy::Reading
                    }
                    "toggle" => match current {
                        pica_editor::ProjectionPolicy::LiveWysiwyg => {
                            pica_editor::ProjectionPolicy::RawSource
                        }
                        pica_editor::ProjectionPolicy::RawSource => {
                            pica_editor::ProjectionPolicy::Reading
                        }
                        pica_editor::ProjectionPolicy::Reading => {
                            pica_editor::ProjectionPolicy::LiveWysiwyg
                        }
                    },
                    other => {
                        return Err((
                            "invalid_argument".to_owned(),
                            format!(
                                "unknown projection mode `{other}` (expected live, raw, reading, or toggle)"
                            ),
                        ));
                    }
                };
                pane.set_projection(target);
                target
            };
            if let Some(window) = state.windows.get_mut(window_key) {
                window.snapshot_cache.borrow_mut().clear();
            }
            let label = match next_policy {
                pica_editor::ProjectionPolicy::LiveWysiwyg => "live",
                pica_editor::ProjectionPolicy::RawSource => "raw",
                pica_editor::ProjectionPolicy::Reading => "reading",
            };
            Ok(serde_json::json!({ "projection": label }))
        }
        "ui_reload_settings" => {
            {
                let mut session = state.settings_session().borrow_mut();
                if session.has_disk_path() {
                    session
                        .reload_from_disk()
                        .map_err(|err| ("settings_reload_failed".to_owned(), err.to_string()))?;
                } else if let Some(raw_toml) = args
                    .get("settings_toml")
                    .and_then(serde_json::Value::as_str)
                {
                    let parsed = pica_settings::Settings::from_toml(raw_toml)
                        .map_err(|err| ("invalid_settings".to_owned(), err.to_string()))?;
                    session
                        .apply_external_settings(parsed)
                        .map_err(|err| ("settings_reload_failed".to_owned(), err.to_string()))?;
                }
            }
            let applied = state.settings_session().borrow().applied().clone();
            let sans = applied.typography.font_family.as_deref().unwrap_or("Inter");
            let mono = applied
                .typography
                .mono_font_family
                .as_deref()
                .unwrap_or("ui-monospace");
            let desired_fonts = (sans.to_owned(), mono.to_owned());
            if (state.app.last_font_families.is_some() || sans != "Inter" || mono != "ui-monospace")
                && state.app.last_font_families.as_ref() != Some(&desired_fonts)
            {
                tx.set_font_families(sans, mono);
                state.app.last_font_families = Some(desired_fonts);
            }
            for window in state.windows.values_mut() {
                window.settings_panel.sync_from_session();
                window.snapshot_cache.borrow_mut().clear();
                window.sub.last_theme_key = None;
                window.sub.theme_epoch = window.sub.theme_epoch.saturating_add(1);
                state.app.islands.sync_theme_epoch(window.sub.theme_epoch);
            }
            let theme_name = match applied.appearance.theme {
                pica_settings::ThemeSetting::System => "system",
                pica_settings::ThemeSetting::Light => "light",
                pica_settings::ThemeSetting::Dark => "dark",
            };
            Ok(serde_json::json!({
                "reloaded": true,
                "theme": theme_name,
                "accent": applied.appearance.accent.slug(),
                "font_size": applied.typography.font_size,
                "line_height": applied.typography.line_height,
                "font_family": applied.typography.font_family,
                "mono_font_family": applied.typography.mono_font_family,
                "styles_customized": !applied.styles.is_empty(),
            }))
        }
        "ui_audit" => {
            let applied = state.settings_session().borrow().applied().clone();
            let window = state.windows.get(window_key);
            let sys_dark = window.is_some_and(|w| w.last_system_dark.get());
            let dark = crate::settings::resolved_dark(applied.appearance.theme, sys_dark);
            let theme = crate::settings_host::theme_for_settings(&applied, sys_dark);
            let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
                theme,
                &applied.typography,
                &applied.styles,
            );
            let mut violations = Vec::new();
            for (name, block) in [
                ("paragraph", sheet.paragraph),
                ("h1", sheet.h1),
                ("h2", sheet.h2),
                ("h3", sheet.h3),
                ("h4", sheet.h4),
                ("quote", sheet.quote),
                ("code_block", sheet.code_block),
                ("table", sheet.table),
                ("math_block", sheet.math_block),
            ] {
                if !block.font.size.is_finite() || block.font.size <= 0.0 {
                    violations.push(format!(
                        "{name}: non-positive font size {}",
                        block.font.size
                    ));
                }
                if !block.font.line_px().is_finite() || block.font.line_px() < block.font.size + 2.0
                {
                    violations.push(format!(
                        "{name}: line_px {} too tight for font size {}",
                        block.font.line_px(),
                        block.font.size
                    ));
                }
                if block.margin_top < 0.0
                    || block.margin_bottom < 0.0
                    || block.padding_x < 0.0
                    || block.padding_y < 0.0
                    || block.border_left < 0.0
                    || block.border_bottom < 0.0
                    || block.radius < 0.0
                {
                    violations.push(format!("{name}: negative box geometry metric"));
                }
            }
            if sheet.h1.font.size < sheet.h2.font.size
                || sheet.h2.font.size < sheet.h3.font.size
                || sheet.h3.font.size < sheet.h4.font.size
            {
                violations.push(format!(
                    "heading hierarchy non-monotonic: h1={} h2={} h3={} h4={}",
                    sheet.h1.font.size, sheet.h2.font.size, sheet.h3.font.size, sheet.h4.font.size
                ));
            }
            let body_lh = sheet.paragraph.font.line_px();
            for (name, inline) in [
                ("strong", sheet.strong),
                ("emphasis", sheet.emphasis),
                ("inline_code", sheet.inline_code),
                ("link", sheet.link),
                ("strikethrough", sheet.strikethrough),
            ] {
                if !inline.font_scale.is_finite() || inline.font_scale <= 0.0 {
                    violations.push(format!("{name}: invalid font_scale {}", inline.font_scale));
                }
                let r = inline.safe_radius(body_lh);
                if !r.is_finite() || r < 0.0 || r > body_lh * 0.45 + 0.01 {
                    violations.push(format!("{name}: unsafe inline radius {r}"));
                }
            }

            let mut active_surface = "document".to_owned();
            let mut active_doc_path = None;
            let mut projection = None;
            let mut doc_blocks = 0_usize;
            let mut doc_bytes = 0_usize;
            let mut doc_dirty = false;
            let mut open_tabs = 0_usize;
            let mut pane_slots = 0_usize;
            let mut viewport_width = 0.0_f32;
            let mut viewport_height = 0.0_f32;
            let mut sidebar_width = 0.0_f32;
            let mut sidebar_collapsed = false;
            let mut theme_epoch = 0_u64;
            let mut problems_count = 0_usize;
            if let Some(w) = window {
                active_surface = match &w.sub.active_surface {
                    ActiveSurface::Document => "document".to_owned(),
                    ActiveSurface::FolderBrowser => "folders".to_owned(),
                    ActiveSurface::Pdf(p) => format!("pdf:{p}"),
                    ActiveSurface::Resource(p) => format!("resource:{p}"),
                    ActiveSurface::Problems => "problems".to_owned(),
                    ActiveSurface::Review => "review".to_owned(),
                    ActiveSurface::Settings => "settings".to_owned(),
                };
                open_tabs = w.pane.tabs().tabs().len();
                pane_slots = w.sub.dock.pane_count();
                viewport_width = w.sub.viewport_width;
                viewport_height = w.editor_scroll_rect.map_or(0.0, |r| r[3]);
                sidebar_width = w.sub.sidebar_width;
                sidebar_collapsed = w.sub.sidebar_collapsed;
                theme_epoch = w.sub.theme_epoch;
                problems_count = w.sub.problems.counts().total;
                if let Some(doc_id) = w.pane.tabs().active() {
                    active_doc_path = state
                        .workspace
                        .document_path(doc_id)
                        .map(|p| p.as_str().to_owned());
                    if let Some(doc) = state.workspace.document(doc_id) {
                        doc_blocks = doc.syntax().top_level_count();
                        doc_bytes = doc.text().len();
                        doc_dirty = doc.is_dirty();
                        if let Some(pid) = w.active_pane_id(doc_id)
                            && let Some(pane) = doc.pane(pid)
                        {
                            projection = Some(match pane.projection() {
                                pica_editor::ProjectionPolicy::LiveWysiwyg => "live",
                                pica_editor::ProjectionPolicy::RawSource => "raw",
                                pica_editor::ProjectionPolicy::Reading => "reading",
                            });
                        }
                    }
                }
            }
            let theme_name = match applied.appearance.theme {
                pica_settings::ThemeSetting::System => "system",
                pica_settings::ThemeSetting::Light => "light",
                pica_settings::ThemeSetting::Dark => "dark",
            };
            Ok(serde_json::json!({
                "live": true,
                "has_workspace": state.has_workspace,
                "workspace": state.has_workspace.then(|| state.workspace.root().display().to_string()),
                "active_surface": active_surface,
                "active_document": active_doc_path,
                "projection": projection,
                "viewport": {
                    "width": viewport_width,
                    "height": viewport_height,
                    "sidebar_width": sidebar_width,
                    "sidebar_collapsed": sidebar_collapsed,
                },
                "appearance": {
                    "theme": theme_name,
                    "dark": dark,
                    "accent": applied.appearance.accent.slug(),
                },
                "typography": {
                    "font_size": applied.typography.font_size,
                    "line_height": applied.typography.line_height,
                    "paragraph_spacing": applied.typography.paragraph_spacing,
                    "leaf_spacing": applied.typography.leaf_spacing,
                    "letter_spacing": applied.typography.letter_spacing,
                    "font_family": applied.typography.font_family,
                    "mono_font_family": applied.typography.mono_font_family,
                },
                "stylesheet": {
                    "body_size": sheet.paragraph.font.size,
                    "body_line_px": sheet.paragraph.font.line_px(),
                    "h1_size": sheet.h1.font.size,
                    "h1_line_px": sheet.h1.font.line_px(),
                    "h2_size": sheet.h2.font.size,
                    "h2_line_px": sheet.h2.font.line_px(),
                    "h3_size": sheet.h3.font.size,
                    "h3_line_px": sheet.h3.font.line_px(),
                    "styles_customized": !applied.styles.is_empty(),
                    "invariants_ok": violations.is_empty(),
                    "invariant_violations": violations,
                },
                "document": {
                    "blocks": doc_blocks,
                    "bytes": doc_bytes,
                    "dirty": doc_dirty,
                    "open_tabs": open_tabs,
                    "pane_slots": pane_slots,
                },
                "islands": {
                    "math_epoch": state.app.islands.math.ready_epoch(),
                    "highlight_epoch": state.app.islands.highlight.ready_epoch(),
                    "theme_epoch": theme_epoch,
                    "problems_count": problems_count,
                    "inline_changes": state.app.inline_review.total_count(),
                    "pending_proposals": state.workspace.mcp().proposals().count(),
                },
            }))
        }
        "ui_changes_list" => {
            let active_doc = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active());
            let summary = state
                .app
                .inline_review
                .summary(&state.workspace, active_doc);
            let hunks: Vec<_> = state
                .app
                .inline_review
                .all_snapshots(&state.workspace)
                .into_iter()
                .map(|h| {
                    serde_json::json!({
                        "id": h.id,
                        "path": h.path.as_str(),
                        "client": h.client,
                        "start": h.range.start.get(),
                        "end": h.range.end.get(),
                        "before": h.before_text,
                        "after": h.after_text,
                        "unsaved_in_memory": h.unsaved_in_memory,
                    })
                })
                .collect();
            let files: Vec<_> = summary
                .files
                .iter()
                .map(|(_, path, count)| {
                    serde_json::json!({
                        "path": path.as_str(),
                        "count": count,
                    })
                })
                .collect();
            Ok(serde_json::json!({
                "total_hunks": summary.total_hunks,
                "total_files": summary.total_files,
                "clients": summary.clients,
                "files": files,
                "hunks": hunks,
            }))
        }
        "ui_changes_keep" => {
            let kept = if let Some(id) = args.get("id").and_then(serde_json::Value::as_u64) {
                usize::from(inline_review_keep_hunks(state, &[id]) > 0)
            } else if let Some(rel) = args.get("path").and_then(serde_json::Value::as_str) {
                let resolved = state
                    .workspace
                    .resolve(rel)
                    .map_err(|err| ("invalid_path".to_owned(), err.to_string()))?;
                let doc_id = state.workspace.find_open(&resolved).ok_or_else(|| {
                    (
                        "not_open".to_owned(),
                        format!("document is not open: {rel}"),
                    )
                })?;
                inline_review_keep_file(state, doc_id)
            } else {
                inline_review_keep_all(state)
            };
            Ok(serde_json::json!({
                "kept": kept,
                "remaining": state.app.inline_review.total_count(),
            }))
        }
        "ui_changes_revert" => {
            let reverted = if let Some(id) = args.get("id").and_then(serde_json::Value::as_u64) {
                inline_review_revert_hunks(state, &[id])
                    .map_err(|err| ("revert_failed".to_owned(), err))?
            } else if let Some(rel) = args.get("path").and_then(serde_json::Value::as_str) {
                let resolved = state
                    .workspace
                    .resolve(rel)
                    .map_err(|err| ("invalid_path".to_owned(), err.to_string()))?;
                let doc_id = state.workspace.find_open(&resolved).ok_or_else(|| {
                    (
                        "not_open".to_owned(),
                        format!("document is not open: {rel}"),
                    )
                })?;
                inline_review_revert_file(state, doc_id)
                    .map_err(|err| ("revert_failed".to_owned(), err))?
            } else {
                inline_review_revert_all(state).map_err(|err| ("revert_failed".to_owned(), err))?
            };
            Ok(serde_json::json!({
                "reverted": reverted,
                "remaining": state.app.inline_review.total_count(),
            }))
        }
        "ui_proposal_list" => {
            let manifests = state.workspace.mcp_mut().review_manifests();
            let items: Vec<_> = manifests.iter().map(serialize_manifest).collect();
            Ok(serde_json::json!({
                "count": items.len(),
                "proposals": items,
            }))
        }
        "ui_proposal_show" => {
            let id = args
                .get("id")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    (
                        "invalid_argument".to_owned(),
                        "ui_proposal_show requires numeric `id`".to_owned(),
                    )
                })?;
            let cursor = args.get("cursor").and_then(serde_json::Value::as_str);
            let page = state
                .workspace
                .mcp_mut()
                .review_preview_page(ProposalId::new(id), cursor)
                .map_err(|err| ("proposal_error".to_owned(), err.to_string()))?;
            let hunks: Vec<_> = page
                .hunks
                .iter()
                .map(|h| {
                    serde_json::json!({
                        "edit_index": h.edit_index,
                        "path": h.path,
                        "start": h.start.get(),
                        "before": h.before,
                        "after": h.after,
                        "before_complete": h.before_complete,
                        "after_complete": h.after_complete,
                    })
                })
                .collect();
            Ok(serde_json::json!({
                "manifest": serialize_manifest(&page.manifest),
                "hunks": hunks,
                "next_cursor": page.next_cursor,
            }))
        }
        "ui_proposal_accept" => {
            let id = args
                .get("id")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    (
                        "invalid_argument".to_owned(),
                        "ui_proposal_accept requires numeric `id`".to_owned(),
                    )
                })?;
            let proposal_id = ProposalId::new(id);
            let plan_hash = match args.get("plan_hash").and_then(serde_json::Value::as_str) {
                Some(h) => h.to_owned(),
                None => state
                    .workspace
                    .mcp_mut()
                    .review_manifests()
                    .into_iter()
                    .find(|m| m.id == proposal_id)
                    .map(|m| m.plan_hash)
                    .ok_or_else(|| ("not_found".to_owned(), format!("proposal {id} not found")))?,
            };
            let outcome = state
                .workspace
                .mcp_mut()
                .accept_proposal(proposal_id, &plan_hash)
                .map_err(|err| ("proposal_error".to_owned(), err.to_string()))?;
            drain_live_workspace_effects(state, window_key, tx);
            Ok(serde_json::json!({
                "accepted": id,
                "outcome": serialize_proposal_outcome(&outcome),
            }))
        }
        "ui_proposal_reject" => {
            let id = args
                .get("id")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    (
                        "invalid_argument".to_owned(),
                        "ui_proposal_reject requires numeric `id`".to_owned(),
                    )
                })?;
            state
                .workspace
                .mcp_mut()
                .reject_proposal(ProposalId::new(id))
                .map_err(|err| ("proposal_error".to_owned(), err.to_string()))?;
            drain_live_workspace_effects(state, window_key, tx);
            Ok(serde_json::json!({ "rejected": id }))
        }
        other => {
            sync_live_editor_context(state, window_key);
            let mode_override = match mode {
                Some(raw) => Some(parse_write_mode_override(raw).ok_or_else(|| {
                    (
                        "invalid_mode".to_owned(),
                        format!(
                            "unknown write mode `{raw}` (expected read-only, inline-review, review-required, or auto-apply)"
                        ),
                    )
                })?),
                None => None,
            };
            let caller = client.unwrap_or("pica-cli");
            let outcome =
                state
                    .workspace
                    .mcp_mut()
                    .execute_command(caller, other, args, mode_override);
            drain_live_workspace_effects(state, window_key, tx);
            outcome.map_err(|failure| (failure.code.as_str().to_owned(), failure.message))
        }
    }
}

fn sync_windows_after_inline_review(state: &mut WorkbenchState, touched: &[DocumentId]) {
    let save_errors = state.app.inline_review.take_save_errors();
    for window in state.windows.values_mut() {
        window.snapshot_cache.borrow_mut().clear();
        window.sub.files_panel.sync_open_documents(&state.workspace);
        window.sub.problems.recompute_active_rows(&state.workspace);
        for &doc_id in touched {
            window
                .sub
                .problems
                .notify_document_changed(Some(doc_id), &state.workspace);
        }
        for (doc_id, err) in &save_errors {
            let path_str = state
                .workspace
                .document_path(*doc_id)
                .map(|p| p.as_str().to_owned());
            if matches!(err, pica_workspace::WorkspaceError::DiskChanged { .. }) {
                window.sub.autosave.mark_conflict(*doc_id);
            }
            window
                .sub
                .notifications
                .show_document(pica_workbench::notices::NoticeDraft {
                    document: Some(*doc_id),
                    kind: pica_workbench::notices::NoticeKind::Save,
                    severity: pica_workbench::notices::NoticeSeverity::Error,
                    path: path_str,
                    summary: crate::i18n::tr("save_state.failed"),
                    detail: err.to_string(),
                });
        }
    }
}

/// Keeps one or more inline Agent hunks by ID, persisting approved edits when a
/// document has no remaining unconfirmed hunks.
pub(crate) fn inline_review_keep_hunks(state: &mut WorkbenchState, ids: &[u64]) -> usize {
    let mut kept = 0_usize;
    let mut touched = Vec::new();
    for &id in ids {
        if let Some(doc_id) = state.app.inline_review.keep_hunk(&mut state.workspace, id) {
            kept += 1;
            if !touched.contains(&doc_id) {
                touched.push(doc_id);
            }
        }
    }
    if kept > 0 {
        sync_windows_after_inline_review(state, &touched);
    }
    kept
}

/// Reverts one or more inline Agent hunks by ID in reverse chronological order.
pub(crate) fn inline_review_revert_hunks(
    state: &mut WorkbenchState,
    ids: &[u64],
) -> Result<usize, String> {
    let mut sorted = ids.to_vec();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    let mut reverted = 0_usize;
    let mut touched = Vec::new();
    for id in sorted {
        let ts = state.next_timestamp();
        if let Some(doc_id) = state
            .app
            .inline_review
            .revert_hunk(&mut state.workspace, id, ts)?
        {
            reverted += 1;
            if !touched.contains(&doc_id) {
                touched.push(doc_id);
            }
        }
    }
    if reverted > 0 {
        sync_windows_after_inline_review(state, &touched);
    }
    Ok(reverted)
}

/// Keeps all inline Agent hunks in `doc_id`.
pub(crate) fn inline_review_keep_file(state: &mut WorkbenchState, doc_id: DocumentId) -> usize {
    let kept = state
        .app
        .inline_review
        .keep_file(&mut state.workspace, doc_id);
    if kept > 0 {
        sync_windows_after_inline_review(state, &[doc_id]);
    }
    kept
}

/// Reverts all inline Agent hunks in `doc_id`.
pub(crate) fn inline_review_revert_file(
    state: &mut WorkbenchState,
    doc_id: DocumentId,
) -> Result<usize, String> {
    let ts = state.next_timestamp();
    let reverted = state
        .app
        .inline_review
        .revert_file(&mut state.workspace, doc_id, ts)?;
    if reverted > 0 {
        sync_windows_after_inline_review(state, &[doc_id]);
    }
    Ok(reverted)
}

/// Keeps all pending inline Agent hunks across the entire workspace.
pub(crate) fn inline_review_keep_all(state: &mut WorkbenchState) -> usize {
    let docs: Vec<DocumentId> = state
        .app
        .inline_review
        .summary(&state.workspace, None)
        .files
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    let kept = state.app.inline_review.keep_all(&mut state.workspace);
    if kept > 0 {
        sync_windows_after_inline_review(state, &docs);
    }
    kept
}

/// Reverts all pending inline Agent hunks across the entire workspace in one action.
pub(crate) fn inline_review_revert_all(state: &mut WorkbenchState) -> Result<usize, String> {
    let docs: Vec<DocumentId> = state
        .app
        .inline_review
        .summary(&state.workspace, None)
        .files
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    let ts = state.next_timestamp();
    let reverted = state
        .app
        .inline_review
        .revert_all(&mut state.workspace, ts)?;
    if reverted > 0 {
        sync_windows_after_inline_review(state, &docs);
    }
    Ok(reverted)
}

/// Jumps to the next (`forward = true`) or previous pending inline Agent hunk,
/// opening its document tab when navigating across multiple edited files.
pub(crate) fn inline_review_navigate(
    state: &mut WorkbenchState,
    window_key: &str,
    forward: bool,
    tx: &mut Tx,
) -> bool {
    let active_doc = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active());
    let Some((hunk_id, _, path, offset)) =
        state
            .app
            .inline_review
            .navigate(&state.workspace, active_doc, forward)
    else {
        return false;
    };
    if open_workspace_path(state, window_key, path.as_str(), false, tx).is_ok() {
        state.route(window_key, |w| {
            w.select_buffer_range(offset..offset, false);
        });
        crate::view::scroll_to_hunk_center(state, window_key, Some(hunk_id), tx);
        true
    } else {
        false
    }
}

/// Switches the inline diff presentation mode (`Inline` / `Split` / `Clean`) and
/// centers the active changed hunk in the middle of the viewport so the user never
/// loses their place when toggling comparison layouts.
pub(crate) fn inline_review_set_mode_and_center(
    state: &mut WorkbenchState,
    window_key: &str,
    mode: crate::agent_inline_review::InlineDiffViewMode,
    tx: &mut Tx,
) {
    state.app.inline_review.set_view_mode(mode);
    let active_doc = state
        .windows
        .get(window_key)
        .and_then(|w| w.active_document_id());
    let Some(doc_id) = active_doc else {
        return;
    };
    if let Some((hunk_id, range)) = state
        .app
        .inline_review
        .active_hunk_in_doc(&state.workspace, doc_id)
    {
        state.route(window_key, |w| {
            let caret_in_hunk = w
                .workspace
                .document(doc_id)
                .and_then(|d| w.window.active_pane_id(doc_id).and_then(|pid| d.pane(pid)))
                .is_some_and(|p| {
                    let head = p.selections().primary().head;
                    head >= range.start && head <= range.end
                });
            if !caret_in_hunk {
                w.select_buffer_range(range.start..range.start, false);
            }
        });
        crate::view::scroll_to_hunk_center(state, window_key, Some(hunk_id), tx);
    }
}

/// Opens Settings directly to the Backup & Sync section (or Official Plugins
/// if the `backup_sync` official plugin is currently disabled).
pub(crate) fn open_backup_section(state: &mut WorkbenchState, window_key: &str, _tx: &mut Tx) {
    let Some(window) = state.windows.get_mut(window_key) else {
        return;
    };
    window.sub.notifications.set_open(false);
    window.sub.tasks.set_open(false);
    let enabled = window
        .settings_panel
        .draft()
        .plugins
        .enabled(plugin_ids::BACKUP_SYNC);
    if enabled {
        window
            .settings_panel
            .set_active_section(Some(crate::settings_sections::SettingsSection::Backup));
        window.sub.sync_panel.set_visible(true);
    } else {
        window
            .settings_panel
            .set_active_section(Some(crate::settings_sections::SettingsSection::Plugins));
    }
    window.settings_panel.set_open(true);
    window.sub.active_surface = ActiveSurface::Settings;
    window
        .sub
        .dock
        .open_singleton(crate::dock::PaneTab::Settings);
}

/// Opens Settings directly to the Usage & Workspace Statistics section and
/// kicks off a fresh background workspace scan.
pub(crate) fn open_statistics_section(state: &mut WorkbenchState, window_key: &str, _tx: &mut Tx) {
    state.app.usage_tracker.tick_activity(Instant::now(), true);
    let Some(window) = state.windows.get_mut(window_key) else {
        return;
    };
    window.sub.notifications.set_open(false);
    window.sub.tasks.set_open(false);
    window.sub.workspace_stats.refresh();
    let active_id = window.pane.tabs().active();
    let active_doc_name = active_id
        .and_then(|id| state.workspace.document_path(id))
        .map(|p| p.file_name().to_owned());
    let active_doc_stats = active_id.and_then(|id| {
        let doc = state.workspace.document(id)?;
        Some(
            window
                .sub
                .doc_word_stats
                .get_or_compute_rope(id, doc.revision(), doc.text()),
        )
    });
    let snap = state.app.usage_tracker.snapshot(
        window.sub.workspace_stats.latest().cloned(),
        window.sub.workspace_stats.is_scanning(),
        window.sub.workspace_stats.is_gc_running(),
        window.sub.workspace_stats.is_collect_running(),
        window.sub.workspace_stats.is_empty_clean_running(),
        window.sub.workspace_stats.collect_progress().cloned(),
        window.settings_panel.media_collect_keep_originals(),
        active_doc_name,
        active_doc_stats,
    );
    window.settings_panel.set_usage_insights(snap);
    window
        .settings_panel
        .set_active_section(Some(crate::settings_sections::SettingsSection::Statistics));
    window.settings_panel.set_open(true);
    window.sub.active_surface = ActiveSurface::Settings;
    window
        .sub
        .dock
        .open_singleton(crate::dock::PaneTab::Settings);
}

/// Starts off-thread scattered-media consolidation into `.pica-assets/{images,audio,video}/`,
/// snapshotting open editor buffers so their rewrites apply through undoable transactions.
pub(crate) fn start_media_collection(
    state: &mut WorkbenchState,
    window_key: &str,
    disposition: pica_workspace::CollectDisposition,
) {
    let open_docs: Vec<(WorkspacePath, String)> = state
        .workspace
        .open_documents()
        .filter_map(|(id, path)| {
            let doc = state.workspace.document(id)?;
            Some((path.clone(), doc.text().to_string()))
        })
        .collect();
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.workspace_stats.start_media_collect(
            pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
            open_docs,
            disposition,
        );
    }
}

fn media_collect_completion_toast(report: &pica_workspace::MediaCollectReport) -> ToastItem {
    if report.collected_files == 0
        && report.removed_empty_dirs == 0
        && report.cleaned_originals == 0
    {
        return ToastItem {
            severity: ToastSeverity::Info,
            title: crate::i18n::tr("media_vault.collect_toast_none"),
            description: None,
            action: None,
            duration_secs: None,
        };
    }
    let msg = if report.collected_files == 0 {
        crate::i18n::text(
            "media_vault.collect_toast_dirs_only",
            &[
                ("dirs".to_owned(), report.removed_empty_dirs.to_string()),
                ("files".to_owned(), report.cleaned_originals.to_string()),
            ],
            &format!(
                "Cleaned {} legacy media folders ({} leftover files moved to Trash).",
                report.removed_empty_dirs, report.cleaned_originals,
            ),
        )
    } else {
        crate::i18n::text(
            "media_vault.collect_toast_done",
            &[
                ("files".to_owned(), report.collected_files.to_string()),
                ("dedup".to_owned(), report.deduplicated_files.to_string()),
                ("notes".to_owned(), report.rewritten_notes.to_string()),
                ("links".to_owned(), report.rewritten_links.to_string()),
            ],
            &format!(
                "Consolidated {} media files ({} deduplicated) and rewrote {} links across {} notes.",
                report.collected_files,
                report.deduplicated_files,
                report.rewritten_links,
                report.rewritten_notes,
            ),
        )
    };
    let description = if report.warnings.is_empty() {
        None
    } else {
        Some(report.warnings.join(" · "))
    };
    ToastItem {
        severity: if report.warnings.is_empty() {
            ToastSeverity::Success
        } else {
            ToastSeverity::Warning
        },
        title: msg,
        description,
        action: None,
        duration_secs: None,
    }
}

/// Opens the Local History Timeline & Three-View Editorial Diff modal for the active document.
pub(crate) fn open_local_history_dialog(
    state: &mut WorkbenchState,
    window_key: &str,
    _tx: &mut Tx,
) {
    let Some(doc_id) = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
    else {
        return;
    };
    let Some(rel_path) = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.as_str().to_owned())
    else {
        return;
    };
    let Some(live_text) = state
        .workspace
        .document(doc_id)
        .map(|d| d.text().to_string())
    else {
        return;
    };
    if let Some(window) = state.windows.get_mut(window_key) {
        window
            .sub
            .local_history
            .ensure_baseline(&rel_path, &live_text);
        let snaps = window.sub.local_history.snapshots(&rel_path);
        // When the newest snapshot matches the current buffer and an older
        // version exists, pre-select the previous snapshot so the writer
        // immediately sees the diff instead of an empty "no changes" stage.
        let initial_id = if snaps.len() >= 2 && snaps[0].content == live_text {
            Some(snaps[1].id)
        } else {
            snaps.first().map(|s| s.id)
        };
        window.sub.history_ui.selected_id = initial_id;
        window.sub.history_ui.open = true;
    }
}

/// Handles user actions inside the Local History Timeline modal.
pub(crate) fn handle_history_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: crate::local_history::HistoryAction,
    tx: &mut Tx,
) {
    use crate::local_history::{HistoryAction, HistoryReason, commit_restore};

    match action {
        HistoryAction::Close => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.history_ui.open = false;
            }
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        HistoryAction::Select(id) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.history_ui.selected_id = Some(id);
            }
        }
        HistoryAction::SetMode(mode) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.history_ui.diff_mode = mode;
            }
        }
        HistoryAction::SaveManualSnapshot => {
            let Some(doc_id) = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
            else {
                return;
            };
            let Some(rel_path) = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned())
            else {
                return;
            };
            let Some(content) = state
                .workspace
                .document(doc_id)
                .map(|d| d.text().to_string())
            else {
                return;
            };
            if let Some(w) = state.windows.get_mut(window_key)
                && let Some(id) =
                    w.sub
                        .local_history
                        .record(&rel_path, &content, HistoryReason::Manual)
            {
                w.sub.history_ui.selected_id = Some(id);
            }
        }
        HistoryAction::RestoreHunk { live_range, before } => {
            let Some((doc_id, pane_id, read_only)) = state.windows.get(window_key).and_then(|w| {
                let doc_id = w.active_document_id()?;
                let pane_id = w.active_pane_id(doc_id);
                let ro = state
                    .workspace
                    .document(doc_id)
                    .and_then(|d| pane_id.and_then(|p| d.pane(p)))
                    .is_some_and(|p| p.projection() == pica_editor::ProjectionPolicy::Reading);
                Some((doc_id, pane_id, ro))
            }) else {
                return;
            };
            if read_only {
                return;
            }
            if let (Some(rel_path), Some(current_text)) = (
                state
                    .workspace
                    .document_path(doc_id)
                    .map(|p| p.as_str().to_owned()),
                state
                    .workspace
                    .document(doc_id)
                    .map(|d| d.text().to_string()),
            ) && let Some(w) = state.windows.get_mut(window_key)
            {
                let _ = w.sub.local_history.record(
                    &rel_path,
                    &current_text,
                    HistoryReason::BeforeRestore,
                );
            }
            let committed = state
                .workspace
                .document_mut(doc_id)
                .is_some_and(|doc| commit_restore(doc, pane_id, live_range, &before));
            if committed {
                sync_windows_after_inline_review(state, &[doc_id]);
            }
        }
        HistoryAction::RestoreFull(snap_id) => {
            let Some((doc_id, pane_id, read_only)) = state.windows.get(window_key).and_then(|w| {
                let doc_id = w.active_document_id()?;
                let pane_id = w.active_pane_id(doc_id);
                let ro = state
                    .workspace
                    .document(doc_id)
                    .and_then(|d| pane_id.and_then(|p| d.pane(p)))
                    .is_some_and(|p| p.projection() == pica_editor::ProjectionPolicy::Reading);
                Some((doc_id, pane_id, ro))
            }) else {
                return;
            };
            if read_only {
                return;
            }
            let Some(rel_path) = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned())
            else {
                return;
            };
            let Some(snap_content) = state
                .windows
                .get(window_key)
                .and_then(|w| w.sub.local_history.find(&rel_path, snap_id))
                .map(|s| s.content.clone())
            else {
                return;
            };
            if let Some(current_text) = state
                .workspace
                .document(doc_id)
                .map(|d| d.text().to_string())
                && let Some(w) = state.windows.get_mut(window_key)
            {
                let _ = w.sub.local_history.record(
                    &rel_path,
                    &current_text,
                    HistoryReason::BeforeRestore,
                );
            }
            let committed = state.workspace.document_mut(doc_id).is_some_and(|doc| {
                let end = doc.text().end().get();
                commit_restore(doc, pane_id, 0..end, &snap_content)
            });
            if committed {
                sync_windows_after_inline_review(state, &[doc_id]);
            }
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.history_ui.open = false;
            }
            tx.focus(crate::view::EDITOR_KEY, false);
        }
    }
}
