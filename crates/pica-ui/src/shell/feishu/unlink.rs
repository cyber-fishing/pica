//! Unlinking a note from its Feishu document. Neither side is deleted.

use std::sync::Arc;

use gpui::{Context, Window};
use pica_workspace::WorkspacePath;

use super::bridge::{failure_text, link_store};
use super::review::Review;
use super::sync::linked_record;
use crate::components::{self, ToastKind};
use crate::i18n;
use crate::shell::WorkbenchView;
use pica_lark::SyncRecord;

impl WorkbenchView {
    /// Asks before removing the link of `path` (the active note when `None`).
    pub(in crate::shell) fn unlink_from_feishu(
        &mut self,
        path: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return;
        };
        let path = path.or_else(|| {
            let document = self.active_document()?;
            env.model
                .read(cx)
                .session()
                .document_path(document)
                .cloned()
        });
        let Some(path) = path else {
            components::toast(window, cx, ToastKind::Info, i18n::tr("feishu_sync.no_note"));
            return;
        };
        match linked_record(&env, &path, cx) {
            Ok(Some(record)) => {
                let document = env.model.read(cx).session().find_open(&path);
                self.review_feishu_unlink(Arc::new(record), document, window, cx);
            }
            Ok(None) => {
                components::toast(
                    window,
                    cx,
                    ToastKind::Info,
                    i18n::tr("feishu_sync.not_linked"),
                );
            }
            Err(error) => components::toast(window, cx, ToastKind::Error, failure_text(&error)),
        }
    }

    fn review_feishu_unlink(
        &mut self,
        record: Arc<SyncRecord>,
        document: Option<pica_workspace::DocumentId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.review_feishu(Review::Unlink(record), document, window, cx);
    }

    pub(super) fn unlink_record(
        &mut self,
        record: &SyncRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.feishu_env(cx).and_then(|env| env.store_root);
        match link_store(root.as_deref()).and_then(|store| store.remove(&record.id)) {
            Ok(()) => components::toast(
                window,
                cx,
                ToastKind::Success,
                i18n::tr("feishu_sync.unlinked"),
            ),
            Err(_) => components::toast(
                window,
                cx,
                ToastKind::Error,
                i18n::tr("feishu_sync.err_other"),
            ),
        }
    }
}
