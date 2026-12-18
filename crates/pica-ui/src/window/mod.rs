//! Native Rune windows over one shared Pica workspace.
//!
//! Every window has independent tabs, panes and transient input state, while
//! canonical documents, undo and dirty revisions remain in one `WorkspaceSession`.
//! Rune's window key selects the routed state; it is never a document identity.

mod geometry;
mod key_capture;
mod lifecycle;
pub(crate) mod shortcuts;
mod titlebar;

#[cfg(test)]
pub(crate) use self::geometry::{
    LAUNCHER_MIN_SIZE, LAUNCHER_WINDOW_SIZE, TITLEBAR_HEIGHT, WORKBENCH_DEFAULT_SIZE,
    WindowPolicyTransition, clamp_size_to_work_area,
};
pub(crate) use self::geometry::{
    NOTEBOOK_DEFAULT_SIZE, NOTEBOOK_MIN_SIZE, WindowSizeProfile, restore_normal_notebook_window,
    sync_launcher_window_size, titlebar_band_height,
};
pub(crate) use self::lifecycle::{
    app, open_workspace_window, open_workspace_window_with_path, quit_app, request_workspace_quit,
};
#[cfg(test)]
pub(crate) use self::lifecycle::{parse_file_url_or_path, primary_window_closed, reopen_request};
pub(crate) use self::shortcuts::open_command_palette;
#[cfg(test)]
pub(crate) use self::titlebar::{COMMANDS_KEY, NEW_WINDOW_KEY, TITLEBAR_SIDEBAR_KEY};
pub(crate) use self::titlebar::{
    COMMENTS_TOGGLE_KEY, INSPECTOR_TOGGLE_KEY, TITLEBAR_OPEN_LAUNCHER_KEY, command_palette_button,
    comments_inspector_button, new_window_button, open_launcher_button, outline_inspector_button,
    sidebar_toggle_button,
};

#[cfg(test)]
#[path = "../window_tests.rs"]
mod tests;
