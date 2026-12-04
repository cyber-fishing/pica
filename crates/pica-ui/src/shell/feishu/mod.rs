//! Feishu online documents in the workbench (#325): import as a local note,
//! link an existing note, create a document from a note, view the difference,
//! sync, unlink, and the sync state in the status bar. Every step that writes
//! to Feishu or to the note waits for the user's explicit confirmation;
//! downloads, checks and writes run in the background under a
//! [`TaskCenter`](crate::task_center::TaskCenter) task that can be cancelled.
//! All Feishu logic lives in `pica-lark`.

mod apply;
mod bridge;
mod conflict;
mod create;
mod diff;
mod import;
mod job;
mod link;
mod review;
mod review_text;
mod status;
mod sync;
mod unlink;
mod url_dialog;

use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement, WeakEntity, Window, actions,
};
use pica_workspace::WorkspacePath;

pub(crate) use status::{FeishuStatus, badge};

use super::WorkbenchView;
use crate::model::WorkspaceModel;
use crate::sidebar::FeishuCommand;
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
        /// Links the open note to an existing Feishu document.
        LinkToFeishu,
        /// Shows how the open note differs from its Feishu document.
        ShowFeishuDiff,
        /// Creates a Feishu document from the open note and links it.
        CreateFeishuDocument,
    ]
);

pub(super) fn contribute_actions<E: InteractiveElement>(
    root: E,
    cx: &mut Context<WorkbenchView>,
) -> E {
    if !crate::official_plugins::FEISHU.enabled(cx) {
        return root;
    }
    root.on_action(cx.listener(|this, _: &ImportFromFeishu, window, cx| {
        this.run_feishu_command(FeishuCommand::Import, None, window, cx);
    }))
    .on_action(cx.listener(|this, _: &SyncWithFeishu, window, cx| {
        this.run_feishu_command(FeishuCommand::Sync, None, window, cx);
    }))
    .on_action(cx.listener(|this, _: &UnlinkFromFeishu, window, cx| {
        this.run_feishu_command(FeishuCommand::Unlink, None, window, cx);
    }))
    .on_action(cx.listener(|this, _: &LinkToFeishu, window, cx| {
        this.run_feishu_command(FeishuCommand::Link, None, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ShowFeishuDiff, window, cx| {
        this.run_feishu_command(FeishuCommand::Diff, None, window, cx);
    }))
    .on_action(cx.listener(|this, _: &CreateFeishuDocument, window, cx| {
        this.run_feishu_command(FeishuCommand::Create, None, window, cx);
    }))
}

/// Host-level state of the Feishu feature.
#[derive(Default)]
pub(crate) struct FeishuHost {
    /// Where link records live; `None` is the user data directory.
    store_root: Option<PathBuf>,
    /// Sync states of the open workspace's linked notes.
    status: Option<Entity<FeishuStatus>>,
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
    pub fn set_feishu_store_root(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.feishu.store_root = Some(root.to_path_buf());
        self.attach_feishu_status(cx);
    }

    pub(super) fn feishu_env(&self, cx: &App) -> Option<Env> {
        if !crate::official_plugins::FEISHU.enabled(cx) {
            return None;
        }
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

    /// Gives the open workspace's status bar the sync states of its notes.
    pub(super) fn attach_feishu_status(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let status = crate::official_plugins::FEISHU.enabled(cx).then(|| {
            let (model, root) = (open.model.clone(), self.feishu.store_root.clone());
            cx.new(|cx| FeishuStatus::new(model, root, cx))
        });
        open.status
            .update(cx, |bar, cx| bar.set_feishu(status.clone(), cx));
        self.feishu.status = status;
    }

    /// Re-reads the links after a Feishu job changed one.
    pub(super) fn refresh_feishu_status(&self, cx: &mut App) {
        if let Some(status) = &self.feishu.status {
            status.update(cx, |status, cx| status.reload(cx));
        }
    }

    /// Records what a check found about the remote side of `path`.
    pub(super) fn mark_feishu_remote(
        &self,
        path: &WorkspacePath,
        state: Option<status::RemoteState>,
        cx: &mut App,
    ) {
        if let Some(status) = &self.feishu.status {
            status.update(cx, |status, cx| status.mark_remote(path, state, cx));
        }
    }

    /// Runs an official plugin command on `path` or the active workbench target.
    pub(super) fn run_feishu_command(
        &mut self,
        command: FeishuCommand,
        path: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::official_plugins::FEISHU.enabled(cx) {
            return;
        }
        match command {
            FeishuCommand::Import => self.import_from_feishu(path, window, cx),
            FeishuCommand::Link => self.link_to_feishu(path, window, cx),
            FeishuCommand::Create => self.create_feishu_document(path, window, cx),
            FeishuCommand::Sync => self.sync_with_feishu(path, window, cx),
            FeishuCommand::Diff => self.show_feishu_diff(path, window, cx),
            FeishuCommand::Unlink => self.unlink_from_feishu(path, window, cx),
        }
    }

    /// The note a command acts on: `path`, else the active note.
    pub(super) fn feishu_target(
        &self,
        path: Option<WorkspacePath>,
        env: &Env,
        cx: &App,
    ) -> Option<WorkspacePath> {
        path.or_else(|| {
            let document = self.active_document()?;
            env.model
                .read(cx)
                .session()
                .document_path(document)
                .cloned()
        })
    }
}
