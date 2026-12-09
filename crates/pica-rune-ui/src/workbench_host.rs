//! Master workbench orchestration bridging all Rune UI panels, overlays,
//! multi-pane dock, persistence, IPC/MCP, and plugin lifecycle transitions into
//! [`crate::state::WorkbenchState`] and [`crate::state::WindowState`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use pica_github::{Client as GitHubClient, Endpoints as GitHubEndpoints};
use pica_mcp::{McpServer, ServerConfig};
use pica_publish::{
    MemoryCredentials, PublishContext, PublishService, Registry as PublishRegistry,
};
use pica_settings::{MarkdownViewMode, Settings, user_config_path, user_data_dir};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workbench::quit::QuitConfirmation;
use pica_workbench::tasks::{Completion, Scope as TaskScope, TaskKind};
use pica_workspace::{WorkspaceConfig, WorkspacePath, WorkspaceSession};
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
use crate::git_panel::{GitHostAction, GitPanelState};
use crate::github_panel::{
    DocsPublishContext, GitHubHostAction, GitHubHostState, GitHubNoticeKind,
};
use crate::i18n::LocaleHost;
use crate::ipc_mcp_host::{IpcEvent, SingleInstanceHost, WorkspacePool, map_write_mode};
use crate::media_import::{
    ImportEvent, MediaImportHost, commit_imported_references, partition_dropped_files,
};
use crate::menus::MenuCommand;
use crate::pdf_viewer::{PdfAction, PdfTabState};
use crate::persistence::{AutosaveController, RecoveryController, SaveFlow, SessionPersistence};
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
    /// Git source control (`git_panel`).
    Git,
    /// Static site publish targets (`publish_panel`).
    Publish,
}

/// Active main-pane surface displayed inside a window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ActiveSurface {
    /// Active Markdown or plain-text editor document (default).
    #[default]
    Document,
    /// Gallery / List / Columns Folder Browser (`folders`).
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

/// Application-wide subsystems shared across all native windows.
pub(crate) struct AppSubsystems {
    /// Active locale state synchronized with `settings.general.language`.
    pub(crate) locale: LocaleHost,
    /// Disjoint multi-window workspace pool (`Open Folder` in new independent windows).
    pub(crate) workspace_pool: WorkspacePool,
    /// Optional single-instance Unix IPC listener (enabled in desktop runs, `None` in tests).
    pub(crate) single_instance: Option<SingleInstanceHost>,
    /// Shared rich editor islands (RaTeX math, native Mermaid, Tree-sitter highlight, media).
    pub(crate) islands: RichIslandHub,
    /// App-wide GitHub OAuth account, device flow, repo creation, and Docs Site publish.
    pub(crate) github: GitHubHostState,
    /// Shared MCP server backing Agent Review Center and Live-Attached MCP sessions.
    pub(crate) mcp_server: McpServer,
    /// macOS 2-second double-`Cmd+Q` quit confirmation state.
    pub(crate) quit_confirmation: QuitConfirmation<String>,
}

impl AppSubsystems {
    /// Initializes application-wide subsystems for `workspace_root`.
    pub(crate) fn new(
        workspace_root: &Path,
        settings: &Settings,
        isolated: bool,
    ) -> Result<Self, WorkbenchError> {
        let locale = LocaleHost::new(settings.general.language);
        let mcp_workspace = WorkspaceSession::open(workspace_root, WorkspaceConfig::default())?;
        let mcp_config = ServerConfig {
            mode: map_write_mode(settings.mcp.write_mode),
            ..ServerConfig::default()
        };
        let mut mcp_server = McpServer::new(mcp_workspace, mcp_config);
        mcp_server.set_agent_review(settings.mcp.allow_agent_review);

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
            None
        } else {
            SingleInstanceHost::acquire_user().ok()
        };
        Ok(Self {
            locale,
            workspace_pool: WorkspacePool::default(),
            single_instance,
            islands: RichIslandHub::new(),
            github,
            mcp_server,
            quit_confirmation: QuitConfirmation::default(),
        })
    }

    /// Installs the Rune [`Waker`] into app-level background hosts.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.islands.install_waker(waker.clone());
        self.github.set_waker(waker);
    }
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
    /// Gallery / List / Columns Folder Browser.
    pub(crate) folder_browser: FolderBrowserState,
    /// Open read-only virtualized PDF tabs keyed by workspace path.
    pub(crate) pdf_tabs: BTreeMap<WorkspacePath, PdfTabState>,
    /// Open read-only image / audio / video / binary resource tabs keyed by workspace path.
    pub(crate) resource_tabs: BTreeMap<WorkspacePath, ResourceTabState>,
    /// Workspace Problems & QuickFix page.
    pub(crate) problems: ProblemsState,
    /// Agent Review Center page.
    pub(crate) review: ReviewState,
    /// Git Source Control sidebar panel.
    pub(crate) git_panel: GitPanelState,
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
    /// Remembered last `(dark, font_size_bits)` pair for theme-epoch detection.
    pub(crate) last_theme_key: Option<(bool, u32)>,
    /// Smart return origin for the Document Location bar.
    pub(crate) return_origin: Option<ReturnOrigin>,
    /// Optional waker copy for tabs created lazily (PDF / Resource).
    pub(crate) waker: Option<Waker>,
    /// Deferred startup session loaded from disk and restored in `App::on_ready`
    /// after Frame 1 with `tx.instant()`.
    pub(crate) pending_startup_session: Option<pica_settings::SessionState>,
    /// Cached Feishu link badge updated in `poll_all` (zero disk I/O in `view()`).
    pub(crate) cached_feishu_status: Option<crate::status_chrome::FeishuSyncBadge>,
    /// Last `(doc_id, revision, projection)` whose media embeds were synchronized off-view.
    pub(crate) last_media_sync: Option<(
        pica_workspace::DocumentId,
        u64,
        pica_editor::ProjectionPolicy,
    )>,
    /// Whether deferred post-first-frame startup (`on_app_ready`) has already run.
    pub(crate) startup_ready_done: bool,
}

impl WindowSubsystems {
    /// Initializes all per-window subsystems for `workspace`.
    pub(crate) fn new(
        workspace: &WorkspaceSession,
        settings: &Settings,
        isolated: bool,
        auxiliary: bool,
    ) -> Self {
        let root = workspace.root().to_path_buf();
        let config = *workspace.config();
        let site_enabled = settings.plugins.enabled(plugin_ids::SITE_PUBLISHING);
        let mut files_panel = FilesPanel::new(workspace, site_enabled);
        let folder_browser = FolderBrowserState::new(workspace);

        let mut problems = ProblemsState::new();
        problems.set_enabled(settings.plugins.enabled(plugin_ids::MARKDOWN_CHECKS));

        let mut review = ReviewState::new();
        review.set_enabled(settings.plugins.enabled(plugin_ids::AGENT_REVIEW));

        let mut git_panel = GitPanelState::new(&root);
        git_panel.set_enabled(settings.plugins.enabled(plugin_ids::GIT));
        git_panel.set_push_command(settings.git.push_command);
        git_panel.set_site_publish_enabled(site_enabled);

        let publish_registry = Arc::new(PublishRegistry::builtin());
        let publish_sidebar = PublishSidebarState::new(root.clone(), config, publish_registry);

        let (recovery, session_persistence, pending_startup_session) = if isolated {
            (
                RecoveryController::disabled(),
                SessionPersistence::in_memory(),
                None,
            )
        } else {
            let data_dir = user_data_dir();
            let config_dir = user_config_path()
                .parent()
                .map_or_else(|| data_dir.clone(), Path::to_path_buf);
            let recovery = RecoveryController::open(data_dir.join("recovery"));
            let (session_persistence, session) =
                SessionPersistence::load_for_workspace(&config_dir, &root, auxiliary);
            files_panel
                .restore_gitignore_visibility(session_persistence.show_gitignored, workspace);
            let pending = (!auxiliary && !session.panes.is_empty()).then_some(session);
            (recovery, session_persistence, pending)
        };

        let feishu = if isolated {
            FeishuHostState::with_store_root(root.join(".pica-test-feishu"))
        } else {
            FeishuHostState::new()
        };

        Self {
            sidebar_tab: SidebarTab::Files,
            sidebar_collapsed: settings.layout.sidebar_collapsed,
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
            git_panel,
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
            table_menu: TableMenuState::new(),
            mermaid_zoom: MermaidZoomMap::new(),
            open_menu: None,
            viewport_width: 1200.0,
            theme_epoch: 1,
            last_theme_key: None,
            return_origin: None,
            waker: None,
            pending_startup_session,
            cached_feishu_status: None,
            last_media_sync: None,
            startup_ready_done: isolated,
        }
    }

    /// Installs the Rune [`Waker`] into every background host owned by this window.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker.clone());
        self.quick_open.install_waker(waker.clone());
        self.folder_browser.install_waker(waker.clone());
        self.problems.install_waker(waker.clone());
        self.review.install_waker(waker.clone());
        self.git_panel.install_waker(waker.clone());
        self.publish_sidebar.set_waker(waker.clone());
        self.publish_wizard.set_waker(waker.clone());
        self.export_panel.install_waker(waker.clone());
        self.site_export.install_waker(waker.clone());
        self.feishu.install_waker(waker.clone());
        self.save_flow.install_waker(waker.clone());
        self.media_import.install_waker(waker.clone());
        for pdf in self.pdf_tabs.values_mut() {
            pdf.install_waker(waker.clone());
        }
        for res in self.resource_tabs.values_mut() {
            res.install_waker(waker.clone());
        }
    }

    /// Synchronizes visibility gates when switching sidebar tabs or surfaces.
    pub(crate) fn sync_visibility(&mut self, workspace: &WorkspaceSession, mcp: &mut McpServer) {
        let folder_visible = self.active_surface == ActiveSurface::FolderBrowser;
        self.folder_browser.set_visible(folder_visible);
        let problems_visible = self.active_surface == ActiveSurface::Problems;
        self.problems.set_visible(problems_visible, workspace);
        let review_visible = self.active_surface == ActiveSurface::Review;
        self.review.set_visible(review_visible, mcp);
        let git_visible = !self.sidebar_collapsed && self.sidebar_tab == SidebarTab::Git;
        self.git_panel.set_visible(git_visible);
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
        workspace: &WorkspaceSession,
        mcp: &mut McpServer,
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
            self.problems.set_enabled(true);
            self.problems.recompute_active_rows(workspace);
        }
        if transition.is_disabled(plugin_ids::AGENT_REVIEW) {
            self.review.stop_review();
            if self.active_surface == ActiveSurface::Review {
                self.active_surface = ActiveSurface::Document;
            }
        } else if transition.is_enabled(plugin_ids::AGENT_REVIEW) {
            self.review.set_enabled(true);
        }
        if transition.is_disabled(plugin_ids::GIT) {
            self.git_panel.set_enabled(false);
            if self.sidebar_tab == SidebarTab::Git {
                self.sidebar_tab = SidebarTab::Files;
            }
        } else if transition.is_enabled(plugin_ids::GIT) {
            self.git_panel.set_enabled(true);
        }
        if transition.is_disabled(plugin_ids::DOCUMENT_EXPORT) {
            self.export_panel.retire();
        }
        if transition.is_disabled(plugin_ids::SITE_PUBLISHING) {
            self.site_export.retire();
            self.site_visibility.close();
            self.publish_wizard.cancel_and_close();
            self.git_panel.set_site_publish_enabled(false);
            if self.sidebar_tab == SidebarTab::Publish {
                self.sidebar_tab = SidebarTab::Files;
            }
        } else if transition.is_enabled(plugin_ids::SITE_PUBLISHING) {
            self.site_export.activate();
            self.git_panel.set_site_publish_enabled(true);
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
        self.sync_visibility(workspace, mcp);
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
    let scale = tx.scale().max(1.0);
    if let Some(w) = state.windows.get_mut(window_key)
        && (w.display_scale - scale).abs() > f32::EPSILON
    {
        w.display_scale = scale;
        changed = true;
    }
    changed |= state.app.islands.poll(scale);
    if state.app.islands.media.has_active_player() {
        tx.wake_at(now + 1.0 / 30.0);
        changed = true;
    }
    changed |= state.app.github.poll(now, Some(tx));
    let gh_notices = state.app.github.take_notices();
    let gh_actions = state.app.github.take_actions();
    let gh_signed_in = state.app.github.is_signed_in();

    // Poll workspace filesystem watcher once per frame.
    let fs_update = state.workspace.poll_file_events();
    if !fs_update.changes.is_none() {
        changed = true;
        for window in state.windows.values_mut() {
            window
                .sub
                .files_panel
                .refresh_changes(&fs_update.changes, &state.workspace);
            window
                .sub
                .folder_browser
                .on_file_changes(&state.workspace, &fs_update.changes);
            window.sub.git_panel.refresh();
        }
    }

    // Poll Unix single-instance IPC (desktop open requests & Live MCP frames).
    let applied_settings = state
        .windows
        .get(window_key)
        .map(|w| w.settings_panel.applied_settings())
        .unwrap_or_default();
    let live_mcp_enabled = applied_settings.plugins.enabled(plugin_ids::LIVE_MCP);
    let ipc_events = state
        .app
        .single_instance
        .as_ref()
        .map(|ipc| ipc.poll(live_mcp_enabled, &applied_settings.mcp.credentials))
        .unwrap_or_default();
    for event in ipc_events {
        changed = true;
        match event {
            IpcEvent::Activate => {
                tx.focus_window(window_key);
            }
            IpcEvent::OpenPath(path) => {
                if let Some(rel) = path.to_str() {
                    let _ = open_workspace_path(state, window_key, rel, false, tx);
                }
            }
            IpcEvent::LiveMcpMessage { payload, .. } => {
                let _ = state.app.mcp_server.handle_live_message(1, &payload);
                if let Some(w) = state.windows.get_mut(window_key) {
                    w.sub.review.notify_changed(&mut state.app.mcp_server);
                }
            }
        }
    }

    // Check locale synchronization & theme epoch invalidation for math/mermaid caches.
    if state.app.locale.apply(applied_settings.general.language) {
        changed = true;
    }
    let theme_key = (
        applied_settings.appearance.theme == pica_settings::ThemeSetting::Dark,
        applied_settings.typography.font_size.to_bits(),
    );
    if let Some(window) = state.windows.get_mut(window_key)
        && window.sub.last_theme_key != Some(theme_key)
    {
        window.sub.last_theme_key = Some(theme_key);
        window.sub.theme_epoch = window.sub.theme_epoch.saturating_add(1);
        state.app.islands.sync_theme_epoch(window.sub.theme_epoch);
    }

    // 2. Poll window-scoped hosts.
    let mut deferred_git_actions = Vec::new();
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
        changed |= window.search_host.drain(&state.workspace);
        changed |= window.settings_panel.poll();
        if let Some(transition) = window.settings_panel.take_plugin_transition() {
            plugin_transition = Some(transition);
            changed = true;
        }
        let applied = window.settings_panel.applied_settings();
        window
            .sub
            .git_panel
            .set_github_context(applied.plugins.enabled(plugin_ids::GITHUB), gh_signed_in);
        window
            .sub
            .git_panel
            .set_push_command(applied.git.push_command);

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

        // Synchronize active document media embeds and Feishu link badge off-view
        // so `view()` performs zero filesystem I/O.
        let note_media_enabled = applied.plugins.enabled(plugin_ids::NOTE_MEDIA);
        if !note_media_enabled {
            window.sub.last_media_sync = None;
        }
        if let Some(id) = active_id
            && let Some(rev) = active_rev
        {
            let rev_u64 = rev.get();
            if note_media_enabled
                && let Some(doc) = state.workspace.document(id)
                && let Some(pane_id) = window.pane.pane(id)
                && let Some(pane) = doc.pane(pane_id)
                && let Some(path) = active_path.as_ref()
            {
                let sync_key = (id, rev_u64, pane.projection());
                if window.sub.last_media_sync != Some(sync_key) {
                    window.sub.last_media_sync = Some(sync_key);
                    let embeds = crate::rich_islands::media::detect_media_embeds(doc, pane);
                    state.app.islands.media.sync_media(
                        window_key,
                        path.as_str(),
                        rev,
                        &state.workspace.media_files(path),
                        &embeds,
                        crate::rich_islands::media::IMAGE_BOX_POINTS,
                    );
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

        // Caret blink cadence while the editor has focus (disabled in headless runs for determinism).
        if window.editor_focused
            && !rune::is_headless()
            && window.sub.active_surface == ActiveSurface::Document
            && active_id.is_some()
        {
            const BLINK_PERIOD: f64 = 0.55;
            let elapsed = (now - window.caret_activity_at).max(0.0);
            let step = (elapsed / BLINK_PERIOD).floor();
            let visible = (step as u64).is_multiple_of(2);
            if window.caret_blink_visible != visible {
                window.caret_blink_visible = visible;
                changed = true;
            }
            let next_edge = window.caret_activity_at + (step + 1.0) * BLINK_PERIOD;
            tx.wake_at(next_edge.max(now + 0.05));
        } else if !window.caret_blink_visible {
            window.caret_blink_visible = true;
        }

        // Quick Open, Folder Browser, Problems, Review.
        changed |= window.sub.quick_open.poll();
        changed |= window.sub.folder_browser.poll();
        changed |= window.sub.problems.poll(&state.workspace);
        let review_actions = window.sub.review.poll(&mut state.app.mcp_server);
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

        // Git, Publish, Export, Site Export, Feishu.
        let git_actions = window.sub.git_panel.poll();
        if !git_actions.is_empty() {
            changed = true;
            deferred_git_actions.extend(git_actions);
        }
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
            if matches!(event, ExportTerminalEvent::Succeeded { .. }) {
                let tok = window.sub.tasks.begin(
                    TaskKind::Export,
                    TaskScope::Workspace,
                    toast.message.clone(),
                );
                window.sub.tasks.finish(
                    tok,
                    Completion::Succeeded,
                    toast.message.clone(),
                    Vec::new(),
                    action.clone().into_iter().collect::<Vec<_>>(),
                );
            }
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
            let _ = &event;
            if matches!(event, SiteExportTerminalEvent::Succeeded { .. }) {
                changed = true;
            }
            deferred_toasts.push(ToastItem {
                severity,
                title: toast.message,
                description: None,
                action,
                duration_secs: None,
            });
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
                    if let Some(rel) = state.workspace.document_path(doc_id).cloned() {
                        window.sub.recovery.discard(state.workspace.root(), &rel);
                    }
                }
                Ok(pica_workspace::SaveOutcome::Superseded) => {
                    window.sub.autosave.mark_conflict(doc_id);
                }
                Err(pica_workspace::WorkspaceError::DiskChanged { .. }) => {
                    window.sub.autosave.mark_conflict(doc_id);
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Warning,
                        title: crate::i18n::tr("save_state.conflict"),
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
                Err(error) => {
                    let kind = match &error {
                        pica_workspace::WorkspaceError::Io { source, .. } => source.kind(),
                        _ => std::io::ErrorKind::Other,
                    };
                    if window.sub.autosave.should_report_failure(doc_id, kind) {
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Error,
                            title: error.to_string(),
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
        if window.sub.recovery.flush_due(&state.workspace, now_inst) > 0 {
            changed = true;
        }

        // Background media import completions.
        for event in window.sub.media_import.drain() {
            changed = true;
            if let ImportEvent::Finished(batch) = event {
                let raw_ts = state.next_timestamp;
                state.next_timestamp = state.next_timestamp.checked_add(1).unwrap_or(1);
                let ts = pica_buffer::Timestamp::from_millis(raw_ts);
                if let Some(doc) = state.workspace.document_mut(batch.document) {
                    match commit_imported_references(
                        doc,
                        batch.pane,
                        batch.track,
                        &batch.stored,
                        ts,
                    ) {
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
        }

        // Prune expired 5s Agent edit highlights and schedule wake for the next expiry.
        if let Some(doc_id) = active_id
            && let Some(doc) = state.workspace.document_mut(doc_id)
            && window.sub.agent_decorations.prune_expired(doc, now_inst)
        {
            changed = true;
        }
        if let Some(expiry) = window.sub.agent_decorations.next_expiry() {
            let remaining = expiry.saturating_duration_since(now_inst).as_secs_f64();
            tx.wake_at(now + remaining.max(0.01));
        }

        // Drain Toast timers.
        changed |= window.sub.toasts.poll(now, tx);

        for toast in deferred_toasts {
            window.sub.toasts.push(None, toast, now, Some(tx));
            changed = true;
        }
    }

    // Apply plugin transitions across app + all windows.
    if let Some(transition) = plugin_transition {
        let applied = state
            .windows
            .get(window_key)
            .map(|w| w.settings_panel.applied_settings())
            .unwrap_or_default();
        state.app.islands.apply_plugin_transition(&transition);
        if transition.is_disabled(plugin_ids::LIVE_MCP) {
            let _ = state.app.mcp_server.end_all_live_sessions();
        }
        state
            .app
            .github
            .set_site_publishing_enabled(applied.plugins.enabled(plugin_ids::SITE_PUBLISHING));
        if transition.is_disabled(plugin_ids::GITHUB) {
            state.app.github.teardown();
        }
        for window in state.windows.values_mut() {
            window.sub.apply_plugin_transition(
                &transition,
                &applied,
                &state.workspace,
                &mut state.app.mcp_server,
            );
        }
    }

    // Dispatch deferred cross-subsystem actions.
    for action in gh_actions {
        dispatch_github_action(state, window_key, action, tx);
    }
    for action in deferred_git_actions {
        dispatch_git_action(state, window_key, action, tx);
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

    changed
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
        let already_open = state
            .workspace
            .open_documents()
            .find_map(|(doc_id, path)| (path == &resolved).then_some(doc_id))
            .is_some_and(|doc_id| {
                state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.pane.tabs().contains(doc_id))
            });
        let id = state
            .route(window_key, |window| window.open_markdown(resolved.as_str()))
            .ok_or_else(|| WorkbenchError::Host("unknown window".to_owned()))??;
        let default_policy = match applied.editor.default_markdown_view {
            MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
            MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
        };
        if !already_open {
            state.route(window_key, |window| {
                window.set_projection(default_policy);
            });
        }
        if let Some(window) = state.windows.get_mut(window_key) {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Document;
            if let Some(pane) = window.sub.dock.active_mut() {
                pane.open_tab(PaneTab::Document(id), preview, None);
            }
            window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Document {
                    path: resolved.as_str().to_owned(),
                    offset: 0,
                });
            window
                .sub
                .session_persistence
                .record_recent(abs.clone(), pica_settings::RecentKind::File);
            window
                .sub
                .files_panel
                .follow_active(Some(&resolved), &state.workspace);
            window
                .sub
                .problems
                .set_active_document(Some(id), &state.workspace);
            window
                .sub
                .sync_visibility(&state.workspace, &mut state.app.mcp_server);
        }
        tx.focus(crate::view::EDITOR_KEY, false);
        return Ok(());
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
            window.sub.dock.history.visit(crate::dock::NavPlace::Pdf {
                path: resolved.as_str().to_owned(),
                page: 1,
            });
            window
                .sub
                .session_persistence
                .record_recent(abs.clone(), pica_settings::RecentKind::File);
            window
                .sub
                .sync_visibility(&state.workspace, &mut state.app.mcp_server);
        }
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
        window
            .sub
            .dock
            .history
            .visit(crate::dock::NavPlace::Resource {
                path: resolved.as_str().to_owned(),
            });
        window
            .sub
            .session_persistence
            .record_recent(abs, pica_settings::RecentKind::File);
        window
            .sub
            .sync_visibility(&state.workspace, &mut state.app.mcp_server);
    }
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
            .sub
            .sync_visibility(&state.workspace, &mut state.app.mcp_server);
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
            .sub
            .sync_visibility(&state.workspace, &mut state.app.mcp_server);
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
            state.route(window_key, |window| window.window.find.open());
            tx.focus(crate::find::QUERY_KEY, false);
        }
        CommandEffect::Quit => crate::window::request_workspace_quit(state, tx),
        CommandEffect::WorkspaceSearch => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.search_open = true;
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Search;
                window
                    .sub
                    .sync_visibility(&state.workspace, &mut state.app.mcp_server);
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
            if let Some(window) = state.windows.get_mut(window_key) {
                let recents = window.sub.session_persistence.app_state.recents().to_vec();
                window.sub.quick_open.open(&state.workspace, &recents);
            }
            tx.focus_when_shown(crate::quick_open::QUICK_OPEN_QUERY_KEY, false);
        }
        CommandEffect::OpenFolder => {
            let key = window_key.to_owned();
            let options = rune::FileDialogOptions {
                title: crate::i18n::tr("menu.open_folder"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_folder(options, move |host: &mut WorkbenchState, result, tx| {
                if let Ok(Some(folder)) = result {
                    let mcp_settings = host
                        .windows
                        .get(&key)
                        .map(|w| w.settings_panel.applied_settings().mcp)
                        .unwrap_or_default();
                    let _ = host.app.workspace_pool.attach(&folder, &mcp_settings);
                    match host.switch_workspace(&folder) {
                        Ok(()) => {
                            if let Some(w) = host.windows.get_mut(&key) {
                                w.sub.session_persistence.record_recent(
                                    folder.clone(),
                                    pica_settings::RecentKind::Folder,
                                );
                                w.sub.toasts.push_info(
                                    format!("Opened workspace {}", folder.display()),
                                    tx.clock(),
                                    Some(tx),
                                );
                            }
                        }
                        Err(err) => {
                            if let Some(w) = host.windows.get_mut(&key) {
                                w.sub
                                    .toasts
                                    .push_error(err.to_string(), tx.clock(), Some(tx));
                            }
                        }
                    }
                }
            });
        }
        CommandEffect::NewNote => {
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
        CommandEffect::SplitRight => {
            if let Some(window) = state.windows.get_mut(window_key) {
                let current_tab = window
                    .sub
                    .dock
                    .active_tab()
                    .cloned()
                    .or_else(|| window.pane.tabs().active().map(PaneTab::Document));
                let active = window.sub.dock.active_pane;
                if let Some(new_slot) = window
                    .sub
                    .dock
                    .split_pane(active, rune_kit::DockEdge::Right)
                    && let Some(tab) = current_tab
                    && !tab.is_singleton()
                    && let Some(pane) = window.sub.dock.panes.get_mut(&new_slot)
                {
                    pane.open_tab(tab, false, None);
                }
            }
        }
        CommandEffect::FocusNextPane => {
            if let Some(window) = state.windows.get_mut(window_key)
                && window.sub.dock.focus_next_pane()
            {
                sync_active_surface_from_dock(window);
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
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.sidebar_collapsed = !window.sub.sidebar_collapsed;
                window
                    .sub
                    .sync_visibility(&state.workspace, &mut state.app.mcp_server);
            }
        }
        CommandEffect::ToggleNotifications => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.toggle();
            }
        }
        CommandEffect::OpenFolders => open_folder_browser(state, window_key, None),
        CommandEffect::OpenProblems => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.settings_panel.set_open(false);
                window.sub.active_surface = ActiveSurface::Problems;
                window.sub.dock.open_singleton(PaneTab::Problems);
                window
                    .sub
                    .sync_visibility(&state.workspace, &mut state.app.mcp_server);
            }
        }
        CommandEffect::OpenReview => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.settings_panel.set_open(false);
                window.sub.active_surface = ActiveSurface::Review;
                window.sub.dock.open_singleton(PaneTab::Review);
                window
                    .sub
                    .sync_visibility(&state.workspace, &mut state.app.mcp_server);
            }
        }
        CommandEffect::OpenGit => select_sidebar_tab(state, window_key, SidebarTab::Git, tx),
        CommandEffect::OpenPublish => {
            select_sidebar_tab(state, window_key, SidebarTab::Publish, tx)
        }
        CommandEffect::InsertMedia => {
            open_insert_media_dialog(state, window_key, tx);
        }
        CommandEffect::ExportDocument => open_export_for_active(state, window_key),
        CommandEffect::ExportSite => start_site_export(state, window_key, tx),
        CommandEffect::ManageSiteVisibility => {
            let root = state.workspace.root().to_path_buf();
            let config = *state.workspace.config();
            if let Some(window) = state.windows.get_mut(window_key)
                && let Err(err) = window.sub.site_visibility.open(&root, config)
            {
                window.sub.toasts.push_error(err, tx.clock(), Some(tx));
            }
        }
        CommandEffect::PublishSite => open_publish_wizard(state, window_key, None),
        CommandEffect::PublishGitHubDocs => start_github_docs_publish(state, window_key),
        CommandEffect::GitHubSignIn => {
            state.app.github.start_sign_in(None);
        }
        CommandEffect::GitHubCreateRepo => {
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
        MenuCommand::About => {
            dispatch_command_effect(state, window_key, CommandEffect::Settings, tx);
        }
        MenuCommand::Quit => crate::window::request_workspace_quit(state, tx),
        MenuCommand::OpenFolder => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenFolder, tx);
        }
        MenuCommand::OpenFile => {
            dispatch_command_effect(state, window_key, CommandEffect::QuickOpen, tx);
        }
        MenuCommand::OpenRecent(path) => {
            let _ = open_workspace_path(state, window_key, &path, false, tx);
        }
        MenuCommand::ClearRecents => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.session_persistence.clear_recents();
            }
        }
        MenuCommand::NewFile => {
            dispatch_command_effect(state, window_key, CommandEffect::NewNote, tx);
        }
        MenuCommand::Save | MenuCommand::SaveAs => {
            state.route(window_key, |w| {
                let _ = w.save_active();
            });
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
            let closed_info = state.route(window_key, |w| {
                let id = w.active_document()?;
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
                        pane: w.sub.dock.active_pane,
                        target: ClosedTabTarget::Path(path),
                        projection,
                    });
                }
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
            if let Some(window) = state.windows.get_mut(window_key) {
                let active = window.sub.dock.active_pane;
                let _ = window.sub.dock.close_pane(active);
            }
        }
        MenuCommand::FocusNextPane => {
            dispatch_command_effect(state, window_key, CommandEffect::FocusNextPane, tx);
        }
        MenuCommand::PrevTab => {
            state.route(window_key, |w| {
                let tabs = w.tabs().tabs().to_vec();
                if tabs.len() > 1
                    && let Some(active) = w.active_document()
                    && let Some(pos) = tabs.iter().position(|&id| id == active)
                {
                    let prev = (pos + tabs.len() - 1) % tabs.len();
                    w.activate(tabs[prev]);
                }
            });
        }
        MenuCommand::NextTab => {
            state.route(window_key, |w| {
                let tabs = w.tabs().tabs().to_vec();
                if tabs.len() > 1
                    && let Some(active) = w.active_document()
                    && let Some(pos) = tabs.iter().position(|&id| id == active)
                {
                    let next = (pos + 1) % tabs.len();
                    w.activate(tabs[next]);
                }
            });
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
                    _ => pica_editor::ProjectionPolicy::LiveWysiwyg,
                };
                w.set_projection(next);
            });
        }
        actions::FORMAT_DOCUMENT_ID => {
            state.route(window_key, |w| {
                let _ = w.format_document();
            });
        }
        actions::TOGGLE_DRAFT_ID => {
            state.route(window_key, |w| {
                let _ = w.toggle_frontmatter_draft();
            });
        }
        actions::TABLE_OPERATIONS_ID => {
            let mut inside_table = false;
            if let Some(window) = state.windows.get_mut(window_key) {
                if let Some(id) = window.pane.tabs().active()
                    && let Some(pane_id) = window.pane.pane(id)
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
            let _ = open_workspace_path(state, window_key, &path, false, tx);
        }
        FilesAction::PreviewFile(path) => {
            let _ = open_workspace_path(state, window_key, &path, true, tx);
        }
        FilesAction::OpenSplit(path) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                let active = window.sub.dock.active_pane;
                let _ = window
                    .sub
                    .dock
                    .split_pane(active, rune_kit::DockEdge::Right);
            }
            let _ = open_workspace_path(state, window_key, &path, false, tx);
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
        FilesAction::PublishSite => open_publish_wizard(state, window_key, None),
        FilesAction::PublishGitHubDocs => start_github_docs_publish(state, window_key),
        FilesAction::ToggleSiteVisibility(_) | FilesAction::FilesMutated => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.folder_browser.refresh(&state.workspace);
                window.sub.git_panel.refresh();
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
        }
        FilesAction::Renamed { from, to, .. } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.folder_browser.rebase_path(&from, &to);
                window.sub.folder_browser.refresh(&state.workspace);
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
            let folder = state
                .windows
                .get(window_key)
                .map(|w| w.sub.folder_browser.folder.clone())
                .unwrap_or_default();
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.return_origin = Some(ReturnOrigin::Folder { folder });
            }
            let _ = open_workspace_path(state, window_key, &path, preview, tx);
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
            let _ = open_workspace_path(state, window_key, &path, false, tx);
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
            if let Some(active_id) = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
                && let Some(from) = state.workspace.document_path(active_id).cloned()
            {
                let name = path.file_name();
                if let Some(link) =
                    pica_workbench::links::relative_pdf_link(&from, &path, page, name)
                {
                    state.route(window_key, |w| {
                        let _ = w.insert_text(&link);
                    });
                }
            }
        }
        PdfAction::JumpedToPage(_) | PdfAction::RetryLoad => {}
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
        window
            .sub
            .dock
            .history
            .visit(crate::dock::NavPlace::Document {
                path: resolved.as_str().to_owned(),
                offset: 0,
            });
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
            .sub
            .sync_visibility(&state.workspace, &mut state.app.mcp_server);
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
                handle_editor_file_drop(s, &key, &paths, tx);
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
            .handle_command(command, &mut state.app.mcp_server),
        None => return,
    };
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

/// Dispatches an action emitted by [`GitPanelState`].
pub(crate) fn dispatch_git_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: GitHostAction,
    tx: &mut Tx,
) {
    match action {
        GitHostAction::SaveAllThen(op) => {
            let auth = state.app.github.https_auth().ok().flatten();
            let saved_ok = SaveFlow::save_all_sync(&mut state.workspace).is_ok();
            if let Some(window) = state.windows.get_mut(window_key) {
                if saved_ok {
                    window.sub.git_panel.proceed(op, auth);
                } else {
                    window.sub.git_panel.save_failed();
                }
            }
        }
        GitHostAction::ReconcileOpenDocs => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.files_panel.refresh(&state.workspace);
                window.sub.folder_browser.refresh(&state.workspace);
            }
        }
        GitHostAction::OpenFile(rel) => {
            if let Some(s) = rel.to_str() {
                let _ = open_workspace_path(state, window_key, s, false, tx);
            }
        }
        GitHostAction::OpenGitHubSignIn => state.app.github.start_sign_in(None),
        GitHostAction::OpenCreateGitHubRepo => {
            let root = state.workspace.root().to_path_buf();
            let folder = crate::github_panel::folder_name(&root);
            state.app.github.open_create_repo(root, folder);
        }
        GitHostAction::OpenPublishWizard => open_publish_wizard(state, window_key, None),
        GitHostAction::OpenExternalUrl(url) => {
            let _ = tx.open_url(&url);
        }
        GitHostAction::Toast(msg) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
        GitHostAction::TaskStarted { .. } | GitHostAction::TaskFinished { .. } => {}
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
        GitHubHostAction::RepositoryCreated(_) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.git_panel.refresh();
            }
        }
        GitHubHostAction::DocsSitePublished { url, .. } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.publish_sidebar.refresh();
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
        PublishHostAction::TargetPublished { url, .. } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.publish_sidebar.refresh();
                window.sub.git_panel.refresh();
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
                        && let Some(pane_id) = w.window.pane.pane(doc_id)
                        && let Some(doc) = w.workspace.document_mut(doc_id)
                    {
                        let end = doc.text().end();
                        let rev = doc.revision();
                        let edit =
                            pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                                pica_buffer::BufferOffset::ZERO..end,
                                text,
                            )]);
                        let _ = doc.commit(
                            Some(pane_id),
                            &edit,
                            Some(rev),
                            pica_buffer::Timestamp::from_millis(0),
                        );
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
        StatusAction::CopyDocumentPath(path) => {
            tx.copy(path);
        }
        StatusAction::SyncFeishu => {
            dispatch_feishu_command(state, window_key, FeishuCommand::Sync, None, tx);
        }
        StatusAction::ToggleProjection => {
            dispatch_action_id(
                state,
                window_key,
                pica_workbench::actions::TOGGLE_PROJECTION_ID,
                tx,
            );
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
                window.sub.tasks.cancel(task_id);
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
        LocationAction::OpenFolder(folder) => {
            open_folder_browser(state, window_key, Some(&folder));
        }
        LocationAction::RetrySave => {
            state.route(window_key, |w| {
                let _ = w.save_active();
            });
        }
        LocationAction::CompareConflict => open_disk_comparison_for_active(state, window_key),
        LocationAction::FormatDocument => {
            dispatch_action_id(
                state,
                window_key,
                pica_workbench::actions::FORMAT_DOCUMENT_ID,
                tx,
            );
        }
        LocationAction::ExportDocument => open_export_for_active(state, window_key),
    }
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
        ComparisonResolution::KeepMine(ComparisonKind::DiskConflict { document, .. }) => {
            if state.workspace.save_document(document).is_ok()
                && let Some(window) = state.windows.get_mut(window_key)
            {
                window.sub.autosave.clear_conflict(document);
            }
        }
        ComparisonResolution::ReloadDisk(ComparisonKind::DiskConflict { document, .. }) => {
            if state.workspace.reload_document_from_disk(document).is_ok()
                && let Some(window) = state.windows.get_mut(window_key)
            {
                window.sub.autosave.clear_conflict(document);
            }
        }
        ComparisonResolution::SaveCopy(ComparisonKind::DiskConflict { document, .. }) => {
            if let Some(rel) = state.workspace.document_path(document).cloned() {
                let copy_name = format!("{}-copy.md", rel.as_str().trim_end_matches(".md"));
                let content = state
                    .workspace
                    .document(document)
                    .map(|d| d.text().to_string())
                    .unwrap_or_default();
                if let Ok(copy_path) = state.workspace.resolve(&copy_name)
                    && state
                        .workspace
                        .create_file(&copy_path, &content, false)
                        .is_ok()
                {
                    let _ = open_workspace_path(state, window_key, copy_path.as_str(), false, tx);
                }
            }
        }
        ComparisonResolution::KeepMine(_)
        | ComparisonResolution::ReloadDisk(_)
        | ComparisonResolution::SaveCopy(_)
        | ComparisonResolution::Dismiss => {}
    }
}

/// Handles external files dropped directly onto the Markdown editor surface.
pub(crate) fn handle_editor_file_drop(
    state: &mut WorkbenchState,
    window_key: &str,
    paths: &[PathBuf],
    tx: &mut Tx,
) {
    let Some((doc_id, pane_id, doc_path, note_media, asset_dir)) =
        state.windows.get(window_key).and_then(|w| {
            let doc_id = w.pane.tabs().active()?;
            let pane_id = w.pane.pane(doc_id)?;
            let doc_path = state.workspace.document_path(doc_id)?.clone();
            let applied = w.settings_panel.applied_settings();
            Some((
                doc_id,
                pane_id,
                doc_path,
                applied.plugins.enabled(plugin_ids::NOTE_MEDIA),
                applied.files.asset_directory,
            ))
        })
    else {
        return;
    };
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
            &asset_dir,
            track,
            partitioned.media,
        )
    {
        window
            .sub
            .toasts
            .push_error(err.to_string(), tx.clock(), Some(tx));
    }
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
                &mut host
                    .windows
                    .get_mut(&key)
                    .unwrap_or_else(|| unreachable!("window exists"))
                    .sub
                    .site_export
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
            credentials: Arc::new(MemoryCredentials::new()),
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

/// Deferred post-first-frame startup (`App::on_ready`): restores persisted
/// workspace tabs (when no explicit CLI document was opened), reloads Feishu
/// link metadata off the critical first-frame path, and surfaces any crash
/// recovery report — landing with `tx.instant()` so launch stays still.
pub(crate) fn on_app_ready(state: &mut WorkbenchState, tx: &mut Tx) {
    let key = crate::state::MAIN_WINDOW_KEY;
    let has_open_doc = state
        .windows
        .get(key)
        .is_some_and(|w| w.pane.tabs().active().is_some());
    let pending = state
        .windows
        .get_mut(key)
        .and_then(|w| w.sub.pending_startup_session.take());
    if let Some(window) = state.windows.get_mut(key) {
        window.sub.feishu.reload_links(&state.workspace);
    }
    if !has_open_doc && let Some(session) = pending {
        for (pane_idx, pane_sess) in session.panes.iter().enumerate() {
            if pane_idx > 0
                && let Some(window) = state.windows.get_mut(key)
            {
                let active = window.sub.dock.active_pane;
                let _ = window
                    .sub
                    .dock
                    .split_pane(active, rune_kit::DockEdge::Right);
            }
            let mut active_path = None;
            for (tab_idx, tab) in pane_sess.tabs.iter().enumerate() {
                let _ = open_workspace_path(state, key, &tab.path, false, tx);
                if pane_sess.active == Some(tab_idx) {
                    active_path = Some(tab.path.as_str());
                }
            }
            if let Some(path) = active_path {
                let _ = open_workspace_path(state, key, path, false, tx);
            }
        }
    }
    if let Some(window) = state.windows.get_mut(key)
        && let Some(report) = window.sub.recovery.startup_report()
        && !report.drafts.is_empty()
    {
        let count = report.drafts.len();
        window.sub.notifications.show_global(
            pica_workbench::NoticeKind::Recovery,
            pica_workbench::NoticeSeverity::Warning,
            format!("{count} crash recovery draft(s) available"),
            "Unsaved changes from an earlier session were preserved in recovery storage.",
        );
    }
    tx.instant();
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
    let Some(id) = window.pane.tabs().active() else {
        return false;
    };
    let Some(path) = state.workspace.document_path(id) else {
        return false;
    };
    let Some(pane_id) = window.pane.pane(id) else {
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
            .sub
            .sync_visibility(&state.workspace, &mut state.app.mcp_server);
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
}
