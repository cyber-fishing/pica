//! Compact keyboard-first Welcome Launcher and empty-workspace stage views.

mod empty_stage;
mod input;
mod rows;
mod surface;

pub(crate) use self::empty_stage::{empty_state, workspace_empty_stage_view};
pub(crate) use self::input::{LAUNCHER_FILTER_KEY, activate_launcher_digit, handle_launcher_key};
pub(super) use self::surface::welcome_window_view;
