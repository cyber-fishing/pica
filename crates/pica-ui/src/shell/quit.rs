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
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, Context, Entity, EntityId, Global, PromptLevel, WeakEntity, Window,
    WindowId,
};

use pica_buffer::Revision;
use pica_workspace::DocumentId;

use super::{WorkbenchView, launch::WorkbenchWindow};
use crate::keymap::Quit;
use crate::model::WorkspaceModel;

const QUIT_CONFIRMATION: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuitInput {
    Explicit,
    KeyPress,
    KeyRepeat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Confirmation {
    Ignore,
    Warn,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Attempt {
    window: Option<WindowId>,
    started: Instant,
}

#[derive(Default)]
struct QuitConfirmation(Option<Attempt>);

impl Global for QuitConfirmation {}

impl QuitConfirmation {
    fn accept(&mut self, input: QuitInput, attempt: Attempt) -> Confirmation {
        if input == QuitInput::KeyRepeat {
            return Confirmation::Ignore;
        }
        let previous = self.0.take();
        if input == QuitInput::Explicit
            || previous.is_some_and(|previous| {
                previous.window == attempt.window
                    && attempt.started.duration_since(previous.started) < QUIT_CONFIRMATION
            })
        {
            Confirmation::Quit
        } else {
            self.0 = Some(attempt);
            Confirmation::Warn
        }
    }
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;

    #[test]
    fn two_distinct_presses_confirm_within_the_timeout() {
        let start = Instant::now();
        let attempt = |age| Attempt {
            window: None,
            started: start + age,
        };
        let mut guard = QuitConfirmation::default();

        assert_eq!(
            guard.accept(QuitInput::KeyPress, attempt(Duration::ZERO)),
            Confirmation::Warn
        );
        assert_eq!(
            guard.accept(QuitInput::KeyRepeat, attempt(Duration::from_millis(300))),
            Confirmation::Ignore
        );
        assert_eq!(
            guard.accept(QuitInput::KeyPress, attempt(Duration::from_secs(1))),
            Confirmation::Quit
        );
        assert_eq!(
            guard.accept(QuitInput::KeyPress, attempt(Duration::from_secs(2))),
            Confirmation::Warn
        );
    }

    #[test]
    fn a_press_after_the_timeout_requires_confirmation_again() {
        let start = Instant::now();
        let attempt = |age| Attempt {
            window: None,
            started: start + age,
        };
        let mut guard = QuitConfirmation::default();

        assert_eq!(
            guard.accept(QuitInput::KeyPress, attempt(Duration::ZERO)),
            Confirmation::Warn
        );
        assert_eq!(
            guard.accept(QuitInput::KeyPress, attempt(QUIT_CONFIRMATION)),
            Confirmation::Warn
        );
        assert_eq!(
            guard.accept(QuitInput::Explicit, attempt(QUIT_CONFIRMATION)),
            Confirmation::Quit
        );
    }
}

fn quit_input() -> QuitInput {
    match native_quit_key_repeat() {
        None => QuitInput::Explicit,
        Some(false) => QuitInput::KeyPress,
        Some(true) => QuitInput::KeyRepeat,
    }
}

// The native menu item and its key equivalent dispatch the same GPUI action.
// Inspect the AppKit event while dispatch is still on the platform event stack.
// The action already identifies the shortcut across keyboard layouts.
#[cfg(target_os = "macos")]
fn native_quit_key_repeat() -> Option<bool> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSEventType};

    let event = NSApplication::sharedApplication(MainThreadMarker::new()?).currentEvent()?;
    if event.r#type() == NSEventType::KeyDown
        && event
            .modifierFlags()
            .contains(NSEventModifierFlags::Command)
    {
        Some(event.isARepeat())
    } else {
        None
    }
}

#[cfg(not(target_os = "macos"))]
fn native_quit_key_repeat() -> Option<bool> {
    None
}

struct QuitHint;

fn confirm(input: QuitInput, window: Option<&mut Window>, cx: &mut App) -> bool {
    let attempt = Attempt {
        window: window
            .as_ref()
            .map(|window| window.window_handle().window_id()),
        started: cx.background_executor().now(),
    };
    let guard = cx.default_global::<QuitConfirmation>();
    let had_hint = guard
        .0
        .is_some_and(|previous| previous.window == attempt.window);
    match guard.accept(input, attempt) {
        Confirmation::Ignore => false,
        Confirmation::Warn => {
            if let Some(window) = window {
                show_quit_hint(attempt, window, cx);
            }
            false
        }
        Confirmation::Quit => {
            if had_hint && let Some(window) = window {
                crate::components::hide_hint::<QuitHint>(window, cx);
            }
            true
        }
    }
}

fn show_quit_hint(attempt: Attempt, window: &mut Window, cx: &mut App) {
    crate::components::show_hint::<QuitHint>(window, cx, crate::i18n::tr("menu.quit_again"));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(QUIT_CONFIRMATION).await;
        let _ = handle.update(cx, |_, window, cx| {
            let guard = cx.default_global::<QuitConfirmation>();
            if guard.0 == Some(attempt) {
                guard.0 = None;
            }
            if guard
                .0
                .is_none_or(|pending| pending.window != attempt.window)
            {
                crate::components::hide_hint::<QuitHint>(window, cx);
            }
        });
    })
    .detach();
}

pub(super) fn request(
    view: &mut WorkbenchView,
    window: &mut Window,
    cx: &mut Context<WorkbenchView>,
) {
    if confirm(quit_input(), Some(window), cx) {
        view.quit(window, cx);
    }
}

/// What ends the application once nothing unsaved stands in the way.
#[derive(Clone)]
struct Exit(Rc<dyn Fn(&mut App)>);

impl Global for Exit {}

/// The workbenches open in this process, in the order they were created.
#[derive(Default)]
struct Workbenches(Vec<WorkbenchEntry>);

/// A newly opened GPUI window can be constructed before `App::windows()`
/// includes it. Keep it routable until its first appearance; after that, a
/// missing platform handle means the window has closed.
#[derive(Clone)]
struct WorkbenchEntry {
    window: AnyWindowHandle,
    view: WeakEntity<WorkbenchView>,
    appeared: Cell<bool>,
}

impl Global for Workbenches {}

/// Installs the application-level `Quit` handler: a `Quit` no workbench saw
/// is routed to a workbench's [`WorkbenchView::quit`]; `exit` ends the
/// application, after the question when a workbench is open and at once
/// otherwise. The desktop app passes [`App::quit`]; tests pass a recorder.
pub fn install_quit(cx: &mut App, exit: impl Fn(&mut App) + 'static) {
    cx.set_global(Exit(Rc::new(exit)));
    // The handler runs while the window that dispatched the action is being
    // updated, so the workbench is reached once that update is over.
    cx.on_action(|_: &Quit, cx| {
        let input = quit_input();
        cx.defer(move |cx| {
            let accepted = cx
                .active_window()
                .and_then(|window| {
                    window
                        .update(cx, |_, window, cx| confirm(input, Some(window), cx))
                        .ok()
                })
                .unwrap_or_else(|| confirm(input, None, cx));
            if accepted {
                quit_application(cx);
            }
        });
    });
}

/// Records a new workbench so [`install_quit`]'s handler can reach it.
pub(super) fn register(window: &Window, cx: &mut Context<WorkbenchView>) {
    let entry = WorkbenchEntry {
        window: window.window_handle(),
        view: cx.weak_entity(),
        appeared: Cell::new(false),
    };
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
    let mut remembered = Vec::new();
    let live = open
        .into_iter()
        .filter_map(|entry| {
            let visible = active
                .iter()
                .any(|handle| entry.window.window_id() == handle.window_id());
            if entry.appeared.get() && !visible {
                return None;
            }
            let view = entry.view.upgrade()?;
            entry.appeared.set(entry.appeared.get() || visible);
            let window = entry.window;
            remembered.push(WorkbenchEntry {
                window,
                view: view.downgrade(),
                appeared: Cell::new(entry.appeared.get()),
            });
            Some((window, view))
        })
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
        .filter(|entry| {
            let visible = windows
                .iter()
                .any(|window| window.window_id() == entry.window.window_id());
            entry.appeared.set(entry.appeared.get() || visible);
            entry.view.entity_id() != current && (visible || !entry.appeared.get())
        })
        .filter_map(|entry| Some((entry.window, entry.view.upgrade()?)))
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
