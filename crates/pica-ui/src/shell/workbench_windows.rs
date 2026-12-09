//! File-tree opens in another workbench view over the same workspace session.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, Context, Entity, EntityId, Window, WindowOptions, px, size};
use pica_settings::{FileOpenLocation, user_data_dir};
use pica_workspace::{DocumentId, RecoveryStore, WorkspacePath};

use super::{
    LaunchTarget, ShellError, WorkbenchView, app_state, frame, launch, quit,
    recovery::{RecoveryState, RecoveryWriter},
    save_flow::SaveFlow,
};
use crate::components;
use crate::model::WorkspaceModel;

#[derive(Default)]
pub(super) struct WorkspaceIo {
    pub(super) saves: RefCell<SaveFlow>,
    pub(super) recovery: RefCell<HashMap<DocumentId, Arc<RecoveryState>>>,
}

/// Rejects a second independent model for an overlapping or aliased root.
pub(super) fn ensure_workspace_root_available(
    root: &Path,
    current: Option<EntityId>,
    cx: &mut App,
) -> Result<(), ShellError> {
    let conflict = quit::live_workbenches(cx)
        .into_iter()
        .filter(|(_, view)| Some(view.entity_id()) != current)
        .find_map(|(_, view)| {
            let model = view.read(cx).model()?.clone();
            let existing = model.read(cx).session().root();
            (existing != root && roots_overlap(root, existing)).then(|| existing.to_path_buf())
        });
    match conflict {
        Some(existing) => Err(ShellError::OverlappingWorkspace {
            root: root.to_path_buf(),
            existing,
        }),
        None => Ok(()),
    }
}

fn roots_overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left) || same_directory_identity(left, right)
}

#[cfg(unix)]
fn same_directory_identity(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    match (std::fs::metadata(left), std::fs::metadata(right)) {
        (Ok(left), Ok(right)) => left.dev() == right.dev() && left.ino() == right.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_directory_identity(_left: &Path, _right: &Path) -> bool {
    false
}

fn auxiliary_window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_min_size: Some(size(px(frame::MIN_SIZE.0), px(frame::MIN_SIZE.1))),
        window_bounds: Some(frame::initial_bounds(cx)),
        ..WindowOptions::default()
    }
}

fn initialize_independent_view(
    window: &mut Window,
    cx: &mut Context<WorkbenchView>,
) -> WorkbenchView {
    let mut view = WorkbenchView::new(window, cx);
    view.enable_recovery(RecoveryStore::new(user_data_dir().join("recovery")), cx);
    view.enable_session_restore(user_data_dir().join("sessions"));
    cx.observe_window_bounds(window, |_, window, cx| {
        app_state::remember_window(frame::current_frame(window), cx);
    })
    .detach();
    view
}

/// Opens a fully initialized workbench over a new, disjoint workspace root.
pub(super) fn open_independent_window(
    target: Option<LaunchTarget>,
    cx: &mut App,
) -> Result<launch::WorkbenchWindow, ShellError> {
    if let Some(target) = &target {
        ensure_workspace_root_available(&target.root, None, cx)?;
    }
    let failure = Rc::new(RefCell::new(None));
    let failure_in_window = Rc::clone(&failure);
    let opened = components::open_window(auxiliary_window_options(cx), cx, move |window, cx| {
        let view = cx.new(|cx| initialize_independent_view(window, cx));
        if let Some(target) = target {
            view.update(cx, |view, cx| {
                if let Err(error) = view.enter_target(&target, window, cx) {
                    view.report(error.to_string(), cx);
                    *failure_in_window.borrow_mut() = Some(error);
                }
            });
        }
        view
    })
    .map_err(|error| ShellError::Window(error.to_string()))?;
    let (window, view) = opened;
    let host = launch::WorkbenchWindow::new(window, view);
    if let Some(error) = failure.borrow_mut().take() {
        let _ = host.update(cx, |_, window, _| window.remove_window());
        return Err(error);
    }
    launch::watch_files(host.clone(), cx);
    Ok(host)
}

fn open_shared_workspace_window(
    model: Entity<WorkspaceModel>,
    path: Option<WorkspacePath>,
    recovery: Option<RecoveryStore>,
    recovery_writer: Option<Rc<RecoveryWriter>>,
    io: Rc<WorkspaceIo>,
    cx: &mut App,
) -> Result<launch::WorkbenchWindow, ShellError> {
    let opened = components::open_window(auxiliary_window_options(cx), cx, move |window, cx| {
        let view = cx.new(|cx| {
            let mut view = WorkbenchView::new(window, cx);
            view.recovery = recovery;
            view.recovery_writer = recovery_writer;
            view.enable_session_restore(user_data_dir().join("sessions"));
            cx.observe_window_bounds(window, |_, window, cx| {
                app_state::remember_window(frame::current_frame(window), cx);
            })
            .detach();
            view
        });
        view.update(cx, |view, cx| {
            view.workspace_io = io;
            view.attach_workspace(model, false, window, cx);
            if let Some(path) = path {
                view.open_or_report(&path, None, window, cx);
            }
        });
        view
    })
    .map_err(|error| ShellError::Window(error.to_string()))?;
    let (window, view) = opened;
    let host = launch::WorkbenchWindow::new(window, view);
    launch::watch_files(host.clone(), cx);
    Ok(host)
}

impl WorkbenchView {
    pub(super) fn open_tree_file(
        &mut self,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pane) = self.active_pane_index() {
            self.cancel_tree_previews(pane, Some(path), cx);
        }
        match self
            .settings_manager
            .read(cx)
            .settings()
            .files
            .open_location
        {
            FileOpenLocation::CurrentWindow => self.open_or_report(path, None, window, cx),
            FileOpenLocation::NewWindow => self.open_file_in_new_window(path, cx),
        }
    }

    pub(super) fn open_file_in_new_window(&mut self, path: &WorkspacePath, cx: &mut Context<Self>) {
        let Some(model) = self.model().cloned() else {
            return;
        };
        let path = path.clone();
        let recovery = self.recovery.clone();
        let recovery_writer = self.recovery_writer.clone();
        let io = self.workspace_io.clone();
        let origin = cx.weak_entity();
        App::defer(cx, move |cx| {
            if origin.upgrade().is_none() {
                return;
            }
            if let Err(error) =
                open_shared_workspace_window(model, Some(path), recovery, recovery_writer, io, cx)
            {
                let _ = origin.update(cx, |view, cx| view.report(error.to_string(), cx));
            }
        });
    }

    pub(super) fn open_workbench_in_new_window(&mut self, cx: &mut Context<Self>) {
        let shared = self.model().cloned().map(|model| {
            (
                model,
                self.recovery.clone(),
                self.recovery_writer.clone(),
                self.workspace_io.clone(),
            )
        });
        let origin = cx.weak_entity();
        App::defer(cx, move |cx| {
            if origin.upgrade().is_none() {
                return;
            }
            let opened = match shared {
                Some((model, recovery, recovery_writer, io)) => {
                    open_shared_workspace_window(model, None, recovery, recovery_writer, io, cx)
                }
                None => open_independent_window(None, cx),
            };
            if let Err(error) = opened {
                let _ = origin.update(cx, |view, cx| view.report(error.to_string(), cx));
            }
        });
    }

    pub(super) fn document_visible_in_another_window(
        entity_id: gpui::EntityId,
        model: &Entity<WorkspaceModel>,
        doc: DocumentId,
        cx: &App,
    ) -> bool {
        quit::other_workbenches(entity_id, cx)
            .iter()
            .any(|(_, view)| {
                view.read(cx).open.as_ref().is_some_and(|open| {
                    open.model.entity_id() == model.entity_id() && open.contains_document(doc)
                })
            })
    }

    pub(super) fn manages_workspace_tasks(&self, cx: &App) -> bool {
        let Some(open) = self.open.as_ref() else {
            return false;
        };
        quit::other_workbenches(self.entity_id, cx)
            .into_iter()
            .all(|(_, view)| {
                view.read(cx).open.as_ref().is_none_or(|peer| {
                    peer.model.entity_id() != open.model.entity_id()
                        || peer.generation > open.generation
                })
            })
    }

    pub(super) fn hand_off_workspace_tasks(&self, cx: &mut App) {
        let Some(model) = self.model().cloned() else {
            return;
        };
        if !self.manages_workspace_tasks(cx) {
            return;
        }
        let other = quit::other_workbenches(self.entity_id, cx)
            .into_iter()
            .filter_map(|(handle, view)| {
                let open = view.read(cx).open.as_ref()?;
                (open.model.entity_id() == model.entity_id()).then_some((
                    open.generation,
                    handle,
                    view.clone(),
                ))
            })
            .min_by_key(|(generation, _, _)| *generation);
        let Some((_, handle, view)) = other else {
            return;
        };
        App::defer(cx, move |cx| {
            let host = launch::WorkbenchWindow::new(handle, view);
            let _ = host.update(cx, |view, _, cx| {
                if !view
                    .model()
                    .is_some_and(|current| current.entity_id() == model.entity_id())
                {
                    return;
                }
                let documents: Vec<_> = {
                    let model = model.read(cx);
                    model
                        .session()
                        .open_documents()
                        .filter(|(id, _)| model.document(*id).is_some_and(|doc| doc.is_dirty()))
                        .map(|(id, _)| id)
                        .collect()
                };
                for doc in documents {
                    view.persist_recovery_now(doc, cx);
                    view.schedule_autosave(doc, cx);
                }
            });
        });
    }

    pub(super) fn share_file_changes(&self, changes: &pica_workspace::FileChanges, cx: &mut App) {
        let changes = changes.clone();
        self.update_workspace_peers(cx, move |view, window, cx| {
            view.refresh_changes(&changes, window, cx);
        });
    }

    pub(super) fn share_renamed_path(
        &self,
        from: &WorkspacePath,
        to: &WorkspacePath,
        cx: &mut App,
    ) {
        let (from, to) = (from.clone(), to.clone());
        self.update_workspace_peers(cx, move |view, _, cx| {
            view.rename_resources(&from, &to, cx);
            view.nav.rebase(&from, &to);
            if let Some(open) = &view.open {
                open.folders
                    .update(cx, |browser, cx| browser.renamed(&from, &to, cx));
            }
            if let Some(files) = view.files().cloned() {
                files.update(cx, |files, cx| files.refresh(cx));
            }
            cx.notify();
        });
    }

    fn update_workspace_peers(
        &self,
        cx: &mut App,
        mut update: impl FnMut(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(model) = self.model() else { return };
        let model = model.entity_id();
        let peers: Vec<_> = quit::other_workbenches(self.entity_id, cx)
            .into_iter()
            .filter(|(_, view)| {
                view.read(cx)
                    .model()
                    .is_some_and(|peer| peer.entity_id() == model)
            })
            .collect();
        if peers.is_empty() {
            return;
        }
        App::defer(cx, move |cx| {
            for (handle, view) in peers {
                let host = launch::WorkbenchWindow::new(handle, view);
                let _ = host.update(cx, |view, window, cx| {
                    if view.model().is_some_and(|peer| peer.entity_id() == model) {
                        update(view, window, cx);
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::Path;
    use std::rc::Rc;

    use gpui::{AnyWindowHandle, TestAppContext, VisualTestContext};
    use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
    use pica_settings::{AutoSaveMode, FileOpenGesture, SettingsStore};

    use super::*;
    use crate::settings::SettingsManager;

    fn install(cx: &mut TestAppContext) -> Rc<Cell<u32>> {
        let quits = Rc::new(Cell::new(0));
        let counter = quits.clone();
        cx.update(|cx| {
            crate::Theme::light().install(cx);
            components::init(cx);
            quit::install_quit(cx, move |_| counter.set(counter.get() + 1));
            SettingsManager::ensure(cx).update(cx, |manager, cx| {
                let mut settings = manager.settings().clone();
                settings.plugins.set_enabled("pdf_reader", true);
                settings.files.auto_save = AutoSaveMode::Off;
                settings.files.open_location = FileOpenLocation::NewWindow;
                settings.files.open_gesture = FileOpenGesture::SingleClick;
                settings.plugins.set_enabled("media_preview", true);
                manager.save(settings, cx).expect("save settings");
            });
        });
        quits
    }

    fn open_workbench(
        root: &Path,
        cx: &mut TestAppContext,
    ) -> (AnyWindowHandle, Entity<WorkbenchView>, DocumentId) {
        std::fs::write(root.join("note.md"), "# Original\n").expect("note");
        let (view, visual) = cx.add_window_view(WorkbenchView::new);
        let window = visual.update(|window, _| window.window_handle());
        let doc = view.update_in(visual, |view, window, cx| {
            view.open_folder(root, window, cx).expect("workspace");
            view.open_file_named("note.md", window, cx).expect("note")
        });
        (window, view, doc)
    }

    fn edit(workbench: &Entity<WorkbenchView>, doc: DocumentId, cx: &mut TestAppContext) {
        cx.update(|cx| {
            let view = workbench.read(cx);
            let pane = view.editor(doc).expect("editor").read(cx).pane_id();
            view.model()
                .expect("model")
                .clone()
                .update(cx, |model, cx| {
                    model.update_document(doc, cx, |document| {
                        document
                            .commit(
                                Some(pane),
                                &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "改")]),
                                None,
                                Timestamp::from_millis(1),
                            )
                            .expect("edit");
                    });
                });
        });
    }

    #[test]
    fn file_open_gesture_and_location_are_persisted_independently() {
        let dir = tempfile::tempdir().expect("settings folder");
        let path = dir.path().join("test-preferences.toml");
        std::fs::write(&path, "[files]\nopen_gesture = \"double-click\"\n")
            .expect("older settings");
        let mut store = SettingsStore::load(path.clone());
        let mut settings = store.settings().clone();
        assert_eq!(settings.files.open_gesture, FileOpenGesture::DoubleClick);
        assert_eq!(
            settings.files.open_location,
            FileOpenLocation::CurrentWindow
        );
        settings.files.open_location = FileOpenLocation::NewWindow;
        store.save(settings).expect("save settings");
        let restarted = SettingsStore::load(path);
        assert_eq!(
            restarted.settings().files.open_gesture,
            FileOpenGesture::DoubleClick
        );
        assert_eq!(
            restarted.settings().files.open_location,
            FileOpenLocation::NewWindow
        );
    }

    #[gpui::test]
    fn new_window_shares_the_workspace_without_competing_session_writers(cx: &mut TestAppContext) {
        install(cx);
        let dir = tempfile::tempdir().expect("workspace");
        let (original, source, _) = open_workbench(dir.path(), cx);
        let model = cx.update(|cx| source.read(cx).model().expect("model").clone());

        source.update(cx, |view, cx| view.open_workbench_in_new_window(cx));
        cx.run_until_parked();
        let peer = cx.update(|cx| {
            let windows = quit::live_workbenches(cx);
            assert_eq!(windows.len(), 2);
            let (_, peer) = windows
                .into_iter()
                .find(|(window, _)| window.window_id() != original.window_id())
                .expect("new workbench window");
            assert_eq!(peer.read(cx).model(), Some(&model));
            assert!(peer.read(cx).session.suspended);
            assert!(!source.read(cx).session.suspended);
            peer
        });

        launch::WorkbenchWindow::new(original, source.clone())
            .update(cx, |view, window, cx| {
                view.open_folder(dir.path(), window, cx)
                    .expect("reopening the same root keeps the shared model");
            })
            .expect("reopen primary workspace");
        cx.update(|cx| {
            assert_eq!(source.read(cx).model(), Some(&model));
            assert!(!source.read(cx).session.suspended);
            assert!(peer.read(cx).session.suspended);
        });
    }

    #[gpui::test]
    fn independent_roots_reject_overlap_but_allow_disjoint_workspaces(cx: &mut TestAppContext) {
        install(cx);
        let first = tempfile::tempdir().expect("first workspace");
        let nested = first.path().join("nested");
        std::fs::create_dir(&nested).expect("nested workspace");
        let (_, source, _) = open_workbench(first.path(), cx);
        let first_model = cx.update(|cx| source.read(cx).model().expect("model").clone());

        let (nested_view, visual) = cx.add_window_view(WorkbenchView::new);
        let error = nested_view
            .update_in(visual, |view, window, cx| {
                view.open_folder(&nested, window, cx)
            })
            .expect_err("a nested independent registry would duplicate documents");
        assert!(matches!(error, ShellError::OverlappingWorkspace { .. }));
        cx.update(|cx| assert!(nested_view.read(cx).model().is_none()));

        let second = tempfile::tempdir().expect("disjoint workspace");
        let (_, second_view, _) = open_workbench(second.path(), cx);
        cx.update(|cx| {
            let second_model = second_view.read(cx).model().expect("second model");
            assert_ne!(second_model.entity_id(), first_model.entity_id());
        });
    }

    #[gpui::test]
    fn a_single_window_may_replace_its_root_with_a_nested_folder(cx: &mut TestAppContext) {
        install(cx);
        let dir = tempfile::tempdir().expect("workspace");
        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).expect("nested workspace");
        let (original, view, _) = open_workbench(dir.path(), cx);

        launch::WorkbenchWindow::new(original, view.clone())
            .update(cx, |view, window, cx| {
                view.open_folder(&nested, window, cx)
                    .expect("the old root disappears with the replacement");
            })
            .expect("replace workspace");
        cx.update(|cx| {
            let root = view
                .read(cx)
                .model()
                .expect("model")
                .read(cx)
                .session()
                .root();
            assert_eq!(root, nested.canonicalize().expect("canonical nested"));
        });
    }

    #[gpui::test]
    fn file_tree_opens_the_same_buffer_in_a_new_window(cx: &mut TestAppContext) {
        install(cx);
        let dir = tempfile::tempdir().expect("workspace");
        let (original, source, doc) = open_workbench(dir.path(), cx);
        let model = cx.update(|cx| source.read(cx).model().expect("model").clone());
        cx.update(|cx| {
            let files = source.read(cx).files().expect("files").clone();
            files.update(cx, |files, cx| {
                let row = files
                    .rows()
                    .iter()
                    .position(|row| row.entry.name == "note.md")
                    .expect("note row");
                files.click_row(row, cx);
            });
        });
        cx.run_until_parked();
        let (window, target) = cx.update(|cx| {
            let windows = quit::live_workbenches(cx);
            assert_eq!(windows.len(), 2);
            let peer = windows
                .into_iter()
                .find(|(window, _)| window.window_id() != original.window_id())
                .expect("new window");
            assert_eq!(peer.1.read(cx).model(), Some(&model));
            assert_eq!(peer.1.read(cx).active_document(), Some(doc));
            peer
        });
        edit(&target, doc, cx);
        cx.update(|cx| {
            assert!(model.read(cx).document(doc).expect("document").is_dirty());
            let editor = source.read(cx).editor(doc).expect("editor").clone();
            editor.update(cx, |editor, cx| editor.undo(cx));
            assert!(!model.read(cx).document(doc).expect("document").is_dirty());
            editor.update(cx, |editor, cx| editor.redo(cx));
        });
        launch::WorkbenchWindow::new(original, source)
            .update(cx, |view, window, cx| {
                assert!(view.confirm_window_close(window, cx));
                window.remove_window();
            })
            .expect("close source");
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        launch::WorkbenchWindow::new(window, target)
            .update(cx, |view, window, cx| {
                assert!(view.save(doc, window, cx));
                assert!(view.confirm_window_close(window, cx));
                window.remove_window();
            })
            .expect("save on remaining view");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("note.md")).expect("saved note"),
            "改# Original\n"
        );
        assert!(cx.update(|cx| model.read(cx).document(doc).is_none()));
    }

    #[gpui::test]
    fn resource_windows_use_the_normal_preview_at_narrow_width(cx: &mut TestAppContext) {
        install(cx);
        let dir = tempfile::tempdir().expect("workspace");
        std::fs::write(
            dir.path().join("图片.png"),
            include_bytes!("../../../../export-runtime/acceptance/pic.png"),
        )
        .expect("png");
        std::fs::write(
            dir.path().join("讲义.pdf"),
            super::super::tab_ops::tests::pdf_bytes(1),
        )
        .expect("pdf");
        let (window, view, _) = open_workbench(dir.path(), cx);
        let source = launch::WorkbenchWindow::new(window, view);
        for (theme, name) in [
            (crate::Theme::light(), "图片.png"),
            (crate::Theme::dark(), "讲义.pdf"),
        ] {
            cx.update(|cx| theme.install(cx));
            let files = source
                .update(cx, |view, _, _| view.files().expect("files").clone())
                .expect("source");
            cx.update(|cx| {
                files.update(cx, |files, cx| {
                    let row = files
                        .rows()
                        .iter()
                        .position(|row| row.entry.name == name)
                        .expect("resource row");
                    files.click_row(row, cx);
                });
            });
            cx.run_until_parked();
            let (target, view) = cx.update(|cx| {
                quit::live_workbenches(cx)
                    .into_iter()
                    .find(|(target, _)| target.window_id() != window.window_id())
                    .expect("preview window")
            });
            let mut visual = VisualTestContext::from_window(target, cx);
            visual.simulate_resize(size(px(frame::MIN_SIZE.0), px(frame::MIN_SIZE.1)));
            visual.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            launch::WorkbenchWindow::new(target, view)
                .update(cx, |view, window, cx| {
                    let path = if name.ends_with(".pdf") {
                        view.active_pdf().expect("PDF").read(cx).path()
                    } else {
                        view.active_resource().expect("image").read(cx).path()
                    };
                    assert_eq!(path.file_name(), name);
                    assert!(view.confirm_window_close(window, cx));
                    window.remove_window();
                })
                .expect("preview");
        }
    }

    #[gpui::test]
    fn quitting_checks_dirty_workspaces_in_other_windows(cx: &mut TestAppContext) {
        let exits = install(cx);
        let first = tempfile::tempdir().expect("workspace");
        let second = tempfile::tempdir().expect("workspace");
        let (window, view, doc) = open_workbench(first.path(), cx);
        let (_, peer, peer_doc) = open_workbench(second.path(), cx);
        edit(&view, doc, cx);
        edit(&peer, peer_doc, cx);

        cx.update(|cx| quit::quit_all(window.window_id(), cx));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(&crate::i18n::tr("documents.discard"));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(&crate::i18n::tr("documents.cancel"));
        cx.run_until_parked();
        assert_eq!(exits.get(), 0);

        cx.update(|cx| quit::quit_all(window.window_id(), cx));
        cx.run_until_parked();
        for _ in 0..2 {
            assert!(cx.has_pending_prompt());
            cx.simulate_prompt_answer(&crate::i18n::tr("documents.save_all"));
            cx.run_until_parked();
        }
        assert_eq!(exits.get(), 1);
        for workspace in [first.path(), second.path()] {
            assert_eq!(
                std::fs::read_to_string(workspace.join("note.md")).expect("saved note"),
                "改# Original\n"
            );
        }
    }
}
