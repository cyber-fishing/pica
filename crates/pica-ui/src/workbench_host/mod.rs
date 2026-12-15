//! Master workbench orchestration bridging all desktop UI panels, overlays,
//! multi-pane dock, persistence, IPC/MCP, and plugin lifecycle transitions into
//! [`crate::state::WorkbenchState`] and [`crate::state::WindowState`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pica_github::{Client as GitHubClient, Endpoints as GitHubEndpoints};
use pica_mcp::{PreviewStatus, ProposalId, ProposalManifest, ProposalOutcome};
use pica_publish::{PublishContext, PublishService, Registry as PublishRegistry};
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
use pica_workspace::{DiskState, DocumentId, OpenStart, WorkspacePath, WorkspaceSession};
use rune::{Tx, Waker};

use crate::commands::CommandEffect;
use crate::comparison::{ComparisonDialog, ComparisonKind, ComparisonResolution};
use crate::dock::{PaneTab, ReturnOrigin, WindowDock};
use crate::document_location::LocationAction;
use crate::editor_decorations::{AgentDecorationStore, QuickFixPopover};
use crate::export_panel::{ExportPanel, ExportTarget, ExportTerminalEvent};
use crate::feishu_panel::{FeishuCommand, FeishuHostAction, FeishuHostState};
use crate::files_panel::{FilesAction, FilesPanel};
use crate::folders::{FolderAction, FolderBrowserState};
use crate::github_panel::{DocsPublishContext, GitHubHostAction, GitHubHostState};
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
    PublishHostAction, PublishSidebarState, PublishWizardState, WizardLaunch,
};
use crate::quick_open::{QuickOpen, QuickOpenAction};
use crate::resource_viewer::{ResourceAction, ResourceTabState};
use crate::review::{ReviewAction, ReviewCommand, ReviewState};
use crate::rich_islands::RichIslandHub;
use crate::rich_islands::mermaid::MermaidZoomMap;
use crate::rich_islands::table::TableMenuState;
use crate::site_export::{
    SaveAllOutcome, SiteExportCommand, SiteExportFlow, SiteExportTerminalEvent,
    prompt_output_folder,
};
use crate::site_visibility::SiteVisibilityDialog;
use crate::state::{WindowHost as _, WorkbenchError, WorkbenchRead, WorkbenchState};
use crate::status_chrome::{
    NotificationCenterHost, ResultAction, StatusAction, TaskActionPayload, TaskCenterHost,
    ToastHost, ToastItem, ToastSeverity,
};
use crate::sync_panel::{SyncHostAction, SyncPanelState};

mod commands_nav;
pub(crate) mod comparison;
mod history;
mod ipc_save;
mod mode_dock;
mod pending_open;
mod poll;
pub(crate) mod preview;
mod session_recovery;
mod source_text;
mod studio;
mod subsystems_dispatch;
mod workspace_panels;

use pending_open::{open_document_then, open_workspace_path_for_reveal};

pub(crate) use workspace_panels::{open_statistics_section, selection_query};

pub(crate) use self::{
    commands_nav::*, history::*, ipc_save::*, mode_dock::*, poll::*, session_recovery::*,
    studio::*, subsystems_dispatch::*,
};

/// Split-borrowed per-window host context allowing simultaneous mutable access
/// to the target window, shared workspace, and app subsystems without repeated
/// `state.windows.get_mut(window_key)` lookups.
pub(crate) struct WindowCtx<'a> {
    pub(crate) window_key: &'a str,
    pub(crate) window: &'a mut crate::state::WindowState,
    pub(crate) workspace: &'a mut LiveWorkspace,
    pub(crate) app: &'a mut AppSubsystems,
    pub(crate) has_workspace: bool,
    pub(crate) isolated: bool,
}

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
}

impl WorkbenchState {
    /// Returns a split-borrowed [`WindowCtx`] for `window_key`, if open.
    pub(crate) fn window_ctx<'a>(&'a mut self, window_key: &'a str) -> Option<WindowCtx<'a>> {
        let window = self.windows.get_mut(window_key)?;
        Some(WindowCtx {
            window_key,
            window,
            workspace: &mut self.workspace,
            app: &mut self.app,
            has_workspace: self.has_workspace,
            isolated: self.isolated,
        })
    }

    /// Runs `f` with a split-borrowed [`WindowCtx`] for `window_key` when present.
    pub(crate) fn with_window_ctx<R>(
        &mut self,
        window_key: &str,
        f: impl FnOnce(&mut WindowCtx<'_>) -> R,
    ) -> Option<R> {
        let mut ctx = self.window_ctx(window_key)?;
        Some(f(&mut ctx))
    }

    /// Returns the active document tab in `window_key`, if any.
    #[must_use]
    pub(crate) fn active_doc_id(&self, window_key: &str) -> Option<DocumentId> {
        self.windows
            .get(window_key)
            .and_then(|w| w.pane.tabs().active())
    }

    /// Invokes a statically discovered external plugin command inside `window_key`.
    ///
    /// Opens `DecisionCard` + `SettleGuard` if high-risk permissions require
    /// approval (or if the script SHA-256 hash changed), otherwise commits edits
    /// as one atomic `TransactionOrigin::Plugin` + `UndoPolicy::Boundary` step.
    pub(crate) fn invoke_external_plugin_command(
        &mut self,
        window_key: &str,
        plugin_id: &str,
        command_id: &str,
        tx: &mut Tx,
    ) {
        let active_doc = self.active_doc_id(window_key);
        let outcome = self.with_window_ctx(window_key, |ctx| {
            ctx.window.sub.external_plugins.invoke_command(
                plugin_id,
                command_id,
                ctx.workspace,
                active_doc,
                false,
            )
        });
        match outcome {
            Some(Ok(res)) => {
                if !res.committed_docs.is_empty()
                    && let Some(doc_id) = active_doc
                {
                    self.notify_document_mutated(window_key, doc_id);
                }
            }
            Some(Err(crate::plugin_runtime::ExternalPluginRuntimeError::ApprovalRequired(
                mut modal,
            ))) => {
                modal.pending_command = Some(command_id.to_owned());
                modal.settle = crate::plugin_approval_ui::SettleGuard::new(Some(tx.clock()));
                self.with_window_mut(window_key, |w| {
                    if w.sub.plugin_approval_modal.is_none() {
                        crate::window::shortcuts::capture_overlay_origin(w, tx);
                    }
                    w.sub.plugin_approval_modal = Some(*modal);
                    tx.focus_when_shown(crate::plugin_approval_ui::APPROVAL_DENY_BTN_KEY, false);
                });
            }
            Some(Err(err)) => {
                self.toast_error(window_key, err.to_string(), tx);
            }
            None => {}
        }
    }

    /// Returns the applied [`Settings`] snapshot for `window_key`.
    #[must_use]
    pub(crate) fn applied_settings(&self, window_key: &str) -> Arc<Settings> {
        self.windows
            .get(window_key)
            .map(|w| w.settings_panel.applied_settings())
            .unwrap_or_default()
    }

    /// Pushes an info toast to `window_key`.
    pub(crate) fn toast_info(&mut self, window_key: &str, msg: String, tx: &mut Tx) {
        if let Some(w) = self.windows.get_mut(window_key) {
            w.sub.toasts.push_info(msg, tx.clock(), Some(tx));
        }
    }

    /// Pushes a success toast to `window_key`.
    pub(crate) fn toast_success(&mut self, window_key: &str, msg: String, tx: &mut Tx) {
        if let Some(w) = self.windows.get_mut(window_key) {
            w.sub.toasts.push_success(msg, tx.clock(), Some(tx));
        }
    }

    /// Pushes a warning toast to `window_key`.
    pub(crate) fn toast_warning(&mut self, window_key: &str, msg: String, tx: &mut Tx) {
        if let Some(w) = self.windows.get_mut(window_key) {
            w.sub.toasts.push_warning(msg, tx.clock(), Some(tx));
        }
    }

    /// Pushes an error toast to `window_key`.
    pub(crate) fn toast_error(&mut self, window_key: &str, msg: String, tx: &mut Tx) {
        if let Some(w) = self.windows.get_mut(window_key) {
            w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
        }
    }

    /// Returns `true` when closing the last desktop window should hide the
    /// window & macOS Dock icon and keep the single host alive in the background.
    #[must_use]
    pub(crate) fn should_keep_running_on_close(&self) -> bool {
        if self.app.force_keep_running || self.app.host_mode == DesktopHostMode::Background {
            return true;
        }
        if self.isolated {
            return false;
        }
        let session = self.settings.borrow();
        let general = &session.applied().general;
        general.keep_running_in_background || general.show_tray_icon
    }

    /// Updates macOS Dock icon visibility (no-op on other platforms) and
    /// records the logical state for telemetry and headless lifecycle tests.
    pub(crate) fn set_dock_icon_visible(&mut self, visible: bool) {
        self.app.dock_icon_visible = visible;
        if let Some(handle) = self.app.app_handle.borrow().as_ref() {
            handle.set_dock_icon(visible);
        }
    }

    /// Ensures the primary GUI window is visible, restores the macOS Dock icon
    /// if hidden in background keep-alive mode, and focuses the main window.
    pub(crate) fn ensure_primary_window_visible(&mut self, tx: &mut Tx) {
        let was_hidden = !self.app.main_window_visible;
        self.app.main_window_visible = true;
        if !self.app.dock_icon_visible {
            self.set_dock_icon_visible(true);
        }
        if was_hidden && let Some(handle) = self.app.app_handle.borrow().as_ref() {
            handle.open();
        }
        tx.focus_window(crate::state::MAIN_WINDOW_KEY);
    }

    /// Records a host event in the ring buffer and broadcasts it to all live
    /// `/v1/events` SSE subscribers after scrubbing sensitive keys.
    pub(crate) fn publish_host_event(&mut self, event_name: &str, extra: serde_json::Value) {
        let workspace = self
            .has_workspace
            .then(|| self.workspace.root().to_path_buf());
        self.app
            .publish_host_event(workspace.as_deref(), event_name, extra);
    }
}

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

const MAX_DESKTOP_EVENTS: usize = 256;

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
    /// Shared non-blocking 3-step atomic save runner owned workspace-wide so closing an
    /// auxiliary window never orphans `open.saving == true` (#551).
    pub(crate) save_flow: SaveFlow,
    /// App-wide GitHub OAuth account, device flow, repo creation, and Docs Site publish.
    pub(crate) github: GitHubHostState,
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
    /// Last non-read-only MCP write mode remembered when engaging the Agent Read-Only Safety Lock.
    pub(crate) last_writable_mcp_mode: pica_settings::McpWriteMode,
    /// Local-only persistent usage duration, daily open frequency, and lifetime line/word tracker.
    pub(crate) usage_tracker: crate::usage_stats::AppUsageTracker,
    /// Last `pending_review_attention` rendered to the macOS Dock / taskbar icon.
    pub(crate) last_app_icon_state: Option<bool>,
    /// Last OS color scheme pushed via [`rune::AppHandle::set_color_scheme`].
    pub(crate) last_color_scheme: Option<pica_settings::ThemeSetting>,
    /// Native OS menu bar / system tray host for Quick Note & Workspace switching.
    pub(crate) tray: crate::tray_host::TrayHost,
    /// Opt-in live Rune frame & cache performance monitor (`PICA_PERF_MONITOR` / command).
    pub(crate) perf_monitor: crate::perf_monitor::PerfMonitorHandle,
    /// Flag set by Rune's `App::on_ready` hook after the first frame is submitted.
    pub(crate) first_frame_ready: Arc<std::sync::atomic::AtomicBool>,
    /// Keep-alive token for Rune's thread-rest cache reclamation hook.
    pub(crate) _rest_hook_token: Option<Arc<RichIslandHub>>,
    /// Active single-host launch mode (`Desktop`, `Background`, or `Serve`).
    pub(crate) host_mode: DesktopHostMode,
    /// CLI-requested close-window keep-alive (`--background` / `--keep-running`).
    pub(crate) force_keep_running: bool,
    /// Whether the primary GUI window is currently shown (false when windowless or hidden).
    pub(crate) main_window_visible: bool,
    /// Logical macOS Dock icon visibility (`false` while idling windowless in background).
    pub(crate) dock_icon_visible: bool,
    /// Number of `App::on_reopen` events handled by this live host.
    pub(crate) reopen_count: u64,
    /// Process/host startup timestamp for status telemetry.
    pub(crate) started_at: Instant,
    /// Monotonic sequence number for host events mirrored to SSE & `daemon_events`.
    pub(crate) latest_event_seq: u64,
    /// Bounded recent host event ring buffer for `daemon_events`.
    pub(crate) desktop_events: VecDeque<(u64, serde_json::Value)>,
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
            save_flow: SaveFlow::new(),
            github,
            keybindings,
            app_handle: std::rc::Rc::new(std::cell::RefCell::new(None)),
            last_menu_signature: None,
            quit_confirmation: QuitConfirmation::default(),
            last_font_families: None,
            inline_review: crate::agent_inline_review::InlineReviewStore::default(),
            last_writable_mcp_mode: match settings.mcp.write_mode {
                pica_settings::McpWriteMode::ReadOnly => pica_settings::McpWriteMode::InlineReview,
                other => other,
            },
            usage_tracker: crate::usage_stats::AppUsageTracker::load(isolated),
            last_app_icon_state: None,
            last_color_scheme: None,
            tray: crate::tray_host::TrayHost::new(),
            perf_monitor: crate::perf_monitor::PerfMonitorHandle::from_env(isolated),
            first_frame_ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            _rest_hook_token: None,
            host_mode: DesktopHostMode::Desktop,
            force_keep_running: false,
            main_window_visible: true,
            dock_icon_visible: true,
            reopen_count: 0,
            started_at: Instant::now(),
            latest_event_seq: 0,
            desktop_events: VecDeque::new(),
        }
    }

    /// Appends a sanitized host event to the ring buffer and publishes it on
    /// `/v1/events` SSE if the local HTTP server is running.
    pub(crate) fn publish_host_event(
        &mut self,
        workspace: Option<&Path>,
        event_name: &str,
        extra: serde_json::Value,
    ) {
        self.latest_event_seq = self.latest_event_seq.saturating_add(1);
        let seq = self.latest_event_seq;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let clean_extra = pica_ipc::redact_sensitive_json(&extra);
        let mut obj = serde_json::Map::new();
        obj.insert("seq".to_owned(), serde_json::json!(seq));
        obj.insert("event".to_owned(), serde_json::json!(event_name));
        obj.insert("source".to_owned(), serde_json::json!("desktop"));
        obj.insert(
            "host_mode".to_owned(),
            serde_json::json!(self.host_mode.as_str()),
        );
        obj.insert("timestamp_ms".to_owned(), serde_json::json!(ts));
        if let Some(ws) = workspace {
            obj.insert(
                "workspace".to_owned(),
                serde_json::json!(ws.display().to_string()),
            );
        }
        if let Some(map) = clean_extra.as_object() {
            for (k, v) in map {
                obj.insert(k.clone(), v.clone());
            }
        }
        let payload = serde_json::Value::Object(obj);
        if self.desktop_events.len() >= MAX_DESKTOP_EVENTS {
            self.desktop_events.pop_front();
        }
        self.desktop_events.push_back((seq, payload.clone()));
        if let Some(ref ipc) = self.single_instance
            && let Ok(sse_event) = pica_ipc::SseEvent::json(event_name, &payload)
        {
            let _ = ipc.publish_sse_event(sse_event.with_id(seq.to_string()));
        }
    }

    /// Installs the Rune [`Waker`] into app-level background hosts.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        if let Some(ref ipc) = self.single_instance {
            ipc.install_waker(waker.clone());
        }
        self.islands.install_waker(waker.clone());
        self.save_flow.install_waker(waker.clone());
        self.github.set_waker(waker.clone());
        self.tray.install_waker(waker);
    }
}

/// Pre-loaded Markdown documents from a background startup session restore.
type SiblingTitlesPayload = (String, Vec<(String, Option<String>)>);

pub(crate) struct PreparedSessionRestore {
    session: SessionState,
    loaded_markdown: Vec<pica_workspace::LoadedDocument>,
    failed_markdown: Vec<(WorkspacePath, String)>,
}

/// Restored session view state waiting for an asynchronous staged Markdown open
/// to attach into its target split pane before applying projection/caret/scroll.
#[derive(Clone, Debug)]
pub(crate) struct PendingTabRestore {
    /// Target split pane slot where this tab belongs.
    pub(crate) target_slot: crate::dock::PaneSlotId,
    /// Workspace-relative path of the Markdown tab being restored.
    pub(crate) path: WorkspacePath,
    /// Restored view position (projection, anchor/head, scroll).
    pub(crate) position: pica_settings::TextPosition,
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
    pub(crate) inbox_panel: crate::inbox_panel::InboxPanel,
    /// Whether the Quick Note Inbox sidebar is collapsed.
    pub(crate) inbox_sidebar_collapsed: bool,
    /// Current logical width of the Quick Note Inbox sidebar.
    pub(crate) inbox_sidebar_width: f32,
    /// Gallery / List Folder Browser.
    pub(crate) folder_browser: FolderBrowserState,
    /// Open read-only virtualized PDF tabs keyed by `(pane_slot, workspace_path)` so split
    /// panes keep independent viewport, page, zoom, Find, scroll, and visibility state.
    pub(crate) pdf_tabs: BTreeMap<(crate::dock::PaneSlotId, WorkspacePath), PdfTabState>,
    /// Open read-only image / audio / video / binary resource tabs keyed by workspace path.
    pub(crate) resource_tabs: BTreeMap<WorkspacePath, ResourceTabState>,
    /// Workspace Problems & QuickFix page.
    pub(crate) problems: ProblemsState,
    /// Agent Review Center page.
    pub(crate) review: ReviewState,
    /// `#425` Artifact revision history, diff & restore panel.
    pub(crate) artifacts: crate::artifact_panel::ArtifactPanelState,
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
    pub(crate) spell: crate::spell_host::SpellHost,
    /// Active anchored footnote / glossary term popover in the editor, if any.
    pub(crate) definition_popover: Option<crate::definitions::DefinitionPopover>,
    /// Workspace-scoped human local history snapshots (deduplicated open/save/manual).
    pub(crate) local_history: crate::local_history::LocalHistoryStore,
    /// Transient modal state for the Local History Timeline & Three-View Diff overlay.
    pub(crate) history_ui: crate::local_history::LocalHistoryUiState,
    /// Bounded counters for the active note, its selection and recently used tabs.
    pub(crate) doc_word_stats: crate::usage_stats::DocWordStatsCache,
    /// Rune clock of the last media scan, shared with the deferred wake deadline.
    pub(crate) last_media_sync_at: Option<f64>,
    /// Non-blocking background workspace corpus, media, and disk-size scanner.
    pub(crate) workspace_stats: crate::usage_stats::WorkspaceStatsHost,
    /// True once the user explicitly dismissed the scattered-media consolidation suggestion banner.
    pub(crate) scattered_media_banner_dismissed: bool,
    /// Only explicit metadata disclosures expand, independently in split panes.
    pub(crate) expanded_frontmatter: BTreeSet<(DocumentId, pica_editor::PaneId)>,
    /// Document glossary blocks (`(DocumentId, block_index)`) currently expanded in Live/Reading view.
    pub(crate) expanded_glossary_blocks: BTreeSet<(DocumentId, usize)>,
    /// Cached workspace + global glossary entries loaded from `.pica-glossary/` & `.pica-glossary.md`.
    pub(crate) workspace_glossary: Vec<pica_markdown::GlossaryEntry>,
    /// Cached workspace-local custom syntax rules parsed from `.pica-syntax.toml`.
    pub(crate) workspace_custom_syntax: pica_markdown::CustomSyntaxRuleSet,
    /// Custom collapsible blocks (`(DocumentId, start_block_index)`) whose fold state was toggled by the user.
    pub(crate) toggled_custom_blocks: BTreeSet<(DocumentId, usize)>,
    /// Collapsible callout blocks (`(DocumentId, block_index)`) whose fold state (`[!TYPE]-`/`+`) was toggled by the user.
    pub(crate) toggled_callouts: BTreeSet<(DocumentId, usize)>,
    /// Collapsible HTML `<details>` blocks (`(DocumentId, start_block_index)`) whose fold state was toggled by the user.
    pub(crate) toggled_details_blocks: BTreeSet<(DocumentId, usize)>,
    /// Active anchored code-block language picker popover, if any.
    pub(crate) code_lang_popover: Option<CodeLanguagePopover>,
    /// Full vault records powering the Glossary Vault browser & quick actions.
    pub(crate) workspace_glossary_records: Vec<pica_workspace::GlossaryRecord>,
    /// Monotonic epoch bumped whenever `workspace_glossary` reloads or mutates.
    pub(crate) glossary_epoch: u64,
    /// Interactive Glossary Vault browser modal state.
    pub(crate) glossary_browser: crate::glossary_panel::GlossaryBrowserState,
    /// Floating interactive 2D table menu state.
    pub(crate) table_menu: TableMenuState,
    /// Scope the view picker to the document and pane that opened it.
    pub(crate) projection_menu: Option<(DocumentId, Option<crate::dock::PaneSlotId>)>,
    /// Per-diagram Mermaid zoom/pan state map.
    pub(crate) mermaid_zoom: MermaidZoomMap,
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
    /// Deferred startup session loaded from disk and restored in `App::on_ready`
    /// after Frame 1 with `tx.instant()`.
    pub(crate) pending_startup_session: Option<pica_settings::SessionState>,
    /// Background pre-loaded Markdown documents for startup session restore.
    pub(crate) pending_session_restore_rx:
        Option<std::sync::mpsc::Receiver<PreparedSessionRestore>>,
    /// Cached Feishu link badge updated in `poll_all` (zero disk I/O in `view()`).
    pub(crate) cached_feishu_status: Option<crate::status_chrome::FeishuSyncBadge>,
    /// Media requests and mounted rows are scoped to the viewing window.
    pub(crate) last_media_sync: Option<Vec<crate::rich_islands::media::MediaRequest>>,
    pub(crate) media_viewports: crate::rich_islands::media::MediaViewports,
    /// Last `(doc_id, theme_epoch, scale_bits)` whose document-wide
    /// background LaTeX CST pre-warm was scheduled.
    pub(crate) last_math_warmup: Option<(pica_workspace::DocumentId, u64, u32)>,
    /// Last `(doc_id, revision, start_bucket)` prefetched from `on_visible_rows`.
    pub(crate) last_math_prefetch: Option<(pica_workspace::DocumentId, u64, usize)>,
    /// Last observed first visible virtual row index (used to bias prefetch in scroll direction).
    pub(crate) last_visible_row_start: usize,
    /// Last observed mounted visible virtual row range (used by pointer gap-snapping).
    pub(crate) last_visible_row_range: Option<std::ops::Range<usize>>,
    /// Saved per-(pane, document) scroll anchors captured via `Tx::read_anchor`
    /// right before switching away from a document tab.
    pub(crate) saved_doc_scroll_anchors: std::collections::HashMap<
        (crate::dock::PaneSlotId, pica_workspace::DocumentId),
        SavedDocScroll,
    >,
    /// Last Rune clock timestamp when a periodic mid-scroll math batch committed.
    pub(crate) last_scroll_commit_at: f64,
    /// Whether deferred post-first-frame startup (`on_app_ready`) has already run.
    pub(crate) startup_ready_done: bool,
    /// Background staged-open runner for large Markdown files (≥ 128 KiB).
    pub(crate) staged_open: StagedOpenHost,
    /// Navigation intent belonging to the current interactive open only.
    pending_open: Option<pending_open::PendingOpen>,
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
    /// Ephemeral top-of-document micro-toast for Save / Format confirmation.
    pub(crate) doc_flash: Option<DocActionFlash>,
    /// Non-Markdown file passed on the CLI to open once the app is ready.
    pub(crate) pending_initial_file: Option<String>,
    /// Active Save / Don't Save / Cancel modal prompt.
    pub(crate) unsaved_prompt: Option<UnsavedPrompt>,
    /// Active crash-recovery draft awaiting Discard confirmation.
    pub(crate) discard_recovery_confirm: Option<pica_workspace::RecoveryEntry>,
    /// Documents whose top Disk Conflict banner was explicitly hidden by the user.
    pub(crate) hidden_conflict_docs: BTreeSet<DocumentId>,
    /// Multi-agent collision banner dismissal, toast dedup, and real-time expiry tracking (#535).
    pub(crate) collision_ui: crate::agent_inline_review::CollisionUiState,
    /// Last watcher degradation reason surfaced to Notification Center / Toast.
    pub(crate) watch_degraded_reported: Option<String>,
    /// Debounced OS window-frame save deadline & rectangle (full Workbench only).
    pub(crate) pending_frame_save: Option<(Instant, WindowFrame)>,
    /// Debounced Notebook window-size save deadline & `(width, height)` (Quick Note / Single-File).
    pub(crate) pending_notebook_size_save: Option<(Instant, (f32, f32))>,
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
    /// Currently highlighted row index in the keyboard-first Workspace Launcher list.
    pub(crate) launcher_selected: usize,
    /// Last observed trimmed filter text on the Launcher so edits reset selection to index 0.
    pub(crate) launcher_last_filter: String,
    /// Cached up-to-5 recently modified Markdown notes shown on the Empty Workspace Stage.
    pub(crate) empty_stage_recent_notes: Vec<EmptyStageNote>,
    /// Background channel delivering updated Empty Workspace Stage recent notes.
    pub(crate) empty_stage_rx: Option<std::sync::mpsc::Receiver<Vec<EmptyStageNote>>>,
    /// Active frosted sibling-switcher popover opened from `document-location-bar`.
    pub(crate) location_siblings: Option<LocationSiblingPopover>,
    /// Background channel delivering extracted titles for `location_siblings`.
    pub(crate) location_siblings_titles_rx: Option<std::sync::mpsc::Receiver<SiblingTitlesPayload>>,
    /// Off-thread path existence cache for Welcome & Move-to-Workspace launchers (zero `stat()` in `view()`).
    pub(crate) path_exists_cache: BTreeMap<PathBuf, bool>,
    /// Background channel delivering refreshed path-existence probe batches.
    pub(crate) path_probe_rx: Option<std::sync::mpsc::Receiver<BTreeMap<PathBuf, bool>>>,
    /// Last hashed input signature of probed recent/pinned launcher paths.
    pub(crate) last_path_probe_sig: u64,
    /// Last hashed signature passed to `TrayHost::sync` (zero every-frame tray syncs).
    pub(crate) last_tray_sig: u64,
    /// Workspace root remembered for off-thread `.pica-glossary/` reloads.
    pub(crate) glossary_root: PathBuf,
    /// Optional global glossary vault directory from settings.
    pub(crate) glossary_global_dir: Option<PathBuf>,
    /// Background channel delivering refreshed glossary entries & records off-thread.
    pub(crate) glossary_rx: Option<
        std::sync::mpsc::Receiver<(
            Vec<pica_markdown::GlossaryEntry>,
            Vec<pica_workspace::GlossaryRecord>,
        )>,
    >,
    /// Background channel delivering workspace `.pica-syntax.toml` rules off-thread.
    pub(crate) custom_syntax_rx:
        Option<std::sync::mpsc::Receiver<pica_markdown::CustomSyntaxRuleSet>>,
    /// Per-window workspace sidecar coordinator (disabled outside `Workspace` mode).
    pub(crate) sidecar: crate::sidecar_host::SidecarHost,
    /// Per-window UI state for the W3C Comments right-dock sidebar.
    pub(crate) comments_panel: crate::comments_panel::CommentsPanelState,
    /// Transient live width preview while dragging a table column divider `(table_key, col_idx, width_pt)`.
    pub(crate) table_resize_preview: Option<(String, usize, f32)>,
    /// Ephemeral per-session code-block soft-wrap overrides when outside Workspace mode.
    pub(crate) ephemeral_code_wrap: BTreeSet<(DocumentId, (usize, usize))>,
    /// Ephemeral per-session code-block fold overrides when outside Workspace mode.
    pub(crate) ephemeral_folded_code: BTreeSet<(DocumentId, (usize, usize))>,
    /// Dormant-first external `rune-psychoscript` plugin runtime (`0` VMs at startup).
    pub(crate) external_plugins: crate::plugin_runtime::ExternalPluginRuntime,
    /// Active `DecisionCard` + `SettleGuard` high-risk plugin approval modal, if open.
    pub(crate) plugin_approval_modal: Option<crate::plugin_approval_ui::PluginApprovalModalState>,
    /// Last `(doc_id, revision)` synced into external panel plugins (zero disk I/O in `view()`).
    pub(crate) last_plugin_panel_doc_sig: Option<(DocumentId, u64)>,
}

impl WindowSubsystems {
    /// Initializes all per-window subsystems for `workspace` with an explicit [`WindowSessionMode`].
    pub(crate) fn new_with_mode(
        workspace: &WorkspaceSession,
        settings: &Settings,
        isolated: bool,
        auxiliary: bool,
        session_mode: WindowSessionMode,
    ) -> Box<Self> {
        let root = workspace.root().to_path_buf();
        let config = *workspace.config();
        let site_enabled = settings.plugins.enabled(plugin_ids::SITE_PUBLISHING);
        let is_workspace = session_mode.is_workspace();
        let is_quick_note = session_mode.is_quick_note();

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

        let initial_glossary_global = settings.glossary.global_dir_path();
        let (initial_glossary_entries, initial_glossary_records) = if is_workspace
            && (isolated || cfg!(test) || rune::is_headless())
        {
            crate::definitions::load_workspace_glossary(&root, initial_glossary_global.as_deref())
        } else {
            (Vec::new(), Vec::new())
        };

        let mut inbox_panel = crate::inbox_panel::InboxPanel::new();
        if is_quick_note && (isolated || cfg!(test) || rune::is_headless()) {
            inbox_panel.refresh_sync(&root);
        }

        let sidecar = crate::sidecar_host::SidecarHost::new(&root, &session_mode, isolated);
        let artifacts = crate::artifact_panel::ArtifactPanelState::new(
            root.clone(),
            isolated || cfg!(test) || rune::is_headless(),
        );
        let mut external_plugins = if isolated || cfg!(test) {
            crate::plugin_runtime::ExternalPluginRuntime::new_in_memory()
        } else {
            let mut rt = crate::plugin_runtime::ExternalPluginRuntime::new_persistent();
            rt.discover(
                None,
                is_workspace.then_some(root.as_path()),
                &settings.plugins,
            );
            rt
        };
        if is_workspace {
            let snap = crate::plugin_runtime::bridge::PanelSnapshotContext {
                workspace_root: Some(root.clone()),
                ..crate::plugin_runtime::bridge::PanelSnapshotContext::default()
            };
            external_plugins.sync_panel_snapshot(snap);
        }
        Box::new(Self {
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
            inbox_panel,
            inbox_sidebar_collapsed: !is_quick_note,
            inbox_sidebar_width: crate::inbox_panel::INBOX_SIDEBAR_DEFAULT_W,
            folder_browser,
            pdf_tabs: BTreeMap::new(),
            resource_tabs: BTreeMap::new(),
            problems,
            review,
            artifacts,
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
            autosave: AutosaveController::default(),
            recovery,
            session_persistence,
            comparison: ComparisonDialog::new(),
            media_import: MediaImportHost::new(),
            agent_decorations: AgentDecorationStore::default(),
            quickfix_popover: None,
            spell: crate::spell_host::SpellHost::new(isolated),
            definition_popover: None,
            local_history: crate::local_history::LocalHistoryStore::new(
                &root,
                isolated || !is_workspace,
            ),
            history_ui: crate::local_history::LocalHistoryUiState::default(),
            doc_word_stats: crate::usage_stats::DocWordStatsCache::default(),
            last_media_sync_at: None,
            workspace_stats: crate::usage_stats::WorkspaceStatsHost::new(root.clone()),
            scattered_media_banner_dismissed: !is_workspace,
            expanded_glossary_blocks: BTreeSet::new(),
            expanded_frontmatter: BTreeSet::new(),
            workspace_glossary: initial_glossary_entries,
            workspace_glossary_records: initial_glossary_records,
            glossary_epoch: 1,
            glossary_browser: crate::glossary_panel::GlossaryBrowserState::default(),
            workspace_custom_syntax: if is_workspace
                && (isolated || cfg!(test) || rune::is_headless())
            {
                crate::custom_syntax::load_workspace_custom_syntax(&root)
            } else {
                pica_markdown::CustomSyntaxRuleSet::default()
            },
            toggled_custom_blocks: BTreeSet::new(),
            toggled_callouts: BTreeSet::new(),
            toggled_details_blocks: BTreeSet::new(),
            code_lang_popover: None,
            table_menu: TableMenuState::new(),
            projection_menu: None,
            mermaid_zoom: MermaidZoomMap::new(),
            open_menu: None,
            open_submenu: None,
            viewport_height: crate::window::NOTEBOOK_DEFAULT_SIZE.1,
            viewport_width: if is_workspace {
                1200.0
            } else {
                crate::window::NOTEBOOK_DEFAULT_SIZE.0
            },
            theme_epoch: 1,
            last_theme_key: None,
            return_origin: None,
            waker: None,
            pending_startup_session,
            pending_session_restore_rx: None,
            cached_feishu_status: None,
            last_media_sync: None,
            media_viewports: Default::default(),
            last_math_warmup: None,
            last_math_prefetch: None,
            last_visible_row_start: 0,
            last_visible_row_range: None,
            saved_doc_scroll_anchors: std::collections::HashMap::new(),
            last_scroll_commit_at: 0.0,
            startup_ready_done: isolated,
            staged_open: StagedOpenHost::new(),
            pending_open: None,
            staged_open_tokens: BTreeMap::new(),
            pending_tab_restores: BTreeMap::new(),
            restore_nav_gen: 0,
            tracked_tasks: Vec::new(),
            save_errors: BTreeMap::new(),
            doc_flash: None,
            pending_initial_file: None,
            unsaved_prompt: None,
            discard_recovery_confirm: None,
            hidden_conflict_docs: BTreeSet::new(),
            collision_ui: crate::agent_inline_review::CollisionUiState::default(),
            watch_degraded_reported: None,
            pending_frame_save: None,
            pending_notebook_size_save: None,
            tab_context_menu: None,
            tab_overflow_open: None,
            dragging_tab: None,
            navigating_history: false,
            session_mode,
            move_to_workspace_modal: None,
            launcher_filter: rune::TextEdit::default(),
            launcher_selected: 0,
            launcher_last_filter: String::new(),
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
            glossary_global_dir: initial_glossary_global,
            glossary_rx: None,
            custom_syntax_rx: None,
            sidecar,
            comments_panel: crate::comments_panel::CommentsPanelState::default(),
            table_resize_preview: None,
            ephemeral_code_wrap: BTreeSet::new(),
            ephemeral_folded_code: BTreeSet::new(),
            external_plugins,
            plugin_approval_modal: None,
            last_plugin_panel_doc_sig: None,
        })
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

    pub(crate) fn reload_glossary_now(&mut self, root: &Path, global_dir: Option<&Path>) {
        self.glossary_root = root.to_path_buf();
        self.glossary_global_dir = global_dir.map(Path::to_path_buf);
        let (entries, records) = crate::definitions::load_workspace_glossary(root, global_dir);
        self.workspace_glossary = entries;
        self.workspace_glossary_records = records;
        self.glossary_epoch = self.glossary_epoch.wrapping_add(1);
    }

    pub(crate) fn schedule_glossary_reload(&mut self, root: PathBuf, global_dir: Option<PathBuf>) {
        self.glossary_root = root.clone();
        self.glossary_global_dir = global_dir.clone();
        if cfg!(test) || rune::is_headless() || self.waker.is_none() {
            let (entries, records) =
                crate::definitions::load_workspace_glossary(&root, global_dir.as_deref());
            self.workspace_glossary = entries;
            self.workspace_glossary_records = records;
            self.glossary_epoch = self.glossary_epoch.wrapping_add(1);
            self.workspace_custom_syntax =
                crate::custom_syntax::load_workspace_custom_syntax(&root);
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.glossary_rx = Some(rx);
        let (stx, srx) = std::sync::mpsc::channel();
        self.custom_syntax_rx = Some(srx);
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-glossary-load", move || {
            let loaded = crate::definitions::load_workspace_glossary(&root, global_dir.as_deref());
            let syntax = crate::custom_syntax::load_workspace_custom_syntax(&root);
            let _ = tx.send(loaded);
            let _ = stx.send(syntax);
            if let Some(w) = waker {
                w();
            }
        });
    }

    /// Installs the Rune [`Waker`] into every background host owned by this window.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        macro_rules! fan_out_waker {
            ($w:expr; $($field:expr => $method:ident),* $(,)?) => {
                $( $field.$method($w.clone()); )*
            };
        }
        self.waker = Some(waker.clone());
        self.files_panel.install_waker(waker.clone());
        self.inbox_panel.install_waker(waker.clone());
        if self.session_mode.is_quick_note() && !(cfg!(test) || rune::is_headless()) {
            self.inbox_panel.refresh_async(self.glossary_root.clone());
        }
        if self.session_mode.is_workspace() && !(cfg!(test) || rune::is_headless()) {
            self.schedule_glossary_reload(
                self.glossary_root.clone(),
                self.glossary_global_dir.clone(),
            );
        }
        fan_out_waker!(waker;
            self.session_persistence => install_waker,
            self.quick_open => install_waker,
            self.folder_browser => install_waker,
            self.problems => install_waker,
            self.review => install_waker,
            self.artifacts => install_waker,
            self.sync_panel => install_waker,
            self.publish_sidebar => set_waker,
            self.publish_wizard => set_waker,
            self.export_panel => install_waker,
            self.site_export => install_waker,
            self.site_visibility => install_waker,
            self.feishu => install_waker,
            self.comparison => install_waker,
            self.local_history => install_waker,
            self.recovery => start_async_scan,
            self.staged_open => install_waker,
            self.media_import => install_waker,
            self.doc_word_stats => install_waker,
            self.workspace_stats => install_waker,
            self.sidecar => install_waker,
        );
        for pdf in self.pdf_tabs.values_mut() {
            pdf.install_waker(waker.clone());
        }
        for res in self.resource_tabs.values_mut() {
            res.install_waker(waker.clone());
        }
    }

    /// Returns the PDF viewer state for `(slot, path)`, if open in that pane.
    #[must_use]
    pub(crate) fn pdf_tab(
        &self,
        slot: crate::dock::PaneSlotId,
        path: &WorkspacePath,
    ) -> Option<&PdfTabState> {
        self.pdf_tabs.get(&(slot, path.clone()))
    }

    /// Returns mutable PDF viewer state for `(slot, path)`, if open in that pane.
    #[must_use]
    pub(crate) fn pdf_tab_mut(
        &mut self,
        slot: crate::dock::PaneSlotId,
        path: &WorkspacePath,
    ) -> Option<&mut PdfTabState> {
        self.pdf_tabs.get_mut(&(slot, path.clone()))
    }

    /// Returns mutable PDF viewer state for the focused pane's active PDF tab, if any.
    #[must_use]
    pub(crate) fn active_pdf_tab_mut(&mut self) -> Option<&mut PdfTabState> {
        let path = match &self.active_surface {
            ActiveSurface::Pdf(path) => path.clone(),
            _ => return None,
        };
        let slot = self.dock.active_pane;
        self.pdf_tabs.get_mut(&(slot, path))
    }

    /// Opens or reuses a per-pane PDF viewer in `slot`, sharing the immutable parsed
    /// [`pica_pdf::PdfDocument`] when another pane already loaded `path`.
    pub(crate) fn open_pdf_in_slot(
        &mut self,
        slot: crate::dock::PaneSlotId,
        root: PathBuf,
        path: WorkspacePath,
        budget: &crate::rich_islands::RichIslandMemoryBudget,
    ) -> &mut PdfTabState {
        let key = (slot, path.clone());
        if !self.pdf_tabs.contains_key(&key) {
            let waker = self.waker.clone();
            let existing_source = self
                .pdf_tabs
                .iter()
                .find(|((_, p), pdf)| p == &path && pdf.document().is_some())
                .map(|(_, pdf)| pdf);
            let tab = if let Some(source) = existing_source {
                PdfTabState::fork_for_pane(source, Some(slot.key()), waker, Some(budget))
            } else {
                let mut tab = PdfTabState::open(root, path, waker);
                tab.set_pane_key(Some(slot.key()));
                tab.attach_memory_budget(budget);
                tab
            };
            self.pdf_tabs.insert(key.clone(), tab);
        } else if let Some(tab) = self.pdf_tabs.get_mut(&key) {
            tab.set_pane_key(Some(slot.key()));
        }
        self.pdf_tabs
            .get_mut(&key)
            .unwrap_or_else(|| unreachable!("pdf tab just inserted"))
    }

    /// Creates an independent split-pane PDF viewer in `to_slot` forked from `from_slot`'s
    /// parsed document, page, and zoom while keeping viewport/scroll/Find/cache per-pane.
    pub(crate) fn split_pdf_to_slot(
        &mut self,
        from_slot: crate::dock::PaneSlotId,
        to_slot: crate::dock::PaneSlotId,
        root: PathBuf,
        path: WorkspacePath,
        budget: &crate::rich_islands::RichIslandMemoryBudget,
    ) {
        let waker = self.waker.clone();
        let tab = if let Some(source) = self.pdf_tabs.get(&(from_slot, path.clone())) {
            PdfTabState::fork_for_pane(source, Some(to_slot.key()), waker, Some(budget))
        } else {
            let mut tab = PdfTabState::open(root, path.clone(), waker);
            tab.set_pane_key(Some(to_slot.key()));
            tab.attach_memory_budget(budget);
            tab
        };
        self.pdf_tabs.insert((to_slot, path), tab);
    }

    /// Moves a PDF viewer tab's per-pane state from `from_slot` to `to_slot`, updating
    /// its Rune element key prefix.
    pub(crate) fn move_pdf_tab(
        &mut self,
        from_slot: crate::dock::PaneSlotId,
        to_slot: crate::dock::PaneSlotId,
        path: &WorkspacePath,
    ) {
        if from_slot == to_slot {
            return;
        }
        if let Some(mut pdf) = self.pdf_tabs.remove(&(from_slot, path.clone())) {
            let dest_key = (to_slot, path.clone());
            self.pdf_tabs.entry(dest_key).or_insert_with(|| {
                pdf.set_pane_key(Some(to_slot.key()));
                pdf
            });
        }
    }

    /// Removes the PDF viewer state belonging exclusively to `(slot, path)`.
    pub(crate) fn remove_pdf_tab(&mut self, slot: crate::dock::PaneSlotId, path: &WorkspacePath) {
        self.pdf_tabs.remove(&(slot, path.clone()));
    }

    /// Removes all PDF viewer states owned by a closed split pane `slot`.
    pub(crate) fn remove_pdf_slot(&mut self, slot: crate::dock::PaneSlotId) {
        self.pdf_tabs.retain(|(s, _), _| *s != slot);
    }

    /// Synchronizes visibility gates when switching sidebar tabs or surfaces.
    pub(crate) fn sync_visibility(&mut self, workspace: &mut LiveWorkspace) {
        let folder_visible = self.active_surface == ActiveSurface::FolderBrowser;
        self.folder_browser.set_visible(folder_visible);
        let problems_visible = self.active_surface == ActiveSurface::Problems;
        self.problems.set_visible(problems_visible, workspace);
        self.review.set_visible(
            self.active_surface == ActiveSurface::Review,
            workspace.mcp_mut(),
        );
        self.tasks
            .set_page_visible(self.active_surface == ActiveSurface::Tasks);
        let artifacts_visible = self.active_surface == ActiveSurface::Artifacts;
        let artifact_live = artifacts_visible
            .then(|| {
                let target = self.artifacts.selected_target_path()?;
                let rel = workspace.resolve(target).ok()?;
                let doc_id = workspace.find_open(&rel)?;
                Some(workspace.document(doc_id)?.text().to_string())
            })
            .flatten();
        self.artifacts.set_visible(artifacts_visible, artifact_live);
        let pub_visible = !self.sidebar_collapsed && self.sidebar_tab == SidebarTab::Publish;
        self.publish_sidebar.set_visible(pub_visible);
        let settings_open = matches!(
            self.active_surface,
            ActiveSurface::Settings | ActiveSurface::SyntaxStudio
        );
        for ((slot, path), pdf) in &mut self.pdf_tabs {
            let mounted = !settings_open
                && self
                    .dock
                    .panes
                    .get(slot)
                    .and_then(crate::dock::DockPane::active_tab)
                    .is_some_and(|tab| matches!(tab, PaneTab::Pdf(p) if p == path));
            pdf.set_visible(mounted);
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
        if transition.is_disabled(plugin_ids::MERMAID) {
            self.mermaid_zoom.clear();
        }
        self.files_panel.sync_from_session(
            workspace,
            settings.plugins.enabled(plugin_ids::SITE_PUBLISHING),
        );
        self.sync_visibility(workspace);
    }
}
