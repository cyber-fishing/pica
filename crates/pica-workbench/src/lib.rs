//! UI-framework-free application state and transitions for Pica workbench hosts.
//!
//! GPUI and Rune hosts own platform events, rendering and effect execution.
//! This crate owns product rules that must behave identically in every host.
//! It deliberately contains no window, text-rendering or UI executor types.

mod history;
mod review;
mod tabs;
/// Task lifecycle state shared by UI hosts.
pub mod tasks;
mod workspace;

pub use history::{CLOSED_CAP, ClosedStack, HISTORY_CAP, History, Place};
pub use review::{ReviewError, ReviewSession};
pub use tabs::TabStrip;
pub use workspace::{WorkspacePane, WorkspacePaneError, WorkspaceRegistry};
