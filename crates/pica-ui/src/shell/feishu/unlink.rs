//! Unlinking a note from its Feishu document. Neither side is deleted.

use std::sync::Arc;

use gpui::{Context, Window};
use pica_lark::SyncRecord;
use pica_workspace::WorkspacePath;

use super::bridge::{failure_text, link_store};
use super::review::Review;
use super::sync::linked_record;
use crate::components::{self, ToastKind};
use crate::i18n;
use crate::shell::WorkbenchView;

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
        let Some(path) = self.feishu_target(path, &env, cx) else {
            components::toast(window, cx, ToastKind::Info, i18n::tr("feishu_sync.no_note"));
            return;
        };
        match linked_record(&env, &path, cx) {
            Ok(Some(record)) => {
                let document = env.model.read(cx).session().find_open(&path);
                self.review_feishu(Review::Unlink(Arc::new(record)), document, window, cx);
            }
            Ok(None) => {
                let message = i18n::tr("feishu_sync.not_linked");
                components::toast(window, cx, ToastKind::Info, message);
            }
            Err(error) => components::toast(window, cx, ToastKind::Error, failure_text(&error)),
        }
    }

    pub(super) fn unlink_record(
        &mut self,
        record: &SyncRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            return;
        };
        let (kind, key) = match link_store(env.store_root.as_deref())
            .and_then(|store| store.remove(&record.id))
        {
            Ok(()) => (ToastKind::Success, "feishu_sync.unlinked"),
            Err(_) => (ToastKind::Error, "feishu_sync.err_other"),
        };
        components::toast(window, cx, kind, i18n::tr(key));
        self.refresh_feishu_status(cx);
    }
}
