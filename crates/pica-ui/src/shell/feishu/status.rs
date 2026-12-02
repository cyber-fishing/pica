//! The sync state of the active note, shown in the status bar: synced, local
//! changes, remote updated or conflict. Links come from the private store;
//! the remote half is what the last check found (no background polling, so
//! nothing reaches Feishu unless the user asks).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{App, Context, Entity, SharedString, Window};
use pica_buffer::Revision;
use pica_lark::{ContentHash, RemoteKind, SyncRecord};
use pica_workspace::{DocumentId, WorkspacePath};

use super::SyncWithFeishu;
use super::bridge::{link_store, store_path};
use crate::components::{Button, Icon};
use crate::i18n;
use crate::model::WorkspaceModel;

/// What the last check learned about the remote side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteState {
    /// The document has changes the note does not have.
    Updated,
    /// Both sides changed the same lines.
    Conflict,
}

/// The state shown for a linked note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncState {
    /// The note equals Base and no remote change is known.
    Synced,
    /// The note differs from Base.
    LocalChanges,
    /// The last check found remote changes.
    RemoteUpdated,
    /// The last check found a conflict.
    Conflict,
}

/// Links of the open workspace and the last known remote states.
pub(crate) struct FeishuStatus {
    model: Entity<WorkspaceModel>,
    store_root: Option<PathBuf>,
    links: HashMap<WorkspacePath, ContentHash>,
    remote: HashMap<WorkspacePath, RemoteState>,
    local: RefCell<Option<(DocumentId, Revision, bool)>>,
}

impl FeishuStatus {
    pub(crate) fn new(
        model: Entity<WorkspaceModel>,
        store_root: Option<PathBuf>,
        cx: &App,
    ) -> Self {
        let mut status = Self {
            model,
            store_root,
            links: HashMap::new(),
            remote: HashMap::new(),
            local: RefCell::new(None),
        };
        status.load(cx);
        status
    }

    /// Re-reads the links after one was added, advanced or removed.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
        cx.notify();
    }

    fn load(&mut self, cx: &App) {
        // Opening a workspace must not create the private store: read it only
        // when a link was ever saved.
        let exists = store_path(self.store_root.as_deref())
            .join("links")
            .is_dir();
        let records = if exists {
            link_store(self.store_root.as_deref())
                .and_then(|store| store.list())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let session = self.model.read(cx).session();
        let root = std::fs::canonicalize(session.root()).unwrap_or_default();
        self.links = records
            .iter()
            .filter(|record| {
                record.remote_kind == RemoteKind::Docx && record.workspace_root == root
            })
            .filter_map(|record| {
                Some((
                    workspace_path(record, &root, cx, &self.model)?,
                    record.base.content_hash.clone(),
                ))
            })
            .collect();
        self.remote.retain(|path, _| self.links.contains_key(path));
        self.local.replace(None);
    }

    /// Records what a check found for `path` (`None`: nothing pending).
    pub(crate) fn mark_remote(
        &mut self,
        path: &WorkspacePath,
        state: Option<RemoteState>,
        cx: &mut Context<Self>,
    ) {
        match state {
            Some(state) => self.remote.insert(path.clone(), state),
            None => self.remote.remove(path),
        };
        cx.notify();
    }

    /// The state of `document`, when it is a linked note.
    pub(crate) fn state(&self, document: DocumentId, cx: &App) -> Option<SyncState> {
        let model = self.model.read(cx);
        let path = model.session().document_path(document)?;
        let base = self.links.get(path)?;
        if let Some(remote) = self.remote.get(path) {
            return Some(match remote {
                RemoteState::Updated => SyncState::RemoteUpdated,
                RemoteState::Conflict => SyncState::Conflict,
            });
        }
        let session = model.document(document)?;
        let revision = session.revision();
        let cached = *self.local.borrow();
        let changed = match cached {
            Some((id, at, changed)) if id == document && at == revision => changed,
            _ => {
                let changed = ContentHash::from_rope(session.text()) != *base;
                self.local.replace(Some((document, revision, changed)));
                changed
            }
        };
        Some(if changed {
            SyncState::LocalChanges
        } else {
            SyncState::Synced
        })
    }
}

fn workspace_path(
    record: &SyncRecord,
    root: &std::path::Path,
    cx: &App,
    model: &Entity<WorkspaceModel>,
) -> Option<WorkspacePath> {
    let relative = record.local_path.strip_prefix(root).ok()?.to_str()?;
    model.read(cx).session().resolve(relative).ok()
}

/// The status bar button for `state`; clicking it syncs the note.
pub(crate) fn badge(state: SyncState) -> Button {
    let (key, icon) = match state {
        SyncState::Synced => ("feishu_sync.state_synced", Icon::Check),
        SyncState::LocalChanges => ("feishu_sync.state_local", Icon::Pencil),
        SyncState::RemoteUpdated => ("feishu_sync.state_remote", Icon::Refresh),
        SyncState::Conflict => ("feishu_sync.state_conflict", Icon::Warning),
    };
    let label: SharedString = i18n::tr(key);
    Button::new("status-feishu")
        .icon(icon)
        .label(label.clone())
        .ghost()
        .small()
        .tooltip(i18n::tr("feishu_sync.sync_title"))
        .accessibility_label(label)
        .on_click(|_, window: &mut Window, cx| {
            window.dispatch_action(Box::new(SyncWithFeishu), cx);
        })
}
