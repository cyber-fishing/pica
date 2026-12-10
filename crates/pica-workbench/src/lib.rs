//! UI-framework-free application state and transitions for Pica workbench hosts.
//!
//! Desktop UI hosts own platform events, rendering and effect execution.
//! This crate owns product rules that must behave identically in every host.
//! It deliberately contains no window, text-rendering or UI executor types.

rust_i18n::i18n!("locales", fallback = "en");

/// Closed product-action metadata registry.
pub mod actions;
/// Single-document export state, options, and path checks.
pub mod export_model;
mod history;
/// Shared localization over `crates/pica-workbench/locales/ui.yml`.
pub mod i18n;
/// Keyboard chord parsing, validation, and user override resolution.
pub mod keybindings;
/// Safe external/workspace link resolution and PDF fragment parsing.
pub mod links;
/// Persistent structured workbench notices with generation guards.
pub mod notices;
/// Deferred derived-work gate for hidden sidebar panels.
pub mod panel_gate;
/// Layer 1 isolated background sandbox plugin host, native UI protocol, and examples.
pub mod plugin_host;
/// Layer 0 declarative TOML extension pack loader and registry.
pub mod plugin_packs;
/// Official bundled plugin catalog and activation gating.
pub mod plugins;
/// 1-based scalar line and column position calculation.
pub mod position;
/// Double-press quit confirmation guard.
pub mod quit;
/// Bounded async render queue and byte-budget LRU cache.
pub mod render_queue;
mod review;
/// Session tab restoration budget distribution.
pub mod session_cap;
/// Static-site document visibility tree model.
pub mod site_visibility;
mod tabs;
/// Task lifecycle state shared by UI hosts.
pub mod tasks;
mod workspace;

pub use history::{CLOSED_CAP, ClosedStack, HISTORY_CAP, History, Place};
pub use notices::{NoticeCollection, NoticeDraft, NoticeEntry, NoticeKind, NoticeSeverity};
pub use panel_gate::{PanelGate, Pending};
pub use position::{LineColumn, line_column};
pub use quit::{QUIT_CONFIRMATION, QuitAttempt, QuitConfirmation, QuitDecision, QuitInput};
pub use review::{ReviewError, ReviewSession};
pub use session_cap::{MAX_RESTORED_TABS, tabs_to_restore};
pub use tabs::TabStrip;
pub use workspace::{WorkspacePane, WorkspacePaneError, WorkspaceRegistry};
