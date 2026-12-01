//! Moving entries inside the workspace and importing files from outside it.

use std::path::PathBuf;

use gpui::{Context, PathPromptOptions, SharedString, Window};
use pica_workspace::{ImportOutcome, WorkspaceError, WorkspacePath};

use super::plan::{MoveRefusal, plan_move};
use super::{FilesEvent, FilesPanel};
use crate::components::{ToastKind, toast};
use crate::i18n;

impl FilesPanel {
    /// Renames or moves `from` to the workspace-relative `relative` through
    /// plan/apply reference updates, so links and open documents follow. Updates
    /// the tree and the selection and tells open documents to reload; the
    /// caller announces [`FilesEvent::Renamed`]. An incomplete reference plan
    /// is refused unless `allow_incomplete` records the user's confirmation.
    pub(super) fn relocate(
        &mut self,
        from: &WorkspacePath,
        relative: &str,
        allow_incomplete: bool,
        cx: &mut Context<Self>,
    ) -> Result<WorkspacePath, WorkspaceError> {
        let to = self.model.update(cx, |model, cx| {
            let (to, changed) = {
                let session = model.session_mut();
                let to = session.resolve(relative)?;
                let plan = session.plan_rename_references(from, &to)?;
                let plan = if allow_incomplete {
                    plan.allow_incomplete()
                } else {
                    plan
                };
                let changed = session.apply_rename_references(plan)?;
                (to, changed)
            };
            for id in changed {
                cx.emit(crate::model::ModelEvent::DocumentChanged(id));
            }
            cx.notify();
            Ok::<_, WorkspaceError>(to)
        })?;
        self.tree
            .path_renamed(from, &to, self.model.read(cx).session());
        self.selected = self
            .selected
            .take()
            .map(|path| path.rebase(from, &to).unwrap_or(path));
        Ok(to)
    }

    /// Opens the platform folder picker for the same workspace move used
    /// by dragging. The chosen folder is resolved again before the move.
    pub(super) fn pick_move_destination(
        &mut self,
        from: WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(i18n::tr("files.choose_move_folder")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let folder = cx
                .background_executor()
                .spawn(async move {
                    let canonical = folder.canonicalize().ok()?;
                    canonical.is_dir().then_some(canonical)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                window.focus(&this.focus_handle, cx);
                let session = this.model.read(cx).session();
                let target = folder.as_deref().and_then(|folder| {
                    if folder == session.root() {
                        Some(None)
                    } else {
                        folder
                            .to_str()
                            .and_then(|path| session.resolve(path).ok())
                            .filter(|path| {
                                !path.as_str().split("/").any(|part| {
                                    part.eq_ignore_ascii_case(".git")
                                        || part.to_ascii_lowercase().starts_with(".pica-")
                                })
                            })
                            .map(Some)
                    }
                });
                let Some(target) = target else {
                    toast(
                        window,
                        cx,
                        ToastKind::Error,
                        i18n::tr("files.move_outside_workspace"),
                    );
                    return;
                };
                if let Err(refusal) = plan_move(&from, target.as_ref()) {
                    let message = match refusal {
                        MoveRefusal::SameParent => "files.move_same_folder",
                        MoveRefusal::Itself | MoveRefusal::Descendant => "files.move_inside_itself",
                    };
                    toast(window, cx, ToastKind::Info, i18n::tr(message));
                    return;
                }
                this.move_entry(&from, target.as_ref(), window, cx);
            });
        })
        .detach();
    }

    /// Moves `from` into the directory `target` (`None` is the workspace root).
    /// Dropping onto itself, onto its current parent or into its own subtree
    /// does nothing; a name collision or any workspace failure shows an error
    /// toast and changes nothing.
    pub fn move_entry(
        &mut self,
        from: &WorkspacePath,
        target: Option<&WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hover_expand = None;
        let Ok(relative) = plan_move(from, target) else {
            return;
        };
        if let Some(target) = target {
            self.tree.expand(target.clone());
        }
        match self.relocate(from, &relative, false, cx) {
            Err(WorkspaceError::IncompleteRenamePlan { skipped }) => {
                self.tree.refresh(self.model.read(cx).session());
                self.confirm_incomplete_rename(from, &relative, &skipped, window, cx);
            }
            Ok(to) => {
                self.select_path(&to);
                self.reveal(&to, cx);
                toast(
                    window,
                    cx,
                    ToastKind::Success,
                    i18n::text(
                        "files.moved_to",
                        &[("path".to_owned(), to.to_string())],
                        "File moved",
                    ),
                );
                cx.emit(FilesEvent::Renamed {
                    from: from.clone(),
                    to,
                });
            }
            Err(error) => {
                self.tree.refresh(self.model.read(cx).session());
                toast(window, cx, ToastKind::Error, move_error(from, &error));
            }
        }
        cx.notify();
    }

    /// Copies files and folders dragged in from outside the workspace into the
    /// directory `target` (`None` is the workspace root). Validation and
    /// measuring happen here; the copy runs on the background executor, and
    /// when it ends the tree expands `target` and selects the first imported
    /// entry. Failures and skipped entries (links, pipes, devices) show a toast.
    pub fn import_external(
        &mut self,
        sources: &[PathBuf],
        target: Option<&WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hover_expand = None;
        let plan = self.model.read(cx).session().plan_import(sources, target);
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                toast(window, cx, ToastKind::Error, import_error(target, &error));
                return;
            }
        };
        let target = target.cloned();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { plan.run() })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_import(outcome, target.as_ref(), window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn finish_import(
        &mut self,
        outcome: Result<ImportOutcome, WorkspaceError>,
        target: Option<&WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = target {
            self.tree.expand(target.clone());
        }
        self.tree.refresh(self.model.read(cx).session());
        match outcome {
            Ok(outcome) => {
                if let Some(first) = outcome.created.first() {
                    self.select_path(first);
                    self.reveal(first, cx);
                }
                if !outcome.skipped.is_empty() {
                    toast(
                        window,
                        cx,
                        ToastKind::Info,
                        skipped_notice(outcome.skipped.len()),
                    );
                }
            }
            Err(error) => toast(window, cx, ToastKind::Error, import_error(target, &error)),
        }
        cx.notify();
    }
}

fn skipped_notice(count: usize) -> SharedString {
    i18n::text(
        "files.import_skipped",
        &[("count".to_owned(), count.to_string())],
        &format!("Skipped {count} items that are not regular files or folders."),
    )
}

pub(super) fn move_error(from: &WorkspacePath, error: &WorkspaceError) -> SharedString {
    i18n::text(
        "files.move_failed",
        &[
            ("path".to_owned(), from.to_string()),
            ("error".to_owned(), error.to_string()),
        ],
        &format!("Cannot move {from}: {error}"),
    )
}

fn import_error(target: Option<&WorkspacePath>, error: &WorkspaceError) -> SharedString {
    let target = target.map_or_else(
        || i18n::tr("files.workspace_root").to_string(),
        ToString::to_string,
    );
    i18n::text(
        "files.import_failed",
        &[
            ("target".to_owned(), target.clone()),
            ("error".to_owned(), error.to_string()),
        ],
        &format!("Cannot copy into {target}: {error}"),
    )
}
