//! Shared helpers for the integration tests.

// Each test binary uses a different subset of these helpers.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

use pica_workspace::{WorkspaceConfig, WorkspacePath, WorkspaceSession};
use tempfile::TempDir;

/// An empty workspace in a fresh temporary directory.
pub fn workspace() -> (TempDir, WorkspaceSession) {
    workspace_with(WorkspaceConfig::default())
}

/// An empty workspace with `config`.
pub fn workspace_with(config: WorkspaceConfig) -> (TempDir, WorkspaceSession) {
    let dir = tempfile::tempdir().unwrap();
    let session = WorkspaceSession::open(dir.path(), config).unwrap();
    (dir, session)
}

/// Writes `contents` at `relative` under `root`, creating parents.
pub fn write(root: &Path, relative: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

/// Resolves a path that must be valid.
pub fn path(session: &WorkspaceSession, relative: &str) -> WorkspacePath {
    session.resolve(relative).unwrap()
}

/// An empty workspace whose root is nested three levels inside the temporary
/// directory (`tmp/x/y/ws`), so an escape that wrongly succeeds can only write
/// inside the temporary directory. Returns the directory two levels above the
/// root (`tmp/x`), where `root/../..` leads.
pub fn nested_workspace() -> (TempDir, std::path::PathBuf, WorkspaceSession) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("x/y/ws");
    fs::create_dir_all(&root).unwrap();
    let session = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
    let above = session
        .root()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    (dir, above, session)
}
