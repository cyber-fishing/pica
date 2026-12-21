//! Headless editing state for the Rune workbench.
//!
//! Pica's workspace, document sessions and panes own the text, history,
//! selections and composition ranges. Rune receives only derived snapshots;
//! its widgets are never a second editable document buffer.

mod block_layout;
mod documents;
mod editing;
mod graph_bridge;
mod host;
mod open;
mod overlay_graph;
mod selection_ime;
mod types;
mod workspace;

use self::open::install_waker_on_window;

pub(crate) const MAIN_WINDOW_KEY: &str = "main";

#[allow(unused_imports)]
pub(crate) use self::block_layout::{HeightEnvStamp, VirtualHeightTable};
#[allow(unused_imports)]
pub(crate) use self::graph_bridge::build_state_graph_status_json;
#[allow(unused_imports)]
pub use self::host::WorkbenchState;
#[allow(unused_imports)]
pub(crate) use self::host::{
    SharedTxCallback, WinKey, WindowHost, WindowView, WindowViewMut, WorkbenchRead,
    monotonic_now_timestamp,
};
#[allow(unused_imports)]
pub(crate) use self::types::{
    CachedDocMetadata, CachedSnapshot, CaretAffinityState, MAX_BLOCK_CACHE_ENTRIES,
    RightInspectorTab, WindowState,
};
#[allow(unused_imports)]
pub use self::types::{CaretAffinity, WorkbenchError};

#[cfg(test)]
#[allow(unused_imports)]
use {
    self::types::Composition,
    crate::commands::Palette,
    crate::find::{FindPanel, FindStep},
    crate::search_host::SearchHost,
    crate::workspace_search::OpenRequest,
    pica_buffer::{
        BufferOffset, Revision, Selection, SelectionSet, TextSource, Timestamp, Transaction,
    },
    pica_editor::{
        Direction, DocumentSession, PaneId, PaneState, ProjectionPolicy, SessionError,
        ViewportProjection, commands,
    },
    pica_workbench::{TabStrip, WorkspacePane, WorkspacePaneError},
    pica_workspace::{
        DocumentId, WorkspaceConfig, WorkspaceError, WorkspacePath, WorkspaceSession,
    },
    std::cell::RefCell,
    std::collections::BTreeMap,
    std::ops::Range,
    std::path::Path,
};

/// Installs the `AppSpec::setup` waker into every window's search host and
/// keeps a copy for windows opened later.
///
/// Called once at startup; a worker that finishes afterwards wakes the UI
/// instead of waiting for the next input event.
pub(crate) fn setup(state: &mut WorkbenchState, waker: rune::Waker) {
    state.search_waker = Some(waker.clone());
    state.workspace.set_watch_waker(waker.clone());
    state.app.install_waker(waker.clone());
    for window in state.windows.values_mut() {
        install_waker_on_window(window, &waker);
        window.input_modality.request_os_probe();
    }
}

/// Per-frame background maintenance for one Rune window across all subsystems.
pub(crate) fn poll(state: &mut WorkbenchState, now: f64, tx: &mut rune::Tx) -> bool {
    let key = WorkbenchState::event_key(tx).to_owned();
    crate::workbench_host::poll_all(state, &key, now, tx)
}

#[cfg(test)]
#[path = "../state_tests.rs"]
mod tests;
