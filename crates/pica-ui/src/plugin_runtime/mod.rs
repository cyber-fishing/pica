//! External script plugin runtime (`rune-psychoscript`), gated behind the
//! opt-in `script-plugins` Cargo feature so default desktop builds stay lean.

#[cfg(feature = "script-plugins")]
pub(crate) mod backend;
#[cfg(feature = "script-plugins")]
pub(crate) mod bridge;
#[cfg(feature = "script-plugins")]
mod bridge_ops;
#[cfg(feature = "script-plugins")]
mod graph_guard;
#[cfg(feature = "script-plugins")]
pub(crate) mod http_proxy;
#[cfg(feature = "script-plugins")]
mod panel_ops;
#[cfg(feature = "script-plugins")]
mod runtime;
#[cfg(feature = "script-plugins")]
pub(crate) mod ui_bridge;

#[cfg(feature = "script-plugins")]
pub(crate) use runtime::*;

#[cfg(not(feature = "script-plugins"))]
mod stub;
#[cfg(not(feature = "script-plugins"))]
pub(crate) use stub::*;
