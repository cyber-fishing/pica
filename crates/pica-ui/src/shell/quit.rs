//! Quitting the application without bypassing the workbench's question
//! about unsaved documents.
//!
//! A focused workbench handles `Quit` itself. Every other `Quit` (nothing
//! focused, a focused element that already left the frame, a window without
//! a workbench) bubbles to the application-level handler installed here,
//! which hands it to an open workbench so the same question is asked. Only
//! when no workbench is open does the application end at once.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{
    AnyWindowHandle, App, Context, Entity, EntityId, Global, PromptLevel, WeakEntity, Window,
    WindowId,
};

use pica_buffer::Revision;
use pica_workspace::DocumentId;

use super::{WorkbenchView, launch::WorkbenchWindow};
use crate::keymap::Quit;
use crate::model::WorkspaceModel;

/// What ends the application once nothing unsaved stands in the way.
#[derive(Clone)]
struct Exit(Rc<dyn Fn(&mut App)>);

impl Global for Exit {}

/// The workbenches open in this process, in the order they were created.
#[derive(Default)]
struct Workbenches(Vec<(AnyWindowHandle, WeakEntity<WorkbenchView>)>);

impl Global for Workbenches {}

/// Installs the application-level `Quit` handler: a `Quit` no workbench saw
/// is routed to a workbench's [`WorkbenchView::quit`]; `exit` ends the
/// application, after the question when a workbench is open and at once
/// otherwise. The desktop app passes [`App::quit`]; tests pass a recorder.
pub fn install_quit(cx: &mut App, exit: impl Fn(&mut App) + 'static) {
    cx.set_global(Exit(Rc::new(exit)));
    // The handler runs while the window that dispatched the action is being
    // updated, so the workbench is reached once that update is over.
    cx.on_action(|_: &Quit, cx| cx.defer(quit_application));
}

/// Records a new workbench so [`install_quit`]'s handler can reach it.
pub(super) fn register(window: &Window, cx: &mut Context<WorkbenchView>) {
    let entry = (window.window_handle(), cx.weak_entity());
    cx.default_global::<Workbenches>().0.push(entry);
}

/// Ends the application now (the workbench already asked).
pub(super) fn exit(cx: &mut App) {
    match cx.try_global::<Exit>().cloned() {
        Some(Exit(exit)) => exit(cx),
        None => cx.quit(),
    }
}

/// The workbenches still alive, forgetting the ones that closed.
pub(super) fn live_workbenches(cx: &mut App) -> Vec<(AnyWindowHandle, Entity<WorkbenchView>)> {
    let open: Vec<_> = match cx.try_global::<Workbenches>() {
        Some(workbenches) => workbenches.0.clone(),
        None => Vec::new(),
    };
    let active = cx.windows();
    let live: Vec<_> = open
        .into_iter()
        .filter(|(window, _)| {
            active
                .iter()
                .any(|handle| window.window_id() == handle.window_id())
        })
        .filter_map(|(window, view)| Some((window, view.upgrade()?)))
        .collect();
    let remembered = live
        .iter()
        .map(|(window, view)| (*window, view.downgrade()))
        .collect();
    cx.default_global::<Workbenches>().0 = remembered;
    live
}

/// Other workbenches still attached to live platform windows.
pub(super) fn other_workbenches(
    current: EntityId,
    cx: &App,
) -> Vec<(AnyWindowHandle, Entity<WorkbenchView>)> {
    let Some(workbenches) = cx.try_global::<Workbenches>() else {
        return Vec::new();
    };
    let windows = cx.windows();
    workbenches
        .0
        .iter()
        .filter(|(handle, view)| {
            view.entity_id() != current
                && windows
                    .iter()
                    .any(|window| window.window_id() == handle.window_id())
        })
        .filter_map(|(handle, view)| Some((*handle, view.upgrade()?)))
        .collect()
}

/// Asks the first open workbench to quit; ends at once when there is none.
fn quit_application(cx: &mut App) {
    for (window, view) in live_workbenches(cx) {
        let asked = window.update(cx, |_, window, cx| {
            view.update(cx, |view, cx| view.quit(window, cx));
        });
        if asked.is_ok() {
            return;
        }
    }
    exit(cx);
}

/// A single quit request can own the save prompts across several windows.
#[derive(Default)]
struct QuitInProgress(Rc<Cell<bool>>);

impl Global for QuitInProgress {}

struct QuitRequest(Rc<Cell<bool>>);

impl Drop for QuitRequest {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

type Approvals = HashMap<(EntityId, DocumentId), Revision>;

fn dirty_workspace(
    model: &Entity<WorkspaceModel>,
    cx: &App,
) -> Vec<(DocumentId, String, Revision)> {
    let workspace = model.read(cx);
    workspace
        .session()
        .open_documents()
        .filter_map(|(id, path)| {
            let doc = workspace.document(id)?;
            doc.is_dirty()
                .then(|| (id, path.file_name().to_owned(), doc.revision()))
        })
        .collect()
}

fn workspace_hosts(
    current: WindowId,
    cx: &mut App,
) -> Vec<(WorkbenchWindow, Entity<WorkspaceModel>)> {
    let mut windows = live_workbenches(cx);
    windows.sort_by_key(|(window, _)| window.window_id() != current);
    let mut workspaces = HashSet::new();
    windows
        .into_iter()
        .filter_map(|(handle, view)| {
            let model = view.read(cx).model()?.clone();
            workspaces
                .insert(model.entity_id())
                .then(|| (WorkbenchWindow::new(handle, view), model))
        })
        .collect()
}

/// Approves dirty workspace groups one at a time before quitting any window.
pub(super) fn quit_all(current: WindowId, cx: &mut App) {
    let running = cx.default_global::<QuitInProgress>().0.clone();
    if running.replace(true) {
        return;
    }
    let request = QuitRequest(running);
    for (_, view) in live_workbenches(cx) {
        view.update(cx, |view, cx| view.save_session(cx));
    }
    cx.spawn(async move |cx| {
        let _request = request;
        let mut approved = Approvals::new();
        loop {
            let hosts = cx.update(|cx| workspace_hosts(current, cx));
            for (host, model) in hosts {
                let model_id = model.entity_id();
                let prompted = host
                    .update(cx, |view, window, cx| {
                        let docs: Vec<_> = model
                            .read(cx)
                            .session()
                            .open_documents()
                            .map(|(id, _)| id)
                            .filter(|id| !approved.contains_key(&(model_id, *id)))
                            .collect();
                        view.autosave_before_prompt(&docs, cx);
                        let dirty: Vec<_> = dirty_workspace(&model, cx)
                            .into_iter()
                            .filter(|(id, _, revision)| {
                                approved.get(&(model_id, *id)) != Some(revision)
                            })
                            .collect();
                        if dirty.is_empty() {
                            return None;
                        }
                        let ids: Vec<_> = dirty.iter().map(|(id, _, _)| *id).collect();
                        let names: Vec<_> =
                            dirty.iter().map(|(_, name, _)| name.as_str()).collect();
                        view.hold_autosave(&ids);
                        let title = crate::i18n::tr("documents.unsaved");
                        let save = crate::i18n::tr("documents.save_all");
                        let discard = crate::i18n::tr("documents.discard");
                        let cancel = crate::i18n::tr("documents.cancel");
                        let answer = window.prompt(
                            PromptLevel::Warning,
                            &title,
                            Some(&names.join(", ")),
                            &[save.as_ref(), discard.as_ref(), cancel.as_ref()],
                            cx,
                        );
                        Some((dirty, ids, answer))
                    })
                    .ok()
                    .flatten();
                let Some((dirty, ids, answer)) = prompted else {
                    continue;
                };
                let choice = answer.await.unwrap_or(2);
                let outcome = host.update(cx, |view, _, cx| {
                    if view.model() != Some(&model) {
                        return gpui::Task::ready(super::save_batch::BatchOutcome::Cancelled);
                    }
                    match choice {
                        0 => view.save_documents(ids.clone(), cx),
                        1 => {
                            approved.extend(
                                dirty
                                    .into_iter()
                                    .map(|(doc, _, revision)| ((model_id, doc), revision)),
                            );
                            gpui::Task::ready(super::save_batch::BatchOutcome::Saved)
                        }
                        _ => gpui::Task::ready(super::save_batch::BatchOutcome::Cancelled),
                    }
                });
                let Ok(outcome) = outcome else { return };
                let proceed = outcome.await == super::save_batch::BatchOutcome::Saved;
                let _ = host.update(cx, |view, _, cx| {
                    if view.model() == Some(&model) {
                        view.release_autosave(&ids, cx);
                    }
                });
                if !proceed {
                    return;
                }
            }
            let finished = cx.update(|cx| finish_quit(current, &approved, cx));
            if finished {
                return;
            }
        }
    })
    .detach();
}

/// Edits in another window can arrive while a prompt is open. Keep all draft
/// files until every current dirty revision has either been saved or approved.
fn finish_quit(current: WindowId, approved: &Approvals, cx: &mut App) -> bool {
    let mut discards = Vec::new();
    for (host, model) in workspace_hosts(current, cx) {
        let mut ids = Vec::new();
        let model_id = model.entity_id();
        for (doc, _, revision) in dirty_workspace(&model, cx) {
            if approved.get(&(model_id, doc)) != Some(&revision) {
                return false;
            }
            ids.push(doc);
        }
        if !ids.is_empty() {
            discards.push((host, ids));
        }
    }
    for (host, ids) in discards {
        let _ = host.update(cx, |view, _, cx| view.discard_dirty_recovery(&ids, cx));
    }
    exit(cx);
    true
}

/// Stops the exports of every open workbench, for the application quitting.
pub(super) fn stop_exports(cx: &mut App) {
    for (_, view) in live_workbenches(cx) {
        view.update(cx, |view, cx| view.stop_exports(cx));
    }
}
