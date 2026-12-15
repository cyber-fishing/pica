//! Consolidated integration test binary for faster linking and smaller target/.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../support/mod.rs"]
mod support;

mod auth;
mod publish;
mod root;
mod safety;
mod send_pack;
mod shim;
mod shim_routing;
