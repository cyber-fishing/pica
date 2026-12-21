//! Workbench initialization across Workspace, Welcome, Single-File, Quick-Note, and test modes.

use std::collections::BTreeMap;
use std::path::Path;

use pica_buffer::Timestamp;
use pica_workspace::WorkspaceConfig;
#[cfg(test)]
use pica_workspace::{DocumentId, WorkspaceError};

use super::MAIN_WINDOW_KEY;
use super::host::*;
use super::types::*;

/// Configuration for opening a [`WorkbenchState`] across Workspace, Welcome,
/// Single-File, Quick-Note, and isolated test modes.
pub(super) struct OpenOptions {
    pub(super) root: std::path::PathBuf,
    pub(super) settings: crate::settings::SharedSettings,
    pub(super) isolated: bool,
    pub(super) single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    pub(super) mode: crate::workbench_host::WindowSessionMode,
    pub(super) has_workspace: bool,
    pub(super) welcome_placeholder: Option<std::path::PathBuf>,
    pub(super) record_folder_recent: bool,
    pub(super) record_file_recent: Option<std::path::PathBuf>,
    pub(super) watch: bool,
}

impl OpenOptions {
    pub(super) fn workspace(
        root: impl AsRef<Path>,
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
            settings,
            isolated,
            single_instance,
            mode: crate::workbench_host::WindowSessionMode::Workspace,
            has_workspace: true,
            welcome_placeholder: None,
            record_folder_recent: true,
            record_file_recent: None,
            watch: true,
        }
    }

    pub(super) fn welcome(
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Self {
        let placeholder = create_welcome_placeholder_dir();
        Self {
            root: placeholder.clone(),
            settings,
            isolated,
            single_instance,
            mode: crate::workbench_host::WindowSessionMode::Workspace,
            has_workspace: false,
            welcome_placeholder: Some(placeholder),
            record_folder_recent: false,
            record_file_recent: None,
            watch: false,
        }
    }
}

pub(super) fn create_welcome_placeholder_dir() -> std::path::PathBuf {
    let placeholder = std::env::temp_dir().join(format!(
        "pica-welcome-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::create_dir_all(&placeholder);
    placeholder
}

pub(super) fn open_live_workspace(
    root: &Path,
    applied: &pica_settings::Settings,
    watch: bool,
) -> Result<crate::ipc_mcp_host::LiveWorkspace, WorkbenchError> {
    let write_mode = crate::ipc_mcp_host::map_write_mode(applied.mcp.write_mode);
    let allow_review = applied.mcp.allow_agent_review;
    let ws = if watch {
        crate::ipc_mcp_host::LiveWorkspace::open(
            root,
            WorkspaceConfig::default(),
            write_mode,
            allow_review,
        )?
    } else {
        crate::ipc_mcp_host::LiveWorkspace::open_unwatched(
            root,
            WorkspaceConfig::default(),
            write_mode,
            allow_review,
        )?
    };
    Ok(ws)
}

pub(super) fn install_waker_on_window(window: &mut WindowState, waker: &rune::Waker) {
    window.find.install_waker(waker.clone());
    window.search_host.install_waker(waker.clone());
    window.settings_panel.install_waker(waker.clone());
    window.input_modality.install_waker(waker.clone());
    window.sub.install_waker(waker.clone());
}

impl WorkbenchState {
    #[cfg(test)]
    pub(crate) fn route_open(
        &mut self,
        key: &str,
        relative: &str,
    ) -> Result<DocumentId, WorkbenchError> {
        self.route(key, |window| window.open_markdown(relative))
            .unwrap_or_else(|| {
                Err(WorkspaceError::InvalidPath {
                    path: relative.into(),
                    reason: "unknown Rune window",
                }
                .into())
            })
    }

    /// Opens a workspace rooted at an existing directory using a pre-acquired
    /// single-instance IPC listener (so startup never double-binds the socket).
    pub(crate) fn open_with_ipc(
        root: impl AsRef<Path>,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        Self::open_inner(OpenOptions::workspace(
            root,
            crate::settings::user_settings(),
            false,
            single_instance,
        ))
    }

    /// Shared application settings session across all open windows.
    pub(crate) fn settings_session(&self) -> &crate::settings::SharedSettings {
        &self.settings
    }

    /// Allocates a strictly monotonic real-time millisecond commit timestamp.
    pub(crate) fn next_timestamp(&mut self) -> Timestamp {
        let now_ms = monotonic_now_timestamp().as_millis();
        let ms = now_ms.max(self.next_timestamp);
        self.next_timestamp = ms;
        Timestamp::from_millis(ms)
    }

    /// Fast-forwards the logical clock floor in deterministic undo-coalescing unit tests.
    #[cfg(test)]
    pub(crate) fn advance_clock_for_tests(&mut self, delta_ms: u64) {
        let now_ms = monotonic_now_timestamp()
            .as_millis()
            .max(self.next_timestamp);
        self.next_timestamp = now_ms.saturating_add(delta_ms);
    }

    /// Opens a workspace over an isolated in-memory settings session, so tests
    /// and benchmarks never touch the platform user configuration.
    pub(crate) fn open_for_tests(root: impl AsRef<Path>) -> Result<Self, WorkbenchError> {
        Self::open_inner(OpenOptions::workspace(
            root,
            crate::settings::in_memory_session(),
            true,
            None,
        ))
    }

    /// Opens an unwatched isolated workspace for deterministic headless perf tests,
    /// avoiding delayed OS FSEvents delivery for fixture files created immediately
    /// before opening the workspace.
    #[cfg(test)]
    pub(crate) fn open_unwatched_for_tests(root: impl AsRef<Path>) -> Result<Self, WorkbenchError> {
        let mut opts =
            OpenOptions::workspace(root, crate::settings::in_memory_session(), true, None);
        opts.watch = false;
        Self::open_inner(opts)
    }

    /// Opens a workspace over a settings session backed by one explicit file,
    /// so save-persistence tests verify the durable write without touching the
    /// platform user configuration.
    #[cfg(test)]
    pub(crate) fn open_with_settings_for_tests(
        root: impl AsRef<Path>,
        settings: crate::settings::SharedSettings,
    ) -> Result<Self, WorkbenchError> {
        Self::open_inner(OpenOptions::workspace(root, settings, true, None))
    }

    /// Opens the no-workspace Welcome screen using a pre-acquired IPC listener.
    pub(crate) fn open_welcome_with_ipc(
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        Self::open_inner(OpenOptions::welcome(
            crate::settings::user_settings(),
            false,
            single_instance,
        ))
    }

    /// Opens an isolated no-workspace Welcome screen for headless tests.
    #[cfg(test)]
    pub(crate) fn open_welcome_for_tests() -> Result<Self, WorkbenchError> {
        Self::open_inner(OpenOptions::welcome(
            crate::settings::in_memory_session(),
            true,
            None,
        ))
    }

    /// Opens a single standalone file in lightweight Single-File mode (no host-folder pollution).
    pub(crate) fn open_single_file_with_ipc(
        file: &Path,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        Self::open_single_file_inner(
            file,
            crate::settings::user_settings(),
            false,
            single_instance,
        )
    }

    /// Opens a single standalone file in isolated test mode.
    #[cfg(test)]
    pub(crate) fn open_single_file_for_tests(file: &Path) -> Result<Self, WorkbenchError> {
        Self::open_single_file_inner(file, crate::settings::in_memory_session(), true, None)
    }

    pub(super) fn open_single_file_inner(
        file: &Path,
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        let canonical = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        let parent = canonical
            .parent()
            .ok_or_else(|| {
                WorkbenchError::Workspace(pica_workspace::WorkspaceError::InvalidPath {
                    path: canonical.clone(),
                    reason: "file has no parent directory",
                })
            })?
            .to_path_buf();
        let file_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                WorkbenchError::Workspace(pica_workspace::WorkspaceError::InvalidPath {
                    path: canonical.clone(),
                    reason: "file name is not valid UTF-8",
                })
            })?
            .to_owned();
        let mut opts = OpenOptions::workspace(parent, settings, isolated, single_instance);
        opts.mode = crate::workbench_host::WindowSessionMode::SingleFile {
            file_rel: file_name.clone(),
        };
        opts.record_folder_recent = false;
        opts.record_file_recent = Some(canonical);
        let mut state = Self::open_inner(opts)?;
        if let Some(w) = state.windows.get_mut(MAIN_WINDOW_KEY) {
            w.sub.pending_initial_file = Some(file_name);
        }
        Ok(state)
    }

    /// Opens a fresh blank Quick Note in the configured Inbox directory.
    pub(crate) fn open_quick_note_with_ipc(
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        let settings = crate::settings::user_settings();
        let custom_inbox = settings.borrow().applied().general.inbox_directory.clone();
        let inbox_dir = pica_workspace::resolve_inbox_dir(&custom_inbox);
        Self::open_quick_note_inner(&inbox_dir, settings, false, single_instance)
    }

    /// Opens an isolated Quick Note rooted at `inbox_dir` for unit/headless tests.
    #[cfg(test)]
    pub(crate) fn open_quick_note_for_tests(inbox_dir: &Path) -> Result<Self, WorkbenchError> {
        Self::open_quick_note_inner(inbox_dir, crate::settings::in_memory_session(), true, None)
    }

    pub(super) fn open_quick_note_inner(
        inbox_dir: &Path,
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        let (created, pending) = pica_workspace::reserve_quick_note(inbox_dir)?;
        let note_rel = created.rel_path;
        let mut placeholders = std::collections::BTreeSet::new();
        placeholders.insert(note_rel.clone());
        let mut opts = OpenOptions::workspace(inbox_dir, settings, isolated, single_instance);
        opts.mode = crate::workbench_host::WindowSessionMode::QuickNote {
            session_placeholders: placeholders,
        };
        opts.record_folder_recent = false;
        let mut state = Self::open_inner(opts)?;
        let id = state.open_markdown(&note_rel)?;
        let root = state.workspace.root().to_path_buf();
        let _ = state.route(MAIN_WINDOW_KEY, |w| {
            w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
            if let Some(pane) = w.window.sub.dock.active_mut() {
                pane.open_tab(crate::dock::PaneTab::Document(id), false, None);
            }
            w.save_flow.sync_creation(pending);
            w.window.sub.inbox_panel.set_active_rel(Some(note_rel));
            if isolated || cfg!(test) || rune::is_headless() {
                w.window.sub.inbox_panel.refresh_sync(&root);
            }
        });
        Ok(state)
    }

    pub(super) fn open_inner(opts: OpenOptions) -> Result<Self, WorkbenchError> {
        let applied = opts.settings.borrow().applied_snapshot();
        let workspace = open_live_workspace(&opts.root, &applied, opts.watch)?;
        let app = crate::workbench_host::AppSubsystems::new(
            &applied,
            opts.isolated,
            opts.single_instance,
        );
        let mut window = WindowState::new_with_mode(
            &workspace,
            MAIN_WINDOW_KEY,
            opts.settings.clone(),
            app.keybindings.clone(),
            opts.isolated,
            false,
            opts.mode.clone(),
        )?;
        if !opts.has_workspace {
            if !opts.isolated {
                window.sub.session_persistence =
                    crate::persistence::SessionPersistence::load_user_welcome();
                window.sub.pending_startup_session = None;
            }
            window.window_size_profile = crate::window::WindowSizeProfile::Launcher;
        } else if !opts.isolated {
            if opts.record_folder_recent {
                window.sub.session_persistence.record_recent(
                    workspace.root().to_path_buf(),
                    pica_settings::RecentKind::Folder,
                );
            }
            if let Some(file_path) = opts.record_file_recent {
                window
                    .sub
                    .session_persistence
                    .record_recent(file_path, pica_settings::RecentKind::File);
            }
        }
        let mut pool = std::collections::BTreeSet::new();
        if opts.has_workspace && opts.mode.is_workspace() {
            pool.insert(workspace.root().to_path_buf());
        }
        Ok(Self {
            workspace,
            has_workspace: opts.has_workspace,
            welcome_placeholder: opts.welcome_placeholder,
            workspace_pool: pool,
            windows: BTreeMap::from([(MAIN_WINDOW_KEY.to_owned(), window)]),
            next_timestamp: 0,
            search_waker: None,
            settings: opts.settings,
            isolated: opts.isolated,
            app,
            clock_anchor: None,
            last_poll_clock: 0.0,
        })
    }
}
