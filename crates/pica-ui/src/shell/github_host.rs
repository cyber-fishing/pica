//! The workbench side of the GitHub actions that act on the open workspace:
//! creating its repository, and publishing it as a site.

use gpui::{Context, Window};

use super::WorkbenchView;
use crate::components::{self, ToastKind};
use crate::github::{self, docs_site::SiteSource};
use crate::i18n;

impl WorkbenchView {
    /// "Create repository on GitHub…": names a repository for the open
    /// workspace, makes the workspace a repository if needed, and links the
    /// repository as `origin`. Nothing is committed or pushed.
    pub(crate) fn create_github_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !github::PLUGIN.enabled(cx) {
            return;
        }
        let Some(open) = self.open.as_ref() else {
            self.report(i18n::tr("github.open_folder_first"), cx);
            return;
        };
        let root = open.model.read(cx).session().root().to_path_buf();
        let folder = github::folder_name(&root);
        let git = open.git.clone();
        let tasks = open.model.read(cx).task_center();
        github::create_repo::open(window, cx, root, &folder, tasks, move |_, cx| {
            git.update(cx, |git, cx| git.refresh(cx));
        });
    }

    /// "Publish GitHub docs site…": builds the open workspace as a site and
    /// publishes it to the account's docs repository. Unsaved edits are saved
    /// first, because the site is built from the files on disk.
    pub(super) fn publish_github_docs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !super::site_publish::PLUGIN.enabled(cx) {
            return;
        }
        let Some(open) = self.open.as_ref() else {
            self.report(i18n::tr("github.open_folder_first"), cx);
            return;
        };
        let model = open.model.downgrade();
        let site = self.site_session.clone();
        let save = self.save_all(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !site.active() || this.model() != model.upgrade().as_ref() {
                    return;
                }
                match result {
                    super::save_batch::BatchOutcome::Saved
                        if this.dirty_documents(cx).is_empty() =>
                    {
                        this.start_github_docs(window, cx)
                    }
                    super::save_batch::BatchOutcome::Cancelled => {}
                    super::save_batch::BatchOutcome::Saved
                    | super::save_batch::BatchOutcome::Incomplete => components::toast(
                        window,
                        cx,
                        ToastKind::Error,
                        i18n::tr("site_export.unsaved_failed"),
                    ),
                }
            });
        })
        .detach();
    }

    fn start_github_docs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let session = open.model.read(cx).session();
        let root = session.root().to_path_buf();
        let config = *session.config();
        let tasks = open.status.read(cx).tasks().downgrade();
        let environment = self.export.environment();
        github::docs_site::start(
            window,
            cx,
            SiteSource {
                root,
                config,
                environment,
            },
            tasks,
            self.site_session.clone(),
        );
    }
}
