//! Feishu online documents in the workbench (#325): import as a local note,
//! sync a linked note, unlink. Every step that writes to Feishu or to the note
//! waits for the user's explicit confirmation; downloads, checks and writes run
//! in the background under a [`TaskCenter`](crate::task_center::TaskCenter)
//! task that can be cancelled. All Feishu logic lives in `pica-lark`.

mod bridge;
mod import;
mod job;
mod review;
mod sync;
mod unlink;

use std::path::{Path, PathBuf};

use gpui::{App, Entity, WeakEntity, actions};

use super::WorkbenchView;
use crate::model::WorkspaceModel;
use crate::task_center::TaskCenter;

actions!(
    feishu,
    [
        /// Imports a Feishu online document as a local Markdown note.
        ImportFromFeishu,
        /// Compares the open note with its Feishu document and syncs them.
        SyncWithFeishu,
        /// Removes the link between the open note and its Feishu document.
        UnlinkFromFeishu,
    ]
);

/// Host-level state of the Feishu feature.
#[derive(Default)]
pub(crate) struct FeishuHost {
    /// Where link records live; `None` is the user data directory.
    store_root: Option<PathBuf>,
}

/// What a background Feishu job needs from the open workspace.
pub(super) struct Env {
    pub model: Entity<WorkspaceModel>,
    pub tasks: WeakEntity<TaskCenter>,
    pub cli_path: String,
    pub store_root: Option<PathBuf>,
}

impl WorkbenchView {
    /// Keeps Feishu link records in `root` instead of the user data directory.
    /// For tests and embedders; the records hold copies of note text.
    pub fn set_feishu_store_root(&mut self, root: &Path) {
        self.feishu.store_root = Some(root.to_path_buf());
    }

    pub(super) fn feishu_env(&self, cx: &App) -> Option<Env> {
        let open = self.open.as_ref()?;
        Some(Env {
            model: open.model.clone(),
            tasks: open.status.read(cx).tasks().downgrade(),
            cli_path: self
                .settings_manager
                .read(cx)
                .settings()
                .feishu
                .cli_path
                .clone(),
            store_root: self.feishu.store_root.clone(),
        })
    }
}
