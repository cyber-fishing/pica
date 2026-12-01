//! The File-menu commands that open or create places: New File, Open File and
//! Open Recent.

use std::path::Path;

use gpui::{Context, PathPromptOptions, Window};
use pica_settings::RecentKind;
use pica_workspace::WorkspaceError;

use super::{LaunchTarget, ShellError, WorkbenchView, app_state, resolve_target};
use crate::i18n;

impl WorkbenchView {
    /// Creates an empty `Untitled.md` (or the first free `Untitled N.md`) in
    /// the workspace root and opens it. Without a workspace it asks for a
    /// folder instead.
    pub fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            self.choose_folder(window, cx);
            return;
        };
        let (model, files) = (open.model.clone(), open.files.clone());
        let stem = i18n::tr("shell.untitled_stem");
        let created = model.update(cx, |model, _| {
            let session = model.session_mut();
            let name = session.free_name(None, &format!("{stem}.md"), false)?;
            let path = session.resolve(&name)?;
            session.create_file(&path, "", false)?;
            Ok::<_, WorkspaceError>(path)
        });
        match created {
            Ok(path) => {
                files.update(cx, |files, cx| files.refresh(cx));
                self.open_or_report(&path, None, window, cx);
            }
            Err(error) => self.report(error.to_string(), cx),
        }
    }

    /// Asks for one file and opens it together with its folder.
    pub fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(i18n::tr("shell.open_file_title")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.open_place(&path, window, cx))
                .ok();
        })
        .detach();
    }

    /// Opens a folder or file, after asking about unsaved documents when that
    /// replaces the workspace. A place that cannot be opened is reported and
    /// forgotten.
    pub fn open_place(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        match resolve_target(Some(path)) {
            Ok(Some(target)) => self.open_target(target, window, cx),
            Ok(None) => {}
            Err(error) => {
                app_state::forget_recent(path, cx);
                self.report(error.to_string(), cx);
            }
        }
    }

    pub(super) fn open_welcome_recent(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match std::fs::metadata(path) {
            Err(e) => {
                let message = match e.kind() {
                    std::io::ErrorKind::NotFound => {
                        i18n::tr("workbench.recent_missing").to_string()
                    }
                    std::io::ErrorKind::PermissionDenied => {
                        i18n::tr("workbench.recent_denied").to_string()
                    }
                    _ => e.to_string(),
                };
                self.report(message, cx);
            }
            Ok(_) => match resolve_target(Some(path)) {
                Ok(Some(target)) => self.open_target(target, window, cx),
                Ok(None) => {}
                Err(error) => self.report(error.to_string(), cx),
            },
        }
    }

    pub(super) fn relocate_recent(
        &mut self,
        entry: &pica_settings::RecentEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = entry.kind == RecentKind::Folder;
        let old = entry.path.clone();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(i18n::tr("workbench.locate")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_welcome_recent(path, window, cx);
                if path != &old
                    && app_state::recents(cx)
                        .first()
                        .is_some_and(|e| &e.path == path)
                    && this.open.is_some()
                {
                    app_state::forget_recent(&old, cx);
                }
            });
        })
        .detach();
    }

    /// Handles one native LaunchServices batch in event order. Every local file
    /// or folder uses [`WorkbenchView::open_place`], so a file already inside
    /// the workspace opens as a tab and replacing a workspace keeps the normal
    /// unsaved-document confirmation. Invalid items are reported individually.
    pub fn open_file_urls(&mut self, urls: &[String], window: &mut Window, cx: &mut Context<Self>) {
        for raw in urls {
            match super::open_urls::file_url_to_path(raw) {
                Ok(path) => self.open_place(&path, window, cx),
                Err(error) => self.report(error.to_string(), cx),
            }
        }
        if !urls.is_empty() {
            window.activate_window();
        }
    }

    fn open_target(&mut self, target: LaunchTarget, window: &mut Window, cx: &mut Context<Self>) {
        let root = self
            .open
            .as_ref()
            .map(|open| open.model.read(cx).session().root().to_path_buf());
        if let Some(root) = root {
            // A file inside the open workspace opens there, however deep; the
            // same folder again changes nothing.
            if let Some(file) = super::launch::file_within(&root, &target) {
                let inside = LaunchTarget {
                    root,
                    file: Some(file),
                };
                if let Err(error) = self.enter_file(&inside, window, cx) {
                    self.report(error.to_string(), cx);
                }
                return;
            }
            if root == target.root {
                return;
            }
        }
        self.guard_dirty(
            window,
            cx,
            Box::new(move |this, window, cx| {
                if let Err(error) = this.enter_target(&target, window, cx) {
                    this.report(error.to_string(), cx);
                }
            }),
        );
    }

    /// Opens the target's folder as the workspace and then its file.
    ///
    /// # Errors
    ///
    /// Returns the workspace or editor error that stopped it.
    pub(super) fn enter_target(
        &mut self,
        target: &LaunchTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        self.open_folder(&target.root, window, cx)?;
        self.enter_file(target, window, cx)
    }

    fn enter_file(
        &mut self,
        target: &LaunchTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let Some(file) = &target.file else {
            self.browse_empty_workspace(window, cx);
            return Ok(());
        };
        self.open_named(file, window, cx)?;
        app_state::record_recent(&target.root.join(file), RecentKind::File, cx);
        Ok(())
    }
}
