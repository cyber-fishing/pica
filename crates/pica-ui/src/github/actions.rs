//! The GPUI actions behind the `github.*` registry commands, and the global
//! handlers that run them in the active window.

use gpui::{App, Window, actions};

use super::flow;

actions!(
    github,
    [
        /// Opens the sign-in dialog, or says that the account is already signed in.
        SignIn,
        /// Signs the GitHub account out.
        SignOut,
        /// Creates a repository on GitHub for the open workspace.
        CreateRepository,
        /// Publishes the open workspace as a site on the account's GitHub Pages.
        PublishDocsSite,
    ]
);

/// Registers the global handlers. A dispatch from the command palette or a
/// menu reaches them because no focused element handles these actions.
pub(super) fn install(cx: &mut App) {
    cx.on_action(|_: &SignIn, cx| {
        run_in_active_window(cx, |window, cx| flow::begin_sign_in(window, cx, None));
    });
    cx.on_action(|_: &SignOut, cx| run_in_active_window(cx, flow::sign_out));
}

/// Runs `run` in the active window once the current dispatch has finished.
fn run_in_active_window(cx: &mut App, run: fn(&mut Window, &mut App)) {
    cx.defer(move |cx| {
        if !super::PLUGIN.enabled(cx) {
            return;
        }
        let Some(window) = cx.active_window() else {
            return;
        };
        window.update(cx, |_, window, cx| run(window, cx)).ok();
    });
}
