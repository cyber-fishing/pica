//! The workbench: the window root that arranges the sidebar, the tab strip,
//! the active editor, the find bar and the status bar around one workspace.

mod app_actions;
mod app_state;
mod autosave;
mod closed_tabs;
mod command_palette;
mod comparison;
pub(crate) mod desktop_plugins;
mod disk;
mod document_location;
mod documents;
mod events;
pub(crate) mod export_host;
mod external_drop;
pub(crate) mod feishu;
mod frame;
mod git_host;
mod github_host;
mod history;
mod launch;
pub(crate) mod links;
mod menu_commands;
mod navigation;
mod notices;
mod open_urls;
mod position;
mod preview;
mod quick_open;
mod quit;
mod recovery;
mod render;
mod resources;
mod save_batch;
mod save_commands;
mod save_flow;
mod scroll_origin;
mod session_cap;
mod session_restore;
mod sidebar_visibility;
pub(crate) mod site_export;
pub(crate) mod site_publish;
mod site_visibility;
mod split;
mod split_drop;
mod split_zones;
mod staged_open;
mod status;
mod tab_bar;
mod tab_menu;
mod tab_numbers;
mod tab_ops;
mod tabs;
pub(crate) mod widgets;
mod workbench_windows;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{
    App, AppContext, Context, Entity, EntityId, FocusHandle, ScrollHandle, SharedString,
    Subscription, Window,
};
use pica_settings::{LayoutSettings, McpWriteMode, RecentKind};
use pica_workspace::{
    DocumentId, RecoveryDraft, RecoveryError, RecoveryStore, WorkspaceConfig, WorkspaceError,
    WorkspacePath, WorkspaceSession,
};

use crate::components::ResizableState;
use crate::editor::{EditorError, EditorView};
use crate::findbar::{FindBar, FindBarEvent};
use crate::git::{GitEvent, GitPanel};
use crate::model::{ModelEvent, WorkspaceModel};
use crate::pdf::PdfView;
use crate::resource::ResourceView;
use crate::settings::{SettingsEvent, SettingsManager, SettingsPanel, SettingsPanelEvent};
use crate::sidebar::{
    FilesEvent, FilesPanel, OutlineEvent, OutlinePanel, ProblemsEvent, ProblemsPanel, ReviewEvent,
    ReviewPanel, SearchEvent, SearchPanel, SidebarPanel,
};

pub use app_actions::install_app_actions;
pub use app_state::{
    clear_recents, install as install_app_state, recent_label, recents, record_recent,
};
pub use feishu::{
    CreateFeishuDocument, ImportFromFeishu, LinkToFeishu, ShowFeishuDiff, SyncWithFeishu,
    UnlinkFromFeishu,
};
#[cfg(unix)]
pub use launch::serve_ipc;
pub use launch::{LaunchTarget, ThemeChoice, WorkbenchWindow, launch, resolve_target};
pub use links::{LinkAction, heading_for_fragment, link_action};
pub use notices::{NoticeDraft, NoticeEntry, NoticeKind, NoticeSeverity};
pub use position::{LineColumn, line_column};
pub use quit::install_quit;
pub use save_flow::DocumentSaveState;
pub use status::{StatusBar, StatusBarEvent};
pub use tabs::TabStrip;

/// Maps the persisted setting to the server's protocol-level policy.
fn live_write_mode(mode: McpWriteMode) -> pica_mcp::WriteMode {
    match mode {
        McpWriteMode::ReadOnly => pica_mcp::WriteMode::ReadOnly,
        McpWriteMode::ReviewRequired => pica_mcp::WriteMode::ReviewRequired,
        McpWriteMode::AutoApply => pica_mcp::WriteMode::AutoApply,
    }
}

/// Why the workbench could not do what was asked.
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    /// An operation needs an open folder and none is open.
    #[error("no folder is open")]
    NoWorkspace,
    /// An operation needs an official plugin that is currently disabled.
    #[error("{0}")]
    PluginDisabled(SharedString),
    /// The workspace engine refused.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    /// An editor could not be opened.
    #[error(transparent)]
    Editor(#[from] EditorError),
    /// Local IPC could not be acquired or forwarded.
    #[error(transparent)]
    Ipc(#[from] pica_ipc::IpcError),
    /// Crash recovery failed without changing the file on disk.
    #[error(transparent)]
    Recovery(#[from] RecoveryError),
    /// An explicit open named a file the workspace keeps out of reach:
    /// hidden, ignored, or inside `.git` or a `.pica-*` directory.
    #[error("{path} is hidden or excluded from the workspace")]
    Hidden {
        /// The refused path.
        path: WorkspacePath,
    },
    /// A native URL open event does not name a usable local path.
    #[error("cannot open URL {url:?}: {reason}")]
    OpenUrl {
        /// The serialized URL supplied by the platform.
        url: String,
        /// Why the URL is not an acceptable local file URL.
        reason: String,
    },
    /// A new workspace would overlap another live window's independent root.
    #[error("workspace {} overlaps or aliases the open workspace {}", root.display(), existing.display())]
    OverlappingWorkspace {
        /// The canonical root that was rejected.
        root: PathBuf,
        /// The live canonical root it conflicts with.
        existing: PathBuf,
    },
    /// A platform workbench window could not be created.
    #[error("cannot open a workbench window: {0}")]
    Window(String),
    /// A path given on the command line cannot be used.
    #[error("cannot use {}: {reason}", path.display())]
    Path {
        /// The path as given.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
}

/// A stable identity for a read-only PDF resource in this workbench.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PdfId(u64);

/// A stable workspace-scoped identity for standalone media and binary pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ResourceId(u64);

/// A tab in display order. Only `Document` participates in document state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaneTab {
    Document(DocumentId),
    Pdf(PdfId),
    Resource(ResourceId),
    /// The window's settings draft, a regular tab in one editor pane.
    Settings,
    /// The window-level Agent proposal review center.
    Review,
    /// Diagnostics for the whole workspace, not only the focused document.
    Problems,
    /// The workspace directory browser.
    Folders,
}

impl PaneTab {
    /// Window-level pages share one entity and are never duplicated by Split.
    pub(crate) fn is_window_page(self) -> bool {
        matches!(
            self,
            Self::Settings | Self::Review | Self::Folders | Self::Problems
        )
    }
}

/// The tabs, editors and subscriptions owned by one horizontal editor pane.
pub(crate) struct EditorPane {
    /// Stable identity: pane indices shift when a pane closes.
    pub(crate) id: u64,
    /// Markdown-only projection retained for the existing public shell API.
    pub(crate) tabs: TabStrip<DocumentId>,
    pub(crate) all_tabs: TabStrip<PaneTab>,
    pub(crate) preview_tab: Option<PaneTab>,
    /// The retained tab this pane was showing before a chain of previews.
    preview_from: Option<PaneTab>,
    /// The latest result opened from workspace search in this pane.
    search_return: Option<WorkspacePath>,
    pub(crate) editors: HashMap<DocumentId, Entity<EditorView>>,
    pub(crate) editor_events: HashMap<DocumentId, Subscription>,
    pub(crate) pdfs: HashMap<PdfId, Entity<PdfView>>,
    pub(crate) pdf_events: HashMap<PdfId, Subscription>,
    pub(crate) resources: HashMap<ResourceId, Entity<ResourceView>>,
    pub(crate) resource_events: HashMap<ResourceId, Subscription>,
    /// Horizontal scroll of the tab strip.
    pub(crate) tab_scroll: ScrollHandle,
    /// The active tab the strip last scrolled into view.
    pub(crate) revealed_tab: Cell<Option<PaneTab>>,
}

impl EditorPane {
    fn new() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            tabs: TabStrip::new(),
            all_tabs: TabStrip::new(),
            preview_tab: None,
            preview_from: None,
            search_return: None,
            editors: HashMap::new(),
            editor_events: HashMap::new(),
            pdfs: HashMap::new(),
            pdf_events: HashMap::new(),
            resources: HashMap::new(),
            resource_events: HashMap::new(),
            tab_scroll: ScrollHandle::new(),
            revealed_tab: Cell::new(None),
        }
    }

    fn open_document(&mut self, doc: DocumentId) {
        self.tabs.open(doc);
        self.all_tabs.open(PaneTab::Document(doc));
    }

    fn open_pdf(&mut self, pdf: PdfId) {
        self.all_tabs.open(PaneTab::Pdf(pdf));
    }

    fn close_document(&mut self, doc: DocumentId) {
        if self.preview_tab == Some(PaneTab::Document(doc)) {
            self.preview_tab = None;
        }
        self.tabs.close(doc);
        self.all_tabs.close(PaneTab::Document(doc));
        self.sync_markdown_active();
    }

    fn close_pdf(&mut self, pdf: PdfId) {
        if self.preview_tab == Some(PaneTab::Pdf(pdf)) {
            self.preview_tab = None;
        }
        self.all_tabs.close(PaneTab::Pdf(pdf));
        self.sync_markdown_active();
    }

    fn open_resource(&mut self, resource: ResourceId) {
        self.all_tabs.open(PaneTab::Resource(resource));
    }

    fn close_resource(&mut self, resource: ResourceId) {
        if self.preview_tab == Some(PaneTab::Resource(resource)) {
            self.preview_tab = None;
        }
        self.all_tabs.close(PaneTab::Resource(resource));
        self.sync_markdown_active();
    }

    /// Reorders `tab` to sit before `before` (or last), keeping the
    /// Markdown-only projection in the same order.
    pub(crate) fn move_tab_before(&mut self, tab: PaneTab, before: Option<PaneTab>) {
        self.all_tabs.move_before(tab, before);
        self.sync_markdown_order(tab);
    }

    /// Opens and activates `tab` before `before` (or last).
    pub(crate) fn open_tab_before(&mut self, tab: PaneTab, before: Option<PaneTab>) {
        if let PaneTab::Document(doc) = tab {
            self.tabs.open(doc);
        }
        self.all_tabs.open_before(tab, before);
        self.sync_markdown_order(tab);
        self.sync_markdown_active();
    }

    fn sync_markdown_order(&mut self, tab: PaneTab) {
        let PaneTab::Document(doc) = tab else {
            return;
        };
        let next_document = self
            .all_tabs
            .tabs()
            .iter()
            .skip_while(|&&other| other != tab)
            .skip(1)
            .find_map(|other| match other {
                PaneTab::Document(next) => Some(*next),
                PaneTab::Pdf(_)
                | PaneTab::Resource(_)
                | PaneTab::Settings
                | PaneTab::Review
                | PaneTab::Folders
                | PaneTab::Problems => None,
            });
        self.tabs.move_before(doc, next_document);
    }

    fn step_tab(&mut self, next: bool) -> Option<PaneTab> {
        let active = if next {
            self.all_tabs.activate_next()
        } else {
            self.all_tabs.activate_previous()
        };
        self.sync_markdown_active();
        active
    }

    fn sync_markdown_active(&mut self) {
        if let Some(PaneTab::Document(doc)) = self.all_tabs.active() {
            self.tabs.activate(doc);
        }
    }
}

/// Everything that exists only while a folder is open.
pub(crate) struct Open {
    pub(crate) model: Entity<WorkspaceModel>,
    /// At most [`split::MAX_PANES`] horizontal panes. A document may have one
    /// editor in each.
    pub(crate) panes: Vec<EditorPane>,
    pub(crate) active_pane: usize,
    pub(crate) pdf_paths: HashMap<WorkspacePath, PdfId>,
    pub(crate) next_pdf_id: u64,
    pub(crate) resource_paths: HashMap<WorkspacePath, ResourceId>,
    pub(crate) next_resource_id: u64,
    pub(crate) generation: u64,
    pub(crate) resource_opens: resources::ResourceOpens,
    /// Finder files waiting to open in drop order.
    pub(crate) external_drops: external_drop::DropQueue,
    pub(crate) panel: SidebarPanel,
    pub(crate) files: Entity<FilesPanel>,
    pub(crate) folders: Entity<crate::folders::FolderBrowser>,
    pub(crate) outline: Entity<OutlinePanel>,
    pub(crate) problems: Entity<ProblemsPanel>,
    pub(crate) review: Entity<ReviewPanel>,
    pub(crate) git: Entity<GitPanel>,
    pub(crate) publish: Entity<crate::sidebar::PublishPanel>,
    pub(crate) search: Entity<SearchPanel>,
    pub(crate) find: Entity<FindBar>,
    pub(crate) find_visible: bool,
    pub(crate) status: Entity<StatusBar>,
    /// Session-only editor split proportions; recreated after topology changes.
    pub(crate) pane_resize: Entity<ResizableState>,
    /// The pane zone a file or tab drag is over, while one is.
    pub(crate) drop_hint: Option<split_drop::DropHint>,
    /// Large documents still being read and parsed in the background.
    pub(crate) staged: staged_open::StagedOpens,
    _subscriptions: Vec<Subscription>,
}

impl Open {
    /// The current index of the pane with `id`, if it still exists.
    pub(crate) fn pane_index(&self, id: u64) -> Option<usize> {
        self.panes.iter().position(|pane| pane.id == id)
    }

    pub(crate) fn active(&self) -> &EditorPane {
        &self.panes[self.active_pane]
    }

    pub(crate) fn active_mut(&mut self) -> &mut EditorPane {
        &mut self.panes[self.active_pane]
    }

    pub(crate) fn active_document(&self) -> Option<DocumentId> {
        match self.active().all_tabs.active() {
            Some(PaneTab::Document(doc)) => Some(doc),
            _ => None,
        }
    }

    pub(crate) fn active_pdf(&self) -> Option<(PdfId, &Entity<PdfView>)> {
        let PaneTab::Pdf(id) = self.active().all_tabs.active()? else {
            return None;
        };
        Some((id, self.active().pdfs.get(&id)?))
    }

    pub(crate) fn active_resource(&self) -> Option<(ResourceId, &Entity<ResourceView>)> {
        let PaneTab::Resource(id) = self.active().all_tabs.active()? else {
            return None;
        };
        Some((id, self.active().resources.get(&id)?))
    }

    pub(crate) fn resource_path(&self, id: ResourceId, cx: &App) -> Option<WorkspacePath> {
        self.panes
            .iter()
            .find_map(|pane| pane.resources.get(&id))
            .map(|resource| resource.read(cx).path().clone())
    }

    pub(crate) fn pdf_path(&self, id: PdfId, cx: &App) -> Option<WorkspacePath> {
        self.panes
            .iter()
            .find_map(|pane| pane.pdfs.get(&id))
            .map(|pdf| pdf.read(cx).path().clone())
    }

    pub(crate) fn active_editor(&self) -> Option<&Entity<EditorView>> {
        self.active().editors.get(&self.active_document()?)
    }

    pub(crate) fn editor(&self, doc: DocumentId) -> Option<&Entity<EditorView>> {
        self.active()
            .editors
            .get(&doc)
            .or_else(|| self.panes.iter().find_map(|pane| pane.editors.get(&doc)))
    }

    pub(crate) fn contains_document(&self, doc: DocumentId) -> bool {
        self.panes.iter().any(|pane| pane.tabs.contains(doc))
    }

    pub(crate) fn documents(&self) -> Vec<DocumentId> {
        let mut documents = Vec::new();
        for doc in self.panes.iter().flat_map(|pane| pane.tabs.tabs()) {
            if !documents.contains(doc) {
                documents.push(*doc);
            }
        }
        documents
    }
}

/// The window root.
pub struct WorkbenchView {
    entity_id: EntityId,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) open: Option<Open>,
    pub(crate) settings_manager: Entity<SettingsManager>,
    pub(crate) settings: Entity<SettingsPanel>,
    /// Full-window settings while no folder is open and no tab strip exists.
    pub(crate) settings_standalone: bool,
    /// Global persisted sidebar layout, independent of editor split ratios.
    pub(crate) layout: LayoutSettings,
    pub(crate) sidebar_resize: Entity<ResizableState>,
    /// Why the last attempt to open a folder failed, for the empty state.
    pub(crate) error: Option<SharedString>,
    /// Set once the user agreed to lose unsaved work, so closing goes through.
    pub(crate) closing: bool,
    pub(crate) recovery: Option<RecoveryStore>,
    pub(crate) recovery_writer: Option<Rc<recovery::RecoveryWriter>>,
    pub(crate) session: session_restore::SessionPersistence,
    pub(crate) recovery_drafts: Vec<RecoveryDraft>,
    pub(crate) recovery_scroll: ScrollHandle,
    pub(crate) disk_conflicts: HashMap<DocumentId, disk::DiskConflict>,
    pub(crate) autosave: autosave::AutoSave,
    /// Writes running in the background.
    workspace_io: Rc<workbench_windows::WorkspaceIo>,
    /// The quick-open palette while it is showing.
    pub(crate) quick_open: quick_open::QuickOpenHost,
    /// The registered-action command palette while it is showing.
    pub(crate) command_palette: command_palette::CommandPaletteHost,
    /// The export panel while it is showing.
    pub(crate) export: export_host::ExportHost,
    pub(crate) site_session: site_publish::SiteSession,
    media_preview_epoch: u64,
    /// Feishu online-document links (#325).
    pub(crate) feishu: feishu::FeishuHost,
    /// Back/forward places and the recently closed tabs.
    nav: navigation::Navigation,
    scroll_routing: scroll_origin::ScrollRouting,
    format_feedback: Option<(u64, PaneTab, std::time::Instant)>,
    _activation: Subscription,
    _appearance: Subscription,
    _settings_events: Subscription,
    _layout_events: Subscription,
    _focus_lost: Subscription,
}

impl WorkbenchView {
    /// Creates the workbench with no folder open, hooks the window's close
    /// button so unsaved documents are asked about first, checks open
    /// documents against the disk whenever the window becomes active, and
    /// takes focus back whenever the focused element leaves the window.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            this.take_review_origin(cx);
        })
        .detach();
        quit::register(window, cx);
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.confirm_window_close(window, cx))
                .unwrap_or(true)
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh_from_disk(window, cx);
            } else {
                this.autosave_on_deactivation(cx);
            }
        });
        let focus_handle = cx.focus_handle();
        let settings_manager = SettingsManager::ensure(cx);
        let appearance_manager = settings_manager.clone();
        let appearance = window.observe_window_appearance(move |_, cx| {
            appearance_manager.update(cx, |manager, cx| {
                manager.system_appearance_changed(cx);
            });
        });
        let load_notice = settings_manager
            .read(cx)
            .store()
            .notice()
            .map(|notice| SharedString::from(notice.message.clone()));
        let export = export_host::ExportHost::default();
        let settings = cx.new(|cx| SettingsPanel::new(settings_manager.clone(), window, cx));
        let settings_events = cx.subscribe_in(
            &settings,
            window,
            |this, _, event: &SettingsPanelEvent, window, cx| match event {
                SettingsPanelEvent::Close => this.close_settings(window, cx),
                SettingsPanelEvent::SitePublishRecordCleared => {
                    if let Some(panel) = this.git() {
                        panel.update(cx, |panel, cx| panel.refresh(cx));
                    }
                    if let Some(open) = &this.open {
                        open.publish.update(cx, |panel, cx| panel.refresh(cx));
                    }
                }
            },
        );
        let layout = settings_manager.read(cx).settings().layout;
        let sidebar_resize = cx.new(|_| ResizableState::default());
        let layout_events = cx.subscribe_in(
            &settings_manager,
            window,
            |this, _, event: &SettingsEvent, window, cx| match event {
                SettingsEvent::LayoutChanged(change) => {
                    this.apply_layout(change.current.layout, window, cx);
                }
                SettingsEvent::Changed(change) => {
                    this.autosave_enabled(change.previous.files.auto_save, cx);
                    if change.previous.plugins != change.current.plugins {
                        crate::official_plugins::workbench_activation_changed(
                            this, change, window, cx,
                        );
                        this.close_command_palette(window, cx);
                    }
                    let mcp = &change.current.mcp;
                    if let Some(open) = &this.open {
                        open.model.update(cx, |model, _| {
                            model.set_mcp_policy(
                                live_write_mode(mcp.write_mode),
                                mcp.allow_agent_review,
                            );
                        });
                    }
                }
                _ => {}
            },
        );
        // Focus left on an element that is no longer drawn (a sidebar panel
        // switched away, a field closed) would send keys and actions past
        // this view, to the window root.
        let focus_lost =
            cx.on_focus_lost(window, |this, window, cx| this.restore_focus(window, cx));
        window.focus(&focus_handle, cx);
        Self {
            entity_id: cx.entity_id(),
            focus_handle,
            open: None,
            settings_manager,
            settings,
            settings_standalone: false,
            layout,
            sidebar_resize,
            error: load_notice,
            closing: false,
            recovery: None,
            recovery_writer: None,
            session: session_restore::SessionPersistence::default(),
            recovery_drafts: Vec::new(),
            recovery_scroll: ScrollHandle::new(),
            disk_conflicts: HashMap::new(),
            autosave: autosave::AutoSave::default(),
            workspace_io: Rc::default(),
            quick_open: quick_open::QuickOpenHost::default(),
            command_palette: command_palette::CommandPaletteHost::default(),
            export,
            site_session: site_publish::SiteSession::default(),
            media_preview_epoch: 0,
            feishu: feishu::FeishuHost::default(),
            nav: navigation::Navigation::new(),
            scroll_routing: scroll_origin::ScrollRouting::default(),
            format_feedback: None,
            _activation: activation,
            _appearance: appearance,
            _settings_events: settings_events,
            _layout_events: layout_events,
            _focus_lost: focus_lost,
        }
    }

    /// Opens the folder at `root` as the workspace, replacing the current one.
    ///
    /// # Errors
    ///
    /// Returns [`ShellError::Workspace`] when the folder cannot be opened.
    pub fn open_folder(
        &mut self,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let session = WorkspaceSession::open(root, WorkspaceConfig::default())?;
        self.open_session(session, window, cx)
    }

    /// Makes an already opened workspace the current one.
    pub fn open_session(
        &mut self,
        session: WorkspaceSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        workbench_windows::ensure_workspace_root_available(
            session.root(),
            Some(self.entity_id),
            cx,
        )?;
        self.save_session(cx);
        app_state::record_recent(session.root(), RecentKind::Folder, cx);
        let shared = quit::other_workbenches(self.entity_id, cx)
            .into_iter()
            .find_map(|(_, view)| {
                let model = view.read(cx).model()?;
                (model.read(cx).session().root() == session.root())
                    .then(|| (model.clone(), view.read(cx).workspace_io.clone()))
            });
        self.wait_for_all_writes(cx);
        self.release_exclusive_documents(cx);
        self.hand_off_workspace_tasks(cx);
        if let Some((model, io)) = shared {
            self.workspace_io = io;
            self.attach_workspace(model, false, window, cx);
            return Ok(());
        }
        let mcp = &self.settings_manager.read(cx).settings().mcp;
        let mode = live_write_mode(mcp.write_mode);
        let mut server = pica_mcp::McpServer::new(
            session,
            pica_mcp::ServerConfig {
                mode,
                ..pica_mcp::ServerConfig::default()
            },
        );
        server.set_agent_review(mcp.allow_agent_review);
        let model = cx.new(|_| WorkspaceModel::with_server(server));
        self.workspace_io = Rc::default();
        self.attach_workspace(model, true, window, cx);
        Ok(())
    }

    fn attach_workspace(
        &mut self,
        model: Entity<WorkspaceModel>,
        restore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_model = self
            .open
            .as_ref()
            .is_some_and(|open| open.model.entity_id() == model.entity_id());
        if !same_model {
            self.session.suspended = !restore;
        }
        self.retire_site_session(window, cx);
        let workspace = model.read(cx).session().root().to_path_buf();
        self.settings.update(cx, |settings, cx| {
            settings.set_mcp_workspace(Some(workspace), cx);
            settings.set_mcp_model(model.clone(), cx);
        });
        let status = cx.new(|cx| StatusBar::new(model.clone(), cx));
        let folders = cx.new(|cx| crate::folders::FolderBrowser::new(model.read(cx).session(), cx));
        let files = cx.new(|cx| FilesPanel::new(model.clone(), window, cx));
        let outline = cx.new(|cx| OutlinePanel::new(model.clone(), cx));
        let problems = cx.new(|cx| ProblemsPanel::new(model.clone(), cx));
        status.update(cx, |status, cx| {
            status.attach_problems(problems.clone(), cx)
        });
        let review = cx.new(|cx| ReviewPanel::new(model.clone(), cx));
        let git = cx.new(|cx| GitPanel::new(model.clone(), window, cx));
        let publish = cx.new(|cx| {
            let session = model.read(cx).session();
            let mut panel = crate::sidebar::PublishPanel::new(
                session.root().to_path_buf(),
                *session.config(),
                site_publish::registry(),
            );
            panel.set_site_session(self.site_session.clone());
            panel
        });
        let search = cx.new(|cx| SearchPanel::new(model.clone(), window, cx));
        let find = cx.new(|cx| FindBar::new(model.clone(), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(
                &folders,
                window,
                |this, _, event: &crate::folders::CreateNote, window, cx| {
                    if let Some(files) = this.files().cloned() {
                        files.update(cx, |files, cx| {
                            files.start_create(
                                crate::sidebar::CreateKind::MarkdownFile,
                                event.0.clone(),
                                window,
                                cx,
                            )
                        });
                    }
                },
            ),
            cx.subscribe_in(
                &folders,
                window,
                |this, _, e: &crate::folders::OpenEntry, window, cx| match e {
                    crate::folders::OpenEntry::Preview(path) => this.preview_file(path, window, cx),
                    crate::folders::OpenEntry::Open(path) => this.open_tree_file(path, window, cx),
                },
            ),
            cx.subscribe(
                &folders,
                |this, browser, _: &crate::folders::LocationChanged, cx| {
                    if this.workspace_page_open(PaneTab::Folders)
                        && let Some(files) = this.files().cloned()
                    {
                        let path = browser.read(cx).directory().cloned();
                        files.update(cx, |files, cx| files.set_active(path, cx));
                    }
                },
            ),
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.subscribe_in(&model, window, |this, _, event: &ModelEvent, window, cx| {
                match event {
                    ModelEvent::DocumentChanged(id) => {
                        if this.model().is_some_and(|model| {
                            model
                                .read(cx)
                                .document(*id)
                                .is_some_and(|doc| doc.is_dirty())
                        }) {
                            this.keep_edited_previews(*id, cx);
                        }
                        if this.manages_workspace_tasks(cx) {
                            this.schedule_recovery(*id, cx);
                            this.schedule_autosave(*id, cx);
                        }
                    }
                    ModelEvent::AgentActivity(activity) => {
                        let client = activity.client().unwrap_or("Agent");
                        let (kind, message) = if let Some(error) = &activity.save_error {
                            (
                                crate::components::ToastKind::Error,
                                crate::i18n::text(
                                    "status.agent_save_failed",
                                    &[
                                        ("client".to_owned(), client.to_owned()),
                                        ("path".to_owned(), activity.path.to_string()),
                                        ("error".to_owned(), error.clone()),
                                    ],
                                    &format!(
                                        "{client} modified {}, but saving failed: {error}",
                                        activity.path
                                    ),
                                ),
                            )
                        } else {
                            (
                                crate::components::ToastKind::Success,
                                crate::i18n::text(
                                    "status.agent_applied",
                                    &[
                                        ("client".to_owned(), client.to_owned()),
                                        ("path".to_owned(), activity.path.to_string()),
                                    ],
                                    &format!("{client} modified {}", activity.path),
                                ),
                            )
                        };
                        crate::components::toast(window, cx, kind, message);
                    }
                    // A proposal updates the activity badge without interrupting the
                    // document the person is editing. The review center opens on demand.
                    ModelEvent::ReviewChanged
                    | ModelEvent::DiagnosticsChanged(_)
                    | ModelEvent::LiveStatusChanged
                    | ModelEvent::LiveSessionEnded(_) => {}
                }
            }),
            cx.subscribe_in(
                &files,
                window,
                |this, _, event: &FilesEvent, window, cx| match event {
                    FilesEvent::BrowseFolder(dir) => this.browse_folder(dir.clone(), window, cx),
                    FilesEvent::OpenFile(path) => this.open_tree_file(path, window, cx),
                    FilesEvent::PreviewFile(path) => this.preview_file(path, window, cx),
                    FilesEvent::OpenFileInSplit(path) => {
                        this.open_tree_file_in_split(path, window, cx)
                    }
                    FilesEvent::OpenFileInNewWindow(path) => this.open_file_in_new_window(path, cx),
                    FilesEvent::OpenCreatedFile(path) => {
                        this.open_or_report(path, None, window, cx)
                    }
                    FilesEvent::PlayMedia(path) => this.play_media_file(path, window, cx),
                    FilesEvent::ExportFile(path) => this.export_workspace_file(path, window, cx),
                    FilesEvent::ExportSite => this.export_site(window, cx),
                    FilesEvent::PublishSite => this.publish_site(window, cx),
                    FilesEvent::PublishGitHubDocs => this.publish_github_docs(window, cx),
                    FilesEvent::Feishu(command, path) => {
                        this.run_feishu_command(*command, path.clone(), window, cx);
                    }
                    FilesEvent::GitIgnoreVisibilityChanged(show) => {
                        if let Some(open) = &this.open {
                            open.folders
                                .update(cx, |browser, cx| browser.show_ignored(*show, cx));
                        }
                        this.schedule_session_save(cx);
                    }
                    FilesEvent::Renamed { from, to } => {
                        this.rename_resources(from, to, cx);
                        this.nav.rebase(from, to);
                        if let Some(open) = &this.open {
                            open.folders
                                .update(cx, |browser, cx| browser.renamed(from, to, cx));
                        }
                        this.migrate_recovery(from, to, cx);
                        this.share_renamed_path(from, to, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &review,
                window,
                |this, _, event: &ReviewEvent, window, cx| match event {
                    ReviewEvent::Resolved => this.return_from_review(window, cx),
                    ReviewEvent::Reveal {
                        client,
                        path,
                        range,
                    } => match this.open_file(path, Some(range.clone()), window, cx) {
                        Ok(doc) => {
                            if this.active_document() == Some(doc)
                                && let Some(editor) = this.active_editor().cloned()
                            {
                                editor.update(cx, |editor, cx| {
                                    editor.highlight_review_range(client, range.clone(), cx);
                                });
                            }
                        }
                        Err(error) => this.report_cannot_open(path, &error, cx),
                    },
                },
            ),
            cx.subscribe_in(
                &outline,
                window,
                |this, _, event: &OutlineEvent, window, cx| {
                    let OutlineEvent::Jump(offset) = event;
                    this.select_in_active(*offset..*offset, window, cx);
                },
            ),
            cx.subscribe_in(
                &problems,
                window,
                |this, _, event: &ProblemsEvent, window, cx| match event {
                    ProblemsEvent::Reveal(range) => {
                        this.select_in_active(range.clone(), window, cx);
                    }
                    ProblemsEvent::RevealIn { path, range } => {
                        this.open_or_report(path, Some(range.clone()), window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &search,
                window,
                |this, _, event: &SearchEvent, window, cx| match event {
                    SearchEvent::Open { path, range } => {
                        if let Some(open) = &mut this.open {
                            open.active_mut().search_return = Some(path.clone());
                        }
                        this.open_or_report(path, range.clone(), window, cx);
                    }
                    SearchEvent::FindFile(query) => {
                        this.show_quick_open(window, cx);
                        if let Some(palette) = this.quick_open() {
                            palette.update(cx, |p, cx| p.set_query(query.clone(), window, cx));
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &publish,
                window,
                |this, _, event: &crate::sidebar::PublishPanelEvent, window, cx| {
                    this.on_publish_panel_event(event, window, cx);
                },
            ),
            cx.subscribe_in(&git, window, |this, _, event: &GitEvent, window, cx| {
                this.on_git_event(event, window, cx);
            }),
            cx.subscribe_in(&find, window, |this, _, _: &FindBarEvent, window, cx| {
                this.hide_find(window, cx);
            }),
            cx.subscribe_in(
                &status,
                window,
                |this, _, event: &StatusBarEvent, window, cx| match event {
                    StatusBarEvent::ShowProblems => this.open_problems(window, cx),
                    StatusBarEvent::ShowReview => this.open_review(window, cx),
                    StatusBarEvent::ToggleSidebar => this.toggle_sidebar(window, cx),
                    StatusBarEvent::OpenDocument(doc) => this.activate(*doc, window, cx),
                    StatusBarEvent::RestoreFocus => this.restore_focus(window, cx),
                    StatusBarEvent::ProjectionChanged => this.schedule_session_save(cx),
                },
            ),
        ];
        self.take_review_origin(cx);
        self.open = Some(Open {
            model,
            panes: vec![EditorPane::new()],
            active_pane: 0,
            pdf_paths: HashMap::new(),
            next_pdf_id: 0,
            resource_paths: HashMap::new(),
            next_resource_id: 0,
            generation: {
                static NEXT_WORKSPACE_GENERATION: AtomicU64 = AtomicU64::new(1);
                NEXT_WORKSPACE_GENERATION.fetch_add(1, Ordering::Relaxed)
            },
            resource_opens: resources::ResourceOpens::default(),
            external_drops: external_drop::DropQueue::default(),
            panel: SidebarPanel::Files,
            files,
            folders,
            outline,
            problems,
            review,
            git,
            publish,
            search,
            find,
            find_visible: false,
            status,
            pane_resize: cx.new(|_| ResizableState::default()),
            drop_hint: None,
            staged: staged_open::StagedOpens::default(),
            _subscriptions: subscriptions,
        });
        self.error = None;
        self.attach_feishu_status(cx);
        self.sync_panel_visibility(cx);
        self.nav = navigation::Navigation::new();
        self.recovery_drafts.clear();
        self.recovery_scroll = ScrollHandle::new();
        self.autosave.reset();
        window.focus(&self.focus_handle, cx);
        if restore {
            self.scan_recovery(cx);
        }
        // A replaced workspace may have had an unfinished asynchronous restore.
        // Its late results are generation-scoped and must not block this one's saves.
        self.session.restoring = false;
        if restore {
            self.restore_session(window, cx);
        }
        cx.notify();
    }

    /// Opens the settings draft as a regular tab in the active pane, or as
    /// the whole window body while no folder is open. Reopening an existing
    /// settings tab activates it without discarding the draft.
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let newly_opened = match &mut self.open {
            Some(open) => {
                if let Some(index) = open
                    .panes
                    .iter()
                    .position(|pane| pane.all_tabs.contains(PaneTab::Settings))
                {
                    open.active_pane = index;
                    open.panes[index].all_tabs.activate(PaneTab::Settings);
                    false
                } else {
                    open.active_mut().all_tabs.open(PaneTab::Settings);
                    true
                }
            }
            None => !std::mem::replace(&mut self.settings_standalone, true),
        };
        if newly_opened {
            self.settings
                .update(cx, |settings, cx| settings.reload(window, cx));
        }
        let environment = self.export.environment();
        self.settings.update(cx, |settings, cx| {
            settings.set_export_environment(environment, cx)
        });
        self.retarget(window, cx);
        cx.notify();
    }

    /// Opens the Agent review center as a full editor-pane page.
    pub fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !desktop_plugins::AGENT_REVIEW.enabled(cx) {
            return;
        }
        let already_open = self
            .open
            .as_ref()
            .is_some_and(|o| o.panes.iter().any(|p| p.all_tabs.contains(PaneTab::Review)));
        if !already_open {
            self.take_review_origin(cx);
            if let (Some(open), Some(place)) = (&self.open, self.current_location(cx)) {
                let track = self.active_editor().and_then(|editor| {
                    let doc = editor.read(cx).document_id();
                    let selections = editor.read(cx).selections(cx);
                    let id = open.model.update(cx, |model, _| {
                        model.configure_document(doc, |document| document.track(selections))
                    })?;
                    Some((doc, id))
                });
                self.nav.review_origin = Some(navigation::ReviewOrigin {
                    pane: open.active().id,
                    place,
                    track,
                });
            }
        }
        self.open_workspace_page(PaneTab::Review, window, cx);
    }

    fn take_review_origin(
        &mut self,
        cx: &mut gpui::App,
    ) -> Option<(u64, navigation::Location, bool)> {
        let mut origin = self.nav.review_origin.take()?;
        let mut missing = false;
        if let Some((doc, id)) = origin.track
            && let Some(model) = self.model()
        {
            let resolved = model
                .update(cx, |model, _| {
                    model.configure_document(doc, |document| {
                        let offset = document
                            .tracked(id)
                            .map(|selection| selection.primary().head);
                        document.untrack(id);
                        offset.map(|offset| (offset, document.text().offset_to_point(offset).row))
                    })
                })
                .flatten();
            if let Some((offset, line)) = resolved {
                origin.place.spot = navigation::Spot::Caret { offset, line };
            } else {
                missing = true;
            }
        }
        Some((origin.pane, origin.place, missing))
    }

    fn return_from_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((pane, place, missing)) = self.take_review_origin(cx) {
            if let Some(open) = self.open.as_mut()
                && let Some(i) = open.pane_index(pane)
            {
                open.active_pane = i;
            }
            self.close_workspace_page(PaneTab::Review, window, cx);
            if missing {
                self.report(
                    crate::i18n::text(
                        "workbench.return_nearest",
                        &[("path".into(), place.path.to_string())],
                        "%{path}",
                    ),
                    cx,
                );
            }
            self.show_location(&place, window, cx);
        } else {
            self.close_workspace_page(PaneTab::Review, window, cx);
        }
    }

    fn browse_empty_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session.restoring
            && self
                .open
                .as_ref()
                .is_some_and(|open| open.panes.iter().all(|pane| pane.all_tabs.is_empty()))
        {
            self.browse_folder(None, window, cx);
        }
    }

    /// Shows a real folder in the window's browser tab. Other tabs keep their editor state.
    pub fn browse_folder(
        &mut self,
        dir: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = &self.open {
            let ignored = open.files.read(cx).show_gitignored();
            open.folders.update(cx, |browser, cx| {
                browser.show_ignored(ignored, cx);
                browser.enter(dir, cx);
            });
            self.open_workspace_page(PaneTab::Folders, window, cx);
        }
    }

    pub(crate) fn set_markdown_checks(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = &self.open {
            open.status
                .update(cx, |status, cx| status.reset_diagnostics(cx));
            if !enabled {
                open.model.update(cx, |model, _| model.stop_analysis());
                open.problems.update(cx, |panel, cx| panel.stop_checks(cx));
            }
        }
        if !enabled {
            self.close_workspace_page(PaneTab::Problems, window, cx);
        }
    }

    /// Opens the workspace-wide diagnostics page as a full editor-pane page.
    pub fn open_problems(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::sidebar::CHECKS_PLUGIN.enabled(cx) {
            self.open_workspace_page(PaneTab::Problems, window, cx);
        }
    }

    /// Activates the one window-level page entity wherever its tab already
    /// lives, rather than cloning its state into another pane.
    fn open_workspace_page(&mut self, tab: PaneTab, window: &mut Window, cx: &mut Context<Self>) {
        let available = match tab {
            PaneTab::Review => SidebarPanel::Review.available(cx),
            PaneTab::Problems => SidebarPanel::Problems.available(cx),
            PaneTab::Folders => true,
            _ => false,
        };
        if !available {
            return;
        }
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if let Some(index) = open
            .panes
            .iter()
            .position(|pane| pane.all_tabs.contains(tab))
        {
            open.active_pane = index;
            open.panes[index].all_tabs.activate(tab);
        } else {
            open.active_mut().all_tabs.open(tab);
        }
        self.retarget(window, cx);
        cx.notify();
    }

    /// Closes a review/problems page without touching any document buffer.
    fn close_workspace_page(&mut self, tab: PaneTab, window: &mut Window, cx: &mut Context<Self>) {
        debug_assert!(matches!(
            tab,
            PaneTab::Review | PaneTab::Folders | PaneTab::Problems
        ));
        let mut emptied = None;
        let mut focused = false;
        if let Some(open) = self.open.as_mut() {
            focused = open.active().all_tabs.active() == Some(tab);
            for pane in &mut open.panes {
                if pane.all_tabs.contains(tab) {
                    pane.all_tabs.close(tab);
                    pane.sync_markdown_active();
                    if pane.all_tabs.is_empty() {
                        emptied = Some(pane.id);
                    }
                }
            }
        }
        if let Some(index) = emptied.and_then(|id| self.open.as_ref()?.pane_index(id)) {
            self.close_pane_if_empty(index, window, cx);
        }
        if focused {
            self.retarget(window, cx);
        } else {
            self.retarget_panels(cx);
        }
    }

    /// Closes the settings tab without changing the committed settings.
    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.settings_open();
        self.settings_standalone = false;
        let mut emptied = None;
        if let Some(open) = self.open.as_mut() {
            for pane in &mut open.panes {
                if pane.all_tabs.contains(PaneTab::Settings) {
                    pane.all_tabs.close(PaneTab::Settings);
                    pane.sync_markdown_active();
                    if pane.all_tabs.is_empty() {
                        emptied = Some(pane.id);
                    }
                }
            }
        }
        let owner = self.settings.entity_id();
        self.settings_manager.update(cx, |manager, cx| {
            manager.cancel_preview(owner, cx);
        });
        if let Some(index) = emptied.and_then(|id| self.open.as_ref()?.pane_index(id)) {
            self.close_pane_if_empty(index, window, cx);
        }
        self.retarget_panels(cx);
        if focused {
            self.focus_editor_or_self(window, cx);
        }
        cx.notify();
    }

    /// Applies a layout saved in this or another window without touching theme
    /// state or any editor entity.
    fn apply_layout(
        &mut self,
        layout: LayoutSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.layout;
        self.layout = layout;
        self.sync_panel_visibility(cx);
        if previous.sidebar_width != layout.sidebar_width {
            if layout.sidebar_collapsed {
                // A hidden library panel deliberately ignores resize calls.
                // Recreate only its lightweight measurement state so the next
                // expansion uses the externally saved width.
                self.sidebar_resize = cx.new(|_| ResizableState::default());
            } else {
                self.sidebar_resize.update(cx, |state, cx| {
                    state.resize_panel(0, gpui::px(layout.sidebar_width), window, cx);
                });
            }
        }
        cx.notify();
    }

    fn persist_layout(&mut self, cx: &mut Context<Self>) {
        let layout = self.layout;
        let result = self
            .settings_manager
            .update(cx, |manager, cx| manager.save_layout(layout, cx));
        if let Err(error) = result {
            self.report(
                crate::i18n::text(
                    "shell.layout_save_failed",
                    &[("error".to_owned(), error.to_string())],
                    &format!("Cannot save layout: {error}"),
                ),
                cx,
            );
        }
    }

    /// Collapses or expands the sidebar content while retaining the activity
    /// bar and the last nonzero width.
    pub fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_sidebar_collapsed(!self.layout.sidebar_collapsed, window, cx);
    }

    pub(crate) fn set_sidebar_collapsed(
        &mut self,
        collapsed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.layout.sidebar_collapsed == collapsed {
            return;
        }
        self.layout.sidebar_collapsed = collapsed;
        self.sync_panel_visibility(cx);
        self.persist_layout(cx);
        if collapsed {
            self.focus_editor_or_self(window, cx);
        } else if let Some(open) = &self.open
            && open.panel == SidebarPanel::Search
        {
            let search = open.search.clone();
            search.update(cx, |search, cx| search.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn sidebar_resize_finished(
        &mut self,
        state: &Entity<ResizableState>,
        cx: &mut Context<Self>,
    ) {
        let Some(width) = state.read(cx).sizes().first().copied() else {
            return;
        };
        let width = f32::from(width);
        if (pica_settings::SIDEBAR_WIDTH_MIN..=pica_settings::SIDEBAR_WIDTH_MAX).contains(&width)
            && width != self.layout.sidebar_width
        {
            self.layout.sidebar_width = width;
            self.persist_layout(cx);
        }
    }

    pub(crate) fn reset_sidebar_width(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layout.sidebar_width = pica_settings::SIDEBAR_WIDTH_DEFAULT;
        self.sidebar_resize.update(cx, |state, cx| {
            state.resize_panel(
                0,
                gpui::px(pica_settings::SIDEBAR_WIDTH_DEFAULT),
                window,
                cx,
            );
        });
        self.persist_layout(cx);
    }

    pub(crate) fn reset_pane_sizes(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            open.pane_resize.update(cx, |state, cx| {
                state.clear();
                cx.notify();
            });
        }
        cx.notify();
    }

    /// Focuses the active editor, or the workbench itself when none is open.
    fn focus_editor_or_self(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.active_editor() {
            window.focus(&editor.read(cx).focus().clone(), cx);
        } else if let Some(pdf) = self.active_pdf() {
            window.focus(&pdf.read(cx).focus().clone(), cx);
        } else if let Some(resource) = self.active_resource() {
            window.focus(&resource.read(cx).focus().clone(), cx);
        } else if self.settings_open() {
            self.settings
                .update(cx, |settings, cx| settings.focus(window, cx));
        } else if let Some(open) = &self.open
            && self.review_open()
        {
            open.review
                .update(cx, |review, cx| review.focus(window, cx));
        } else if let Some(open) = &self.open
            && self.workspace_page_open(PaneTab::Folders)
        {
            open.folders
                .update(cx, |browser, cx| browser.focus(window, cx));
        } else if let Some(open) = &self.open
            && self.problems_open()
        {
            open.problems
                .update(cx, |problems, cx| problems.focus(window, cx));
        } else {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// Gives focus a home again after the focused element left the window:
    /// the settings tab while it is active, otherwise the active editor,
    /// otherwise the workbench. Keys and workbench actions (the question
    /// before quitting among them) then reach this view again.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open() {
            self.settings
                .update(cx, |settings, cx| settings.focus(window, cx));
        } else {
            self.focus_editor_or_self(window, cx);
        }
    }

    /// This window's settings page.
    #[must_use]
    pub fn settings(&self) -> &Entity<SettingsPanel> {
        &self.settings
    }

    /// The application-wide committed settings entity.
    #[must_use]
    pub fn settings_manager(&self) -> &Entity<SettingsManager> {
        &self.settings_manager
    }

    /// The persisted sidebar layout used by this window.
    #[must_use]
    pub fn layout(&self) -> LayoutSettings {
        self.layout
    }

    /// The measured width of the sidebar content, or zero while collapsed.
    #[must_use]
    pub fn sidebar_panel_width(&self, cx: &App) -> f32 {
        self.sidebar_resize
            .read(cx)
            .sizes()
            .first()
            .copied()
            .map_or(0.0, f32::from)
    }

    /// Measured editor pane widths. These proportions are session-only.
    #[must_use]
    pub fn editor_pane_sizes(&self, cx: &App) -> Vec<f32> {
        self.open.as_ref().map_or_else(Vec::new, |open| {
            open.pane_resize
                .read(cx)
                .sizes()
                .iter()
                .copied()
                .map(f32::from)
                .collect()
        })
    }

    /// Whether the settings page is visible: the active tab of the active
    /// pane, or the whole window body while no folder is open.
    #[must_use]
    pub fn settings_open(&self) -> bool {
        self.settings_standalone
            || self
                .open
                .as_ref()
                .is_some_and(|open| open.active().all_tabs.active() == Some(PaneTab::Settings))
    }

    /// Whether the Agent review center is the active page of the active pane.
    #[must_use]
    pub fn review_open(&self) -> bool {
        self.workspace_page_open(PaneTab::Review)
    }

    /// Whether workspace diagnostics are the active page of the active pane.
    #[must_use]
    pub fn problems_open(&self) -> bool {
        self.workspace_page_open(PaneTab::Problems)
    }

    fn workspace_page_open(&self, tab: PaneTab) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| open.active().all_tabs.active() == Some(tab))
    }

    /// The workspace model, while a folder is open.
    #[must_use]
    pub fn model(&self) -> Option<&Entity<WorkspaceModel>> {
        self.open.as_ref().map(|open| &open.model)
    }

    /// The active pane's open tabs in display order.
    #[must_use]
    pub fn tabs(&self) -> &[DocumentId] {
        self.open
            .as_ref()
            .map_or(&[], |open| open.active().tabs.tabs())
    }

    /// The document of the active pane's active tab.
    #[must_use]
    pub fn active_document(&self) -> Option<DocumentId> {
        self.open.as_ref().and_then(Open::active_document)
    }

    /// The read-only PDF view of the active tab.
    #[must_use]
    pub fn active_pdf(&self) -> Option<&Entity<PdfView>> {
        self.open.as_ref()?.active_pdf().map(|(_, pdf)| pdf)
    }

    /// The standalone read-only resource view of the active tab.
    #[must_use]
    pub fn active_resource(&self) -> Option<&Entity<ResourceView>> {
        self.open
            .as_ref()?
            .active_resource()
            .map(|(_, resource)| resource)
    }

    /// The editor of the active tab.
    #[must_use]
    pub fn active_editor(&self) -> Option<&Entity<EditorView>> {
        self.open.as_ref()?.active_editor()
    }

    /// An editor of an open document, preferring the active pane.
    #[must_use]
    pub fn editor(&self, doc: DocumentId) -> Option<&Entity<EditorView>> {
        self.open.as_ref()?.editor(doc)
    }

    /// How many horizontal editor panes are visible.
    #[must_use]
    pub fn pane_count(&self) -> usize {
        self.open.as_ref().map_or(0, |open| open.panes.len())
    }

    /// The index of the pane targeted by workbench commands.
    #[must_use]
    pub fn active_pane_index(&self) -> Option<usize> {
        self.open.as_ref().map(|open| open.active_pane)
    }

    /// The tabs of one pane.
    #[must_use]
    pub fn pane_tabs(&self, pane: usize) -> Option<&[DocumentId]> {
        Some(self.open.as_ref()?.panes.get(pane)?.tabs.tabs())
    }

    /// The editor of `doc` in a specific pane.
    #[must_use]
    pub fn editor_in_pane(&self, pane: usize, doc: DocumentId) -> Option<&Entity<EditorView>> {
        self.open.as_ref()?.panes.get(pane)?.editors.get(&doc)
    }

    /// The PDF view of `path` in a specific pane.
    #[must_use]
    pub fn pdf_in_pane(&self, pane: usize, path: &WorkspacePath) -> Option<&Entity<PdfView>> {
        let open = self.open.as_ref()?;
        let id = open.pdf_paths.get(path)?;
        open.panes.get(pane)?.pdfs.get(id)
    }

    /// The Files panel.
    #[must_use]
    pub fn files(&self) -> Option<&Entity<FilesPanel>> {
        self.open.as_ref().map(|open| &open.files)
    }

    /// The Outline panel.
    #[must_use]
    pub fn outline(&self) -> Option<&Entity<OutlinePanel>> {
        self.open.as_ref().map(|open| &open.outline)
    }

    /// The Review page.
    #[must_use]
    pub fn review(&self) -> Option<&Entity<ReviewPanel>> {
        self.open.as_ref().map(|open| &open.review)
    }

    /// The Problems panel.
    #[must_use]
    pub fn problems(&self) -> Option<&Entity<ProblemsPanel>> {
        self.open.as_ref().map(|open| &open.problems)
    }

    /// The Git panel.
    #[must_use]
    pub fn git(&self) -> Option<&Entity<GitPanel>> {
        self.open.as_ref().map(|open| &open.git)
    }

    /// The Search panel.
    #[must_use]
    pub fn search(&self) -> Option<&Entity<SearchPanel>> {
        self.open.as_ref().map(|open| &open.search)
    }

    /// The find bar.
    #[must_use]
    pub fn find_bar(&self) -> Option<&Entity<FindBar>> {
        self.open.as_ref().map(|open| &open.find)
    }

    /// The status bar.
    #[must_use]
    pub fn status(&self) -> Option<&Entity<StatusBar>> {
        self.open.as_ref().map(|open| &open.status)
    }

    /// The sidebar panel being shown.
    #[must_use]
    pub fn panel(&self) -> Option<SidebarPanel> {
        self.open.as_ref().map(|open| open.panel)
    }

    /// Whether the find bar is shown.
    #[must_use]
    pub fn find_visible(&self) -> bool {
        self.open.as_ref().is_some_and(|open| open.find_visible)
    }
}
