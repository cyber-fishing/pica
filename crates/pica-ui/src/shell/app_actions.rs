//! Menu commands that no workbench element handles: they reach the
//! application, which hands them to the active workbench window.

use gpui::{Action, App, Context, Window};
use pica_settings::ZoomStep;

use super::{WorkbenchView, app_state, quit};
use crate::components::{self, ToastKind};
use crate::i18n;
use crate::keymap::{
    About, ActivateLastTab, ActivateTab, ActualSize, ClearRecents, GoToFile, Hide, HideOthers,
    Minimize, NewFile, NewWindow, OpenFile, OpenRecent, ShowAll, ZoomIn, ZoomOut, ZoomWindow,
};
use crate::settings::SettingsManager;

type Command = fn(&mut WorkbenchView, &mut Window, &mut Context<WorkbenchView>);

/// Installs the application-level handlers for the File, View and Window
/// menu commands that do not belong to one workbench element.
pub fn install_app_actions(cx: &mut App) {
    workbench_command::<NewFile>(cx, |view, window, cx| view.new_file(window, cx));
    workbench_command::<NewWindow>(cx, |view, _, cx| {
        view.open_workbench_in_new_window(cx);
    });
    workbench_command::<OpenFile>(cx, |view, window, cx| view.choose_file(window, cx));
    workbench_command::<About>(cx, show_about);
    crate::official_plugins::install_app_actions(cx);
    workbench_command::<Minimize>(cx, |_, window, _| window.minimize_window());
    workbench_command::<ZoomWindow>(cx, |_, window, _| window.zoom_window());
    cx.on_action(|action: &OpenRecent, cx| {
        let path = action.path.clone();
        cx.defer(move |cx| {
            run_in_workbench(cx, move |view, window, cx| {
                view.open_place(&path, window, cx);
            });
        });
    });
    workbench_command::<GoToFile>(cx, |view, window, cx| view.show_quick_open(window, cx));
    workbench_command::<ActivateLastTab>(cx, |view, window, cx| {
        view.activate_tab_at(None, window, cx);
    });
    cx.on_action(|action: &ActivateTab, cx| {
        let index = action.index;
        cx.defer(move |cx| {
            run_in_workbench(cx, move |view, window, cx| {
                view.activate_tab_at(Some(index), window, cx);
            });
        });
    });
    cx.on_action(|_: &ClearRecents, cx| app_state::clear_recents(cx));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &ZoomIn, cx| SettingsManager::zoom_editor(ZoomStep::In, cx));
    cx.on_action(|_: &ZoomOut, cx| SettingsManager::zoom_editor(ZoomStep::Out, cx));
    cx.on_action(|_: &ActualSize, cx| SettingsManager::zoom_editor(ZoomStep::Reset, cx));
}

fn show_about(_: &mut WorkbenchView, window: &mut Window, cx: &mut Context<WorkbenchView>) {
    let version = env!("CARGO_PKG_VERSION");
    let message = i18n::text(
        "shell.about_message",
        &[("version".to_owned(), version.to_owned())],
        &format!("Pica {version}"),
    );
    components::toast(window, cx, ToastKind::Info, message);
}

/// Runs `command` on the active workbench when `A` is dispatched. The work is
/// deferred because the action is dispatched while a window is being updated.
pub(super) fn workbench_command<A: Action>(cx: &mut App, command: Command) {
    cx.on_action(move |_: &A, cx| {
        cx.defer(move |cx| run_in_workbench(cx, command));
    });
}

/// Runs `command` in the active window's workbench, or the first one open.
fn run_in_workbench(
    cx: &mut App,
    command: impl FnOnce(&mut WorkbenchView, &mut Window, &mut Context<WorkbenchView>),
) {
    let workbenches = quit::live_workbenches(cx);
    let active = cx.active_window();
    let target = workbenches
        .iter()
        .find(|(window, _)| Some(*window) == active)
        .or_else(|| workbenches.first());
    let Some((window, view)) = target else { return };
    let view = view.clone();
    window
        .update(cx, |_, window, cx| {
            view.update(cx, |view, cx| command(view, window, cx));
        })
        .ok();
}
