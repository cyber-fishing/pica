//! UI-framework-free application state and transitions for Pica workbench hosts.
//!
//! GPUI and Rune hosts own platform events, rendering and effect execution.
//! This crate owns product rules that must behave identically in every host.
//! It deliberately contains no window, text-rendering or UI executor types.

mod review;
mod tabs;

pub use review::{ReviewError, ReviewSession};
pub use tabs::TabStrip;
