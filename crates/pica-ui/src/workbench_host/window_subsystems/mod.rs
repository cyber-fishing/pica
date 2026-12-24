//! Per-window workbench subsystems struct owned inside [`crate::state::WindowState`].

mod lifecycle;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Instant;

use pica_editor::PaneId;
use pica_markdown::{CustomSyntaxRuleSet, GlossaryEntry};
use pica_settings::{SessionState, WindowFrame};
use pica_workbench::tasks::{TaskKind, TaskToken};
use pica_workspace::{DocumentId, GlossaryRecord, RecoveryEntry, WorkspacePath};
use rune::Waker;

use super::{
    ActiveSurface, CodeLanguagePopover, EmptyStageNote, LocationSiblingPopover,
    MoveToWorkspaceModal, PendingTabRestore, PreparedSessionRestore, SavedDocScroll,
    SiblingTitlesPayload, SidebarTab, TabContextMenuState, UnsavedPrompt, WindowSessionMode,
    pending_open,
};
use crate::agent_inline_review::CollisionUiState;
use crate::artifact_panel::ArtifactPanelState;
use crate::async_slot::{TaskSlot, WakerSlot};
use crate::comments_panel::CommentsPanelState;
use crate::comparison::ComparisonDialog;
use crate::definitions::DefinitionPopover;
use crate::dock::{PaneSlotId, PaneTab, ReturnOrigin, WindowDock};
use crate::editor_decorations::{AgentDecorationStore, QuickFixPopover};
use crate::export_panel::ExportPanel;
use crate::feishu_panel::FeishuHostState;
use crate::files_panel::FilesPanel;
use crate::folders::FolderBrowserState;
use crate::glossary_panel::GlossaryBrowserState;
use crate::inbox_panel::InboxPanel;
use crate::local_history::{LocalHistoryStore, LocalHistoryUiState};
use crate::media_import::MediaImportHost;
use crate::pdf_viewer::PdfTabState;
use crate::persistence::{
    AutosaveController, RecoveryController, SessionPersistence, StagedOpenHost,
};
use crate::plugin_approval_ui::PluginApprovalModalState;
use crate::plugin_runtime::ExternalPluginRuntime;
use crate::problems::ProblemsState;
use crate::publish_panel::{PublishSidebarState, PublishWizardState};
use crate::quick_open::QuickOpen;
use crate::resource_viewer::ResourceTabState;
use crate::review::ReviewState;
use crate::rich_islands::media::{MediaRequest, MediaViewports};
use crate::rich_islands::mermaid::MermaidZoomMap;
use crate::rich_islands::table::TableMenuState;
use crate::sidecar_host::SidecarHost;
use crate::site_export::SiteExportFlow;
use crate::site_visibility::SiteVisibilityDialog;
use crate::spell_host::SpellHost;
use crate::status_chrome::{FeishuSyncBadge, NotificationCenterHost, TaskCenterHost, ToastHost};
use crate::sync_panel::SyncPanelState;
use crate::usage_stats::{DocWordStatsCache, WorkspaceStatsHost};

/// Off-thread workspace glossary and custom syntax reload payload.
pub(crate) type GlossaryLoadOutcome = (
    (Vec<GlossaryEntry>, Vec<GlossaryRecord>),
    CustomSyntaxRuleSet,
);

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
    /// Lightweight virtualized Quick Note Inbox sidebar list.
    pub(crate) inbox_panel: InboxPanel,
    /// Whether the Quick Note Inbox sidebar is collapsed.
    pub(crate) inbox_sidebar_collapsed: bool,
    /// Current logical width of the Quick Note Inbox sidebar.
    pub(crate) inbox_sidebar_width: f32,
    /// Gallery / List Folder Browser.
    pub(crate) folder_browser: FolderBrowserState,
    /// Open read-only virtualized PDF tabs keyed by `(pane_slot, workspace_path)` so split
    /// panes keep independent viewport, page, zoom, Find, scroll, and visibility state.
    pub(crate) pdf_tabs: BTreeMap<(PaneSlotId, WorkspacePath), PdfTabState>,
    /// Open read-only image / audio / video / binary resource tabs keyed by `(pane_slot, path)`
    /// so split panes keep independent viewport, zoom, visibility, and playback state (#549).
    pub(crate) resource_tabs: BTreeMap<(PaneSlotId, WorkspacePath), ResourceTabState>,
    /// Workspace Problems & QuickFix page.
    pub(crate) problems: ProblemsState,
    /// Agent Review Center page.
    pub(crate) review: ReviewState,
    /// `#425` Artifact revision history, diff & restore panel.
    pub(crate) artifacts: ArtifactPanelState,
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
    /// Offline & OS-native spellcheck / grammar host and anchored QuickFix popover.
    pub(crate) spell: SpellHost,
    /// Active anchored footnote / glossary term popover in the editor, if any.
    pub(crate) definition_popover: Option<DefinitionPopover>,
    /// Workspace-scoped human local history snapshots (deduplicated open/save/manual).
    pub(crate) local_history: LocalHistoryStore,
    /// Transient modal state for the Local History Timeline & Three-View Diff overlay.
    pub(crate) history_ui: LocalHistoryUiState,
    /// Bounded counters for the active note, its selection and recently used tabs.
    pub(crate) doc_word_stats: DocWordStatsCache,
    /// Rune clock of the last media scan, shared with the deferred wake deadline.
    pub(crate) last_media_sync_at: Option<f64>,
    /// Non-blocking background workspace corpus, media, and disk-size scanner.
    pub(crate) workspace_stats: WorkspaceStatsHost,
    /// True once the user explicitly dismissed the scattered-media consolidation suggestion banner.
    pub(crate) scattered_media_banner_dismissed: bool,
    /// Only explicit metadata disclosures expand, independently in split panes.
    pub(crate) expanded_frontmatter: BTreeSet<(DocumentId, PaneId)>,
    /// Document glossary blocks (`(DocumentId, block_index)`) currently expanded in Live/Reading view.
    pub(crate) expanded_glossary_blocks: BTreeSet<(DocumentId, usize)>,
    /// Cached workspace + global glossary entries loaded from `.pica-glossary/` & `.pica-glossary.md`.
    pub(crate) workspace_glossary: Vec<GlossaryEntry>,
    /// Cached workspace-local custom syntax rules parsed from `.pica-syntax.toml`.
    pub(crate) workspace_custom_syntax: CustomSyntaxRuleSet,
    /// Custom collapsible blocks (`(DocumentId, start_block_index)`) whose fold state was toggled by the user.
    pub(crate) toggled_custom_blocks: BTreeSet<(DocumentId, usize)>,
    /// Collapsible callout blocks (`(DocumentId, block_index)`) whose fold state (`[!TYPE]-`/`+`) was toggled by the user.
    pub(crate) toggled_callouts: BTreeSet<(DocumentId, usize)>,
    /// Collapsible HTML `<details>` blocks (`(DocumentId, start_block_index)`) whose fold state was toggled by the user.
    pub(crate) toggled_details_blocks: BTreeSet<(DocumentId, usize)>,
    /// Collapsible heading sections (`(DocumentId, heading_block_index)`) toggled ephemerally (non-workspace / fallback).
    pub(crate) toggled_heading_sections: BTreeSet<(DocumentId, usize)>,
    /// Ephemeral per-document line bookmarks used when `.pica-meta` sidecar is disabled (Single-File / Quick Note / isolated runs).
    pub(crate) ephemeral_bookmarks: BTreeMap<DocumentId, Vec<pica_workspace::BookmarkRecord>>,
    /// Most recently added or jumped-to bookmark ID per document (for quick jump-back indicator).
    pub(crate) last_bookmark_id: BTreeMap<DocumentId, String>,
    /// Active anchored Document Location Bookmarks popover, if any.
    pub(crate) bookmarks_popover: Option<crate::bookmarks::BookmarksPopoverState>,
    /// Active anchored code-block language picker popover, if any.
    pub(crate) code_lang_popover: Option<CodeLanguagePopover>,
    /// Inline `/` slash block-insert command palette (IME-safe, caret-anchored).
    pub(crate) slash_menu: crate::slash_menu::SlashMenuState,
    /// Full vault records powering the Glossary Vault browser & quick actions.
    pub(crate) workspace_glossary_records: Vec<GlossaryRecord>,
    /// Monotonic epoch bumped whenever `workspace_glossary` reloads or mutates.
    pub(crate) glossary_epoch: u64,
    /// Interactive Glossary Vault browser modal state.
    pub(crate) glossary_browser: GlossaryBrowserState,
    /// Floating interactive 2D table menu state.
    pub(crate) table_menu: TableMenuState,
    /// Scope the view picker to the document and pane that opened it.
    pub(crate) projection_menu: Option<(DocumentId, Option<PaneSlotId>)>,
    /// Whether the single-line Review Bar's Change List dropdown popover is open (#585 §3).
    pub(crate) review_changes_menu_open: bool,
    /// Per-diagram Mermaid zoom/pan state map.
    pub(crate) mermaid_zoom: MermaidZoomMap,
    /// Z-axis in-app floating draft editor for atomic rich blocks (Math, Mermaid, Code, Image).
    pub(crate) rich_editor: crate::rich_editor::RichBlockEditorState,
    /// Currently open top-level menu in the cross-platform in-window menubar.
    pub(crate) open_menu: Option<String>,
    /// Currently open nested submenu inside the cross-platform in-window menubar.
    pub(crate) open_submenu: Option<String>,
    /// Latest measured window viewport width (for compact chrome breakpoints).
    pub(crate) viewport_width: f32,
    /// Actual content height, including maximized and transient windows which
    /// never update the persisted window frame.
    pub(crate) viewport_height: f32,
    /// Theme epoch counter for invalidating math/mermaid caches on dark/font changes.
    pub(crate) theme_epoch: u64,
    /// Remembered theme/typography/style fingerprint for theme-epoch detection.
    pub(crate) last_theme_key: Option<u64>,
    /// Smart return origin for the Document Location bar.
    pub(crate) return_origin: Option<ReturnOrigin>,
    /// Optional waker copy for tabs created lazily (PDF / Resource).
    pub(crate) waker: Option<Waker>,
    /// Shared waker slot feeding all generation-fenced window background [`TaskSlot`]s.
    pub(crate) waker_slot: WakerSlot,
    /// Deferred startup session loaded from disk and restored in `App::on_ready`
    /// after Frame 1 with `tx.instant()`.
    pub(crate) pending_startup_session: Option<SessionState>,
    /// Generation-fenced background pre-loader for startup session restore.
    pub(crate) session_restore_slot: TaskSlot<PreparedSessionRestore>,
    /// Cached Feishu link badge updated in `poll_all` (zero disk I/O in `view()`).
    pub(crate) cached_feishu_status: Option<FeishuSyncBadge>,
    /// Media requests and mounted rows are scoped to the viewing window.
    pub(crate) last_media_sync: Option<Vec<MediaRequest>>,
    pub(crate) media_viewports: MediaViewports,
    /// Last `(doc_id, theme_epoch, scale_bits)` whose document-wide
    /// background LaTeX CST pre-warm was scheduled.
    pub(crate) last_math_warmup: Option<(DocumentId, u64, u32)>,
    /// Last `(doc_id, revision, start_bucket)` prefetched from `on_visible_rows`.
    pub(crate) last_math_prefetch: Option<(DocumentId, u64, usize)>,
    /// Last observed first visible virtual row index (used to bias prefetch in scroll direction).
    pub(crate) last_visible_row_start: usize,
    /// Saved per-(pane, document) scroll anchors captured via `Tx::read_anchor`
    /// right before switching away from a document tab.
    pub(crate) saved_doc_scroll_anchors: HashMap<(PaneSlotId, DocumentId), SavedDocScroll>,
    /// Last Rune clock timestamp when a periodic mid-scroll math batch committed.
    pub(crate) last_scroll_commit_at: f64,
    /// Whether deferred post-first-frame startup (`on_app_ready`) has already run.
    pub(crate) startup_ready_done: bool,
    /// Background staged-open runner for large Markdown files (≥ 128 KiB).
    pub(crate) staged_open: StagedOpenHost,
    /// Navigation intent belonging to the current interactive open only.
    pub(in crate::workbench_host) pending_open: Option<pending_open::PendingOpen>,
    /// Per-generation Task Center tokens for queued staged opens (e.g. session restore).
    pub(crate) staged_open_tokens: BTreeMap<u64, TaskToken>,
    /// Pending session-restore view states keyed by [`StagedOpenHost`] generation;
    /// applied strictly after the matching document finishes attaching.
    pub(crate) pending_tab_restores: BTreeMap<u64, PendingTabRestore>,
    /// Monotonic counter bumped on explicit user tab/pane switches so late-finishing
    /// async session restores never hijack focus after user navigation.
    pub(crate) restore_nav_gen: u64,
    /// Live cancellable Task Center tokens keyed by subsystem [`TaskKind`].
    pub(crate) tracked_tasks: Vec<(TaskKind, TaskToken)>,
    /// Last per-document save failure message shown in Document Location bar with Retry.
    pub(crate) save_errors: BTreeMap<DocumentId, String>,
    /// Non-Markdown file passed on the CLI to open once the app is ready.
    pub(crate) pending_initial_file: Option<String>,
    /// Active Save / Don't Save / Cancel modal prompt.
    pub(crate) unsaved_prompt: Option<UnsavedPrompt>,
    /// Active crash-recovery draft awaiting Discard confirmation.
    pub(crate) discard_recovery_confirm: Option<RecoveryEntry>,
    /// Documents whose top Disk Conflict banner was explicitly hidden by the user.
    pub(crate) hidden_conflict_docs: BTreeSet<DocumentId>,
    /// Multi-agent collision banner dismissal, toast dedup, and real-time expiry tracking (#535).
    pub(crate) collision_ui: CollisionUiState,
    /// Last watcher degradation reason surfaced to Notification Center / Toast.
    pub(crate) watch_degraded_reported: Option<String>,
    /// Debounced OS window-frame save deadline & rectangle (full Workbench only).
    pub(crate) pending_frame_save: Option<(Instant, WindowFrame)>,
    /// Debounced Notebook window-size save deadline & `(width, height)` (Quick Note / Single-File).
    pub(crate) pending_notebook_size_save: Option<(Instant, (f32, f32))>,
    /// Active tab right-click context menu, if any.
    pub(crate) tab_context_menu: Option<TabContextMenuState>,
    /// Which split pane currently has the Open Tabs overflow popover open, if any.
    pub(crate) tab_overflow_open: Option<PaneSlotId>,
    /// Currently dragged tab (`(source_slot, tab)`), if a tab drag is in progress.
    pub(crate) dragging_tab: Option<(PaneSlotId, PaneTab)>,
    /// True while replaying a `GoBack` / `GoForward` navigation so `open_workspace_path`
    /// does not overwrite or truncate the forward history stack.
    pub(crate) navigating_history: bool,
    /// Current window session mode (`Workspace`, `SingleFile`, or `QuickNote`).
    pub(crate) session_mode: WindowSessionMode,
    /// Active Move-to-Workspace modal dialog state, if open.
    pub(crate) move_to_workspace_modal: Option<MoveToWorkspaceModal>,
    /// Live filter input on the Workspace Launcher screen.
    pub(crate) launcher_filter: rune::TextEdit,
    /// Currently highlighted row index in the keyboard-first Workspace Launcher list.
    pub(crate) launcher_selected: usize,
    /// Last observed trimmed filter text on the Launcher so edits reset selection to index 0.
    pub(crate) launcher_last_filter: String,
    /// Cached up-to-5 recently modified Markdown notes shown on the Empty Workspace Stage.
    pub(crate) empty_stage_recent_notes: Vec<EmptyStageNote>,
    /// Generation-fenced background loader for Empty Workspace Stage recent notes.
    pub(crate) empty_stage_slot: TaskSlot<Vec<EmptyStageNote>>,
    /// Active frosted sibling-switcher popover opened from `document-location-bar`.
    pub(crate) location_siblings: Option<LocationSiblingPopover>,
    /// Generation-fenced background loader for `location_siblings` titles.
    pub(crate) location_siblings_titles_slot: TaskSlot<SiblingTitlesPayload>,
    /// Off-thread path existence cache for Welcome & Move-to-Workspace launchers (zero `stat()` in `view()`).
    pub(crate) path_exists_cache: BTreeMap<PathBuf, bool>,
    /// Generation-fenced background loader for path-existence probe batches.
    pub(crate) path_probe_slot: TaskSlot<BTreeMap<PathBuf, bool>>,
    /// Last hashed input signature of probed recent/pinned launcher paths.
    pub(crate) last_path_probe_sig: u64,
    /// Last hashed signature passed to `TrayHost::sync` (zero every-frame tray syncs).
    pub(crate) last_tray_sig: u64,
    /// Workspace root remembered for off-thread `.pica-glossary/` reloads.
    pub(crate) glossary_root: PathBuf,
    /// Optional global glossary vault directory from settings.
    pub(crate) glossary_global_dir: Option<PathBuf>,
    /// Generation-fenced background loader for workspace glossary + `.pica-syntax.toml` rules.
    pub(crate) glossary_slot: TaskSlot<GlossaryLoadOutcome>,
    /// Per-window workspace sidecar coordinator (disabled outside `Workspace` mode).
    pub(crate) sidecar: SidecarHost,
    /// Per-window UI state for the W3C Comments right-dock sidebar.
    pub(crate) comments_panel: CommentsPanelState,
    /// Transient live width preview while dragging a table column divider `(table_key, col_idx, width_pt)`.
    pub(crate) table_resize_preview: Option<(String, usize, f32)>,
    /// Ephemeral per-session code-block soft-wrap overrides when outside Workspace mode.
    pub(crate) ephemeral_code_wrap: BTreeSet<(DocumentId, (usize, usize))>,
    /// Ephemeral per-session code-block fold overrides when outside Workspace mode.
    pub(crate) ephemeral_folded_code: BTreeSet<(DocumentId, (usize, usize))>,
    /// Dormant-first external `rune-psychoscript` plugin runtime (`0` VMs at startup).
    pub(crate) external_plugins: ExternalPluginRuntime,
    /// Active `DecisionCard` + `SettleGuard` high-risk plugin approval modal, if open.
    pub(crate) plugin_approval_modal: Option<PluginApprovalModalState>,
    /// Last per-document save completion timestamp on Rune's monotonic clock (seconds).
    pub(crate) last_saved_at: HashMap<DocumentId, f64>,
    /// Most recent Rune frame clock observed during `poll_all` (seconds).
    pub(crate) last_clock_secs: f64,
    /// Last `(doc_id, revision)` synced into external panel plugins (zero disk I/O in `view()`).
    pub(crate) last_plugin_panel_doc_sig: Option<(DocumentId, u64)>,
    /// One-shot flag requesting verbatim plain-text paste (`Mod+Shift+V`) on the next clipboard callback.
    pub(crate) pending_plain_paste: bool,
    /// Active Agent Visual Co-Pilot spotlight callout (#598 M3).
    pub(crate) copilot_spotlight: Option<crate::copilot_spotlight::CoPilotSpotlightState>,
}
