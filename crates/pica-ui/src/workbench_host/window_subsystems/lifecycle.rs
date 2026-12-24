//! Initialization, waker fan-out, visibility syncing, and plugin transitions on [`WindowSubsystems`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pica_markdown::CustomSyntaxRuleSet;
use pica_publish::Registry as PublishRegistry;
use pica_settings::{Settings, user_data_dir};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::WorkspaceSession;
use rune::Waker;

use super::WindowSubsystems;
use crate::agent_inline_review::CollisionUiState;
use crate::artifact_panel::ArtifactPanelState;
use crate::async_slot::{TaskSlot, WakerSlot};
use crate::comments_panel::CommentsPanelState;
use crate::comparison::ComparisonDialog;
use crate::dock::{DockPane, PaneTab, WindowDock};
use crate::editor_decorations::AgentDecorationStore;
use crate::export_panel::ExportPanel;
use crate::feishu_panel::FeishuHostState;
use crate::files_panel::{FilesNavMode, FilesPanel};
use crate::folders::FolderBrowserState;
use crate::glossary_panel::GlossaryBrowserState;
use crate::inbox_panel::{INBOX_SIDEBAR_DEFAULT_W, InboxPanel};
use crate::ipc_mcp_host::LiveWorkspace;
use crate::local_history::{LocalHistoryStore, LocalHistoryUiState};
use crate::media_import::MediaImportHost;
use crate::persistence::{
    AutosaveController, RecoveryController, SessionPersistence, StagedOpenHost,
};
use crate::plugin_runtime::ExternalPluginRuntime;
use crate::plugin_runtime::bridge::PanelSnapshotContext;
use crate::plugins::PluginTransition;
use crate::problems::ProblemsState;
use crate::publish_panel::{PublishSidebarState, PublishWizardState};
use crate::quick_open::QuickOpen;
use crate::review::ReviewState;
use crate::rich_islands::mermaid::MermaidZoomMap;
use crate::rich_islands::table::TableMenuState;
use crate::sidecar_host::SidecarHost;
use crate::site_export::SiteExportFlow;
use crate::site_visibility::SiteVisibilityDialog;
use crate::spell_host::SpellHost;
use crate::status_chrome::{NotificationCenterHost, TaskCenterHost, ToastHost};
use crate::sync_panel::SyncPanelState;
use crate::usage_stats::{DocWordStatsCache, WorkspaceStatsHost};
use crate::workbench_host::{
    ActiveSurface, SidebarTab, WindowSessionMode, scan_workspace_recent_markdown_notes,
};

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
            files_panel.set_nav_mode(FilesNavMode::DrillDown, workspace);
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

        let mut inbox_panel = InboxPanel::new();
        if is_quick_note && (isolated || cfg!(test) || rune::is_headless()) {
            inbox_panel.refresh_sync(&root);
        }

        let sidecar = SidecarHost::new(&root, &session_mode, isolated);
        let artifacts =
            ArtifactPanelState::new(root.clone(), isolated || cfg!(test) || rune::is_headless());
        let mut external_plugins = if isolated || cfg!(test) {
            ExternalPluginRuntime::new_in_memory()
        } else {
            let mut rt = ExternalPluginRuntime::new_persistent();
            rt.discover(
                None,
                is_workspace.then_some(root.as_path()),
                &settings.plugins,
            );
            rt
        };
        if is_workspace {
            let snap = PanelSnapshotContext {
                workspace_root: Some(root.clone()),
                ..PanelSnapshotContext::default()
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
            inbox_sidebar_width: INBOX_SIDEBAR_DEFAULT_W,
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
            spell: SpellHost::new(isolated),
            definition_popover: None,
            local_history: LocalHistoryStore::new(&root, isolated || !is_workspace),
            history_ui: LocalHistoryUiState::default(),
            doc_word_stats: DocWordStatsCache::default(),
            last_media_sync_at: None,
            workspace_stats: WorkspaceStatsHost::new(root.clone()),
            scattered_media_banner_dismissed: !is_workspace,
            expanded_glossary_blocks: BTreeSet::new(),
            expanded_frontmatter: BTreeSet::new(),
            workspace_glossary: initial_glossary_entries,
            workspace_glossary_records: initial_glossary_records,
            glossary_epoch: 1,
            glossary_browser: GlossaryBrowserState::default(),
            workspace_custom_syntax: if is_workspace
                && (isolated || cfg!(test) || rune::is_headless())
            {
                crate::custom_syntax::load_workspace_custom_syntax(&root)
            } else {
                CustomSyntaxRuleSet::default()
            },
            toggled_custom_blocks: BTreeSet::new(),
            toggled_callouts: BTreeSet::new(),
            toggled_details_blocks: BTreeSet::new(),
            toggled_heading_sections: BTreeSet::new(),
            ephemeral_bookmarks: BTreeMap::new(),
            last_bookmark_id: BTreeMap::new(),
            bookmarks_popover: None,
            code_lang_popover: None,
            slash_menu: crate::slash_menu::SlashMenuState::default(),
            table_menu: TableMenuState::new(),
            projection_menu: None,
            review_changes_menu_open: false,
            mermaid_zoom: MermaidZoomMap::new(),
            rich_editor: crate::rich_editor::RichBlockEditorState::default(),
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
            waker_slot: WakerSlot::new(),
            pending_startup_session,
            session_restore_slot: TaskSlot::new(),
            cached_feishu_status: None,
            last_media_sync: None,
            media_viewports: Default::default(),
            last_math_warmup: None,
            last_math_prefetch: None,
            last_visible_row_start: 0,
            saved_doc_scroll_anchors: HashMap::new(),
            last_scroll_commit_at: 0.0,
            startup_ready_done: isolated,
            staged_open: StagedOpenHost::new(),
            pending_open: None,
            staged_open_tokens: BTreeMap::new(),
            pending_tab_restores: BTreeMap::new(),
            restore_nav_gen: 0,
            tracked_tasks: Vec::new(),
            save_errors: BTreeMap::new(),
            last_saved_at: HashMap::new(),
            last_clock_secs: 0.0,
            pending_initial_file: None,
            unsaved_prompt: None,
            discard_recovery_confirm: None,
            hidden_conflict_docs: BTreeSet::new(),
            collision_ui: CollisionUiState::default(),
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
            empty_stage_slot: TaskSlot::new(),
            location_siblings: None,
            location_siblings_titles_slot: TaskSlot::new(),
            path_exists_cache: BTreeMap::new(),
            path_probe_slot: TaskSlot::new(),
            last_path_probe_sig: 0,
            last_tray_sig: 0,
            glossary_root: root,
            glossary_global_dir: initial_glossary_global,
            glossary_slot: TaskSlot::new(),
            sidecar,
            comments_panel: CommentsPanelState::default(),
            table_resize_preview: None,
            ephemeral_code_wrap: BTreeSet::new(),
            ephemeral_folded_code: BTreeSet::new(),
            external_plugins,
            plugin_approval_modal: None,
            last_plugin_panel_doc_sig: None,
            pending_plain_paste: false,
            copilot_spotlight: None,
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
        let _ = self.glossary_slot.spawn("pica-glossary-load", move || {
            let loaded = crate::definitions::load_workspace_glossary(&root, global_dir.as_deref());
            let syntax = crate::custom_syntax::load_workspace_custom_syntax(&root);
            (loaded, syntax)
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
        self.waker_slot.install(waker.clone());
        fan_out_waker!(waker;
            self.session_restore_slot => install_waker,
            self.empty_stage_slot => install_waker,
            self.location_siblings_titles_slot => install_waker,
            self.path_probe_slot => install_waker,
            self.glossary_slot => install_waker,
        );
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
                    .and_then(DockPane::active_tab)
                    .is_some_and(|tab| matches!(tab, PaneTab::Pdf(p) if p == path));
            pdf.set_visible(mounted);
        }
        for ((slot, path), res) in &mut self.resource_tabs {
            let mounted = !settings_open
                && self
                    .dock
                    .panes
                    .get(slot)
                    .and_then(DockPane::active_tab)
                    .is_some_and(|tab| matches!(tab, PaneTab::Resource(p) if p == path));
            res.set_visible(mounted);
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
