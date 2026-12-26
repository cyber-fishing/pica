//! Master workbench orchestration bridging all desktop UI panels, overlays,
//! multi-pane dock, persistence, IPC/MCP, and plugin lifecycle transitions into
//! [`crate::state::WorkbenchState`] and [`crate::state::WindowState`].

// Re-exports kept for remaining `use super::*` submodules (`poll/`, `session_recovery/`,
// `history`, `pending_open`, `source_text`, `workspace_panels`).
#[allow(unused_imports)]
use std::collections::{BTreeMap, BTreeSet, VecDeque};
#[allow(unused_imports)]
use std::path::{Path, PathBuf};
#[allow(unused_imports)]
use std::sync::Arc;
#[allow(unused_imports)]
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[allow(unused_imports)]
use pica_settings::{
    MarkdownViewMode, PaneSession, PdfZoom, RecentKind, SessionState, Settings, ViewPosition,
    WindowFrame,
};
#[allow(unused_imports)]
use pica_workbench::plugins::ids as plugin_ids;
#[allow(unused_imports)]
use pica_workbench::tasks::{
    Completion, Phase as TaskPhase, Progress as TaskProgress, Scope as TaskScope, TaskKind,
    TaskToken,
};
#[allow(unused_imports)]
use pica_workspace::{DiskState, DocumentId, OpenStart, WorkspacePath, WorkspaceSession};
#[allow(unused_imports)]
use rune::Tx;

#[allow(unused_imports)]
use crate::commands::CommandEffect;
#[allow(unused_imports)]
use crate::comparison::ComparisonKind;
#[allow(unused_imports)]
use crate::dock::{PaneTab, ReturnOrigin};
#[allow(unused_imports)]
use crate::export_panel::ExportTerminalEvent;
#[allow(unused_imports)]
use crate::feishu_panel::FeishuHostAction;
#[allow(unused_imports)]
use crate::files_panel::FilesAction;
#[allow(unused_imports)]
use crate::ipc_mcp_host::{IpcEvent, LiveWorkspace, map_write_mode};
#[allow(unused_imports)]
use crate::media_import::{ImportEvent, commit_imported_references};
#[allow(unused_imports)]
use crate::menus::MenuCommand;
#[allow(unused_imports)]
use crate::pdf_viewer::{PdfTabState, PdfZoomMode};
#[allow(unused_imports)]
use crate::persistence::{
    STAGED_OPEN_THRESHOLD_BYTES, build_session_state, capped_session_tabs, make_tab_session,
    pdf_tab_position, resource_tab_position, text_tab_position,
};
#[allow(unused_imports)]
use crate::publish_panel::PublishHostAction;
#[allow(unused_imports)]
use crate::resource_viewer::ResourceTabState;
#[allow(unused_imports)]
use crate::site_export::SiteExportTerminalEvent;
#[allow(unused_imports)]
use crate::state::{WindowHost as _, WorkbenchError, WorkbenchRead, WorkbenchState};
#[allow(unused_imports)]
use crate::status_chrome::{TaskActionPayload, ToastItem, ToastSeverity};
#[allow(unused_imports)]
use crate::sync_panel::SyncHostAction;

mod app_subsystems;
mod commands_nav;
pub(crate) mod comparison;
mod history;
mod host_methods;
mod ipc_save;
mod mode_dock;
mod pane_tabs;
mod pending_open;
mod poll;
pub(crate) mod preview;
mod session_recovery;
mod source_text;
mod studio;
mod subsystems_dispatch;
mod transitions;
mod types;
mod window_subsystems;
mod workspace_panels;

#[allow(unused_imports)]
use pending_open::{open_document_then, open_workspace_path_for_reveal};

pub(crate) use self::app_subsystems::AppSubsystems;
pub(crate) use self::host_methods::WindowCtx;
#[cfg(test)]
pub(crate) use self::poll::push_media_gc_toast;
use self::types::SiblingTitlesPayload;
pub(crate) use self::types::{
    ActiveSurface, CodeLanguagePopover, DesktopHostMode, EmptyStageNote, LocationSiblingEntry,
    LocationSiblingPopover, PendingDirtyAction, PendingTabRestore, PreparedSessionRestore,
    SavedDocScroll, SidebarTab, TabContextMenuState, UnsavedPrompt, UnsavedPromptChoice,
    WindowSessionMode,
};
pub(crate) use self::window_subsystems::WindowSubsystems;
pub(crate) use workspace_panels::{open_statistics_section, selection_query};

pub(crate) use self::{
    commands_nav::*, history::*, ipc_save::*, mode_dock::*, poll::*, session_recovery::*,
    studio::*, subsystems_dispatch::*,
};
