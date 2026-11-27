//! Quitting the application without bypassing the workbench's question
//! about unsaved documents.
//!
//! A focused workbench handles `Quit` itself. Every other `Quit` (nothing
//! focused, a focused element that already left the frame, a window without
//! a workbench) bubbles to the application-level handler installed here,
//! which hands it to an open workbench so the same question is asked. Only
//! when no workbench is open does the application end at once.

use std::rc::Rc;

use gpui::{AnyWindowHandle, App, Context, Entity, Global, WeakEntity, Window};

use super::WorkbenchView;
use crate::keymap::Quit;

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
    let live: Vec<_> = open
        .into_iter()
        .filter_map(|(window, view)| Some((window, view.upgrade()?)))
        .collect();
    let remembered = live
        .iter()
        .map(|(window, view)| (*window, view.downgrade()))
        .collect();
    cx.default_global::<Workbenches>().0 = remembered;
    live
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

/// Stops the exports of every open workbench, for the application quitting.
pub(super) fn stop_exports(cx: &mut App) {
    for (_, view) in live_workbenches(cx) {
        view.update(cx, |view, cx| view.stop_exports(cx));
    }
}
