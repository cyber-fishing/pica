//! The File-menu commands that open or create places: New File, Open File and
//! Open Recent.

use std::path::Path;

use gpui::{Context, PathPromptOptions, Window};
use pica_settings::RecentKind;
use pica_workspace::WorkspaceError;

use super::{LaunchTarget, ShellError, WorkbenchView, app_state, resolve_target};
use crate::i18n;

/// How many `Untitled N.md` names are tried before giving up.
const UNTITLED_ATTEMPTS: usize = 1000;

fn untitled_name(stem: &str, attempt: usize) -> String {
    match attempt {
        0 | 1 => format!("{stem}.md"),
        n => format!("{stem} {n}.md"),
    }
}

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
            for attempt in 1..=UNTITLED_ATTEMPTS {
                let path = session.resolve(&untitled_name(&stem, attempt))?;
                match session.create_file(&path, "", false) {
                    Ok(()) => return Ok(path),
                    Err(
                        WorkspaceError::AlreadyExists { .. } | WorkspaceError::DocumentOpen { .. },
                    ) => {}
                    Err(error) => return Err(error),
                }
            }
            Err(WorkspaceError::AlreadyExists {
                path: untitled_name(&stem, UNTITLED_ATTEMPTS).into(),
            })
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

    fn open_target(&mut self, target: LaunchTarget, window: &mut Window, cx: &mut Context<Self>) {
        let same_workspace = self
            .open
            .as_ref()
            .is_some_and(|open| open.model.read(cx).session().root() == target.root);
        if same_workspace {
            if let Err(error) = self.enter_file(&target, window, cx) {
                self.report(error.to_string(), cx);
            }
            return;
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
            return Ok(());
        };
        self.open_named(file, window, cx)?;
        app_state::record_recent(&target.root.join(file), RecentKind::File, cx);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untitled_names_count_up_from_the_plain_name() {
        assert_eq!(untitled_name("Untitled", 1), "Untitled.md");
        assert_eq!(untitled_name("Untitled", 2), "Untitled 2.md");
        assert_eq!(untitled_name("未命名", 3), "未命名 3.md");
    }
}
